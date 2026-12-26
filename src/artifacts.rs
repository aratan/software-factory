use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::{fs, path::PathBuf};

use crate::{config::FactoryConfig, storage::Store};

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

    let workspace = cfg.workspace_dir.canonicalize()
        .context("workspace root does not exist")?;
    let project_root = workspace.join("projects").join(&task.project_id);
    fs::create_dir_all(project_root.join("artifacts"))?;
    let artifact_dir = project_root.join("artifacts").canonicalize()?;
    if !artifact_dir.starts_with(&workspace) {
        bail!("artifact directory resolves outside workspace");
    }
    let path = artifact_dir.join(format!("delivery-{plan_id}.md"));
    if path.exists() {
        bail!("delivery report already exists; refusing to overwrite {}", path.display());
    }

    let mut report = String::new();
    report.push_str("# Software Factory delivery report\n\n");
    report.push_str(&format!("- Plan: {plan_id}\n- Parent task: {task_id}\n- Project: {}\n- Generated: {}\n\n",
        task.project_id, now_iso()));
    report.push_str("## Plan summary\n\n");
    report.push_str(&format!("{}\n\n", serde_json::from_str::<serde_json::Value>(&plan_json)
        .map(|v| v.get("summary").and_then(|x| x.as_str()).unwrap_or("No summary supplied").to_string())
        .unwrap_or_else(|_| "Plan summary unavailable".into())));
    report.push_str("## Reviewed implementation nodes\n\n");
    for (key, objective, status, worktree, branch) in rows {
        report.push_str(&format!("### {key}\n\n- Status: {status}\n- Objective: {objective}\n- Branch: {}\n- Workspace: {}\n\n",
            branch.unwrap_or_default(), worktree.unwrap_or_default()));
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
    store.record_artifact(&task.project_id, &task_id, "DELIVERY_REPORT",
        path.to_str().context("artifact path is not UTF-8")?, &digest)?;
    Ok(path)
}

fn now_iso() -> String {
    let seconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default().as_secs();
    format!("{seconds} (Unix seconds)")
}
