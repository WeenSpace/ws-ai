use crate::{Cli, Target, agents, managed, run_workspace_batch, selected_workspaces};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

const CATEGORIES: [&str; 3] = ["hooks", "harness", "automation"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    name: String,
    description: String,
    files: Vec<Mapping>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    source: PathBuf,
    destination: PathBuf,
    target: Option<Target>,
}

pub(crate) struct Bundle {
    category: String,
    name: String,
    description: String,
    directory: PathBuf,
    files: Vec<Mapping>,
}

pub(crate) struct File {
    source: PathBuf,
    destination: PathBuf,
    record: PathBuf,
    target: Option<Target>,
    whole_item_record: Option<PathBuf>,
}

fn relative(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty()
        || path.to_string_lossy().contains(['\\', ':'])
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        bail!("bundle paths must be portable, non-empty relative paths without '.' or '..'");
    }
    Ok(())
}

pub(crate) fn discover(root: &Path) -> Result<Vec<Bundle>> {
    let mut bundles = Vec::new();
    for category in CATEGORIES {
        let directory = root.join(category);
        match fs::symlink_metadata(&directory) {
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
                bail!(
                    "bundle category must be a non-symlink directory: {}",
                    directory.display()
                );
            }
            Ok(_) => {}
        }
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() || entry.file_type()?.is_symlink() {
                bail!(
                    "bundle must be a non-symlink directory: {}",
                    entry.path().display()
                );
            }
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| anyhow::anyhow!("bundle name is not UTF-8"))?;
            agents::validate_name(&name)?;
            let manifest_path = managed::checked_path(&entry.path(), Path::new("bundle.toml"))?;
            let metadata = fs::symlink_metadata(&manifest_path)?;
            if !metadata.is_file() || metadata.file_type().is_symlink() {
                bail!(
                    "bundle manifest must be a regular file: {}",
                    manifest_path.display()
                );
            }
            let manifest: Manifest = toml::from_str(&fs::read_to_string(&manifest_path)?)
                .with_context(|| format!("invalid bundle manifest {}", manifest_path.display()))?;
            if manifest.name != name
                || manifest.description.trim().is_empty()
                || manifest.files.is_empty()
            {
                bail!("bundle '{name}' must have a matching name, description, and files");
            }
            let mut destinations = BTreeSet::new();
            for file in &manifest.files {
                relative(&file.source)?;
                relative(&file.destination)?;
                let parts: Vec<_> = file
                    .destination
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy().to_ascii_lowercase())
                    .collect();
                if file.source == Path::new("bundle.toml")
                    || parts.first().is_some_and(|part| part == ".git")
                    || parts.starts_with(&[".ws".into(), "ai".into(), "managed".into()])
                {
                    bail!("bundle mapping uses a reserved path");
                }
                let source = managed::checked_path(&entry.path(), &file.source)?;
                let metadata = fs::symlink_metadata(&source)
                    .with_context(|| format!("bundle source is missing: {}", source.display()))?;
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    bail!(
                        "bundle source must be a non-symlink file: {}",
                        source.display()
                    );
                }
                if !destinations.insert(file.destination.clone()) {
                    bail!("bundle '{name}' has duplicate destinations");
                }
            }
            bundles.push(Bundle {
                category: category.to_owned(),
                name,
                description: manifest.description,
                directory: entry.path(),
                files: manifest.files,
            });
        }
    }
    bundles.sort_by(|a, b| (&a.category, &a.name).cmp(&(&b.category, &b.name)));
    Ok(bundles)
}

pub(crate) fn listing(bundles: &[Bundle], include_files: bool) -> Vec<(String, String, String)> {
    let mut rows = Vec::new();
    for bundle in bundles {
        rows.push((
            bundle.category.clone(),
            bundle.name.clone(),
            bundle.description.clone(),
        ));
        if include_files {
            for file in &bundle.files {
                rows.push((
                    "file".to_owned(),
                    format!(
                        "{}/{}/{}",
                        bundle.category,
                        bundle.name,
                        file.source.display()
                    ),
                    format!(
                        "{}{}",
                        file.destination.display(),
                        file.target.map(|t| format!(" ({t:?})")).unwrap_or_default()
                    ),
                ));
            }
        }
    }
    rows
}

