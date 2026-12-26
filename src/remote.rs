use crate::{
    Cli, ItemArgs, Target, agents, bundles, managed, run_workspace_batch, selected_workspaces,
};
use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;

const REPOSITORY: &str = "https://github.com/WeenSpace/ws-awesome.git";
const TARGETS: [Target; 5] = [
    Target::Claude,
    Target::Codex,
    Target::Copilot,
    Target::Gemini,
    Target::Cursor,
];

#[derive(Subcommand)]
pub(crate) enum CatalogCommand {
    /// List available agents, skills, rules, and kits.
    List {
        #[arg(long = "ref", default_value = "main")]
        reference: String,
        /// Match a name or description.
        #[arg(long)]
        search: Option<String>,
        /// Include nested bundle file selectors and destinations.
        #[arg(long)]
        files: bool,
    },
    /// Validate content and kit references.
    Validate {
        #[arg(long = "ref", default_value = "main")]
        reference: String,
        /// Validate a local ws-ai checkout instead of fetching GitHub.
        #[arg(long)]
        local: Option<std::path::PathBuf>,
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
    /// Kit names; repeat or separate with commas.
    #[arg(long, value_delimiter = ',', conflicts_with = "all")]
    kit: Vec<String>,
    /// Hook bundle names; repeat or separate with commas.
    #[arg(long, value_delimiter = ',', conflicts_with = "all")]
    hook: Vec<String>,
    /// Harness bundle names; repeat or separate with commas.
    #[arg(long, value_delimiter = ',', conflicts_with = "all")]
    harness: Vec<String>,
    /// Automation bundle names; repeat or separate with commas.
    #[arg(long, value_delimiter = ',', conflicts_with = "all")]
    automation: Vec<String>,
    /// Select nested skill or bundle files/directories: CATEGORY/NAME/PATH.
    #[arg(long, value_delimiter = ',', conflicts_with = "all")]
    file: Vec<String>,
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
    /// Branch, tag, or commit in WeenSpace/ws-awesome.
    #[arg(long = "ref", default_value = "main")]
    reference: String,
    /// Preview actions and conflicts without changing the workspace.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Kit {
    name: String,
    description: String,
    #[serde(default)]
    agents: Vec<String>,
    #[serde(default)]
    skills: Vec<String>,
    #[serde(default)]
    rules: Vec<String>,
    #[serde(default)]
    hooks: Vec<String>,
    #[serde(default)]
    harnesses: Vec<String>,
    #[serde(default)]
    automation: Vec<String>,
}

#[derive(Deserialize)]
struct SkillMetadata {
    name: String,
    description: String,
}

pub(crate) fn run(cli: &Cli, command: &CatalogCommand) -> Result<()> {
    run_with_repository(cli, command, REPOSITORY)
}

fn run_with_repository(cli: &Cli, command: &CatalogCommand, repository: &str) -> Result<()> {
    let (reference, selection, action) = match command {
        CatalogCommand::List { reference, .. } | CatalogCommand::Validate { reference, .. } => {
            (reference, None, managed::Action::Add)
        }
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
        if !selection.all
            && selection.kit.is_empty()
            && selection.hook.is_empty()
            && selection.harness.is_empty()
            && selection.automation.is_empty()
            && selection.file.is_empty()
        {
            let items = requested(selection)?;
            let targets = selected_targets(selection)?;
            return apply(
                cli,
                &items,
                &targets,
                Path::new("."),
                Path::new("."),
                action,
                selection.dry_run,
            );
        }
    }
    if let CatalogCommand::Validate {
        local: Some(path), ..
    } = command
    {
        validate_content(&content_root(path))?;
        println!("Content is valid: {}", path.display());
        return Ok(());
    }
    let checkout = tempfile::tempdir().context("failed to prepare Git checkout")?;
    let repo = checkout.path().join("repository");
    fetch(repository, reference, &repo)?;
    let content = content_root(&repo);
    if matches!(command, CatalogCommand::Validate { .. }) {
        validate_content(&content)?;
        println!("Content is valid.");
        return Ok(());
    }
    if let Some(selection) = selection {
        let items = select(&content, selection)?;
        let targets = selected_targets(selection)?;
        let mut hooks = selection.hook.clone();
        let mut harnesses = selection.harness.clone();
        let mut automation = selection.automation.clone();
        let available_kits = kits(&content)?;
        for name in &selection.kit {
            let (_, kit) = available_kits
                .iter()
                .find(|(kit, _)| kit == name)
                .with_context(|| format!("unknown kit '{name}'"))?;
            hooks.extend(kit.hooks.iter().cloned());
            harnesses.extend(kit.harnesses.iter().cloned());
            automation.extend(kit.automation.iter().cloned());
        }
        let (skill_paths, bundle_paths): (Vec<_>, Vec<_>) = selection
            .file
            .iter()
            .cloned()
            .partition(|path| path.starts_with("skills/"));
        for path in &skill_paths {
            let name = path.split('/').nth(1).context("missing skill name")?;
            agents::validate_name(name)?;
            if items
                .iter()
                .any(|(kind, item)| matches!(kind, managed::Kind::Skill) && item == name)
            {
                bail!("select either the whole skill '{name}' or its nested files, not both");
            }
            description(&content, managed::Kind::Skill, name)
                .with_context(|| format!("invalid skill '{name}'"))?;
        }
        let mut bundle_items = bundles::select(
            &bundles::discover(&content)?,
            &[
                ("hooks", &hooks),
                ("harness", &harnesses),
                ("automation", &automation),
            ],
            &bundle_paths,
            selection.all,
            &targets,
        )?;
        bundle_items.extend(bundles::skill_files(&content, &skill_paths, &targets)?);
        if items.is_empty() && bundle_items.is_empty() {
            bail!("no items match the selected targets");
        }
        for (kind, name) in &items {
            description(&content, *kind, name)
                .with_context(|| format!("invalid {} '{name}'", kind.name()))?;
        }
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
        if !items.is_empty() {
            apply(
                cli,
                &items,
                &targets,
                &content.join("agents"),
                &normalized,
                action,
                selection.dry_run,
            )?;
        }
        if !bundle_items.is_empty() {
            bundles::apply(cli, &bundle_items, action, selection.dry_run)?;
        }
    } else {
        let (query, files) = match command {
            CatalogCommand::List { search, files, .. } => (search.as_deref(), *files),
            _ => (None, false),
        };
        for (kind, name, description) in list_items(&content, query, files)? {
            println!("{kind}\t{name}\t{description}");
        }
    }
    Ok(())
}

fn content_root(repo: &Path) -> std::path::PathBuf {
    if repo.join("ai/agents").is_dir() {
        repo.join("ai")
    } else if repo.join("agents").is_dir() {
        repo.to_path_buf()
    } else {
        repo.join("catalog")
    }
}

fn list_items(
    root: &Path,
    search: Option<&str>,
    files: bool,
) -> Result<Vec<(String, String, String)>> {
    let mut items = Vec::new();
    for (kind, name) in available(root)? {
        items.push((
            kind.name().to_owned(),
            name.clone(),
            description(root, kind, &name)?,
        ));
    }
    for (name, kit) in kits(root)? {
        items.push(("kit".to_owned(), name, kit.description));
    }
    items.extend(bundles::listing(&bundles::discover(root)?, files));
    if files {
        items.extend(bundles::list_skill_files(root)?);
    }
    if let Some(query) = search {
        let query = query.to_lowercase();
        items.retain(|(_, name, description)| {
            format!("{name} {description}")
                .to_lowercase()
                .contains(&query)
        });
    }
    Ok(items)
}

fn apply(
    cli: &Cli,
    items: &[(managed::Kind, String)],
    targets: &[Target],
    agent_home: &Path,
    catalog: &Path,
    action: managed::Action,
    dry_run: bool,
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
                let result = if dry_run {
                    managed::preview_remote(root, agent_home, catalog, &item, action)
                } else {
                    managed::change_remote(root, agent_home, catalog, &item, action)
                };
                if let Err(error) = result {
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
            if dry_run {
                bail!("{failed} preview conflict(s); no workspace changes were made");
            }
            bail!("{failed} operation(s) failed; other operations may have completed");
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
    eprintln!("Using ws-awesome {reference} at {commit}.");
    Ok(())
}

fn available(catalog: &Path) -> Result<Vec<(managed::Kind, String)>> {
    let metadata = fs::symlink_metadata(catalog)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        bail!("content root must be a non-symlink directory");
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
                "content category must be a non-symlink directory: {}",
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
                    "content contains a symbolic link: {}",
                    entry.path().display()
                );
            }
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("content name is not UTF-8"))?;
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
                    bail!("item must contain a regular file: {}", expected.display());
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

