use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs, path::{Component, Path}, process::Command};

use crate::patch::validate_relative_path;

const MAX_SNAPSHOT_FILE_BYTES: u64 = 4 * 1024 * 1024;
const MAX_SNAPSHOT_FILES: usize = 100;

pub fn collect_changed_files(root: &Path) -> Result<Vec<(String, Vec<u8>)>> {
    let root = root.canonicalize()?;
    let tracked = Command::new("git").args(["diff", "--name-only", "HEAD", "--"])
        .current_dir(&root).output().context("listing tracked workspace changes")?;
    if !tracked.status.success() {
        bail!("git diff failed: {}", String::from_utf8_lossy(&tracked.stderr));
    }
    let untracked = Command::new("git").args(["ls-files", "--others"])
        .current_dir(&root).output().context("listing untracked workspace files")?;
    if !untracked.status.success() {
        bail!("git ls-files failed: {}", String::from_utf8_lossy(&untracked.stderr));
    }
    let tracked_names = String::from_utf8(tracked.stdout)?;
    let untracked_names = String::from_utf8(untracked.stdout)?;
    let paths = tracked_names.lines().chain(untracked_names.lines())
        .map(str::to_string).collect::<BTreeSet<_>>();
    if paths.len() > MAX_SNAPSHOT_FILES {
        bail!("workspace contains more than {MAX_SNAPSHOT_FILES} changed files");
    }
    let mut files = Vec::with_capacity(paths.len());
    for relative in paths {
        validate_relative_path(&relative)?;
        let path = Path::new(&relative);
        if path.components().any(|component| !matches!(component, Component::Normal(_))) {
            bail!("invalid changed path: {relative}");
        }
        let mut cursor = root.clone();
        for component in path.components() {
            let Component::Normal(part) = component else { bail!("invalid path component"); };
            cursor.push(part);
            let metadata = fs::symlink_metadata(&cursor)
                .with_context(|| format!("changed file is missing: {relative}"))?;
            if metadata.file_type().is_symlink() {
                bail!("symlink in changed workspace output: {relative}");
            }
        }
        let canonical = cursor.canonicalize()?;
        if !canonical.starts_with(&root) { bail!("changed file escaped workspace: {relative}"); }
        let metadata = fs::metadata(&canonical)?;
        if !metadata.is_file() || metadata.len() > MAX_SNAPSHOT_FILE_BYTES {
            bail!("changed output is not a regular file or is oversized: {relative}");
        }
        files.push((relative, fs::read(canonical)?));
    }
    Ok(files)
}

pub fn digest(files: &[(String, Vec<u8>)]) -> String {
    let mut hasher = Sha256::new();
    for (path, content) in files {
        hasher.update((path.len() as u64).to_le_bytes());
        hasher.update(path.as_bytes());
        hasher.update((content.len() as u64).to_le_bytes());
        hasher.update(content);
    }
    format!("{:x}", hasher.finalize())
}