pub(crate) fn select(
    bundles: &[Bundle],
    selections: &[(&str, &[String])],
    paths: &[String],
    all: bool,
    targets: &[Target],
) -> Result<Vec<File>> {
    for (category, names) in selections {
        for name in *names {
            agents::validate_name(name)?;
            if !bundles
                .iter()
                .any(|bundle| bundle.category == *category && bundle.name == *name)
            {
                bail!("unknown {category} bundle '{name}'");
            }
        }
    }
    let mut prefixes = Vec::new();
    for path in paths {
        let path = PathBuf::from(path);
        relative(&path)?;
        if path.components().count() < 3 {
            bail!("--file must name a nested path such as hooks/NAME/scripts");
        }
        let found = bundles.iter().any(|bundle| {
            bundle.files.iter().any(|file| {
                Path::new(&bundle.category)
                    .join(&bundle.name)
                    .join(&file.source)
                    .starts_with(&path)
            })
        });
        if !found {
            bail!("no bundle files match '{}'", path.display());
        }
        prefixes.push(path);
    }
    let mut result = Vec::new();
    let mut destinations = BTreeSet::new();
    for bundle in bundles {
        let selected = all
            || selections.iter().any(|(category, names)| {
                *category == bundle.category && names.contains(&bundle.name)
            });
        for file in &bundle.files {
            let full = Path::new(&bundle.category)
                .join(&bundle.name)
                .join(&file.source);
            if !(selected || prefixes.iter().any(|prefix| full.starts_with(prefix))) {
                continue;
            }
            if file.target.is_some_and(|target| !targets.contains(&target)) {
                continue;
            }
            if destinations.iter().any(|existing: &PathBuf| {
                existing.starts_with(&file.destination) || file.destination.starts_with(existing)
            }) {
                bail!(
                    "selected bundle destinations overlap at '{}'",
                    file.destination.display()
                );
            }
            destinations.insert(file.destination.clone());
            let record = Path::new(".ws/ai/managed/github/bundles")
                .join(&bundle.category)
                .join(&bundle.name)
                .join(&file.destination);
            result.push(File {
                source: managed::checked_path(&bundle.directory, &file.source)?,
                destination: file.destination.clone(),
                record,
                target: file.target,
                whole_item_record: None,
            });
        }
    }
    Ok(result)
}

pub(crate) fn skill_files(root: &Path, paths: &[String], targets: &[Target]) -> Result<Vec<File>> {
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    for path in paths {
        let relative_path = Path::new(path);
        relative(relative_path)?;
        let mut components = relative_path.components();
        if components.next().map(|c| c.as_os_str()) != Some(std::ffi::OsStr::new("skills")) {
            bail!("nested skill path must begin with skills/");
        }
        let name = components
            .next()
            .and_then(|c| c.as_os_str().to_str())
            .context("nested skill path must include a skill name")?;
        agents::validate_name(name)?;
        let selected: PathBuf = components.collect();
        if selected.as_os_str().is_empty() {
            bail!("select the entire skill with --skill, or provide a nested path with --file");
        }
        let skill = managed::checked_path(root, &Path::new("skills").join(name))?;
        if !fs::symlink_metadata(&skill)?.is_dir() {
            bail!("unknown skill '{name}'");
        }
        let selected_path = managed::checked_path(&skill, &selected)?;
        let mut files = Vec::new();
        collect_files(&skill, &selected_path, &mut files)?;
        if files.is_empty() {
            bail!("nested skill path contains no files: {path}");
        }
        for nested in files {
            for target in targets {
                let destination = crate::skill_destination(*target).join(name).join(&nested);
                if !seen.insert(destination.clone()) {
                    continue;
                }
                result.push(File {
                    source: managed::checked_path(&skill, &nested)?,
                    destination,
                    record: Path::new(".ws/ai/managed/github/files/skills")
                        .join(managed::target_name(*target))
                        .join(name)
                        .join(&nested),
                    whole_item_record: Some(
                        Path::new(".ws/ai/managed/github/skill")
                            .join(managed::target_name(*target))
                            .join(name),
                    ),
                    target: Some(*target),
                });
            }
        }
    }
    Ok(result)
}