fn description(root: &Path, kind: managed::Kind, name: &str) -> Result<String> {
    match kind {
        managed::Kind::Agent => agents::validate_repository_agent(
            &root.join("agents").join(name).join("AGENT.md"),
            name,
        ),
        managed::Kind::Skill => {
            let path = root.join("skills").join(name).join("SKILL.md");
            let contents = fs::read_to_string(&path)?.replace("\r\n", "\n");
            let rest = contents
                .strip_prefix("---\n")
                .context("skill must begin with frontmatter")?;
            let (frontmatter, body) = rest
                .split_once("\n---\n")
                .context("skill frontmatter is not closed")?;
            let metadata: SkillMetadata = serde_yaml::from_str(frontmatter)
                .with_context(|| format!("invalid skill frontmatter in {}", path.display()))?;
            if metadata.name != name {
                bail!("skill name must match directory '{name}'");
            }
            if metadata.description.trim().is_empty() || metadata.description.chars().count() > 1024
            {
                bail!("skill description must contain 1 to 1024 characters");
            }
            if body.trim().is_empty() {
                bail!("skill body is empty");
            }
            Ok(metadata.description)
        }
        managed::Kind::Rule => {
            let contents = fs::read_to_string(root.join("rules").join(format!("{name}.md")))?;
            if contents.trim().is_empty()
                || contents.starts_with("---\n")
                || contents.starts_with("---\r\n")
            {
                bail!("rule must be non-empty plain Markdown without frontmatter");
            }
            Ok(contents.lines().next().unwrap_or_default().to_owned())
        }
    }
}

