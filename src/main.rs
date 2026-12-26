use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

mod agents;
mod bundles;
mod managed;
mod remote;

#[derive(Parser)]
#[command(name = "ws ai", about = "Manage AI agents, skills, and rules")]
struct Cli {
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[arg(long, global = true)]
    agent_home: Option<PathBuf>,
    #[arg(
        long = "library",
        alias = "catalog",
        value_name = "DIRECTORY",
        global = true
    )]
    catalog: Option<PathBuf>,
    #[arg(short = 'w', long, global = true, conflicts_with_all = ["workspace_profile", "all_workspaces"])]
    workspace: Option<PathBuf>,
    #[arg(long, global = true, conflicts_with = "all_workspaces")]
    workspace_profile: Option<String>,
    #[arg(long, global = true)]
    all_workspaces: bool,
    /// Select several registered workspace names, separated by commas or repeated.
    #[arg(long, global = true, value_delimiter = ',', conflicts_with_all = ["workspace", "workspace_profile", "all_workspaces"])]
    workspaces: Vec<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Generate, import, edit, and install agent profiles.
    Agent {
        #[command(subcommand)]
        command: agents::AgentCommand,
    },
    /// Manage portable Agent Skills directories.
    Skill {
        #[command(subcommand)]
        command: CatalogCommand,
    },
    /// Manage plain Markdown project rules.
    Rule {
        #[command(subcommand)]
        command: CatalogCommand,
    },
    /// Safely manage local library items installed in a workspace.
    Workspace {
        #[command(subcommand)]
        command: WorkspaceCommand,
    },
    #[command(flatten)]
    Remote(remote::CatalogCommand),
    #[command(hide = true)]
    Catalog {
        #[command(subcommand)]
        command: remote::CatalogCommand,
    },
}

#[derive(Clone, Args)]
struct ItemArgs {
    #[arg(value_enum)]
    kind: managed::Kind,
    name: String,
    #[arg(long, value_enum)]
    target: Target,
}

