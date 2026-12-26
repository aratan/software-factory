mod client;
mod config;
mod contracts;
mod runner;
use anyhow::{Context, Result};
use config::FactoryConfig;
use contracts::TaskSpec;
use runner::execute_task;
use std::{fs, path::Path};

fn main() -> Result<()> {
    let cfg = FactoryConfig::from_env()?;
    for dir in [&cfg.queue_dir, &cfg.done_dir, &cfg.failed_dir, &cfg.worktrees_dir] {
        fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut tickets = fs::read_dir(&cfg.queue_dir)?.filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("md"))
        .collect::<Vec<_>>();
    tickets.sort();
    if tickets.is_empty() { println!("Queue empty: {}", cfg.queue_dir.display()); return Ok(()); }

    for ticket in tickets {
        let task = match parse_ticket(&ticket) {
            Ok(task) => task,
            Err(error) => {
                eprintln!("[INVALID] {}: {error:#}", ticket.display());
                move_ticket(&ticket, &cfg.failed_dir)?;
                continue;
            }
        };
        match execute_task(&cfg, &task) {
            Ok(outcome) if outcome.success => {
                move_ticket(&ticket, &cfg.done_dir)?;
                println!("[OK] {} -> {} ({} attempt(s))", task.id, outcome.branch, outcome.attempts);
            }
            Ok(outcome) => {
                fs::write(cfg.failed_dir.join(format!("{}.log", task.id)), &outcome.last_error)?;
                move_ticket(&ticket, &cfg.failed_dir)?;
                eprintln!("[FAIL] {} after {} attempt(s); inspect {}", task.id, outcome.attempts, outcome.worktree_path.display());
            }
            Err(error) => {
                fs::write(cfg.failed_dir.join(format!("{}.log", task.id)), format!("{error:#}"))?;
                move_ticket(&ticket, &cfg.failed_dir)?;
                eprintln!("[ERROR] {}: {error:#}", task.id);
            }
        }
    }
    Ok(())
}
fn move_ticket(ticket: &Path, destination: &Path) -> Result<()> {
    let target = destination.join(ticket.file_name().context("ticket has no filename")?);
    if target.exists() { anyhow::bail!("refusing to overwrite {}", target.display()); }
    fs::rename(ticket, target)?;
    Ok(())
}
fn parse_ticket(path: &Path) -> Result<TaskSpec> {
    let content = fs::read_to_string(path)?;
    let id = path.file_stem().context("ticket has no stem")?.to_string_lossy().to_string();
    let mut target_file = None;
    let mut verify_cmd = vec!["cargo".into(), "test".into(), "--locked".into()];
    let mut objective = Vec::new();
    for line in content.lines() {
        if let Some(v) = line.strip_prefix("target:") { target_file = Some(v.trim().to_string()); }
        else if let Some(v) = line.strip_prefix("verify:") { verify_cmd = v.split_whitespace().map(str::to_string).collect(); }
        else { objective.push(line); }
    }
    let target_file = target_file.context("missing target: directive")?;
    if verify_cmd.is_empty() { anyhow::bail!("verify: directive cannot be empty"); }
    let objective = objective.join("\n").trim().to_string();
    if objective.is_empty() { anyhow::bail!("missing task objective"); }
    Ok(TaskSpec { id, target_file, objective, verify_cmd, max_attempts: 3 })
}
