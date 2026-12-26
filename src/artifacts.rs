use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, fs, path::{Component, Path, PathBuf}, process::Command};
use uuid::Uuid;

use crate::{config::FactoryConfig, snapshot, storage::Store};

pub fn prepare_delivery_report(store: &Store, cfg: &FactoryConfig, plan_id: &str) -> Result<PathBuf> {
    let (task_id, plan_json, plan_status) = store.get_plan_json(plan_id)?
        .context("plan not found")?;
    if plan_status != "APPROVED" {
        bail!("delivery report requires an APPROVED plan (current: {plan_status})");
    }
    let task = store.get_task(&task_id)?.context("parent task not found")?;
    let rows = store.list_plan_tasks(plan_id)?;
    if rows.is_empty() || rows.iter().any(|row| row.2 != "REVIEWED") {
        bail!("delivery report requires every plan node to be REVIEWED");
    }
    if task.status.as_str() != "AWAITING_OPERATOR_APPROVAL" {
        bail!("delivery report requires parent task AWAITING_OPERATOR_APPROVAL (current: {})", task.status.as_str());
    }

    let project_cfg = cfg.for_project(&task.project_id)?;
    let (delivery_root, delivery_branch, delivery_commit) =
        assemble_delivery(store, &project_cfg, &task.project_id, plan_id)?;
    let workspace = cfg.workspace_dir.canonicalize()
        .context("workspace root does not exist")?;
    let projects_root = workspace.join("projects").canonicalize()?;
    if !projects_root.starts_with(&workspace) { bail!("projects directory resolves outside workspace"); }
    let project_root = projects_root.join(&task.project_id).canonicalize()?;
    if !project_root.starts_with(&workspace) { bail!("project directory resolves outside workspace"); }
    fs::create_dir_all(project_root.join("artifacts"))?;
    let artifact_dir = project_root.join("artifacts").canonicalize()?;
    if !artifact_dir.starts_with(&workspace) {
        bail!("artifact directory resolves outside workspace");
    }
    let delivery_name = delivery_root.file_name().and_then(|name| name.to_str())
        .context("delivery workspace has no valid name")?;
    let path = artifact_dir.join(format!("delivery-{delivery_name}.md"));
    if path.exists() {
        bail!("delivery report already exists; refusing to overwrite {}", path.display());
    }

    let mut report = String::new();
    report.push_str("# Software Factory delivery report\n\n");
    let delivery_relative = delivery_root.strip_prefix(&workspace)
        .context("delivery workspace is outside workspace root")?.to_string_lossy();
    report.push_str(&format!("- Plan: {plan_id}\n- Parent task: {task_id}\n- Project: {}\n- Generated: {}\n- Integrated workspace: {}\n- Delivery branch: {}\n- Local commit: {}\n\n",
        task.project_id, now_iso(), delivery_relative, delivery_branch, delivery_commit));
    let changed_files = git_output(&delivery_root, &["show", "--pretty=format:", "--name-only", "HEAD"])?;
    let diff_stat = git_output(&delivery_root, &["show", "--stat", "--oneline", "HEAD"])?;
    report.push_str("## Integrated change\n\n");
    report.push_str("Changed files:\n\n");
    for file in changed_files.lines().filter(|line| !line.trim().is_empty()) {
        report.push_str(&format!("- {file}\n"));
    }
    report.push_str("\nDiff summary:\n\n");
    report.push_str(&diff_stat);
    report.push_str("\n\n");
    report.push_str("## Plan summary\n\n");
    report.push_str(&format!("{}\n\n", serde_json::from_str::<serde_json::Value>(&plan_json)
        .map(|v| v.get("summary").and_then(|x| x.as_str()).unwrap_or("No summary supplied").to_string())
        .unwrap_or_else(|_| "Plan summary unavailable".into())));
    report.push_str("## Reviewed implementation nodes\n\n");
    for (key, objective, status, worktree, branch) in rows {
        let workspace_label = worktree.as_deref().and_then(|path| Path::new(path).strip_prefix(&workspace).ok())
            .map(|path| path.to_string_lossy().to_string()).unwrap_or_else(|| "not recorded".into());
        report.push_str(&format!("### {key}\n\n- Status: {status}\n- Objective: {objective}\n- Branch: {}\n- Workspace: {}\n\n",
            branch.unwrap_or_default(), workspace_label));
        if let Some(review) = store.plan_task_review(plan_id, &key)? {
            report.push_str("Reviewer output:\n\n");
            report.push_str(&review);
            report.push_str("\n\n");
        }
    }
    report.push_str("## Verification status\n\n");
    report.push_str("- Stage 1 implementation report only.\n- No test suite or generated command was executed by this report step.\n- Reviewer findings and operator decisions are recorded above; review is not a substitute for Stage 2 verification.\n- No source repository was modified, and no push, merge, deployment or publication was performed.\n");

    fs::write(&path, report.as_bytes()).with_context(|| format!("writing {}", path.display()))?;
    let digest = format!("{:x}", Sha256::digest(report.as_bytes()));
    store.record_artifact(&task.project_id, &task_id, "DELIVERY_COMMIT",
        delivery_root.to_str().context("delivery workspace path is not UTF-8")?, &delivery_commit)?;
    store.record_artifact(&task.project_id, &task_id, "DELIVERY_REPORT",
        path.to_str().context("artifact path is not UTF-8")?, &digest)?;
    Ok(path)
}


