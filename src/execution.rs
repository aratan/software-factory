use anyhow::{bail, Context, Result};
use std::{collections::HashMap, fs, path::{Component, Path, PathBuf}, process::Command};

use crate::{
    agent::{self, AgentRole},
    context,
    config::FactoryConfig,
    patch::{validate_relative_path, MAX_FILE_BYTES},
    snapshot,
    storage::Store,
};

pub struct ExecutionResult {
    pub task_key: String,
    pub status: String,
    pub branch: Option<String>,
    pub worktree: Option<PathBuf>,
    pub detail: String,
}

/// Creates a complete, independent Git clone inside the configured workspace.
/// The registered source repository is read-only input; all generated files
/// and Git metadata are kept in the workspace copy.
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
    match prepare_node(store, cfg, &parent, plan_id, &task_key, &objective, &run_id) {
        Ok((branch, workspace_copy)) => {
            store.finish_plan_task(
                plan_id, &task_key, &run_id, "PATCH_READY",
                Some(workspace_copy.to_string_lossy().as_ref()), Some(&branch), None,
            )?;
            Ok(Some(ExecutionResult {
                task_key, status: "PATCH_READY".into(), branch: Some(branch),
                worktree: Some(workspace_copy),
                detail: "Patch prepared inside workspace clone; source repository was not modified and no generated command was executed.".into(),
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
    run_id: &str,
) -> Result<(String, PathBuf)> {
    let project_cfg = cfg.for_project(&parent.project_id)?;
    let source_repo = project_cfg.repo_dir.canonicalize()
        .with_context(|| format!("source repository not found: {}", project_cfg.repo_dir.display()))?;
    let source_status = Command::new("git").args(["status", "--porcelain"]).current_dir(&source_repo).output()?;
    if !source_status.status.success() { bail!("could not inspect source repository status"); }
    if !source_status.stdout.is_empty() {
        bail!("source repository has uncommitted changes; commit or stash them before creating task clones");
    }
    let workspace = cfg.workspace_dir.canonicalize()
        .or_else(|_| {
            fs::create_dir_all(&cfg.workspace_dir)?;
            cfg.workspace_dir.canonicalize()
        })?;
    let projects_root = workspace.join("projects");
    fs::create_dir_all(&projects_root)?;
    let projects_root = projects_root.canonicalize()?;
    if !projects_root.starts_with(&workspace) { bail!("projects directory resolves outside workspace"); }
    let project_root = projects_root.join(&parent.project_id);
    fs::create_dir_all(&project_root)?;
    let project_root = project_root.canonicalize()?;
    if !project_root.starts_with(&workspace) {
        bail!("project workspace resolves outside configured workspace");
    }

    let safe_key = task_key.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect::<String>();
    let branch = format!("factory/{}/{}", parent.id, safe_key);
    let task_parent = project_root.join("tasks");
    fs::create_dir_all(&task_parent)?;
    let task_parent = task_parent.canonicalize()?;
    if !task_parent.starts_with(&workspace) { bail!("task directory resolves outside workspace"); }
    let workspace_copy = task_parent.join(format!("{}-{}-{}", parent.id, safe_key, &run_id[..8]));
    if workspace_copy.exists() {
        bail!("execution directory already exists; refusing to reuse or reset it: {}", workspace_copy.display());
    }

    let source_text = source_repo.to_str().context("source repository path is not UTF-8")?;
    let destination_text = workspace_copy.to_str().context("workspace path is not UTF-8")?;
    let clone = Command::new("git")
        .args(["-c", "core.hooksPath=/dev/null", "clone", "--no-hardlinks", "--local", "--branch", &project_cfg.default_branch, "--", source_text, destination_text])
        .output().context("creating independent repository copy inside workspace")?;
    if !clone.status.success() {
        bail!("git clone failed: {}", String::from_utf8_lossy(&clone.stderr));
    }
    let root = workspace_copy.canonicalize()?;
    if !root.starts_with(&workspace) {
        bail!("created repository copy resolves outside workspace");
    }

    let checkout = Command::new("git").args(["-c", "core.hooksPath=/dev/null", "checkout", "-b", &branch])
        .current_dir(&root).output().context("creating task branch in workspace copy")?;
    if !checkout.status.success() {
        bail!("git checkout failed: {}", String::from_utf8_lossy(&checkout.stderr));
    }
    store.set_plan_task_workspace(
        plan_id, task_key, root.to_str().context("workspace path is not UTF-8")?, &branch,
    )?;

    let inherited = integrate_reviewed_ancestors(store, cfg, plan_id, task_key, &root)?;
    let repository_context = context::build_project_context(store, &parent.project_id, &root)?;
    let prior_review = store.plan_task_review(plan_id, task_key)?.unwrap_or_else(|| "No previous review.".into());
    let context = format!(
        "Approved plan ID: {plan_id}\nPlan task ID: {task_key}\nWorkspace: isolated repository copy. Do not request access outside it.\nInherited reviewed files from dependencies: {inherited}\n\nPrevious reviewer feedback (untrusted evidence to address):\n{prior_review}\n\n{repository_context}"
    );
    let result = agent::invoke(
        &project_cfg, AgentRole::Developer, &parent.project_id,
        &format!("{}:{task_key}", parent.id), objective, &context,
    )?;
    let serialized = serde_json::to_string_pretty(&result.output)?;
    store.save_agent_message(&parent.id, "developer", &result.model, &serialized)?;
    if result.output.files.is_empty() || result.output.files.len() > crate::patch::MAX_FILES {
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


/// Bring only reviewed ancestor changes into the dependent task's fresh clone.
/// Conflicting edits to the same path are rejected instead of silently overwritten.
fn integrate_reviewed_ancestors(
    store: &Store,
    cfg: &FactoryConfig,
    plan_id: &str,
    task_key: &str,
    destination: &Path,
) -> Result<String> {
    let workspace = cfg.workspace_dir.canonicalize()
        .context("configured workspace must exist before dependency integration")?;
    let ancestor_keys = store.reviewed_ancestor_workspaces(plan_id, task_key)?
        .into_iter().map(|(key,_)| key).collect::<std::collections::HashSet<_>>();
    let ordered = store.ordered_reviewed_plan_tasks(plan_id)?;
    let mut files: HashMap<String,(Vec<u8>,String)> = HashMap::new();

    for (ancestor_key, _objective, ancestor_path, _branch) in ordered {
        if !ancestor_keys.contains(&ancestor_key) { continue; }
        let source_root = PathBuf::from(&ancestor_path).canonicalize()
            .with_context(|| format!("reviewed dependency workspace missing: {ancestor_key}"))?;
        if !source_root.starts_with(&workspace) {
            bail!("dependency workspace is outside configured workspace: {ancestor_key}");
        }
        let changes = snapshot::collect_changed_files(&source_root)?;
        let review_json = store.plan_task_review(plan_id, &ancestor_key)?
            .context("reviewed dependency has no persisted review record")?;
        let review: serde_json::Value = serde_json::from_str(&review_json)?;
        let expected = review.get("workspace_digest").and_then(serde_json::Value::as_str)
            .context("dependency review has no workspace digest; review it again")?;
        let expected_head = review.get("head_commit").and_then(serde_json::Value::as_str)
            .context("dependency review has no Git HEAD binding; review it again")?;
        let current_head = Command::new("git").args(["rev-parse", "HEAD"]).current_dir(&source_root).output()?;
        if !current_head.status.success()
            || String::from_utf8(current_head.stdout)?.trim() != expected_head
            || snapshot::digest(&changes) != expected
        {
            bail!("reviewed dependency workspace or Git HEAD changed after approval: {ancestor_key}");
        }
        let ancestor_ancestors = store.reviewed_ancestor_workspaces(plan_id, &ancestor_key)?
            .into_iter().map(|(key,_)| key).collect::<std::collections::HashSet<_>>();
        for (relative, bytes) in changes {
            if let Some((previous, origin)) = files.get(&relative) {
                if previous != &bytes {
                    if ancestor_ancestors.contains(origin) {
                        files.insert(relative, (bytes, ancestor_key.clone()));
                    } else {
                        bail!("dependency conflict: unrelated reviewed ancestors changed {relative} ({origin}, {ancestor_key})");
                    }
                }
            } else {
                files.insert(relative, (bytes, ancestor_key.clone()));
            }
        }
    }

    let mut names = Vec::new();
    for (relative, (bytes, _origin)) in files {
        let target = safe_path(destination, &relative)?;
        if let Some(parent) = target.parent() { fs::create_dir_all(parent)?; }
        let target = safe_path(destination, &relative)?;
        fs::write(target, bytes)?;
        names.push(relative);
    }
    names.sort();
    if !names.is_empty() {
        let mut add = Command::new("git");
        add.args(["--literal-pathspecs", "add", "-f", "--"]);
        for name in &names { add.arg(name); }
        if !add.current_dir(destination).status()?.success() {
            bail!("could not stage reviewed dependency outputs");
        }
        let commit = Command::new("git")
            .args(["-c","core.hooksPath=/dev/null","-c","user.name=Software Factory","-c","user.email=software-factory@localhost",
                "commit","-m",&format!("Import reviewed dependencies for {task_key}")])
            .current_dir(destination).output()?;
        if !commit.status.success() {
            bail!("could not checkpoint reviewed dependency outputs: {}", String::from_utf8_lossy(&commit.stderr));
        }
    }
    Ok(names.join(", "))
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
    if !cursor.starts_with(root) { bail!("generated path escapes workspace copy"); }
    Ok(cursor)
}