#[derive(Subcommand)]
enum WorkspaceCommand {
    /// Install a local library item and record its original contents.
    Add(ItemArgs),
    /// Replace a managed item with the current local library version.
    Update {
        #[command(flatten)]
        item: ItemArgs,
        /// Replace locally modified managed contents.
        #[arg(long)]
        force: bool,
    },
    /// Remove an item previously installed by workspace add.
    Remove {
        #[command(flatten)]
        item: ItemArgs,
        /// Remove locally modified managed contents.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Subcommand)]
enum CatalogCommand {
    /// List locally stored items.
    List,
    /// Add a local SKILL.md directory or a Markdown rule file.
    Add { name: String, source: PathBuf },
    /// Install an item into the selected workspace using a tool's native format.
    Copy {
        name: String,
        #[arg(long, value_enum)]
        target: Target,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Target {
    Claude,
    Codex,
    Copilot,
    Gemini,
    Cursor,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct UserConfig {
    workspace_profiles: BTreeMap<String, WorkspaceProfile>,
    active_profile: Option<String>,
}

#[derive(Deserialize)]
struct WorkspaceProfile {
    path: PathBuf,
}

fn main() {
    if let Err(error) = run(Cli::parse()) {
        eprintln!("error: {error:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    let catalog = cli.catalog.clone().unwrap_or_else(default_catalog);
    match cli.command {
        Command::Agent { ref command } if matches!(command, agents::AgentCommand::Copy { .. }) => {
            let agent_home = cli
                .agent_home
                .clone()
                .unwrap_or_else(agents::default_catalog_path);
            run_workspace_batch(selected_workspaces(&cli)?, |root| {
                agents::copy_to_workspace(&agent_home, command, root)
            })?;
        }
        Command::Agent { command } => {
            if cli.workspace.is_some()
                || cli.workspace_profile.is_some()
                || cli.all_workspaces
                || !cli.workspaces.is_empty()
            {
                bail!("workspace selection applies only to agent copy");
            }
            let agent_home = cli.agent_home.unwrap_or_else(agents::default_catalog_path);
            agents::run_catalog(&agent_home, command)?;
        }
        Command::Skill { ref command } => run_catalog(&cli, &catalog, "skills", command)?,
        Command::Rule { ref command } => run_catalog(&cli, &catalog, "rules", command)?,
        Command::Workspace { ref command } => {
            let agent_home = cli
                .agent_home
                .clone()
                .unwrap_or_else(agents::default_catalog_path);
            run_workspace_batch(selected_workspaces(&cli)?, |root| {
                managed::run(root, &agent_home, &catalog, command)
            })?;
        }
        Command::Remote(ref command) | Command::Catalog { ref command } => {
            remote::run(&cli, command)?
        }
    }
    Ok(())
}

fn run_catalog(cli: &Cli, catalog: &Path, kind: &str, command: &CatalogCommand) -> Result<()> {
    let directory = catalog.join(kind);
    match command {
        CatalogCommand::List => {
            if cli.workspace.is_some()
                || cli.workspace_profile.is_some()
                || cli.all_workspaces
                || !cli.workspaces.is_empty()
            {
                bail!("workspace selection applies only to copy");
            }
            if !directory.exists() {
                println!("No {kind} in {}.", directory.display());
                return Ok(());
            }
            let mut names = fs::read_dir(&directory)?
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<std::io::Result<Vec<_>>>()?;
            names.sort();
            for name in names {
                println!("{}", name.to_string_lossy());
            }
        }
        CatalogCommand::Add { name, source } => {
            if cli.workspace.is_some()
                || cli.workspace_profile.is_some()
                || cli.all_workspaces
                || !cli.workspaces.is_empty()
            {
                bail!("workspace selection applies only to copy");
            }
            agents::validate_name(name)?;
            fs::create_dir_all(&directory)?;
            let destination = agents::workspace_destination(&directory, Path::new(name))?;
            if kind == "skills" {
                if fs::symlink_metadata(source)?.file_type().is_symlink() || !source.is_dir() {
                    bail!("skill source must be a non-symlink directory");
                }
                if !source.join("SKILL.md").is_file() {
                    bail!("skill source must contain SKILL.md");
                }
                copy_skill(source, &destination)?;
            } else {
                let metadata = fs::symlink_metadata(source)
                    .with_context(|| format!("failed to inspect {}", source.display()))?;
                if !metadata.is_file() || metadata.file_type().is_symlink() {
                    bail!("rule source must be a regular Markdown file");
                }
                let body = fs::read(source)?;
                agents::write_new_file(&destination, &body)?;
            }
            println!("Added {kind} item '{name}' to {}.", directory.display());
        }
        CatalogCommand::Copy { name, target } => {
            agents::validate_name(name)?;
            let source = agents::workspace_destination(&directory, Path::new(name))?;
            run_workspace_batch(selected_workspaces(cli)?, |root| {
                if kind == "skills" {
                    let destination = agents::workspace_destination(
                        root,
                        &skill_destination(*target).join(name),
                    )?;
                    copy_skill(&source, &destination)?;
                    println!("Installed skill '{name}' in {}.", destination.display());
                } else {
                    let body = fs::read_to_string(&source)
                        .with_context(|| format!("failed to read rule {}", source.display()))?;
                    let (relative, contents) = rule_destination(*target, name, &body)?;
                    let destination = agents::workspace_destination(root, &relative)?;
                    agents::write_new_file(&destination, contents.as_bytes())?;
                    println!("Installed rule '{name}' in {}.", destination.display());
                }
                Ok(())
            })?;
        }
    }
    Ok(())
}

fn run_workspace_batch(
    roots: Vec<PathBuf>,
    mut operation: impl FnMut(&Path) -> Result<()>,
) -> Result<()> {
    let total = roots.len();
    let mut failures = 0;
    for root in roots {
        if let Err(error) = operation(&root) {
            eprintln!("error: workspace {}: {error:#}", root.display());
            failures += 1;
        }
    }
    if failures > 0 {
        bail!("{failures} of {total} workspace(s) failed");
    }
    Ok(())
}

fn copy_skill(source: &Path, destination: &Path) -> Result<()> {
    if !source.join("SKILL.md").is_file() {
        bail!("skill directory {} has no SKILL.md", source.display());
    }
    fs::create_dir_all(
        destination
            .parent()
            .context("skill destination has no parent")?,
    )?;
    fs::create_dir(destination).with_context(|| {
        format!(
            "failed to create {}; it may already exist",
            destination.display()
        )
    })?;
    if let Err(error) = agents::copy_directory_contents(source, destination) {
        return Err(agents::cleanup_failed_copy(destination, error));
    }
    Ok(())
}

fn skill_destination(target: Target) -> PathBuf {
    PathBuf::from(match target {
        Target::Claude => ".claude/skills",
        Target::Codex => ".agents/skills",
        Target::Copilot => ".github/skills",
        Target::Gemini => ".gemini/skills",
        Target::Cursor => ".cursor/skills",
    })
}

fn rule_destination(target: Target, name: &str, body: &str) -> Result<(PathBuf, String)> {
    if body.starts_with("---\n") || body.starts_with("---\r\n") {
        bail!("rule source must be plain Markdown without frontmatter");
    }
    Ok(match target {
        Target::Claude => (format!(".claude/rules/{name}.md").into(), body.to_owned()),
        Target::Codex => ("AGENTS.md".into(), body.to_owned()),
        Target::Copilot => (
            format!(".github/instructions/{name}.instructions.md").into(),
            format!("---\napplyTo: \"**\"\n---\n\n{body}"),
        ),
        Target::Gemini => ("GEMINI.md".into(), body.to_owned()),
        Target::Cursor => (
            format!(".cursor/rules/{name}.mdc").into(),
            format!("---\nalwaysApply: true\n---\n\n{body}"),
        ),
    })
}

fn default_catalog() -> PathBuf {
    let root = agents::default_catalog_path();
    root.parent().unwrap_or(&root).join("ai")
}

fn selected_workspaces(cli: &Cli) -> Result<Vec<PathBuf>> {
    if let Some(path) = &cli.workspace {
        return Ok(vec![path.clone()]);
    }
    let config_path = cli.config.clone().unwrap_or_else(default_config_path);
    let config = match fs::read_to_string(&config_path) {
        Ok(contents) => toml::from_str::<UserConfig>(&contents)
            .with_context(|| format!("failed to parse {}", config_path.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => UserConfig::default(),
        Err(error) => {
            return Err(error).with_context(|| format!("failed to read {}", config_path.display()));
        }
    };
    if cli.all_workspaces {
        let mut seen = BTreeSet::new();
        let paths = config
            .workspace_profiles
            .into_values()
            .filter_map(|profile| seen.insert(profile.path.clone()).then_some(profile.path))
            .collect::<Vec<_>>();
        if paths.is_empty() {
            bail!("no workspace profiles are configured");
        }
        return Ok(paths);
    }
    if !cli.workspaces.is_empty() {
        let mut seen = BTreeSet::new();
        let mut paths = Vec::new();
        for name in &cli.workspaces {
            let profile = config
                .workspace_profiles
                .get(name)
                .with_context(|| format!("unknown workspace profile '{name}'"))?;
            let path = profile
                .path
                .canonicalize()
                .with_context(|| format!("workspace profile '{name}' has an invalid directory"))?;
            if seen.insert(path.clone()) {
                paths.push(path);
            }
        }
        return Ok(paths);
    }
    if let Some(name) = cli
        .workspace_profile
        .as_ref()
        .or(config.active_profile.as_ref())
    {
        let profile = config
            .workspace_profiles
            .get(name)
            .with_context(|| format!("unknown workspace profile '{name}'"))?;
        return Ok(vec![profile.path.clone()]);
    }
    Ok(vec![
        env::current_dir().context("failed to get current directory")?,
    ])
}

fn default_config_path() -> PathBuf {
    let home = if cfg!(windows) {
        env::var_os("USERPROFILE").or_else(|| env::var_os("HOME"))
    } else {
        env::var_os("HOME")
    };
    home.map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".ws/.ws.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_and_rule_exports_do_not_overwrite_existing_files() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        fs::create_dir(&source).unwrap();
        fs::write(
            source.join("SKILL.md"),
            "---\nname: test\ndescription: Test\n---\n",
        )
        .unwrap();
        let destination = temp
            .path()
            .join("workspace")
            .join(skill_destination(Target::Copilot))
            .join("test");
        copy_skill(&source, &destination).unwrap();
        assert!(copy_skill(&source, &destination).is_err());
        let (path, rule) = rule_destination(Target::Copilot, "style", "Use tests.\n").unwrap();
        assert_eq!(
            path,
            PathBuf::from(".github/instructions/style.instructions.md")
        );
        assert!(rule.starts_with("---\napplyTo: \"**\"\n---\n"));
        assert!(rule_destination(Target::Cursor, "style", "---\ninvalid").is_err());
    }
}