fn kits(root: &Path) -> Result<Vec<(String, Kit)>> {
    let path = root.join("kits");
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
            bail!("kits must be a non-symlink directory");
        }
        Ok(_) => {}
    }
    let mut result = Vec::new();
    for entry in fs::read_dir(&path)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            bail!(
                "kit must be a regular TOML file: {}",
                entry.path().display()
            );
        }
        let filename = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("kit name is not UTF-8"))?;
        let name = filename
            .strip_suffix(".toml")
            .context("kit filename must end in .toml")?
            .to_owned();
        agents::validate_name(&name)?;
        let kit: Kit = toml::from_str(&fs::read_to_string(entry.path())?)
            .with_context(|| format!("invalid kit '{name}'"))?;
        if kit.name != name || kit.description.trim().is_empty() {
            bail!("kit '{name}' must have a matching name and a description");
        }
        if kit.agents.is_empty()
            && kit.skills.is_empty()
            && kit.rules.is_empty()
            && kit.hooks.is_empty()
            && kit.harnesses.is_empty()
            && kit.automation.is_empty()
        {
            bail!("kit '{name}' must include at least one item");
        }
        result.push((name, kit));
    }
    result.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(result)
}

fn validate_content(root: &Path) -> Result<()> {
    let bundles = bundles::discover(root)?;
    let items = available(root)?;
    for (kind, name) in &items {
        let path = match kind {
            managed::Kind::Agent => root.join("agents").join(name),
            managed::Kind::Skill => root.join("skills").join(name),
            managed::Kind::Rule => root.join("rules").join(format!("{name}.md")),
        };
        managed::inspect_tree(&path)?;
        description(root, *kind, name)
            .with_context(|| format!("invalid {} '{name}'", kind.name()))?;
    }
    for (name, kit) in kits(root)? {
        bundles::select(
            &bundles,
            &[
                ("hooks", &kit.hooks),
                ("harness", &kit.harnesses),
                ("automation", &kit.automation),
            ],
            &[],
            false,
            &TARGETS,
        )
        .with_context(|| format!("invalid bundle reference in kit '{name}'"))?;
        for (kind, names) in [
            (managed::Kind::Agent, kit.agents),
            (managed::Kind::Skill, kit.skills),
            (managed::Kind::Rule, kit.rules),
        ] {
            for item in names {
                agents::validate_name(&item)?;
                if !items
                    .iter()
                    .any(|(k, n)| k.name() == kind.name() && *n == item)
                {
                    bail!("kit '{name}' references unknown {} '{item}'", kind.name());
                }
            }
        }
    }
    Ok(())
}

