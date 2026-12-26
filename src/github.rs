use anyhow::{bail, Context, Result};
use std::{fs, path::PathBuf, process::Command};
use sha2::{Digest, Sha256};

use crate::{config::FactoryConfig, domain::TaskStatus, storage::Store};

pub fn status(store: &Store, cfg: &FactoryConfig, plan_id: &str) -> Result<()> {
    let (task, project_cfg, delivery) = approved_delivery(store, cfg, plan_id)?;
    let remote = Command::new("git").args(["remote", "get-url", "origin"])
        .current_dir(&delivery).output().context("reading delivery origin remote")?;
    if !remote.status.success() { bail!("delivery workspace has no origin remote"); }
    let remote_url = sanitize_remote(String::from_utf8_lossy(&remote.stdout).trim());
    println!("Project: {}", task.project_id);
    if !is_github_remote(&remote_url) {
        bail!("delivery origin is not a GitHub remote: {remote_url}");
    }
    println!("Remote: {remote_url}");
    println!("Branch: factory/delivery/{plan_id}");
    println!("Base: {}", project_cfg.default_branch);
    let auth = Command::new("gh").args(["auth", "status"]).output()
        .context("GitHub CLI 'gh' is required for authenticated GitHub operations")?;
    println!("GitHub CLI authentication: {}", if auth.status.success() { "available" } else { "not authenticated" });
    if !auth.status.success() {
        println!("{}", String::from_utf8_lossy(&auth.stderr));
    }
    Ok(())
}

pub fn push(store: &Store, cfg: &FactoryConfig, plan_id: &str) -> Result<()> {
    let (task, _project_cfg, delivery) = approved_delivery(store, cfg, plan_id)?;
    let remote_url = sanitize_remote(&git_output(&delivery, &["remote", "get-url", "origin"])?);
    if !is_github_remote(&remote_url) {
        bail!("origin is not a GitHub remote: {remote_url}");
    }
    let branch = format!("factory/delivery/{plan_id}");
    let output = Command::new("git").args(["push", "--set-upstream", "origin", &branch])
        .current_dir(&delivery).output().context("pushing approved delivery branch")?;
    if !output.status.success() {
        bail!("git push failed: {}", String::from_utf8_lossy(&output.stderr));
    }
    store.record_external_action(&task.project_id, &task.id, "GITHUB_BRANCH_PUSHED", "operator",
        &serde_json::json!({"plan_id":plan_id,"branch":branch,"remote":remote_url}).to_string())?;
    println!("Pushed {branch} to {remote_url}");
    Ok(())
}

pub fn create_pull_request(store: &Store, cfg: &FactoryConfig, plan_id: &str, title: &str) -> Result<()> {
    if title.trim().is_empty() || title.len() > 200 { bail!("PR title must contain 1–200 characters"); }
    let (task, project_cfg, delivery) = approved_delivery(store, cfg, plan_id)?;
    let branch = format!("factory/delivery/{plan_id}");
    let remote_url = git_output(&delivery, &["remote", "get-url", "origin"])?;
    if !is_github_remote(&remote_url) { bail!("origin is not a GitHub remote: {remote_url}"); }
    let pushed = Command::new("git")
        .args(["ls-remote", "--exit-code", "--heads", "origin", &format!("refs/heads/{branch}")])
        .current_dir(&delivery).output()?;
    if !pushed.status.success() {
        bail!("delivery branch is not visible on origin; run 'github push {plan_id}' first");
    }
    let (report, report_digest) = store.get_artifact(&task.id, "DELIVERY_REPORT")?
        .context("delivery report is missing")?;
    let report_path = PathBuf::from(report).canonicalize()?;
    if !report_path.starts_with(cfg.workspace_dir.canonicalize()?) {
        bail!("delivery report is outside configured workspace");
    }
    let expected_digest = report_digest.context("delivery report digest is missing")?;
    let report_bytes = fs::read(&report_path)?;
    let actual_digest = format!("{:x}", Sha256::digest(&report_bytes));
    if actual_digest != expected_digest { bail!("delivery report changed after approval"); }
    let output = Command::new("gh")
        .args(["pr","create","--head",&branch,"--base",&project_cfg.default_branch,
            "--title",title.trim(),"--body-file"])
        .arg(&report_path)
        .current_dir(&delivery).output()
        .context("creating GitHub pull request with gh CLI")?;
    if !output.status.success() {
        bail!("gh pr create failed: {}", String::from_utf8_lossy(&output.stderr));
    }
    let url = String::from_utf8_lossy(&output.stdout).trim().to_string();
    store.record_external_action(&task.project_id, &task.id, "GITHUB_PR_CREATED", "operator",
        &serde_json::json!({"plan_id":plan_id,"branch":branch,"url":url}).to_string())?;
    println!("Pull request: {url}");
    Ok(())
}

