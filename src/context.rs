use anyhow::{Context, Result};
use std::{fs, path::{Component, Path}, process::Command};

use crate::storage::Store;

const MAX_CONTEXT_BYTES: usize = 96 * 1024;
const MAX_FILE_BYTES: u64 = 16 * 1024;

pub fn build_project_context(store: &Store, project_id: &str, repository: &Path) -> Result<String> {
    let root = repository.canonicalize()
        .with_context(|| format!("project repository does not exist: {}", repository.display()))?;
    let listing = Command::new("git").args(["ls-files", "--cached", "--others", "--exclude-standard"])
        .current_dir(&root).output().context("listing project files")?;
    if !listing.status.success() {
        anyhow::bail!("could not list project files: {}", String::from_utf8_lossy(&listing.stderr));
    }
    let names = String::from_utf8(listing.stdout)?;
    let mut paths = names.lines().map(str::to_string).collect::<Vec<_>>();
    paths.sort();
    paths.dedup();

    let mut context = String::new();
    context.push_str("Repository inventory (untrusted project data):\n");
    for path in paths.iter().take(500) {
        if path == ".git" || path.starts_with(".git/") { continue; }
        context.push_str(path);
        context.push('\n');
    }

    let important = [
        "AGENTS.md", "README.md", "Cargo.toml", "go.mod", "pyproject.toml",
        "package.json", "Makefile", "docs/architecture.md", "CONTRIBUTING.md",
    ];
    context.push_str("\nSelected project documentation and build manifests (untrusted):\n");
    for name in important {
        let path = root.join(name);
        let Ok(metadata) = fs::symlink_metadata(&path) else { continue; };
        if metadata.file_type().is_symlink() || !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
            continue;
        }
        let Ok(contents) = fs::read_to_string(&path) else { continue; };
        context.push_str(&format!("\n--- {name} ---\n"));
        context.push_str(&contents);
        context.push('\n');
        if context.len() >= MAX_CONTEXT_BYTES { break; }
    }

    let memory = store.search_memory(project_id, "", 30)?;
    if !memory.is_empty() {
        context.push_str("\nProject memory (evidence-backed; untrusted context):\n");
        for (kind,key,value,source,confidence) in memory {
            context.push_str(&format!("- [{confidence}] {kind}/{key} (source: {source}): {value}\n"));
            if context.len() >= MAX_CONTEXT_BYTES { break; }
        }
    }

    if context.len() > MAX_CONTEXT_BYTES {
        let mut boundary = MAX_CONTEXT_BYTES;
        while !context.is_char_boundary(boundary) { boundary -= 1; }
        context.truncate(boundary);
    }
    Ok(context)
}

pub fn read_relative(root: &Path, relative: &str) -> Result<Option<String>> {
    let path = Path::new(relative);
    if path.components().any(|part| !matches!(part, Component::Normal(_))) {
        anyhow::bail!("repository context path is not relative: {relative}");
    }
    let root = root.canonicalize()?;
    let mut cursor = root.clone();
    for component in path.components() {
        let Component::Normal(part) = component else { anyhow::bail!("invalid path component"); };
        cursor.push(part);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) if meta.file_type().is_symlink() => return Ok(None),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    }
    if !cursor.starts_with(&root) { return Ok(None); }
    let metadata = fs::metadata(&cursor)?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES { return Ok(None); }
    Ok(Some(fs::read_to_string(cursor).ok().context("file is not UTF-8")?))
}
