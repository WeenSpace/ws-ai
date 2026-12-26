use crate::{
    ItemArgs, Target, WorkspaceCommand, agents, copy_skill, rule_destination, skill_destination,
};
use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum Kind {
    Agent,
    Skill,
    Rule,
}

impl Kind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Skill => "skill",
            Self::Rule => "rule",
        }
    }
}

pub(crate) fn target_name(target: Target) -> &'static str {
    match target {
        Target::Claude => "claude",
        Target::Codex => "codex",
        Target::Copilot => "copilot",
        Target::Gemini => "gemini",
        Target::Cursor => "cursor",
    }
}

fn agent_target(target: Target) -> agents::AgentTarget {
    match target {
        Target::Claude => agents::AgentTarget::Claude,
        Target::Codex => agents::AgentTarget::CodexInstructions,
        Target::Copilot => agents::AgentTarget::Copilot,
        Target::Gemini => agents::AgentTarget::GeminiAgent,
        Target::Cursor => agents::AgentTarget::CursorAgent,
    }
}

fn relative_destination(item: &ItemArgs) -> Result<PathBuf> {
    Ok(match item.kind {
        Kind::Agent => agents::default_target_path(&item.name, agent_target(item.target)),
        Kind::Skill => skill_destination(item.target).join(&item.name),
        Kind::Rule => rule_destination(item.target, &item.name, "")?.0,
    })
}