fn approved_delivery(store: &Store, cfg: &FactoryConfig, plan_id: &str) -> Result<(crate::domain::Task, FactoryConfig, PathBuf)> {
    let (task_id, _, status) = store.get_plan_json(plan_id)?.context("plan not found")?;
    if status != "APPROVED" { bail!("GitHub delivery requires an APPROVED plan"); }
    let task = store.get_task(&task_id)?.context("parent task not found")?;
    if task.status != TaskStatus::Completed {
        bail!("GitHub operations require explicit final delivery approval (task status: {})", task.status.as_str());
    }
    let project_cfg = cfg.for_project(&task.project_id)?;
    let (path, recorded_commit) = store.get_artifact(&task.id, "DELIVERY_COMMIT")?
        .context("integrated delivery workspace is missing")?;
    let delivery = PathBuf::from(path).canonicalize()?;
    let workspace = cfg.workspace_dir.canonicalize()?;
    if !delivery.starts_with(&workspace) { bail!("delivery workspace is outside configured workspace"); }
    let recorded_commit = recorded_commit.context("delivery commit digest is missing")?;
    let current_commit = git_output(&delivery, &["rev-parse", "HEAD"])?;
    if current_commit != recorded_commit {
        bail!("delivery workspace HEAD changed after approval; refusing GitHub action");
    }
    let current_branch = git_output(&delivery, &["branch", "--show-current"])?;
    if current_branch != format!("factory/delivery/{plan_id}") {
        bail!("delivery workspace is not on the expected delivery branch");
    }
    let source_remote = sanitize_remote(&git_output(&project_cfg.repo_dir, &["remote", "get-url", "origin"])?);
    let delivery_remote = sanitize_remote(&git_output(&delivery, &["remote", "get-url", "origin"])?);
    if source_remote != delivery_remote {
        bail!("delivery origin changed after assembly; expected {source_remote}, found {delivery_remote}");
    }
    Ok((task, project_cfg, delivery))
}


fn is_github_remote(remote: &str) -> bool {
    let candidate = if let Some(rest) = remote.strip_prefix("https://").or_else(|| remote.strip_prefix("http://")) {
        rest.rsplit_once('@').map(|(_, host_path)| host_path).unwrap_or(rest)
    } else if let Some(rest) = remote.strip_prefix("ssh://") {
        rest.rsplit_once('@').map(|(_, host_path)| host_path).unwrap_or(rest)
    } else if let Some((_, host_path)) = remote.rsplit_once('@') {
        host_path
    } else {
        return false;
    };
    candidate.split(['/', ':']).next() == Some("github.com")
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
        if host_path.starts_with("github.com:") { return format!("git@{host_path}"); }
    }
    remote.to_string()
}

fn git_output(dir: &std::path::Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git").args(args).current_dir(dir).output()?;
    if !output.status.success() { bail!("git {:?} failed: {}", args, String::from_utf8_lossy(&output.stderr)); }
    Ok(String::from_utf8(output.stdout)?.trim().to_string())
}
