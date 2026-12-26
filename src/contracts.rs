use anyhow::{Context, Result};
use serde::Serialize;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub struct TaskSpec {
    pub id: String,
    pub target_files: Vec<String>,
    pub objective: String,
    pub verify_cmd: Vec<String>,
    pub max_attempts: u8,
    pub timeout_secs: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskDefaults {
    pub verify_cmd: Vec<String>,
    pub max_attempts: u8,
    pub timeout_secs: u64,
}

pub const DEFAULT_MAX_ATTEMPTS: u8 = 3;
pub const MAX_ATTEMPTS_LIMIT: u8 = 3;
pub const DEFAULT_TIMEOUT_SECS: u64 = 600;

impl Default for TaskDefaults {
    fn default() -> Self {
        Self {
            verify_cmd: vec!["cargo".into(), "test".into(), "--locked".into()],
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub success: bool,
    pub attempts: u8,
    pub branch: String,
    pub worktree_path: PathBuf,
    pub last_error: String,
}

#[derive(Debug, Serialize)]
pub struct RunReport {
    pub task_id: String,
    pub status: &'static str,
    pub attempts: u8,
    pub branch: String,
    pub worktree: String,
    pub targets: Vec<String>,
    pub verify_cmd: Vec<String>,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileBlock {
    pub path: String,
    pub content: String,
}

pub fn parse_ticket(id: &str, content: &str, defaults: &TaskDefaults) -> Result<TaskSpec> {
    let mut targets = Vec::new();
    let mut verify_cmd = defaults.verify_cmd.clone();
    let mut max_attempts = defaults.max_attempts;
    let mut timeout_secs = defaults.timeout_secs;
    let mut objective = Vec::new();
    for line in content.lines() {
        if let Some(value) = line.strip_prefix("target:") {
            let target = value.trim();
            if target.is_empty() {
                anyhow::bail!("target: directive cannot be empty");
            }
            targets.push(target.to_string());
        } else if let Some(value) = line.strip_prefix("verify:") {
            let command = value.split_whitespace().map(str::to_string).collect::<Vec<_>>();
            if command.is_empty() {
                anyhow::bail!("verify: directive cannot be empty");
            }
            verify_cmd = command;
        } else if let Some(value) = line.strip_prefix("max_attempts:") {
            let parsed: u8 = value.trim().parse().context("max_attempts must be a number")?;
            if parsed == 0 || parsed > MAX_ATTEMPTS_LIMIT {
                anyhow::bail!("max_attempts must be between 1 and {MAX_ATTEMPTS_LIMIT}");
            }
            max_attempts = parsed;
        } else if let Some(value) = line.strip_prefix("timeout_secs:") {
            let parsed: u64 = value.trim().parse().context("timeout_secs must be a positive integer")?;
            if parsed == 0 {
                anyhow::bail!("timeout_secs must be positive");
            }
            timeout_secs = parsed;
        } else {
            objective.push(line);
        }
    }
    if targets.is_empty() {
        anyhow::bail!("missing target: directive");
    }
    let objective = objective.join("\n").trim().to_string();
    if objective.is_empty() {
        anyhow::bail!("missing task objective");
    }
    Ok(TaskSpec {
        id: id.to_string(),
        target_files: targets,
        objective,
        verify_cmd,
        max_attempts,
        timeout_secs,
    })
}

pub fn validate_task(task: &TaskSpec) -> Result<()> {
    if task.id.is_empty() || !task.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        anyhow::bail!("task id may contain only ASCII letters, digits, '-' and '_'");
    }
    if task.target_files.is_empty() {
        anyhow::bail!("task has no target files");
    }
    for target in &task.target_files {
        validate_relative_path(target)?;
    }
    if task.max_attempts == 0 || task.max_attempts > MAX_ATTEMPTS_LIMIT {
        anyhow::bail!("max_attempts must be between 1 and {MAX_ATTEMPTS_LIMIT}");
    }
    if task.timeout_secs == 0 {
        anyhow::bail!("timeout_secs must be positive");
    }
    validate_verify_cmd(&task.verify_cmd)
}

pub fn validate_relative_path(path_text: &str) -> Result<()> {
    let path = Path::new(path_text);
    if path.as_os_str().is_empty() || path.components().any(|c| !matches!(c, Component::Normal(_))) {
        anyhow::bail!(
            "target must be relative and cannot contain traversal or root components: {path_text}"
        );
    }
    Ok(())
}

pub fn validate_verify_cmd(command: &[String]) -> Result<()> {
    if command.is_empty() {
        anyhow::bail!("verification command is empty");
    }
    for arg in command {
        if arg.bytes().any(|b| [36, 38, 59, 60, 62, 96, 124, 10, 13].contains(&b)) {
            anyhow::bail!("verification arguments contain forbidden shell metacharacters");
        }
    }
    Ok(())
}

pub fn extract_model_body(raw: &str) -> String {
    let value = raw.trim();
    if let Some(rest) = value.strip_prefix("```") {
        let body = rest.split_once('\n').map(|(_, body)| body).unwrap_or(rest);
        body.strip_suffix("```").unwrap_or(body).trim().to_string()
    } else {
        value.to_string()
    }
}

pub fn parse_file_blocks(raw: &str) -> Result<Vec<FileBlock>> {
    let mut blocks = Vec::new();
    let mut current: Option<(String, Vec<&str>)> = None;
    let mut saw_header = false;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("=== FILE: ") {
            if current.is_some() {
                anyhow::bail!("nested FILE block");
            }
            let path = rest
                .strip_suffix(" ===")
                .context("malformed FILE header; expected '=== FILE: <path> ==='")?
                .trim()
                .to_string();
            if path.is_empty() {
                anyhow::bail!("FILE block has an empty path");
            }
            current = Some((path, Vec::new()));
            saw_header = true;
        } else if line.trim() == "=== END FILE ===" {
            let (path, lines) = current.take().context("END FILE without a FILE header")?;
            let content = if lines.is_empty() {
                String::new()
            } else {
                format!("{}\n", lines.join("\n"))
            };
            blocks.push(FileBlock { path, content });
        } else if let Some((_, lines)) = current.as_mut() {
            lines.push(line);
        } else if !line.trim().is_empty() {
            anyhow::bail!("text outside FILE blocks");
        }
    }
    if !saw_header {
        anyhow::bail!("missing FILE block markers");
    }
    if current.is_some() {
        anyhow::bail!("unterminated FILE block");
    }
    Ok(blocks)
}

pub fn resolve_model_files(raw: &str, targets: &[String]) -> Result<Vec<FileBlock>> {
    let trimmed = raw.trim();
    let body = extract_model_body(trimmed);
    let looks_like_bundle = trimmed.contains("=== FILE:") || trimmed.contains("=== END FILE ===");
    if looks_like_bundle || targets.len() > 1 {
        let blocks = parse_file_blocks(&body).context("invalid multi-file response")?;
        let mut seen: Vec<String> = Vec::new();
        for block in &blocks {
            validate_relative_path(&block.path)?;
            if !targets.iter().any(|target| target == &block.path) {
                anyhow::bail!("model returned an unrequested file: {}", block.path);
            }
            if seen.contains(&block.path) {
                anyhow::bail!("model returned duplicate file block: {}", block.path);
            }
            seen.push(block.path.clone());
        }
        for target in targets {
            if !seen.contains(target) {
                anyhow::bail!("model response is missing target file: {target}");
            }
        }
        Ok(blocks)
    } else {
        if body.trim().is_empty() {
            anyhow::bail!("model returned an empty file");
        }
        Ok(vec![FileBlock { path: targets[0].clone(), content: body }])
    }
}

pub fn tail_lines(text: &str, limit: usize) -> String {
    let lines = text.lines().collect::<Vec<_>>();
    lines[lines.len().saturating_sub(limit)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn targets(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_ticket_uses_defaults() {
        let task = parse_ticket("fix-readme", "target: README.md\nFix the docs.\n", &TaskDefaults::default()).unwrap();
        assert_eq!(task.id, "fix-readme");
        assert_eq!(task.target_files, targets(&["README.md"]));
        assert_eq!(task.objective, "Fix the docs.");
        assert_eq!(task.verify_cmd, targets(&["cargo", "test", "--locked"]));
        assert_eq!(task.max_attempts, DEFAULT_MAX_ATTEMPTS);
        assert_eq!(task.timeout_secs, DEFAULT_TIMEOUT_SECS);
    }

    #[test]
    fn parse_ticket_reads_directives_and_multiple_targets() {
        let content = "target: src/a.rs\ntarget: src/b.rs\nverify: cargo clippy --locked\nmax_attempts: 2\ntimeout_secs: 30\nDo the thing.\nKeep it small.";
        let task = parse_ticket("multi", content, &TaskDefaults::default()).unwrap();
        assert_eq!(task.target_files, targets(&["src/a.rs", "src/b.rs"]));
        assert_eq!(task.verify_cmd, targets(&["cargo", "clippy", "--locked"]));
        assert_eq!(task.max_attempts, 2);
        assert_eq!(task.timeout_secs, 30);
        assert_eq!(task.objective, "Do the thing.\nKeep it small.");
    }

    #[test]
    fn parse_ticket_rejects_bad_input() {
        let defaults = TaskDefaults::default();
        assert!(parse_ticket("x", "No target here", &defaults).is_err());
        assert!(parse_ticket("x", "target: README.md\n", &defaults).is_err());
        assert!(parse_ticket("x", "target: \nFix it", &defaults).is_err());
        assert!(parse_ticket("x", "target: README.md\nverify:   \nFix", &defaults).is_err());
        assert!(parse_ticket("x", "target: README.md\nmax_attempts: 9\nFix", &defaults).is_err());
        assert!(parse_ticket("x", "target: README.md\ntimeout_secs: 0\nFix", &defaults).is_err());
    }

    #[test]
    fn validate_task_rejects_unsafe_values() {
        let base = TaskSpec {
            id: "ok".into(),
            target_files: targets(&["src/lib.rs"]),
            objective: "Do it".into(),
            verify_cmd: targets(&["cargo", "test"]),
            max_attempts: 3,
            timeout_secs: 600,
        };
        assert!(validate_task(&base).is_ok());

        let mut bad = base.clone();
        bad.id = "bad/id".into();
        assert!(validate_task(&bad).is_err());

        let mut bad = base.clone();
        bad.target_files = targets(&["../outside.rs"]);
        assert!(validate_task(&bad).is_err());

        let mut bad = base.clone();
        bad.target_files = targets(&["/etc/passwd"]);
        assert!(validate_task(&bad).is_err());

        let mut bad = base.clone();
        bad.verify_cmd = targets(&["cargo", "test;rm"]);
        assert!(validate_task(&bad).is_err());

        let mut bad = base.clone();
        bad.verify_cmd = Vec::new();
        assert!(validate_task(&bad).is_err());

        let mut bad = base.clone();
        bad.max_attempts = 0;
        assert!(validate_task(&bad).is_err());

        let mut bad = base.clone();
        bad.timeout_secs = 0;
        assert!(validate_task(&bad).is_err());
    }

    #[test]
    fn extract_model_body_strips_fences_only() {
        assert_eq!(extract_model_body("```\nhello\n```"), "hello");
        assert_eq!(extract_model_body("```rust\nlet x = 1;\n```"), "let x = 1;");
        assert_eq!(extract_model_body("  plain text  "), "plain text");
        assert_eq!(extract_model_body("a\n```\nb"), "a\n```\nb");
    }

    #[test]
    fn parse_file_blocks_reads_bundle() {
        let raw = "=== FILE: a.txt ===\nline 1\nline 2\n=== END FILE ===\n\n=== FILE: b.txt ===\nhello\n=== END FILE ===\n";
        let blocks = parse_file_blocks(raw).unwrap();
        assert_eq!(
            blocks,
            vec![
                FileBlock { path: "a.txt".into(), content: "line 1\nline 2\n".into() },
                FileBlock { path: "b.txt".into(), content: "hello\n".into() },
            ]
        );
    }

    #[test]
    fn parse_file_blocks_rejects_malformed_bundles() {
        assert!(parse_file_blocks("just text").is_err());
        assert!(parse_file_blocks("=== FILE: a.txt ===\nno end").is_err());
        assert!(parse_file_blocks("=== END FILE ===").is_err());
        assert!(parse_file_blocks("=== FILE: a.txt\nx\n=== END FILE ===").is_err());
        assert!(parse_file_blocks("stray\n=== FILE: a.txt ===\nx\n=== END FILE ===").is_err());
        assert!(parse_file_blocks("=== FILE: a.txt ===\n=== FILE: b.txt ===\n=== END FILE ===").is_err());
    }

    #[test]
    fn resolve_model_files_single_target_plain_and_fenced() {
        let blocks = resolve_model_files("hello\n", &targets(&["a.txt"])).unwrap();
        assert_eq!(blocks, vec![FileBlock { path: "a.txt".into(), content: "hello".into() }]);

        let blocks = resolve_model_files("```\nhello\n```\n", &targets(&["a.txt"])).unwrap();
        assert_eq!(blocks, vec![FileBlock { path: "a.txt".into(), content: "hello".into() }]);

        assert!(resolve_model_files("   \n", &targets(&["a.txt"])).is_err());
    }

    #[test]
    fn resolve_model_files_multi_target_enforces_strict_paths() {
        let requested = targets(&["src/a.rs", "src/b.rs"]);
        let good = "=== FILE: src/a.rs ===\na\n=== END FILE ===\n=== FILE: src/b.rs ===\nb\n=== END FILE ===\n";
        let blocks = resolve_model_files(good, &requested).unwrap();
        assert_eq!(blocks.len(), 2);

        let fenced = format!("```\n{good}```");
        assert!(resolve_model_files(&fenced, &requested).is_ok());

        let missing = "=== FILE: src/a.rs ===\na\n=== END FILE ===\n";
        assert!(resolve_model_files(missing, &requested).is_err());

        let extra = format!("{good}=== FILE: src/c.rs ===\nc\n=== END FILE ===\n");
        assert!(resolve_model_files(&extra, &requested).is_err());

        let duplicate = format!("{good}=== FILE: src/a.rs ===\na\n=== END FILE ===\n");
        assert!(resolve_model_files(&duplicate, &requested).is_err());

        let traversal = "=== FILE: ../escape.rs ===\na\n=== END FILE ===\n=== FILE: src/b.rs ===\nb\n=== END FILE ===\n";
        assert!(resolve_model_files(traversal, &requested).is_err());

        let plain = "just one file";
        assert!(resolve_model_files(plain, &requested).is_err());
    }

    #[test]
    fn tail_lines_keeps_last_lines() {
        assert_eq!(tail_lines("a\nb\nc", 2), "b\nc");
        assert_eq!(tail_lines("a", 5), "a");
        assert_eq!(tail_lines("", 5), "");
    }
}