pub(crate) fn run(
    workspace: &Path,
    agent_home: &Path,
    catalog: &Path,
    command: &WorkspaceCommand,
) -> Result<()> {
    match command {
        WorkspaceCommand::Add(item) => change(workspace, agent_home, catalog, item, Action::Add),
        WorkspaceCommand::Update { item, force } => {
            change(workspace, agent_home, catalog, item, Action::Update(*force))
        }
        WorkspaceCommand::Remove { item, force } => {
            change(workspace, agent_home, catalog, item, Action::Remove(*force))
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Action {
    Add,
    Update(bool),
    Remove(bool),
}

pub(crate) fn change(
    workspace: &Path,
    agent_home: &Path,
    catalog: &Path,
    item: &ItemArgs,
    action: Action,
) -> Result<()> {
    change_in_namespace(workspace, agent_home, catalog, item, action, "local")
}

fn change_in_namespace(
    workspace: &Path,
    agent_home: &Path,
    catalog: &Path,
    item: &ItemArgs,
    action: Action,
    namespace: &str,
) -> Result<()> {
    agents::validate_name(&item.name)?;
    let workspace = workspace
        .canonicalize()
        .context("workspace does not exist")?;
    let relative = relative_destination(item)?;
    let record_relative = Path::new(".ws/ai/managed")
        .join(namespace)
        .join(item.kind.name())
        .join(target_name(item.target))
        .join(&item.name);
    change_output(
        &workspace,
        &relative,
        &record_relative,
        action,
        |stage, output| {
            let render_root = stage.join("render");
            fs::create_dir(&render_root)?;
            render(&render_root, agent_home, catalog, item)?;
            let rendered = render_root.join(&relative);
            inspect_tree(&rendered)?;
            fs::rename(&rendered, output).context("failed to stage rendered item")?;
            Ok(())
        },
    )?;
    println!(
        "Managed {} '{}' for {} in {}.",
        item.kind.name(),
        item.name,
        target_name(item.target),
        workspace.display()
    );
    Ok(())
}

fn change_output(
    workspace: &Path,
    relative: &Path,
    record_relative: &Path,
    action: Action,
    render_output: impl FnOnce(&Path, &Path) -> Result<()>,
) -> Result<()> {
    let destination = checked_path(workspace, relative)?;
    let record = checked_path(workspace, record_relative)?;
    let (destination_exists, record_exists) = validate_state(&destination, &record, action)?;
    let staging = tempfile::Builder::new()
        .prefix(".ws-ai-stage-")
        .tempdir_in(workspace)
        .context("failed to create workspace staging directory")?;
    let new_output = staging.path().join("new-output");
    let new_record = staging.path().join("new-record");
    if !matches!(action, Action::Remove(_)) {
        render_output(staging.path(), &new_output)?;
        inspect_tree(&new_output)?;
        fs::create_dir(&new_record)?;
        copy_tree(&new_output, &new_record.join("snapshot"))?;
        fs::create_dir_all(destination.parent().context("destination has no parent")?)?;
        fs::create_dir_all(record.parent().context("record has no parent")?)?;
        checked_path(workspace, relative)?;
        checked_path(workspace, record_relative)?;
    }

    let old_output = staging.path().join("old-output");
    let old_record = staging.path().join("old-record");
    let mut moved_output = false;
    let mut moved_record = false;
    let mut installed_output = false;
    let mut installed_record = false;
    let result = (|| -> Result<()> {
        if destination_exists {
            fs::rename(&destination, &old_output).context("failed to stage existing item")?;
            moved_output = true;
        }
        if record_exists {
            fs::rename(&record, &old_record).context("failed to stage management record")?;
            moved_record = true;
        }
        if !matches!(action, Action::Remove(_)) {
            fs::rename(&new_output, &destination).context("failed to install item")?;
            installed_output = true;
            fs::rename(&new_record, &record).context("failed to save management record")?;
            installed_record = true;
        }
        Ok(())
    })();

    if let Err(error) = result {
        let rollback = (|| -> Result<()> {
            if installed_record {
                remove_tree(&record)?;
            }
            if installed_output {
                remove_tree(&destination)?;
            }
            if moved_record {
                fs::rename(&old_record, &record)?;
            }
            if moved_output {
                fs::rename(&old_output, &destination)?;
            }
            Ok(())
        })();
        if let Err(rollback_error) = rollback {
            let saved = staging.keep();
            bail!(
                "{error:#}; rollback failed: {rollback_error:#}; recovery files: {}",
                saved.display()
            );
        }
        return Err(error);
    }
    staging
        .close()
        .context("failed to clean workspace staging directory")?;
    Ok(())
}

pub(crate) fn bundle_file(
    workspace: &Path,
    source: &Path,
    relative: &Path,
    record_relative: &Path,
    action: Action,
    dry_run: bool,
) -> Result<()> {
    let workspace = workspace
        .canonicalize()
        .context("workspace does not exist")?;
    let destination = checked_path(&workspace, relative)?;
    let record = checked_path(&workspace, record_relative)?;
    validate_state(&destination, &record, action)?;
    if !matches!(action, Action::Remove(_)) {
        inspect_tree(source)?;
        if !fs::metadata(source)?.is_file() {
            bail!("bundle source must be a regular file: {}", source.display());
        }
    }
    if dry_run {
        println!(
            "Would manage {} in {}.",
            relative.display(),
            workspace.display()
        );
        return Ok(());
    }
    change_output(
        &workspace,
        relative,
        record_relative,
        action,
        |_, output| copy_tree(source, output),
    )?;
    println!("Managed {} in {}.", relative.display(), workspace.display());
    Ok(())
}

pub(crate) fn change_remote(
    workspace: &Path,
    agent_home: &Path,
    catalog: &Path,
    item: &ItemArgs,
    action: Action,
) -> Result<()> {
    if matches!(
        (item.kind, item.target),
        (Kind::Agent | Kind::Rule, Target::Codex) | (Kind::Rule, Target::Gemini)
    ) {
        return change_section(workspace, agent_home, catalog, item, action);
    }
    change_in_namespace(workspace, agent_home, catalog, item, action, "github")
}

pub(crate) fn preview_remote(
    workspace: &Path,
    agent_home: &Path,
    catalog: &Path,
    item: &ItemArgs,
    action: Action,
) -> Result<()> {
    agents::validate_name(&item.name)?;
    let root = workspace
        .canonicalize()
        .context("workspace does not exist")?;
    let destination = checked_path(&root, &relative_destination(item)?)?;
    let is_section = matches!(
        (item.kind, item.target),
        (Kind::Agent | Kind::Rule, Target::Codex) | (Kind::Rule, Target::Gemini)
    );
    if is_section {
        section_state(&root, item, action)?;
    } else {
        let record = checked_path(
            &root,
            &Path::new(".ws/ai/managed/github")
                .join(item.kind.name())
                .join(target_name(item.target))
                .join(&item.name),
        )?;
        validate_state(&destination, &record, action)?;
    }
    if !matches!(action, Action::Remove(_)) {
        let render_root = tempfile::tempdir().context("failed to prepare preview")?;
        render(render_root.path(), agent_home, catalog, item)?;
        let output = render_root.path().join(relative_destination(item)?);
        inspect_tree(&output)?;
        if is_section {
            let body = fs::read_to_string(output)?;
            if body.contains("<!-- ws-ai:") || body.contains("<!-- /ws-ai:") {
                bail!("content must not contain ws-ai section markers");
            }
        }
    }
    let verb = match action {
        Action::Add => "add",
        Action::Update(_) => "update",
        Action::Remove(_) => "remove",
    };
    println!(
        "Would {verb} {} '{}' for {}: {}",
        item.kind.name(),
        item.name,
        target_name(item.target),
        destination.display()
    );
    Ok(())
}

struct SectionState {
    destination: PathBuf,
    record: PathBuf,
    record_exists: bool,
    begin: String,
    end: String,
    previous: String,
    range: Option<(usize, usize)>,
}

fn section_state(root: &Path, item: &ItemArgs, action: Action) -> Result<SectionState> {
    let destination = checked_path(root, &relative_destination(item)?)?;
    let record = checked_path(
        root,
        &Path::new(".ws/ai/managed/github")
            .join(item.kind.name())
            .join(target_name(item.target))
            .join(&item.name),
    )?;
    let snapshot = record.join("snapshot");
    let begin = format!("<!-- ws-ai:{}:{} -->", item.kind.name(), item.name);
    let end = format!("<!-- /ws-ai:{}:{} -->", item.kind.name(), item.name);
    let previous = if exists(&destination)? {
        inspect_tree(&destination)?;
        fs::read_to_string(&destination)?
    } else {
        String::new()
    };
    let starts: Vec<_> = previous
        .match_indices(&begin)
        .map(|(index, _)| index)
        .collect();
    let ends: Vec<_> = previous
        .match_indices(&end)
        .map(|(index, _)| index)
        .collect();
    if starts.len() > 1
        || ends.len() > 1
        || starts.len() != ends.len()
        || (!starts.is_empty() && starts[0] >= ends[0])
    {
        bail!(
            "managed section markers are malformed in {}",
            destination.display()
        );
    }
    let range = starts
        .first()
        .zip(ends.first())
        .map(|(&start, &finish)| (start, finish + end.len()));
    let record_exists = exists(&record)?;
    match action {
        Action::Add => {
            if record_exists || range.is_some() {
                bail!("managed section or record already exists");
            }
        }
        Action::Update(force) | Action::Remove(force) => {
            if !record_exists
                || !record.is_dir()
                || entries(&record)? != [std::ffi::OsString::from("snapshot")]
            {
                bail!("managed section record is missing or invalid");
            }
            inspect_tree(&snapshot)?;
            let baseline = fs::read_to_string(&snapshot)?;
            if !baseline.starts_with(&begin) || !baseline.ends_with(&end) {
                bail!("managed section snapshot is invalid");
            }
            if !force && range.map(|(start, end)| &previous[start..end]) != Some(baseline.as_str())
            {
                bail!("managed section was modified or removed; use --force to proceed");
            }
        }
    }
    Ok(SectionState {
        destination,
        record,
        record_exists,
        begin,
        end,
        previous,
        range,
    })
}

fn change_section(
    workspace: &Path,
    agent_home: &Path,
    catalog: &Path,
    item: &ItemArgs,
    action: Action,
) -> Result<()> {
    agents::validate_name(&item.name)?;
    let root = workspace
        .canonicalize()
        .context("workspace does not exist")?;
    let SectionState {
        destination,
        record,
        record_exists,
        begin,
        end,
        previous,
        range,
    } = section_state(&root, item, action)?;
    let stage = tempfile::Builder::new()
        .prefix(".ws-ai-stage-")
        .tempdir_in(&root)?;
    let new_section = if matches!(action, Action::Remove(_)) {
        String::new()
    } else {
        let render_root = stage.path().join("render");
        fs::create_dir(&render_root)?;
        render(&render_root, agent_home, catalog, item)?;
        let body = fs::read_to_string(render_root.join(relative_destination(item)?))?;
        if body.contains("<!-- ws-ai:") || body.contains("<!-- /ws-ai:") {
            bail!("content must not contain ws-ai section markers");
        }
        format!("{begin}\n{}\n{end}", body.trim_end())
    };
    let result = if let Some((start, finish)) = range {
        format!(
            "{}{}{}",
            &previous[..start],
            new_section,
            &previous[finish..]
        )
    } else if new_section.is_empty() {
        previous.clone()
    } else {
        format!(
            "{}{}{}\n",
            previous,
            if previous.is_empty() || previous.ends_with('\n') {
                ""
            } else {
                "\n"
            },
            new_section
        )
    };
    fs::create_dir_all(destination.parent().context("destination has no parent")?)?;
    fs::create_dir_all(record.parent().context("record has no parent")?)?;
    checked_path(&root, &relative_destination(item)?)?;
    let record_relative = record.strip_prefix(&root)?;
    checked_path(&root, record_relative)?;
    let new_file = stage.path().join("new-file");
    fs::write(&new_file, result.as_bytes())?;
    let new_record = stage.path().join("new-record");
    if !matches!(action, Action::Remove(_)) {
        fs::create_dir(&new_record)?;
        fs::write(new_record.join("snapshot"), new_section.as_bytes())?;
    }
    let old_file = stage.path().join("old-file");
    let old_record = stage.path().join("old-record");
    let file_exists = exists(&destination)?;
    let mut moved_file = false;
    let mut moved_record = false;
    let mut installed_file = false;
    let mut installed_record = false;
    let operation = (|| -> Result<()> {
        if file_exists {
            fs::rename(&destination, &old_file)?;
            moved_file = true;
        }
        if record_exists {
            fs::rename(&record, &old_record)?;
            moved_record = true;
        }
        fs::rename(&new_file, &destination)?;
        installed_file = true;
        if !matches!(action, Action::Remove(_)) {
            fs::rename(&new_record, &record)?;
            installed_record = true;
        }
        Ok(())
    })();
    if let Err(error) = operation {
        let rollback = (|| -> Result<()> {
            if installed_record {
                remove_tree(&record)?;
            }
            if installed_file {
                remove_tree(&destination)?;
            }
            if moved_record {
                fs::rename(&old_record, &record)?;
            }
            if moved_file {
                fs::rename(&old_file, &destination)?;
            }
            Ok(())
        })();
        if let Err(rollback_error) = rollback {
            let saved = stage.keep();
            bail!(
                "{error:#}; rollback failed: {rollback_error:#}; recovery files: {}",
                saved.display()
            );
        }
        return Err(error);
    }
    stage
        .close()
        .context("failed to clean workspace staging directory")?;
    println!(
        "Managed {} '{}' for {} in {}.",
        item.kind.name(),
        item.name,
        target_name(item.target),
        root.display()
    );
    Ok(())
}

fn validate_state(destination: &Path, record: &Path, action: Action) -> Result<(bool, bool)> {
    let snapshot = record.join("snapshot");
    let destination_exists = exists(destination)?;
    let record_exists = exists(record)?;
    match action {
        Action::Add => {
            if destination_exists || record_exists {
                bail!("destination or management record already exists; refusing to overwrite");
            }
        }
        Action::Update(force) | Action::Remove(force) => {
            if !record_exists {
                bail!("item is not managed; only workspace add creates managed items");
            }
            if !record.is_dir() || entries(record)? != [std::ffi::OsString::from("snapshot")] {
                bail!(
                    "management record is invalid or contains unexpected files: {}",
                    record.display()
                );
            }
            if !exists(&snapshot)? {
                bail!("management snapshot is missing: {}", snapshot.display());
            }
            inspect_tree(&snapshot)?;
            if destination_exists {
                inspect_tree(destination)?;
            }
            if !force && (!destination_exists || !same_tree(&snapshot, destination)?) {
                bail!("managed item was modified or removed; use --force to proceed");
            }
        }
    }
    Ok((destination_exists, record_exists))
}

fn render(root: &Path, agent_home: &Path, catalog: &Path, item: &ItemArgs) -> Result<()> {
    match item.kind {
        Kind::Agent => {
            let (relative, contents) =
                agents::render_agent(agent_home, &item.name, agent_target(item.target))?;
            let destination = agents::workspace_destination(root, &relative)?;
            agents::write_new_file(&destination, contents.as_bytes())
        }
        Kind::Skill => {
            let source =
                agents::workspace_destination(&catalog.join("skills"), Path::new(&item.name))?;
            let dest = agents::workspace_destination(root, &relative_destination(item)?)?;
            copy_skill(&source, &dest)
        }
        Kind::Rule => {
            let source =
                agents::workspace_destination(&catalog.join("rules"), Path::new(&item.name))?;
            let body = fs::read_to_string(&source)
                .with_context(|| format!("failed to read {}", source.display()))?;
            let (relative, contents) = rule_destination(item.target, &item.name, &body)?;
            let dest = agents::workspace_destination(root, &relative)?;
            agents::write_new_file(&dest, contents.as_bytes())
        }
    }
}

pub(crate) fn checked_path(root: &Path, relative: &Path) -> Result<PathBuf> {
    let path = agents::workspace_destination(root, relative)?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        if let Component::Normal(part) = component {
            current.push(part);
            match fs::symlink_metadata(&current) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    bail!("refusing symbolic link {}", current.display())
                }
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("failed to inspect {}", current.display()));
                }
            }
        }
    }
    Ok(path)
}

fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("failed to inspect {}", path.display())),
    }
}

pub(crate) fn inspect_tree(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() {
        bail!("refusing symbolic link {}", path.display());
    }
    if metadata.is_dir() {
        for entry in fs::read_dir(path)? {
            inspect_tree(&entry?.path())?;
        }
    } else if !metadata.is_file() {
        bail!("refusing special file {}", path.display());
    }
    Ok(())
}

fn entries(path: &Path) -> Result<Vec<std::ffi::OsString>> {
    let mut names = fs::read_dir(path)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<std::io::Result<Vec<_>>>()?;
    names.sort();
    Ok(names)
}

fn same_tree(left: &Path, right: &Path) -> Result<bool> {
    let left_type = fs::symlink_metadata(left)?.file_type();
    let right_type = fs::symlink_metadata(right)?.file_type();
    if left_type.is_file() && right_type.is_file() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if fs::metadata(left)?.permissions().mode() & 0o777
                != fs::metadata(right)?.permissions().mode() & 0o777
            {
                return Ok(false);
            }
        }
        return Ok(fs::read(left)? == fs::read(right)?);
    }
    if !left_type.is_dir() || !right_type.is_dir() {
        return Ok(false);
    }
    let names = entries(left)?;
    if names != entries(right)? {
        return Ok(false);
    }
    for name in names {
        if !same_tree(&left.join(&name), &right.join(&name))? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn copy_tree(source: &Path, destination: &Path) -> Result<()> {
    inspect_tree(source)?;
    if source.is_dir() {
        fs::create_dir(destination)?;
        agents::copy_directory_contents(source, destination)?;
    } else {
        agents::write_new_file(destination, &fs::read(source)?)?;
        fs::set_permissions(destination, fs::metadata(source)?.permissions())?;
    }
    Ok(())
}

fn remove_tree(path: &Path) -> Result<()> {
    inspect_tree(path)?;
    if path.is_dir() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}
