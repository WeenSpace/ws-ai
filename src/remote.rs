use crate::{Cli, ItemArgs, Target, agents, managed, run_workspace_batch, selected_workspaces};
use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

const REPOSITORY: &str = "https://github.com/WeenSpace/ws-ai.git";
const TARGETS: [Target; 5] = [
    Target::Claude,
    Target::Codex,
    Target::Copilot,
    Target::Gemini,
    Target::Cursor,
];

#[derive(Subcommand)]
pub(crate) enum CatalogCommand {
    /// List the content currently available in the GitHub catalog.
    List {
        #[arg(long = "ref", default_value = "main")]
        reference: String,
    },
    /// Fetch and install selected items from GitHub.
    Add(Selection),
    /// Fetch and update previously installed items.
    Update {
        #[command(flatten)]
        selection: Selection,
        #[arg(long)]
        force: bool,
    },
    /// Remove selected previously installed items.
    Remove {
        #[command(flatten)]
        selection: Selection,
        #[arg(long)]
        force: bool,
    },
}

#[derive(Args)]
pub(crate) struct Selection {
    /// Agent names; repeat or separate with commas.
    #[arg(long, value_delimiter = ',', conflicts_with = "all")]
    agent: Vec<String>,
    /// Skill names; repeat or separate with commas.
    #[arg(long, value_delimiter = ',', conflicts_with = "all")]
    skill: Vec<String>,
    /// Rule names; repeat or separate with commas.
    #[arg(long, value_delimiter = ',', conflicts_with = "all")]
    rule: Vec<String>,
    /// Select all items in the chosen Git ref.
    #[arg(long)]
    all: bool,
    /// Install only these targets instead of all targets.
    #[arg(
        long,
        value_enum,
        value_delimiter = ',',
        conflicts_with = "exclude_target"
    )]
    target: Vec<Target>,
    /// Exclude targets from the default set of all targets.
    #[arg(long, value_enum, value_delimiter = ',')]
    exclude_target: Vec<Target>,
    /// Branch, tag, or commit in WeenSpace/ws-ai.
    #[arg(long = "ref", default_value = "main")]
    reference: String,
}

pub(crate) fn run(cli: &Cli, command: &CatalogCommand) -> Result<()> {
    run_with_repository(cli, command, REPOSITORY)
}

fn run_with_repository(cli: &Cli, command: &CatalogCommand, repository: &str) -> Result<()> {
    let (reference, selection, action) = match command {
        CatalogCommand::List { reference } => (reference, None, managed::Action::Add),
        CatalogCommand::Add(selection) => {
            (&selection.reference, Some(selection), managed::Action::Add)
        }
        CatalogCommand::Update { selection, force } => (
            &selection.reference,
            Some(selection),
            managed::Action::Update(*force),
        ),
        CatalogCommand::Remove { selection, force } => (
            &selection.reference,
            Some(selection),
            managed::Action::Remove(*force),
        ),
    };
    if let CatalogCommand::Remove { selection, .. } = command {
        if !selection.all {
            let items = requested(selection)?;
            let targets = selected_targets(selection)?;
            return apply(
                cli,
                &items,
                &targets,
                Path::new("."),
                Path::new("."),
                action,
            );
        }
    }
    let checkout = tempfile::tempdir().context("failed to prepare catalog checkout")?;
    let repo = checkout.path().join("repository");
    fetch(repository, reference, &repo)?;
    let content = repo.join("catalog");
    if let Some(selection) = selection {
        let items = select(&content, selection)?;
        let targets = selected_targets(selection)?;
        let normalized = checkout.path().join("normalized");
        fs::create_dir(&normalized)?;
        fs::create_dir(normalized.join("rules"))?;
        for (kind, name) in &items {
            if matches!(kind, managed::Kind::Rule) {
                let source = content.join("rules").join(format!("{name}.md"));
                let meta = fs::symlink_metadata(&source)
                    .with_context(|| format!("unknown rule '{name}'"))?;
                if !meta.is_file() || meta.file_type().is_symlink() {
                    bail!("rule source must be a regular file: {}", source.display());
                }
                fs::copy(source, normalized.join("rules").join(name))?;
            }
        }
        // Agent and skill catalogs already use the native on-disk layout.
        fs::create_dir(normalized.join("skills"))?;
        for (kind, name) in &items {
            if matches!(kind, managed::Kind::Skill) {
                let source = content.join("skills").join(name);
                let meta = fs::symlink_metadata(&source)
                    .with_context(|| format!("unknown skill '{name}'"))?;
                if !meta.is_dir() || meta.file_type().is_symlink() {
                    bail!("skill source must be a directory: {}", source.display());
                }
                let destination = normalized.join("skills").join(name);
                fs::create_dir(&destination)?;
                agents::copy_directory_contents(&source, &destination)?;
            }
        }
        apply(
            cli,
            &items,
            &targets,
            &content.join("agents"),
            &normalized,
            action,
        )?;
    } else {
        for (kind, name) in available(&content)? {
            println!("{}\t{name}", kind.name());
        }
    }
    Ok(())
}

