use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path};

#[allow(dead_code)] // Used by the legacy, intentionally disconnected runner.
pub const MAX_FILES: usize = 8;
pub const MAX_FILE_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FileChange {
    pub path: String,
    pub content: String,
}
#[allow(dead_code)] // Kept for the legacy, intentionally disconnected runner.
#[derive(Debug, Deserialize)]
struct ModelPatch {
    files: Vec<FileChange>,
}

/// The model must return one JSON object: {"files":[{"path":"...","content":"..."}]}.
#[allow(dead_code)] // Kept for the legacy, intentionally disconnected runner.
pub fn parse_patch(raw: &str) -> Result<Vec<FileChange>> {
    let value = raw.trim();
    let json = if let Some(start) = value.find('{') {
        let end = value.rfind('}').context("model response contains no complete JSON object")?;
        value.get(start..=end).context("invalid JSON response bounds")?
    } else {
        bail!("model response is not a JSON object");
    };
    let patch: ModelPatch = serde_json::from_str(json).context("model response must match the files JSON schema")?;
    if patch.files.is_empty() || patch.files.len() > MAX_FILES {
        bail!("model must return between 1 and {MAX_FILES} file changes");
    }
    let mut seen = std::collections::HashSet::new();
    for file in &patch.files {
        validate_relative_path(&file.path)?;
        if !seen.insert(file.path.clone()) {
            bail!("model returned duplicate path: {}", file.path);
        }
        if file.content.len() > MAX_FILE_BYTES {
            bail!("generated file exceeds {} bytes: {}", MAX_FILE_BYTES, file.path);
        }
    }
    Ok(patch.files)
}

pub fn validate_relative_path(value: &str) -> Result<()> {
    let path = Path::new(value);
    if value.is_empty() || value.chars().any(char::is_control)
        || path.components().any(|c| !matches!(c, Component::Normal(_)))
    {
        bail!("generated path must be relative and cannot contain traversal or root components: {value}");
    }
    if value.starts_with('.') && (value == ".git" || value.starts_with(".git/")) {
        bail!("model cannot modify Git metadata");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multiple_files() {
        let files = parse_patch(r#"{"files":[{"path":"src/a.rs","content":"a"},{"path":"README.md","content":"b"}]}"#).unwrap();
        assert_eq!(files.len(), 2);
    }
    #[test]
    fn rejects_path_traversal() {
        let result = parse_patch(r#"{"files":[{"path":"../escape","content":"x"}]}"#);
        assert!(result.is_err());
    }
    #[test]
    fn rejects_duplicate_paths() {
        let result = parse_patch(r#"{"files":[{"path":"a","content":"1"},{"path":"a","content":"2"}]}"#);
        assert!(result.is_err());
    }
    #[test]
    fn rejects_oversized_patch() {
        let result = parse_patch(r#"{"files":[]}"#);
        assert!(result.is_err());
    }
}
