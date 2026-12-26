mod client;
mod config;
mod contracts;
mod runner;

use anyhow::{bail, Context, Result};
use client::OpenAiClient;
use config::{load_profile, FactoryConfig};
use contracts::{parse_ticket, validate_task, RunReport, TaskDefaults};
use runner::execute_task;
use std::{env, fs, path::Path, process::Command};

const ALLOW_PUSH_VAR: &str = "FACTORY_ALLOW_PUSH";

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let command = args.next();
    let cfg = FactoryConfig::from_env()?;
    match command.as_deref() {
        None => run_queue(&cfg),
        Some("approve") => approve(&cfg, args.next().as_deref()),
        Some("pr") => open_pr(&cfg, args.next().as_deref()),
        Some(other) => bail!(
            "unknown command '{other}'. Usage: software-factory [approve <task-id> | pr <task-id>]"
        ),
    }
}

fn run_queue(cfg: &FactoryConfig) -> Result<()> {
    for dir in [
        &cfg.queue_dir,
        &cfg.done_dir,
        &cfg.failed_dir,
        &cfg.worktrees_dir,
        &cfg.reports_dir,
    ] {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut tickets = fs::read_dir(&cfg.queue_dir)?
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
        .collect::<Vec<_>>();
    tickets.sort();
    if tickets.is_empty() {
        println!("Queue empty: {}", cfg.queue_dir.display());
        return Ok(());
    }

    let defaults = ticket_defaults(cfg)?;
    let model = OpenAiClient::new(
        cfg.endpoint.clone(),
        cfg.model.clone(),
        cfg.temperature,
        cfg.max_tokens,
        cfg.model_timeout_secs,
    );

    for ticket in tickets {
        let id = ticket
            .file_stem()
            .context("ticket has no stem")?
            .to_string_lossy()
            .to_string();
        let task = match fs::read_to_string(&ticket)
            .map_err(anyhow::Error::from)
            .and_then(|content| parse_ticket(&id, &content, &defaults))
            .and_then(|task| validate_task(&task).map(|_| task))
        {
            Ok(task) => task,
            Err(error) => {
                eprintln!("[INVALID] {}: {error:#}", ticket.display());
                write_report(
                    cfg,
                    &RunReport {
                        task_id: id.clone(),
                        status: "invalid",
                        attempts: 0,
                        branch: String::new(),
                        worktree: String::new(),
                        targets: Vec::new(),
                        verify_cmd: Vec::new(),
                        error: format!("{error:#}"),
                    },
                )?;
                move_ticket(&ticket, &cfg.failed_dir)?;
                continue;
            }
        };
        match execute_task(cfg, &task, &model) {
            Ok(outcome) if outcome.success => {
                write_report(
                    cfg,
                    &RunReport {
                        task_id: task.id.clone(),
                        status: "ready_for_review",
                        attempts: outcome.attempts,
                        branch: outcome.branch.clone(),
                        worktree: outcome.worktree_path.display().to_string(),
                        targets: task.target_files.clone(),
                        verify_cmd: task.verify_cmd.clone(),
                        error: String::new(),
                    },
                )?;
                move_ticket(&ticket, &cfg.done_dir)?;
                println!(
                    "[OK] {} -> {} ({} attempt(s)); review the diff, then run: software-factory approve {}",
                    task.id, outcome.branch, outcome.attempts, task.id
                );
            }
            Ok(outcome) => {
                fs::write(cfg.failed_dir.join(format!("{}.log", task.id)), &outcome.last_error)?;
                write_report(
                    cfg,
                    &RunReport {
                        task_id: task.id.clone(),
                        status: "failed",
                        attempts: outcome.attempts,
                        branch: outcome.branch.clone(),
                        worktree: outcome.worktree_path.display().to_string(),
                        targets: task.target_files.clone(),
                        verify_cmd: task.verify_cmd.clone(),
                        error: outcome.last_error.clone(),
                    },
                )?;
                move_ticket(&ticket, &cfg.failed_dir)?;
                eprintln!(
                    "[FAIL] {} after {} attempt(s); inspect {}",
                    task.id, outcome.attempts, outcome.worktree_path.display()
                );
            }
            Err(error) => {
                fs::write(cfg.failed_dir.join(format!("{}.log", task.id)), format!("{error:#}"))?;
                write_report(
                    cfg,
                    &RunReport {
                        task_id: task.id.clone(),
                        status: "error",
                        attempts: 0,
                        branch: format!("factory/{}", task.id),
                        worktree: cfg.worktrees_dir.join(&task.id).display().to_string(),
                        targets: task.target_files.clone(),
                        verify_cmd: task.verify_cmd.clone(),
                        error: format!("{error:#}"),
                    },
                )?;
                move_ticket(&ticket, &cfg.failed_dir)?;
                eprintln!("[ERROR] {}: {error:#}", task.id);
            }
        }
    }
    Ok(())
}

fn ticket_defaults(cfg: &FactoryConfig) -> Result<TaskDefaults> {
    let mut defaults = TaskDefaults::default();
    if let Some(profile) = load_profile(&cfg.repo_dir)? {
        if let Some(verify) = profile.verify {
            defaults.verify_cmd = verify;
        }
        if let Some(max_attempts) = profile.max_attempts {
            defaults.max_attempts = max_attempts;
        }
        if let Some(timeout_secs) = profile.timeout_secs {
            defaults.timeout_secs = timeout_secs;
        }
    }
    Ok(defaults)
}

fn write_report(cfg: &FactoryConfig, report: &RunReport) -> Result<()> {
    fs::create_dir_all(&cfg.reports_dir)?;
    let path = cfg.reports_dir.join(format!("{}.json", report.task_id));
    fs::write(&path, serde_json::to_string_pretty(report)?)
        .with_context(|| format!("writing report {}", path.display()))?;
    Ok(())
}

fn require_task_id<'a>(task_id: Option<&'a str>, usage: &str) -> Result<&'a str> {
    task_id.with_context(|| format!("usage: {usage}"))
}

