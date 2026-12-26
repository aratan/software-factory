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
        let Some(contents) = read_relative(&root, name, MAX_FILE_BYTES)? else { continue; };
        context.push_str(&format!("\n--- {name} ---\n"));
        context.push_str(&contents);
        context.push('\n');
        if context.len() >= MAX_CONTEXT_BYTES { break; }
    }
    context.push_str("\nSelected source files (untrusted):\n");
    let mut source_count = 0usize;
    for name in &paths {
        let is_source = name.starts_with("src/") || name.starts_with("internal/")
            || name.ends_with(".go") || name.ends_with(".py") || name.ends_with(".rs")
            || name.ends_with(".ts") || name.ends_with(".tsx");
        if !is_source || name == ".git" || name.starts_with(".git/") { continue; }
        let Some(contents) = read_relative(&root, name, 8 * 1024)? else { continue; };
        context.push_str(&format!("\n--- {name} ---\n"));
        context.push_str(&contents);
        context.push('\n');
        source_count += 1;
        if source_count >= 20 || context.len() >= MAX_CONTEXT_BYTES { break; }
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


pub fn read_relative(root: &Path, relative: &str, max_bytes: u64) -> Result<Option<String>> {
    let path = Path::new(relative);
    if relative.is_empty() || path.components().any(|part| !matches!(part, Component::Normal(_))) {
        return Ok(None);
    }
    let root = root.canonicalize()?;
    let mut cursor = root.clone();
    for component in path.components() {
        let Component::Normal(part) = component else { return Ok(None); };
        cursor.push(part);
        match fs::symlink_metadata(&cursor) {
            Ok(metadata) if metadata.file_type().is_symlink() => return Ok(None),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    }
    let canonical = cursor.canonicalize()?;
    if !canonical.starts_with(&root) { return Ok(None); }
    let metadata = fs::metadata(&canonical)?;
    if !metadata.is_file() || metadata.len() > max_bytes { return Ok(None); }
    match fs::read_to_string(canonical) {
        Ok(contents) => Ok(Some(contents)),
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => Ok(None),
        Err(error) => Err(error.into()),
    }
}