fn select(catalog: &Path, selection: &Selection) -> Result<Vec<(managed::Kind, String)>> {
    let available = available(catalog)?;
    if selection.all {
        return Ok(available);
    }
    let mut requested = requested(selection)?;
    let available_kits = kits(catalog)?;
    for kit_name in &selection.kit {
        agents::validate_name(kit_name)?;
        let (_, kit) = available_kits
            .iter()
            .find(|(name, _)| name == kit_name)
            .with_context(|| format!("unknown kit '{kit_name}'"))?;
        for (kind, names) in [
            (managed::Kind::Agent, &kit.agents),
            (managed::Kind::Skill, &kit.skills),
            (managed::Kind::Rule, &kit.rules),
        ] {
            for name in names {
                agents::validate_name(name)?;
                if !requested
                    .iter()
                    .any(|(k, n)| k.name() == kind.name() && n == name)
                {
                    requested.push((kind, name.clone()));
                }
            }
        }
    }
    for (kind, name) in &requested {
        if !available
            .iter()
            .any(|(k, n)| k.name() == kind.name() && n == name)
        {
            bail!("unknown {} '{name}'", kind.name());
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
    if requested.is_empty()
        && selection.kit.is_empty()
        && selection.hook.is_empty()
        && selection.harness.is_empty()
        && selection.automation.is_empty()
        && selection.file.is_empty()
    {
        bail!(
            "select --agent, --skill, --rule, --kit, --hook, --harness, --automation, --file, or --all"
        );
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

    fn populate(repo: &Path) {
        for directory in ["agents", "skills", "rules", "kits"] {
            let destination = repo.join(directory);
            fs::create_dir(&destination).unwrap();
            agents::copy_directory_contents(
                &Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("ai")
                    .join(directory),
                &destination,
            )
            .unwrap();
        }
    }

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
        git(repo, &["add", "agents", "skills", "rules", "kits"]);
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
        let mut arguments = vec!["ws-ai", "-w", workspace.to_str().unwrap()];
        arguments.extend_from_slice(args);
        let cli = Cli::try_parse_from(arguments)?;
        let crate::Command::Remote(ref command) = cli.command else {
            unreachable!()
        };
        run_with_repository(&cli, command, repo.to_str().unwrap())
    }

    #[test]
    fn nested_bundles_target_selected_workspaces_and_protect_edits() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        let untouched = temp.path().join("untouched");
        let all_tools = temp.path().join("all-tools");
        for path in [&repo, &first, &second, &untouched, &all_tools] {
            fs::create_dir(path).unwrap();
        }
        fs::create_dir(repo.join("ai")).unwrap();
        agents::copy_directory_contents(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("ai"),
            &repo.join("ai"),
        )
        .unwrap();
        fs::create_dir(repo.join("ai/skills/testing/references")).unwrap();
        fs::write(
            repo.join("ai/skills/testing/references/checklist.md"),
            "Check behavior.\n",
        )
        .unwrap();
        fs::write(repo.join("ai/kits/team.toml"), "name = \"team\"\ndescription = \"Team bundle\"\nhooks = [\"change-check\"]\nharnesses = [\"engineering\"]\nautomation = [\"workspace-check\"]\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                repo.join("ai/hooks/change-check/scripts/check.sh"),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        git(&repo, &["init", "-q"]);
        git(&repo, &["add", "ai"]);
        git(
            &repo,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "Fixture",
            ],
        );
        git(&repo, &["tag", "bundle-v1"]);
        let config = temp.path().join("config.toml");
        fs::write(&config, format!(
            "[workspace_profiles.one]\npath = {:?}\n[workspace_profiles.two]\npath = {:?}\n[workspace_profiles.other]\npath = {:?}\n[workspace_profiles.all_tools]\npath = {:?}\n",
            first.to_str().unwrap(), second.to_str().unwrap(), untouched.to_str().unwrap(), all_tools.to_str().unwrap()
        )).unwrap();
        let execute = |args: &[&str]| -> Result<()> {
            let mut argv = vec!["ws-ai", "--config", config.to_str().unwrap()];
            argv.extend_from_slice(args);
            let cli = Cli::try_parse_from(argv)?;
            let crate::Command::Remote(ref command) = cli.command else {
                unreachable!()
            };
            run_with_repository(&cli, command, repo.to_str().unwrap())
        };
        let base = [
            "--ref",
            "bundle-v1",
            "--workspaces",
            "one,two",
            "--file",
            "hooks/change-check/scripts",
            "--target",
            "claude",
        ];
        let mut dry = vec!["add"];
        dry.extend(base);
        dry.push("--dry-run");
        execute(&dry).unwrap();
        assert!(!first.join(".claude").exists());
        let mut add = vec!["add"];
        add.extend(base);
        execute(&add).unwrap();
        for root in [&first, &second] {
            assert!(root.join(".claude/hooks/change-check.sh").is_file());
            assert!(!root.join(".cursor/hooks/change-check.sh").exists());
        }
        assert!(!untouched.join(".claude").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(
                fs::metadata(first.join(".claude/hooks/change-check.sh"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o111,
                0
            );
        }
        fs::write(first.join(".claude/hooks/change-check.sh"), "local edit").unwrap();
        let mut update = vec!["update"];
        update.extend(base);
        assert!(execute(&update).is_err());
        assert_eq!(
            fs::read_to_string(first.join(".claude/hooks/change-check.sh")).unwrap(),
            "local edit"
        );
        update.push("--force");
        execute(&update).unwrap();
        let mut remove = vec!["remove"];
        remove.extend(base);
        execute(&remove).unwrap();
        assert!(!first.join(".claude/hooks/change-check.sh").exists());
        assert!(!second.join(".claude/hooks/change-check.sh").exists());

        assert!(
            execute(&[
                "add",
                "--ref",
                "bundle-v1",
                "--workspaces",
                "one,missing",
                "--hook",
                "change-check"
            ])
            .is_err()
        );
        execute(&[
            "add",
            "--ref",
            "bundle-v1",
            "--workspaces",
            "one,two",
            "--file",
            "skills/testing/references",
            "--target",
            "copilot",
        ])
        .unwrap();
        assert!(
            first
                .join(".github/skills/testing/references/checklist.md")
                .is_file()
        );
        assert!(
            second
                .join(".github/skills/testing/references/checklist.md")
                .is_file()
        );
        assert!(!first.join(".github/skills/testing/SKILL.md").exists());
        assert!(
            execute(&[
                "add",
                "--ref",
                "bundle-v1",
                "--workspaces",
                "one",
                "--skill",
                "testing",
                "--target",
                "copilot"
            ])
            .is_err()
        );
        execute(&[
            "remove",
            "--ref",
            "bundle-v1",
            "--workspaces",
            "one,two",
            "--file",
            "skills/testing/references",
            "--target",
            "copilot",
        ])
        .unwrap();
        assert!(
            !first
                .join(".github/skills/testing/references/checklist.md")
                .exists()
        );
        execute(&[
            "add",
            "--ref",
            "bundle-v1",
            "--workspaces",
            "other",
            "--all",
            "--target",
            "claude",
        ])
        .unwrap();
        assert!(untouched.join(".claude/hooks/change-check.sh").is_file());
        assert!(
            untouched
                .join(".ws/harness/engineering/workflow.md")
                .is_file()
        );
        assert!(
            untouched
                .join(".ws/automation/workspace-check/summary.sh")
                .is_file()
        );
        assert!(
            untouched
                .join(".claude/agents/principal-reviewer.md")
                .is_file()
        );
        execute(&[
            "add",
            "--ref",
            "bundle-v1",
            "--workspaces",
            "one",
            "--kit",
            "team",
            "--target",
            "cursor",
        ])
        .unwrap();
        assert!(first.join(".cursor/hooks/change-check.sh").is_file());
        assert!(first.join(".ws/harness/engineering/workflow.md").is_file());
        execute(&[
            "add",
            "--ref",
            "bundle-v1",
            "--workspaces",
            "all_tools",
            "--all",
        ])
        .unwrap();
        for path in [
            ".claude/agents/principal-reviewer.md",
            ".github/agents/principal-reviewer.agent.md",
            ".gemini/agents/principal-reviewer.md",
            ".cursor/agents/principal-reviewer.md",
            "AGENTS.md",
            ".claude/hooks/change-check.sh",
            ".cursor/hooks/change-check.sh",
            ".ws/harness/engineering/workflow.md",
            ".ws/automation/workspace-check/summary.sh",
        ] {
            assert!(all_tools.join(path).is_file(), "{path}");
        }
        assert!(!first.join(".claude/hooks/change-check.sh").exists());
        assert!(
            execute(&[
                "add",
                "--ref",
                "bundle-v1",
                "--workspaces",
                "one",
                "--file",
                "hooks/change-check/../bundle.toml"
            ])
            .is_err()
        );
    }

    #[test]
    fn git_catalog_installs_multiple_names_across_targets_and_preserves_shared_files() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let workspace = temp.path().join("project");
        fs::create_dir(&repo).unwrap();
        fs::create_dir(&workspace).unwrap();
        populate(&repo);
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

        fs::write(repo.join("rules/evidence.md"), "Updated evidence rule.\n").unwrap();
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
        populate(&repo);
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
        populate(&repo);
        git(&repo, &["init", "-q"]);
        commit(&repo, "fixture");
        invoke(
            &repo,
            &workspace,
            &["add", "--ref", "fixture", "--all", "--target", "codex"],
        )
        .unwrap();
        let codex = fs::read_to_string(workspace.join("AGENTS.md")).unwrap();
        assert_eq!(codex.matches("<!-- ws-ai:agent:").count(), 7);
        assert_eq!(codex.matches("<!-- ws-ai:rule:").count(), 5);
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
        populate(&repo);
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
            "add",
            "--ref",
            "fixture",
            "--skill",
            "testing",
            "--target",
            "copilot",
        ])
        .unwrap();
        let crate::Command::Remote(ref command) = cli.command else {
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

    #[test]
    fn kit_preview_has_no_workspace_effects_and_detects_conflicts() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let workspace = temp.path().join("project");
        fs::create_dir(&repo).unwrap();
        fs::create_dir(&workspace).unwrap();
        populate(&repo);
        git(&repo, &["init", "-q"]);
        commit(&repo, "fixture");
        let preview = [
            "add",
            "--ref",
            "fixture",
            "--kit",
            "engineering-review",
            "--target",
            "copilot",
            "--dry-run",
        ];
        invoke(&repo, &workspace, &preview).unwrap();
        assert!(fs::read_dir(&workspace).unwrap().next().is_none());
        let shared = workspace.join("AGENTS.md");
        fs::write(&shared, "Existing instructions.\n").unwrap();
        invoke(
            &repo,
            &workspace,
            &[
                "add",
                "--ref",
                "fixture",
                "--kit",
                "engineering-review",
                "--target",
                "codex",
                "--dry-run",
            ],
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(&shared).unwrap(),
            "Existing instructions.\n"
        );
        assert!(!workspace.join(".ws").exists());
        invoke(
            &repo,
            &workspace,
            &[
                "add",
                "--ref",
                "fixture",
                "--kit",
                "engineering-review",
                "--target",
                "copilot",
            ],
        )
        .unwrap();
        assert!(
            workspace
                .join(".github/agents/principal-reviewer.agent.md")
                .is_file()
        );
        assert!(workspace.join(".github/skills/testing/SKILL.md").is_file());
        assert!(
            !workspace
                .join(".github/agents/software-architect.agent.md")
                .exists()
        );
        assert!(invoke(&repo, &workspace, &preview).is_err());
        let skill = workspace.join(".github/skills/testing/SKILL.md");
        fs::write(&skill, "Local change\n").unwrap();
        assert!(
            invoke(
                &repo,
                &workspace,
                &[
                    "update",
                    "--ref",
                    "fixture",
                    "--kit",
                    "engineering-review",
                    "--target",
                    "copilot",
                    "--dry-run"
                ]
            )
            .is_err()
        );
        assert_eq!(fs::read_to_string(skill).unwrap(), "Local change\n");
    }

    #[test]
    fn content_search_and_validation_check_names_and_kit_references() {
        let temp = tempfile::tempdir().unwrap();
        populate(temp.path());
        validate_content(temp.path()).unwrap();
        let matches = list_items(temp.path(), Some("SECURITY"), false).unwrap();
        assert!(
            matches
                .iter()
                .any(|(kind, name, _)| kind == "agent" && name == "security-engineer")
        );
        assert!(
            matches
                .iter()
                .any(|(kind, name, _)| kind == "rule" && name == "security-and-privacy")
        );
        assert!(!matches.iter().any(|(_, name, _)| name == "requirements"));
        let kit = temp.path().join("kits/broken.toml");
        fs::write(
            &kit,
            "name = \"broken\"\ndescription = \"Invalid\"\nagents = [\"missing\"]\n",
        )
        .unwrap();
        assert!(validate_content(temp.path()).is_err());
        fs::remove_file(kit).unwrap();
        fs::write(
            temp.path().join("skills/testing/SKILL.md"),
            "---\nname: wrong\ndescription: Tests\n---\nBody\n",
        )
        .unwrap();
        assert!(validate_content(temp.path()).is_err());
        fs::write(
            temp.path().join("skills/testing/SKILL.md"),
            "---\nname: testing\ndescription: [invalid\n---\nBody\n",
        )
        .unwrap();
        assert!(validate_content(temp.path()).is_err());
        fs::write(
            temp.path().join("skills/testing/SKILL.md"),
            "---\r\nname: testing\r\ndescription: Test behavior\r\n---\r\nBody\r\n",
        )
        .unwrap();
        validate_content(temp.path()).unwrap();
    }

    #[test]
    fn old_tag_layout_remains_supported() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        let workspace = temp.path().join("project");
        fs::create_dir(&repo).unwrap();
        fs::create_dir(&workspace).unwrap();
        let content = repo.join("catalog");
        fs::create_dir(&content).unwrap();
        populate(&content);
        git(&repo, &["init", "-q"]);
        git(&repo, &["add", "catalog"]);
        git(
            &repo,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "Legacy fixture\n\nCo-authored-by: Copilot <223556219+Copilot@users.noreply.github.com>",
            ],
        );
        git(&repo, &["tag", "legacy"]);
        invoke(
            &repo,
            &workspace,
            &[
                "add", "--ref", "legacy", "--skill", "testing", "--target", "copilot",
            ],
        )
        .unwrap();
        assert!(workspace.join(".github/skills/testing/SKILL.md").is_file());
    }
}