fn approve(cfg: &FactoryConfig, task_id: Option<&str>) -> Result<()> {
    let id = require_task_id(task_id, "software-factory approve <task-id>")?;
    let repo = cfg
        .repo_dir
        .canonicalize()
        .with_context(|| format!("repository not found: {}", cfg.repo_dir.display()))?;
    ensure_clean_checkout(&repo)?;
    let branch = format!("factory/{id}");
    verify_branch_exists(&repo, &branch)?;
    let status = Command::new("git")
        .args(["merge", "--ff-only", &branch])
        .current_dir(&repo)
        .status()
        .context("could not start git")?;
    if !status.success() {
        bail!("fast-forward merge of {branch} failed; review and merge manually");
    }
    fs::create_dir_all(&cfg.reports_dir)?;
    fs::write(cfg.reports_dir.join(format!("{id}.approved")), format!("approved {branch}\n"))?;
    println!("[APPROVED] {branch} merged into {}", cfg.repo_dir.display());
    Ok(())
}

fn open_pr(cfg: &FactoryConfig, task_id: Option<&str>) -> Result<()> {
    let id = require_task_id(task_id, "software-factory pr <task-id>")?;
    if env::var(ALLOW_PUSH_VAR).as_deref() != Ok("1") {
        bail!("set {ALLOW_PUSH_VAR}=1 to allow pushing a task branch");
    }
    let marker = cfg.reports_dir.join(format!("{id}.approved"));
    if !marker.is_file() {
        bail!("task {id} is not approved; run 'software-factory approve {id}' first");
    }
    let repo = cfg
        .repo_dir
        .canonicalize()
        .with_context(|| format!("repository not found: {}", cfg.repo_dir.display()))?;
    let branch = format!("factory/{id}");
    verify_branch_exists(&repo, &branch)?;
    let status = Command::new("git")
        .args(["push", "origin", &branch])
        .current_dir(&repo)
        .status()
        .context("could not start git")?;
    if !status.success() {
        bail!("pushing {branch} failed");
    }
    let status = Command::new("gh")
        .args(["pr", "create", "--fill", "--head", &branch])
        .current_dir(&repo)
        .status()
        .context("could not start gh; install GitHub CLI to create pull requests")?;
    if !status.success() {
        bail!("gh pr create failed");
    }
    Ok(())
}

fn verify_branch_exists(repo: &Path, branch: &str) -> Result<()> {
    let reference = format!("refs/heads/{branch}");
    let status = Command::new("git")
        .args(["show-ref", "--verify", "--quiet", &reference])
        .current_dir(repo)
        .status()?;
    if !status.success() {
        bail!("task branch {branch} does not exist");
    }
    Ok(())
}

fn ensure_clean_checkout(repo: &Path) -> Result<()> {
    let output = Command::new("git").args(["status", "--porcelain"]).current_dir(repo).output()?;
    if !output.status.success() {
        bail!("could not inspect Git checkout status");
    }
    if !output.stdout.is_empty() {
        bail!("source checkout is dirty; commit or stash changes first");
    }
    Ok(())
}

fn move_ticket(ticket: &Path, destination: &Path) -> Result<()> {
    let target = destination.join(ticket.file_name().context("ticket has no filename")?);
    if target.exists() {
        bail!("refusing to overwrite {}", target.display());
    }
    fs::rename(ticket, target)?;
    Ok(())
}