fn apply(
    cli: &Cli,
    items: &[(managed::Kind, String)],
    targets: &[Target],
    agent_home: &Path,
    catalog: &Path,
    action: managed::Action,
) -> Result<()> {
    run_workspace_batch(selected_workspaces(cli)?, |root| {
        let mut failed = 0;
        for (kind, name) in items {
            for target in targets {
                let item = ItemArgs {
                    kind: *kind,
                    name: name.clone(),
                    target: *target,
                };
                if let Err(error) = managed::change_remote(root, agent_home, catalog, &item, action)
                {
                    eprintln!(
                        "error: {} '{}' for {target:?}: {error:#}",
                        kind.name(),
                        name
                    );
                    failed += 1;
                }
            }
        }
        if failed > 0 {
            bail!("{failed} catalog operation(s) failed; other operations may have completed");
        }
        Ok(())
    })
}

fn fetch(url: &str, reference: &str, destination: &Path) -> Result<()> {
    if reference.is_empty()
        || reference.starts_with('-')
        || reference.contains("..")
        || !reference
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.'))
    {
        bail!("invalid Git ref");
    }
    let output = Command::new("git")
        .args(["clone", "--quiet", "--no-checkout", "--", url])
        .arg(destination)
        .output()
        .context("failed to start git clone")?;
    if !output.status.success() {
        bail!(
            "git clone failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let mut resolved = None;
    for candidate in [reference.to_owned(), format!("origin/{reference}")] {
        let result = Command::new("git")
            .arg("-C")
            .arg(destination)
            .args(["rev-parse", "--verify", &format!("{candidate}^{{commit}}")])
            .output()
            .context("failed to resolve Git ref")?;
        if result.status.success() {
            resolved = Some(String::from_utf8(result.stdout)?.trim().to_owned());
            break;
        }
    }
    let commit = resolved.with_context(|| format!("Git ref '{reference}' was not found"))?;
    let output = Command::new("git")
        .arg("-C")
        .arg(destination)
        .args(["checkout", "--quiet", "--detach", &commit, "--"])
        .output()
        .context("failed to checkout Git ref")?;
    if !output.status.success() {
        bail!(
            "git checkout failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    eprintln!("Using ws-ai catalog {reference} at {commit}.");
    Ok(())
}

fn available(catalog: &Path) -> Result<Vec<(managed::Kind, String)>> {
    let metadata = fs::symlink_metadata(catalog)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        bail!("catalog must be a non-symlink directory");
    }
    let mut result = Vec::new();
    for (kind, dir) in [
        (managed::Kind::Agent, "agents"),
        (managed::Kind::Skill, "skills"),
        (managed::Kind::Rule, "rules"),
    ] {
        let path = catalog.join(dir);
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            bail!(
                "catalog category must be a non-symlink directory: {}",
                path.display()
            );
        }
        for entry in
            fs::read_dir(&path).with_context(|| format!("failed to read {}", path.display()))?
        {
            let entry = entry?;
            let ty = entry.file_type()?;
            if ty.is_symlink() {
                bail!(
                    "catalog contains a symbolic link: {}",
                    entry.path().display()
                );
            }
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("catalog name is not UTF-8"))?;
            let name = if matches!(kind, managed::Kind::Rule) {
                if !ty.is_file() {
                    bail!("rule entry must be a file");
                }
                name.strip_suffix(".md")
                    .context("rule filename must end in .md")?
                    .to_owned()
            } else {
                if !ty.is_dir() {
                    bail!("{dir} entry must be a directory");
                }
                let expected = entry.path().join(if matches!(kind, managed::Kind::Agent) {
                    "AGENT.md"
                } else {
                    "SKILL.md"
                });
                let metadata = fs::symlink_metadata(&expected)
                    .with_context(|| format!("missing {}", expected.display()))?;
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    bail!(
                        "catalog item must contain a regular file: {}",
                        expected.display()
                    );
                }
                name
            };
            agents::validate_name(&name)?;
            result.push((kind, name));
        }
    }
    result.sort_by(|a, b| (a.0.name(), &a.1).cmp(&(b.0.name(), &b.1)));
    Ok(result)
}