fn assemble_delivery(
    store: &Store,
    cfg: &FactoryConfig,
    project_id: &str,
    plan_id: &str,
) -> Result<(PathBuf, String, String)> {
    let workspace = cfg.workspace_dir.canonicalize()
        .context("workspace root does not exist")?;
    let projects_root = workspace.join("projects");
    fs::create_dir_all(&projects_root)?;
    let projects_root = projects_root.canonicalize()?;
    if !projects_root.starts_with(&workspace) { bail!("projects directory resolves outside workspace"); }
    let project_root = projects_root.join(project_id);
    fs::create_dir_all(&project_root)?;
    let project_root = project_root.canonicalize()?;
    if !project_root.starts_with(&workspace) { bail!("project directory resolves outside workspace"); }
    let deliveries = project_root.join("deliveries");
    fs::create_dir_all(&deliveries)?;
    let deliveries = deliveries.canonicalize()?;
    if !deliveries.starts_with(&workspace) { bail!("deliveries directory resolves outside workspace"); }
    let attempt_id = Uuid::new_v4().to_string();
    let destination = deliveries.join(format!("{plan_id}-{attempt_id}"));
    if destination.exists() {
        bail!("delivery workspace already exists; refusing to reuse it: {}", destination.display());
    }
    let source = cfg.repo_dir.canonicalize().context("registered source repository missing")?;
    let source_status = Command::new("git").args(["status", "--porcelain"]).current_dir(&source).output()?;
    if !source_status.status.success() { bail!("could not inspect source repository status"); }
    if !source_status.stdout.is_empty() {
        bail!("source repository has uncommitted changes; commit or stash them before assembling delivery");
    }
    let source_head = git_rev(&source, &["rev-parse", &cfg.default_branch])?;
    let source_text = source.to_str().context("source repository path is not UTF-8")?;
    let source_remote = Command::new("git").args(["remote", "get-url", "origin"])
        .current_dir(&source).output().ok()
        .filter(|output| output.status.success())
        .map(|output| sanitize_remote(String::from_utf8_lossy(&output.stdout).trim()))
        .filter(|remote| !remote.is_empty());
    let destination_text = destination.to_str().context("delivery path is not UTF-8")?;
    let clone = Command::new("git").args(["-c", "core.hooksPath=/dev/null", "clone", "--no-hardlinks", "--local", "--branch", &cfg.default_branch, "--", source_text, destination_text]).output()?;
    if !clone.status.success() {
        bail!("delivery clone failed: {}", String::from_utf8_lossy(&clone.stderr));
    }
    let root = destination.canonicalize()?;
    if !root.starts_with(&workspace) { bail!("delivery workspace escaped configured workspace"); }
    let branch = format!("factory/delivery/{plan_id}");
    let checkout = Command::new("git")
        .args(["-c", "core.hooksPath=/dev/null", "checkout", "-b", &branch])
        .current_dir(&root).output()?;
    if !checkout.status.success() {
        bail!("could not create delivery branch: {}", String::from_utf8_lossy(&checkout.stderr));
    }
    if let Some(remote) = source_remote {
        let set_remote = Command::new("git").args(["remote", "set-url", "origin", &remote]).current_dir(&root).output()?;
        if !set_remote.status.success() { bail!("could not configure original GitHub origin for delivery clone"); }
    } else {
        let _ = Command::new("git").args(["remote", "remove", "origin"]).current_dir(&root).output();
    }

    let nodes = store.ordered_reviewed_plan_tasks(plan_id)?;
    let mut merged: HashMap<String,(Vec<u8>,String)> = HashMap::new();
    for (task_key, _objective, worktree, _node_branch) in nodes {
        let ancestors = store.reviewed_ancestor_workspaces(plan_id, &task_key)?
            .into_iter().map(|(key,_)| key).collect::<std::collections::HashSet<_>>();
        let source_root = PathBuf::from(&worktree).canonicalize()
            .with_context(|| format!("reviewed workspace missing for {task_key}"))?;
        if !source_root.starts_with(&workspace) { bail!("reviewed task workspace is outside workspace"); }
        let task_base = git_rev(&source_root, &["merge-base", "HEAD", &source_head])?;
        if task_base != source_head {
            bail!("source branch changed during plan execution; task {task_key} does not share the current base {source_head}");
        }
        let changes = snapshot::collect_changed_files(&source_root)?;
        let review_json = store.plan_task_review(plan_id, &task_key)?
            .context("reviewed node has no persisted review record")?;
        let review: serde_json::Value = serde_json::from_str(&review_json)?;
        let expected = review.get("workspace_digest").and_then(serde_json::Value::as_str)
            .context("review record has no workspace digest; review the node again")?;
        let expected_head = review.get("head_commit").and_then(serde_json::Value::as_str)
            .context("review record has no Git HEAD binding; review the node again")?;
        let current_head = git_rev(&source_root, &["rev-parse", "HEAD"])?;
        if current_head != expected_head || snapshot::digest(&changes) != expected {
            bail!("reviewed workspace or Git HEAD changed after operator approval: {task_key}");
        }
        for (relative, bytes) in changes {
            if let Some((previous, origin)) = merged.get(&relative) {
                if previous != &bytes {
                    if ancestors.contains(origin) {
                        merged.insert(relative, (bytes, task_key.clone()));
                    } else {
                        bail!("conflicting reviewed tasks changed the same file without a dependency: {relative} ({origin}, {task_key})");
                    }
                }
            } else {
                merged.insert(relative, (bytes, task_key.clone()));
            }
        }
    }

    for (relative, (bytes, _origin)) in &merged {
        let target = safe_delivery_path(&root, relative)?;
        if let Some(parent) = target.parent() { fs::create_dir_all(parent)?; }
        let target = safe_delivery_path(&root, relative)?;
        fs::write(target, bytes)?;
    }

    if merged.is_empty() { bail!("reviewed plan produced no integrated changes"); }
    let mut add = Command::new("git");
    add.args(["--literal-pathspecs", "add", "-f", "--"]);
    for relative in merged.keys() { add.arg(relative); }
    let add = add.current_dir(&root).status()?;
    if !add.success() { bail!("git add failed in delivery workspace"); }
    let status = Command::new("git").args(["status", "--porcelain"]).current_dir(&root).output()?;
    if !status.status.success() || status.stdout.is_empty() {
        bail!("delivery workspace has no staged changes after adding reviewed outputs");
    }
    let author_name = git_rev(&source, &["config", "user.name"])?;
    let author_email = git_rev(&source, &["config", "user.email"])?;
    if author_name.trim().is_empty() || author_email.trim().is_empty() {
        bail!("configure git user.name and user.email before creating a publishable delivery commit");
    }
    let commit = Command::new("git")
        .args(["-c","core.hooksPath=/dev/null","-c","user.name",&author_name,"-c","user.email",&author_email,"commit","-m",&format!("Software Factory delivery {plan_id}")])
        .current_dir(&root).output()?;
    if !commit.status.success() {
        bail!("delivery commit failed: {}", String::from_utf8_lossy(&commit.stderr));
    }
    let revision = Command::new("git").args(["rev-parse","HEAD"]).current_dir(&root).output()?;
    if !revision.status.success() { bail!("could not read delivery commit SHA"); }
    let commit_sha = String::from_utf8(revision.stdout)?.trim().to_string();
    Ok((root, branch, commit_sha))
}