pub(crate) fn list_skill_files(root: &Path) -> Result<Vec<(String, String, String)>> {
    let mut entries = fs::read_dir(root.join("skills"))?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    let mut rows = Vec::new();
    for entry in entries {
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("skill name is not UTF-8"))?;
        agents::validate_name(&name)?;
        let skill = managed::checked_path(root, &Path::new("skills").join(&name))?;
        let mut files = Vec::new();
        collect_files(&skill, &skill, &mut files)?;
        for path in files {
            rows.push((
                "file".to_owned(),
                format!("skills/{name}/{}", path.display()),
                "tool-specific skill directory".to_owned(),
            ));
        }
    }
    Ok(rows)
}

fn collect_files(root: &Path, path: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let metadata = fs::symlink_metadata(path)
        .with_context(|| format!("failed to inspect nested skill path {}", path.display()))?;
    if metadata.file_type().is_symlink() {
        bail!("refusing symbolic link {}", path.display());
    }
    if metadata.is_file() {
        files.push(path.strip_prefix(root)?.to_path_buf());
    } else if metadata.is_dir() {
        let mut entries = fs::read_dir(path)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            collect_files(root, &entry.path(), files)?;
        }
    } else {
        bail!("refusing special file {}", path.display());
    }
    Ok(())
}

pub(crate) fn apply(
    cli: &Cli,
    files: &[File],
    action: managed::Action,
    dry_run: bool,
) -> Result<()> {
    run_workspace_batch(selected_workspaces(cli)?, |workspace| {
        let mut failed = 0;
        for file in files {
            let result = (|| {
                if let Some(record) = &file.whole_item_record {
                    let record = managed::checked_path(workspace, record)?;
                    match fs::symlink_metadata(&record) {
                        Ok(_) => bail!("the whole skill is already managed: {}", record.display()),
                        Err(error) if error.kind() == ErrorKind::NotFound => {}
                        Err(error) => return Err(error.into()),
                    }
                }
                managed::bundle_file(
                    workspace,
                    &file.source,
                    &file.destination,
                    &file.record,
                    action,
                    dry_run,
                )
            })();
            if let Err(error) = result {
                eprintln!(
                    "error: bundle file {} ({:?}): {error:#}",
                    file.destination.display(),
                    file.target
                );
                failed += 1;
            }
        }
        if failed > 0 {
            bail!("{failed} bundle file operation(s) failed; other operations may have completed");
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_manifest_rejects_escape_and_reserved_destinations() {
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("hooks/test");
        fs::create_dir_all(&bundle).unwrap();
        fs::write(bundle.join("script"), "example").unwrap();
        for destination in [
            "../outside",
            ".git/hooks/pre-commit",
            ".WS/AI/MANAGED/record",
        ] {
            fs::write(
                bundle.join("bundle.toml"),
                format!("name = \"test\"\ndescription = \"Test\"\n[[files]]\nsource = \"script\"\ndestination = {destination:?}\n"),
            ).unwrap();
            assert!(discover(temp.path()).is_err(), "{destination}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn bundle_manifest_rejects_symlinked_sources() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("hooks/test");
        fs::create_dir_all(&bundle).unwrap();
        let outside = temp.path().join("outside");
        fs::write(&outside, "example").unwrap();
        symlink(&outside, bundle.join("script")).unwrap();
        fs::write(bundle.join("bundle.toml"), "name = \"test\"\ndescription = \"Test\"\n[[files]]\nsource = \"script\"\ndestination = \".claude/hooks/test\"\n").unwrap();
        assert!(discover(temp.path()).is_err());
    }
}
