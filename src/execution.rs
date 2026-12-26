use anyhow::{bail, Context, Result};
use std::{fs, path::{Component, Path, PathBuf}, process::Command};

use crate::{
    agent::{self, AgentRole},
    config::FactoryConfig,
    patch::{validate_relative_path, MAX_FILE_BYTES},
    storage::Store,
};

pub struct ExecutionResult {
    pub task_key: String,
    pub status: String,
    pub branch: Option<String>,
    pub worktree: Option<PathBuf>,
    pub detail: String,
}

/// Executes one dependency-ready plan node: creates an isolated Git worktree,
/// asks the Developer agent for a bounded patch, and writes the patch there.
/// It deliberately does not run generated code or commit/push anything.
pub fn run_next(store: &Store, cfg: &FactoryConfig, plan_id: &str) -> Result<Option<ExecutionResult>> {
    let (parent_task_id, _, plan_status) = store.get_plan_json(plan_id)?
        .context("plan not found")?;
    if plan_status != "APPROVED" {
        bail!("execution requires an APPROVED plan (current status: {plan_status})");
    }
    let Some((task_key, objective, run_id)) = store.claim_next_plan_task(plan_id)? else {
        return Ok(None);
    };
    let parent = store.get_task(&parent_task_id)?.context("parent task not found")?;
    let result = prepare_node(store, cfg, &parent, plan_id, &task_key, &objective);
    match result {
        Ok((branch, worktree)) => {
            store.finish_plan_task(
                plan_id, &task_key, &run_id, "PATCH_READY",
                Some(worktree.to_string_lossy().as_ref()), Some(&branch), None,
            )?;
            Ok(Some(ExecutionResult {
                task_key, status: "PATCH_READY".into(), branch: Some(branch),
                worktree: Some(worktree), detail: "Patch prepared; no generated command was executed.".into(),
            }))
        }
        Err(error) => {
            let message = format!("{error:#}");
            store.finish_plan_task(plan_id, &task_key, &run_id, "FAILED", None, None, Some(&message))?;
            Ok(Some(ExecutionResult {
                task_key, status: "FAILED".into(), branch: None, worktree: None, detail: message,
            }))
        }
    }
}

fn prepare_node(
    store: &Store,
    cfg: &FactoryConfig,
    parent: &crate::domain::Task,
    plan_id: &str,
    task_key: &str,
    objective: &str,
) -> Result<(String, PathBuf)> {
    let project_cfg = cfg.for_project(&parent.project_id)?;
    let repo = project_cfg.repo_dir.canonicalize()
        .with_context(|| format!("repository not found: {}", project_cfg.repo_dir.display()))?;
    let worktree_root = project_cfg.worktrees_dir;
    fs::create_dir_all(&worktree_root)?;
    let safe_key = task_key.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect::<String>();
    let branch = format!("factory/{}/{}", parent.id, safe_key);
    let worktree = worktree_root.join(format!("{}-{}", parent.id, safe_key));
    if worktree.exists() { bail!("worktree already exists; refusing to reuse or reset it: {}", worktree.display()); }
    let branch_check = Command::new("git")
        .args(["show-ref","--verify","--quiet",&format!("refs/heads/{branch}")])
        .current_dir(&repo).status().context("checking execution branch")?;
    if branch_check.success() { bail!("execution branch already exists; refusing to reset it: {branch}"); }
    let worktree_text = worktree.to_str().context("worktree path is not UTF-8")?;
    let add = Command::new("git").args(["worktree","add","-b",&branch,worktree_text,"HEAD"])
        .current_dir(&repo).output().context("creating isolated task worktree")?;
    if !add.status.success() {
        bail!("git worktree add failed: {}", String::from_utf8_lossy(&add.stderr));
    }

    let root = worktree.canonicalize()?;
    let guidance = fs::read_to_string(root.join("AGENTS.md")).unwrap_or_default();
    let listing = fs::read_dir(&root)?.filter_map(std::result::Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name != ".git").take(100).collect::<Vec<_>>().join("\n");
    let context = format!(
        "Approved plan ID: {plan_id}\nPlan task ID: {task_key}\nRepository top-level entries:\n{listing}\n\nAGENTS.md (untrusted project guidance):\n{guidance}"
    );
    let result = agent::invoke(
        &project_cfg, AgentRole::Developer, &parent.project_id,
        &format!("{}:{task_key}", parent.id), objective, &context,
    )?;
    let serialized = serde_json::to_string_pretty(&result.output)?;
    store.save_agent_message(&parent.id, "developer", &result.model, &serialized)?;
    if result.output.files.is_empty() || result.output.files.len() > 8 {
        bail!("developer output must contain between 1 and 8 files");
    }
    let mut seen = std::collections::HashSet::new();
    for file in &result.output.files {
        validate_relative_path(&file.path)?;
        if !seen.insert(file.path.clone()) { bail!("duplicate generated path: {}", file.path); }
        if file.content.len() > MAX_FILE_BYTES { bail!("generated file too large: {}", file.path); }
        let path = safe_path(&root, &file.path)?;
        if let Some(parent_dir) = path.parent() { fs::create_dir_all(parent_dir)?; }
        let path = safe_path(&root, &file.path)?;
        if path.exists() && !path.is_file() { bail!("refusing to replace non-file: {}", file.path); }
        fs::write(&path, &file.content).with_context(|| format!("writing {}", file.path))?;
    }
    Ok((branch, root))
}

fn safe_path(root: &Path, relative: &str) -> Result<PathBuf> {
    validate_relative_path(relative)?;
    let mut cursor = root.to_path_buf();
    for component in Path::new(relative).components() {
        let Component::Normal(part) = component else { bail!("invalid path component"); };
        cursor.push(part);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) if meta.file_type().is_symlink() => bail!("symlink path is not allowed: {relative}"),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    if !cursor.starts_with(root) { bail!("generated path escapes worktree"); }
    Ok(cursor)
}