fn sanitize_remote(remote: &str) -> String {
    if let Some(rest) = remote.strip_prefix("https://") {
        let without_userinfo = rest.rsplit_once('@').map(|(_, host_path)| host_path).unwrap_or(rest);
        return format!("https://{without_userinfo}");
    }
    if let Some(rest) = remote.strip_prefix("http://") {
        let without_userinfo = rest.rsplit_once('@').map(|(_, host_path)| host_path).unwrap_or(rest);
        return format!("http://{without_userinfo}");
    }
    if let Some(rest) = remote.strip_prefix("ssh://") {
        let host_path = rest.rsplit_once('@').map(|(_, host_path)| host_path).unwrap_or(rest);
        return format!("ssh://git@{host_path}");
    }
    if let Some((_, host_path)) = remote.rsplit_once('@') {
        if host_path.starts_with("github.com:") {
            return format!("git@{host_path}");
        }
    }
    remote.to_string()
}


fn git_output(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git").args(args).current_dir(dir).output()?;
    if !output.status.success() {
        bail!("git {:?} failed: {}", args, String::from_utf8_lossy(&output.stderr));
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}

fn git_rev(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git").args(args).current_dir(dir).output()?;
    if !output.status.success() { bail!("git {:?} failed: {}", args, String::from_utf8_lossy(&output.stderr)); }
    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}

fn safe_delivery_path(root: &Path, relative: &str) -> Result<PathBuf> {
    let path = Path::new(relative);
    if relative.is_empty() || relative.chars().any(char::is_control)
        || relative == ".git" || relative.starts_with(".git/")
        || path.components().any(|part| !matches!(part, Component::Normal(_)))
    {
        bail!("invalid delivery output path: {relative}");
    }
    let root = root.canonicalize()?;
    let mut cursor = root.clone();
    for component in path.components() {
        let Component::Normal(part) = component else { bail!("invalid delivery path component"); };
        cursor.push(part);
        match fs::symlink_metadata(&cursor) {
            Ok(meta) if meta.file_type().is_symlink() => bail!("symlink in delivery destination: {relative}"),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    if !cursor.starts_with(&root) { bail!("delivery output escapes workspace"); }
    Ok(cursor)
}

fn now_iso() -> String {
    let seconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default().as_secs();
    format!("{seconds} (Unix seconds)")
}