fn select(catalog: &Path, selection: &Selection) -> Result<Vec<(managed::Kind, String)>> {
    let available = available(catalog)?;
    if selection.all {
        return Ok(available);
    }
    let requested = requested(selection)?;
    for (kind, name) in &requested {
        if !available
            .iter()
            .any(|(k, n)| k.name() == kind.name() && n == name)
        {
            bail!("unknown {} '{name}' in catalog", kind.name());
        }
    }
    Ok(requested)
}

fn requested(selection: &Selection) -> Result<Vec<(managed::Kind, String)>> {
    let mut requested = Vec::new();
    for (kind, names) in [
        (managed::Kind::Agent, &selection.agent),
        (managed::Kind::Skill, &selection.skill),
        (managed::Kind::Rule, &selection.rule),
    ] {
        for name in names {
            agents::validate_name(name)?;
            if !requested
                .iter()
                .any(|(k, n): &(managed::Kind, String)| k.name() == kind.name() && n == name)
            {
                requested.push((kind, name.clone()));
            }
        }
    }
    if requested.is_empty() {
        bail!("select --agent, --skill, --rule, or --all");
    }
    Ok(requested)
}

fn selected_targets(selection: &Selection) -> Result<Vec<Target>> {
    let mut targets = if selection.target.is_empty() {
        TARGETS
            .into_iter()
            .filter(|target| !selection.exclude_target.contains(target))
            .collect::<Vec<_>>()
    } else {
        selection.target.clone()
    };
    let mut seen = BTreeSet::new();
    targets.retain(|target| seen.insert(format!("{target:?}")));
    if targets.is_empty() {
        bail!("no targets selected");
    }
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn git(repo: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn commit(repo: &Path, tag: &str) {
        git(repo, &["add", "catalog"]);
        git(
            repo,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "Catalog fixture\n\nCo-authored-by: Copilot <223556219+Copilot@users.noreply.github.com>",
            ],
        );
        git(repo, &["tag", tag]);
    }

    fn invoke(repo: &Path, workspace: &Path, args: &[&str]) -> Result<()> {
        let mut arguments = vec!["ws-ai", "-w", workspace.to_str().unwrap(), "catalog"];
        arguments.extend_from_slice(args);
        let cli = Cli::try_parse_from(arguments)?;
        let crate::Command::Catalog { ref command } = cli.command else {
            unreachable!()
        };
        run_with_repository(&cli, command, repo.to_str().unwrap())
    }

    #[test]
    fn git_catalog_installs_multiple_names_across_targets_and_preserves_shared_files() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let workspace = temp.path().join("project");
        fs::create_dir(&repo).unwrap();
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(repo.join("catalog")).unwrap();
        agents::copy_directory_contents(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("catalog"),
            &repo.join("catalog"),
        )
        .unwrap();
        git(&repo, &["init", "-q"]);
        commit(&repo, "fixture-v1");
        fs::write(workspace.join("AGENTS.md"), "Existing Codex guidance.\n").unwrap();
        fs::write(workspace.join("GEMINI.md"), "Existing Gemini guidance.\n").unwrap();
        invoke(
            &repo,
            &workspace,
            &[
                "add",
                "--ref",
                "fixture-v1",
                "--agent",
                "principal-reviewer,test-engineer",
                "--skill",
                "testing",
                "--rule",
                "evidence,testing",
            ],
        )
        .unwrap();
        for path in [
            ".claude/agents/principal-reviewer.md",
            ".github/agents/principal-reviewer.agent.md",
            ".gemini/agents/principal-reviewer.md",
            ".cursor/agents/principal-reviewer.md",
            ".agents/skills/testing/SKILL.md",
            ".cursor/rules/evidence.mdc",
        ] {
            assert!(workspace.join(path).is_file(), "{path}");
        }
        let codex = fs::read_to_string(workspace.join("AGENTS.md")).unwrap();
        assert!(codex.starts_with("Existing Codex guidance.\n"));
        assert!(codex.contains("ws-ai:agent:principal-reviewer"));
        assert!(codex.contains("ws-ai:agent:test-engineer"));
        assert!(codex.contains("ws-ai:rule:evidence"));
        assert!(codex.contains("ws-ai:rule:testing"));
        assert!(
            fs::read_to_string(workspace.join("GEMINI.md"))
                .unwrap()
                .contains("ws-ai:rule:evidence")
        );

        fs::write(
            repo.join("catalog/rules/evidence.md"),
            "Updated evidence rule.\n",
        )
        .unwrap();
        commit(&repo, "fixture-v2");
        invoke(
            &repo,
            &workspace,
            &["update", "--ref", "fixture-v2", "--rule", "evidence"],
        )
        .unwrap();
        assert!(
            fs::read_to_string(workspace.join("AGENTS.md"))
                .unwrap()
                .contains("Updated evidence rule.")
        );
        invoke(
            &temp.path().join("unavailable"),
            &workspace,
            &["remove", "--ref", "fixture-v2", "--rule", "evidence"],
        )
        .unwrap();
        let codex = fs::read_to_string(workspace.join("AGENTS.md")).unwrap();
        assert!(codex.contains("Existing Codex guidance."));
        assert!(!codex.contains("ws-ai:rule:evidence"));
        assert!(codex.contains("ws-ai:rule:testing"));
    }

    #[test]
    fn selection_and_shared_sections_reject_conflicts_and_local_edits() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let workspace = temp.path().join("project");
        fs::create_dir(&repo).unwrap();
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(repo.join("catalog")).unwrap();
        agents::copy_directory_contents(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("catalog"),
            &repo.join("catalog"),
        )
        .unwrap();
        git(&repo, &["init", "-q"]);
        commit(&repo, "fixture");
        assert!(
            invoke(
                &repo,
                &workspace,
                &["add", "--ref", "fixture", "--agent", "not-found"]
            )
            .is_err()
        );
        assert!(fs::read_dir(&workspace).unwrap().next().is_none());
        invoke(
            &repo,
            &workspace,
            &[
                "add",
                "--ref",
                "fixture",
                "--rule",
                "testing",
                "--exclude-target",
                "cursor,claude,copilot,gemini",
            ],
        )
        .unwrap();
        let path = workspace.join("AGENTS.md");
        let content = fs::read_to_string(&path)
            .unwrap()
            .replace("Add focused tests", "Local edit");
        fs::write(&path, &content).unwrap();
        assert!(
            invoke(
                &repo,
                &workspace,
                &[
                    "update", "--ref", "fixture", "--rule", "testing", "--target", "codex"
                ]
            )
            .is_err()
        );
        assert!(
            invoke(
                &temp.path().join("unavailable"),
                &workspace,
                &[
                    "remove", "--ref", "fixture", "--rule", "testing", "--target", "codex"
                ]
            )
            .is_err()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), content);
        invoke(
            &repo,
            &workspace,
            &[
                "remove", "--ref", "fixture", "--rule", "testing", "--target", "codex", "--force",
            ],
        )
        .unwrap();
        assert!(!fs::read_to_string(path).unwrap().contains("Local edit"));
    }

    #[test]
    fn all_selection_installs_and_removes_each_catalog_entry() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let workspace = temp.path().join("project");
        fs::create_dir(&repo).unwrap();
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(repo.join("catalog")).unwrap();
        agents::copy_directory_contents(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("catalog"),
            &repo.join("catalog"),
        )
        .unwrap();
        git(&repo, &["init", "-q"]);
        commit(&repo, "fixture");
        invoke(
            &repo,
            &workspace,
            &["add", "--ref", "fixture", "--all", "--target", "codex"],
        )
        .unwrap();
        let codex = fs::read_to_string(workspace.join("AGENTS.md")).unwrap();
        assert_eq!(codex.matches("<!-- ws-ai:agent:").count(), 3);
        assert_eq!(codex.matches("<!-- ws-ai:rule:").count(), 3);
        assert!(
            workspace
                .join(".agents/skills/implementation/SKILL.md")
                .is_file()
        );
        invoke(
            &repo,
            &workspace,
            &["remove", "--ref", "fixture", "--all", "--target", "codex"],
        )
        .unwrap();
        assert!(
            !fs::read_to_string(workspace.join("AGENTS.md"))
                .unwrap()
                .contains("<!-- ws-ai:")
        );
        assert!(!workspace.join(".agents/skills/implementation").exists());
    }

    #[test]
    fn catalog_targets_active_workspace_profile() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let workspace = temp.path().join("project");
        fs::create_dir(&repo).unwrap();
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(repo.join("catalog")).unwrap();
        agents::copy_directory_contents(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("catalog"),
            &repo.join("catalog"),
        )
        .unwrap();
        git(&repo, &["init", "-q"]);
        commit(&repo, "fixture");
        let config = temp.path().join("config.toml");
        fs::write(
            &config,
            format!(
                "active_profile = \"work\"\n[workspace_profiles.work]\npath = {:?}\n",
                workspace.to_str().unwrap()
            ),
        )
        .unwrap();
        let cli = Cli::try_parse_from([
            "ws-ai",
            "--config",
            config.to_str().unwrap(),
            "catalog",
            "add",
            "--ref",
            "fixture",
            "--skill",
            "testing",
            "--target",
            "copilot",
        ])
        .unwrap();
        let crate::Command::Catalog { ref command } = cli.command else {
            unreachable!()
        };
        run_with_repository(&cli, command, repo.to_str().unwrap()).unwrap();
        assert!(workspace.join(".github/skills/testing/SKILL.md").is_file());
    }

    #[test]
    fn github_removal_does_not_adopt_locally_managed_items() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("project");
        let catalog = temp.path().join("local");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir_all(catalog.join("skills/testing")).unwrap();
        fs::write(catalog.join("skills/testing/SKILL.md"), "Local skill\n").unwrap();
        let item = ItemArgs {
            kind: managed::Kind::Skill,
            name: "testing".into(),
            target: Target::Copilot,
        };
        managed::change(
            &workspace,
            Path::new("."),
            &catalog,
            &item,
            managed::Action::Add,
        )
        .unwrap();
        assert!(
            invoke(
                Path::new("/unavailable"),
                &workspace,
                &[
                    "remove", "--skill", "testing", "--target", "copilot", "--force"
                ]
            )
            .is_err()
        );
        assert_eq!(
            fs::read_to_string(workspace.join(".github/skills/testing/SKILL.md")).unwrap(),
            "Local skill\n"
        );
    }
}
