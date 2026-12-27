mod agent;
mod artifacts;
mod api;
mod client;
mod config;
mod context;
mod domain;
mod execution;
mod github;
mod patch;
mod planning;
mod storage;
mod snapshot;

use anyhow::{Context, Result};
use config::FactoryConfig;
use std::{env, fs, path::PathBuf, process::Command};

fn main() -> Result<()> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.first().map(String::as_str) == Some("db") {
        return database_command(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("project") {
        return project_command(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("task") {
        return task_command(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("agent") {
        return agent_command(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("plan") {
        return plan_command(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("run") {
        return run_command(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("review") {
        return review_command(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("memory") {
        return memory_command(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("polystrata") {
        return polystrata_command(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("github") {
        return github_command(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("delivery") {
        return delivery_command(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("scheduler") {
        return scheduler_command(&args[1..]);
    }
    if args.first().map(String::as_str) == Some("serve") {
        let address = args.get(1).map(String::as_str).unwrap_or("127.0.0.1:8787");
        return api::serve(&database_path(), address);
    }

    println!("Software Factory operator CLI");
    println!("Commands: db, project, task, agent, plan, run, scheduler, review, memory, delivery, github, polystrata, serve");
    println!("No generated code or verification command is executed automatically.");
    Ok(())
}

fn database_path() -> PathBuf {
    let home = env::var_os("FACTORY_HOME").map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".factory"));
    home.join("software-factory.sqlite3")
}

fn open_store() -> Result<storage::Store> {
    storage::Store::open(&database_path())
}

fn database_command(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("init") => {
            let _store = open_store()?;
            println!("Database initialized: {}", database_path().display());
            Ok(())
        }
        Some("status") => {
            let store = open_store()?;
            println!("Database: {}", database_path().display());
            println!("Tasks: {}", store.task_count()?);
            Ok(())
        }
        _ => anyhow::bail!("usage: software-factory db <init|status>"),
    }
}

fn project_command(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("register") if args.len() >= 4 => {
            let repository = PathBuf::from(&args[3]).canonicalize()
                .with_context(|| format!("repository path does not exist: {}", args[3]))?;
            let root = Command::new("git").args(["rev-parse", "--show-toplevel"])
                .current_dir(&repository).output().context("could not run git rev-parse")?;
            if !root.status.success() {
                anyhow::bail!("project path is not inside a Git repository");
            }
            let git_root = PathBuf::from(String::from_utf8(root.stdout)?.trim()).canonicalize()?;
            if git_root != repository {
                anyhow::bail!("register the Git repository root, not a subdirectory: {}", git_root.display());
            }
            let branch = args.get(4).map(String::as_str).unwrap_or("main");
            let branch_check = Command::new("git").args(["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")])
                .current_dir(&repository).status().context("could not inspect default branch")?;
            if !branch_check.success() {
                anyhow::bail!("default branch does not exist locally: {branch}");
            }
            let store = open_store()?;
            let project = store.register_project(
                &args[1], &args[2], repository.to_str().context("repository path is not UTF-8")?, branch
            )?;
            let home = env::var_os("FACTORY_HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".factory"));
            let workspace_root = home.join("workspace");
            fs::create_dir_all(&workspace_root)?;
            let workspace_root = workspace_root.canonicalize()?;
            let projects_root = workspace_root.join("projects");
            fs::create_dir_all(&projects_root)?;
            let projects_root = projects_root.canonicalize()?;
            if !projects_root.starts_with(&workspace_root) {
                anyhow::bail!("projects directory resolves outside configured workspace");
            }
            let project_workspace = projects_root.join(&project.id);
            fs::create_dir_all(&project_workspace)?;
            let project_workspace = project_workspace.canonicalize()?;
            if !project_workspace.starts_with(&workspace_root) {
                anyhow::bail!("project workspace resolves outside configured workspace");
            }
            for name in ["tasks", "artifacts", "memory", "logs", "deliveries"] {
                let directory = project_workspace.join(name);
                fs::create_dir_all(&directory)?;
                if !directory.canonicalize()?.starts_with(&workspace_root) {
                    anyhow::bail!("project directory resolves outside configured workspace: {name}");
                }
            }
            println!("Registered project {} ({})", project.name, project.id);
            println!("Repository: {}", project.repository);
            println!("Workspace: {}", project_workspace.display());
            Ok(())
        }
        Some("list") if args.len() == 1 => {
            for project in open_store()?.list_projects()? {
                println!("{}\t{}\t{}\t{}", project.id, project.name, project.default_branch, project.repository);
            }
            Ok(())
        }
        Some("show") if args.len() == 2 => {
            let project = open_store()?.get_project(&args[1])?
                .with_context(|| format!("unknown project: {}", args[1]))?;
            println!("{} — {}", project.id, project.name);
            println!("Repository: {}", project.repository);
            println!("Default branch: {}", project.default_branch);
            let home = env::var_os("FACTORY_HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".factory"));
            println!("Workspace: {}", home.join("workspace").join("projects").join(&project.id).display());
            Ok(())
        }
        _ => anyhow::bail!("usage: software-factory project <register <id> <name> <repository> [default-branch]|list|show <id>>"),
    }
}

fn agent_command(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("roles") if args.len() == 1 => {
            for role in agent::AgentRole::ALL {
                println!("{}", role.as_str());
            }
            Ok(())
        }
        Some("run") if args.len() == 3 => {
            let role = agent::AgentRole::parse(&args[1])
                .context("unknown agent role; use 'agent roles'")?;
            let store = open_store()?;
            let task = store.get_task(&args[2])?.context("task not found")?;
            let cfg = FactoryConfig::from_env()?.for_project(&task.project_id)?;
            let context = context::build_project_context(&store, &task.project_id, &cfg.repo_dir)?;
            let result = agent::invoke(&cfg, role, &task.project_id, &task.id, &task.objective, &context)?;
            let serialized = serde_json::to_string_pretty(&result.output)?;
            store.save_agent_message(&task.id, role.as_str(), &result.model, &serialized)?;
            println!("Role: {}", role.as_str());
            println!("Model: {}", result.model);
            println!("{}", serialized);
            Ok(())
        }
        _ => anyhow::bail!("usage: software-factory agent <roles|run <role> <task-id>>"),
    }
}


fn plan_command(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("generate") if args.len() == 2 => {
            let store = open_store()?;
            let task = store.get_task(&args[1])?.context("task not found")?;
            if task.status == domain::TaskStatus::Requested {
                store.transition_task(&task.id, domain::TaskStatus::Analyzing, "operator")?;
            } else if !matches!(task.status, domain::TaskStatus::Analyzing | domain::TaskStatus::Planned) {
                anyhow::bail!("plan generation requires task status REQUESTED, ANALYZING or PLANNED");
            }
            let cfg = FactoryConfig::from_env()?.for_project(&task.project_id)?;
            let context = context::build_project_context(&store, &task.project_id, &cfg.repo_dir)?;
            let result = agent::invoke(
                &cfg, agent::AgentRole::Planner, &task.project_id, &task.id,
                &task.objective, &context,
            )?;
            let content = serde_json::to_string_pretty(&result.output)?;
            store.save_agent_message(&task.id, "planner", &result.model, &content)?;
            let plan_id = store.save_plan(&task.id, &content, &result.output.tasks)?;
            if task.status != domain::TaskStatus::Planned {
                store.transition_task(&task.id, domain::TaskStatus::Planned, "planner")?;
            }
            store.transition_task(&task.id, domain::TaskStatus::AwaitingPlanApproval, "workflow")?;
            println!("Plan: {plan_id}");
            println!("Tasks: {}", result.output.tasks.len());
            println!("Status: AWAITING_PLAN_APPROVAL");
            println!("Inspect with: software-factory plan show {plan_id}");
            Ok(())
        }
        Some("show") if args.len() == 2 => {
            let store = open_store()?;
            let (task_id, content, status) = store.get_plan_json(&args[1])?
                .context("plan not found")?;
            println!("Plan: {}", args[1]);
            println!("Task: {task_id}");
            println!("Status: {status}");
            println!("{content}");
            Ok(())
        }
        Some("approve") | Some("reject") if args.len() == 2 => {
            let approve = args[0] == "approve";
            let task = open_store()?.decide_plan(&args[1], approve, "operator")?;
            println!("Plan {}. Task {} -> {}", if approve { "approved" } else { "rejected" }, task.id, task.status.as_str());
            Ok(())
        }
        _ => anyhow::bail!("usage: software-factory plan <generate <task-id>|show <plan-id>|approve <plan-id>|reject <plan-id>>"),
    }
}



fn review_command(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("run") if args.len() == 3 => {
            let store = open_store()?;
            let plan_id = &args[1];
            let task_key = &args[2];
            let (objective, acceptance_json, status, worktree, branch) =
                store.plan_task(plan_id, task_key)?.context("plan task not found")?;
            if status != "PATCH_READY" {
                anyhow::bail!("review requires PATCH_READY (current: {status})");
            }
            let parent_task_id = store.get_plan_json(plan_id)?.context("plan not found")?.0;
            let parent = store.get_task(&parent_task_id)?.context("parent task not found")?;
            let cfg = FactoryConfig::from_env()?.for_project(&parent.project_id)?;
            let workspace = cfg.workspace_dir.canonicalize()
                .context("configured workspace does not exist")?;
            let root = PathBuf::from(worktree.context("plan task has no workspace path")?).canonicalize()
                .context("workspace copy no longer exists")?;
            if !root.starts_with(&workspace) {
                anyhow::bail!("review workspace is outside configured workspace");
            }
            let repository_root = Command::new("git").args(["rev-parse", "--show-toplevel"])
                .current_dir(&root).output().context("checking review repository root")?;
            if !repository_root.status.success()
                || PathBuf::from(String::from_utf8(repository_root.stdout)?.trim()).canonicalize()? != root
            {
                anyhow::bail!("review path is not the expected Git repository root");
            }
            let files = snapshot::collect_changed_files(&root)?;
            if files.is_empty() {
                anyhow::bail!("workspace has no changed files to review");
            }
            let workspace_digest = snapshot::digest(&files);
            let reviewed_head = Command::new("git").args(["rev-parse", "HEAD"])
                .current_dir(&root).output().context("reading review base commit")?;
            if !reviewed_head.status.success() { anyhow::bail!("could not read review base commit"); }
            let reviewed_head = String::from_utf8(reviewed_head.stdout)?.trim().to_string();
            let mut context = format!(
                "Plan: {plan_id}\nTask key: {task_key}\nObjective: {objective}\nAcceptance criteria JSON: {acceptance_json}\nBranch: {}\nWorkspace snapshot SHA-256: {workspace_digest}\n",
                branch.unwrap_or_default()
            );
            let diff = Command::new("git").args(["diff", "--no-ext-diff", "--unified=4", "HEAD"])
                .current_dir(&root).output().context("collecting tracked diff")?;
            if !diff.status.success() {
                anyhow::bail!("could not collect tracked diff: {}", String::from_utf8_lossy(&diff.stderr));
            }
            context.push_str("\nTRACKED DIFF:\n");
            context.push_str(&String::from_utf8_lossy(&diff.stdout));
            for (path, contents) in &files {
                if Command::new("git").args(["--literal-pathspecs", "ls-files", "--error-unmatch", "--", path])
                    .current_dir(&root).output().map(|output| output.status.success()).unwrap_or(false)
                {
                    continue;
                }
                context.push_str(&format!("\nNEW OR IGNORED FILE {path}:\n"));
                context.push_str(&String::from_utf8_lossy(contents));
                context.push('\n');
            }
            if context.len() > 64 * 1024 {
                let mut boundary = 64 * 1024;
                while !context.is_char_boundary(boundary) { boundary -= 1; }
                context.truncate(boundary);
            }
            let repository_context = context::build_project_context(&store, &parent.project_id, &root)?;
            context.push_str("\nRepository and project memory context (untrusted):\n");
            context.push_str(&repository_context);
            if context.len() > 96 * 1024 {
                let mut boundary = 96 * 1024;
                while !context.is_char_boundary(boundary) { boundary -= 1; }
                context.truncate(boundary);
            }
            let result = agent::invoke(&cfg, agent::AgentRole::Reviewer, &parent.project_id, &parent.id, &objective, &context)?;
            let after_review = snapshot::digest(&snapshot::collect_changed_files(&root)?);
            let after_head = Command::new("git").args(["rev-parse", "HEAD"]).current_dir(&root).output()?;
            if after_review != workspace_digest || !after_head.status.success()
                || String::from_utf8(after_head.stdout)?.trim() != reviewed_head
            {
                anyhow::bail!("workspace or Git HEAD changed while review was running; no review result was stored");
            }
            let mut review_value = serde_json::to_value(&result.output)?;
            review_value["workspace_digest"] = serde_json::Value::String(workspace_digest);
            review_value["head_commit"] = serde_json::Value::String(reviewed_head);
            review_value["reviewed_at_unix_ms"] = serde_json::Value::from(
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64
            );
            let review_json = serde_json::to_string_pretty(&review_value)?;
            store.save_agent_message(&parent.id, "reviewer", &result.model, &review_json)?;
            store.save_review_result(plan_id, task_key, &review_json, "reviewer")?;
            println!("Review stored: {plan_id}/{task_key}");
            println!("Findings: {}", result.output.findings.len());
            println!("Workspace SHA-256: {}", review_value["workspace_digest"].as_str().unwrap_or(""));
            println!("Status: AWAITING_OPERATOR_APPROVAL");
            println!("Inspect with: software-factory review show {plan_id} {task_key}");
            Ok(())
        }
        Some("show") if args.len() == 3 => {
            let review = open_store()?.plan_task_review(&args[1], &args[2])?
                .context("review not found")?;
            println!("{review}");
            Ok(())
        }
        Some("approve") | Some("reject") if args.len() == 3 => {
            let approve = args[0] == "approve";
            open_store()?.decide_plan_task_review(&args[1], &args[2], approve, "operator")?;
            println!("Plan node {} -> {}", args[2], if approve { "REVIEWED" } else { "REJECTED" });
            Ok(())
        }
        _ => anyhow::bail!("usage: software-factory review <run <plan-id> <task-key>|show <plan-id> <task-key>|approve <plan-id> <task-key>|reject <plan-id> <task-key>>"),
    }
}




fn polystrata_command(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("status") if args.len() == 1 => {
            let cfg = FactoryConfig::from_env()?;
            let models = client::models(&cfg.endpoint, cfg.api_key.as_deref())?;
            println!("Endpoint: {}", cfg.endpoint);
            println!("Requested model label: {}", cfg.model);
            let available = models.get("data").and_then(serde_json::Value::as_array)
                .context("PolyStrata /models response has no data array")?;
            let mut found = false;
            for model in available {
                let id = model.get("id").and_then(serde_json::Value::as_str).unwrap_or("<unknown>");
                println!("Available model: {id}");
                if id == cfg.model { found = true; }
            }
            println!("Requested label listed by server: {found}");
            println!("This does not independently verify loaded checkpoint or active LoRA adapters.");
            Ok(())
        }
        _ => anyhow::bail!("usage: software-factory polystrata status"),
    }
}

fn github_command(args: &[String]) -> Result<()> {
    let store = open_store()?;
    let cfg = FactoryConfig::from_env()?;
    match args.first().map(String::as_str) {
        Some("status") if args.len() == 2 => github::status(&store, &cfg, &args[1]),
        Some("push") if args.len() == 2 => github::push(&store, &cfg, &args[1]),
        Some("pr-create") if args.len() >= 3 => github::create_pull_request(&store, &cfg, &args[1], &args[2..].join(" ")),
        _ => anyhow::bail!("usage: software-factory github <status <plan-id>|push <plan-id>|pr-create <plan-id> <title...>>"),
    }
}

fn delivery_command(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("prepare") if args.len() == 2 => {
            let store = open_store()?;
            let cfg = FactoryConfig::from_env()?;
            let path = artifacts::prepare_delivery_report(&store, &cfg, &args[1])?;
            println!("Delivery report: {}", path.display());
            println!("SHA-256 and artifact metadata recorded. No repository integration or publication performed.");
            Ok(())
        }
        Some("approve") if args.len() == 2 => {
            open_store()?.approve_delivery(&args[1], "operator")?;
            println!("Delivery approved. Parent task marked COMPLETED; repository changes remain in workspace copies.");
            Ok(())
        }
        _ => anyhow::bail!("usage: software-factory delivery <prepare <plan-id>|approve <plan-id>>"),
    }
}

fn memory_command(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("put") if args.len() >= 7 => {
            open_store()?.save_memory(&args[1], &args[2], &args[3], &args[4], &args[5], &args[6])?;
            println!("Memory entry saved for project {}", args[1]);
            Ok(())
        }
        Some("search") if args.len() >= 3 => {
            let query = args[2..].join(" ");
            for (kind, key, content, source, confidence) in open_store()?.search_memory(&args[1], &query, 20)? {
                println!("[{confidence}] {kind}/{key} (source: {source})\n{content}\n");
            }
            Ok(())
        }
        _ => anyhow::bail!("usage: software-factory memory <put <project-id> <kind> <key> <content> <source-ref> <confidence>|search <project-id> <query...>>"),
    }
}

fn run_command(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("next") if args.len() == 2 => {
            let store = open_store()?;
            let cfg = FactoryConfig::from_env()?;
            match execution::run_next(&store, &cfg, &args[1])? {
                Some(result) => {
                    println!("Plan task: {}", result.task_key);
                    println!("Status: {}", result.status);
                    if let Some(branch) = result.branch { println!("Branch: {branch}"); }
                    if let Some(worktree) = result.worktree { println!("Worktree: {}", worktree.display()); }
                    println!("{}", result.detail);
                }
                None => println!("No dependency-ready plan task. Pending nodes may require predecessor review."),
            }
            Ok(())
        }
        Some("retry") if args.len() == 3 => {
            open_store()?.retry_plan_task(&args[1], &args[2], "operator")?;
            println!("Node {} reset to PENDING. A new workspace copy will be created on the next run.", args[2]);
            Ok(())
        }
        Some("recover") if args.len() == 1 || (args.len() == 2 && args[1] == "--force") => {
            let force = args.get(1).is_some_and(|value| value == "--force");
            let count = open_store()?.recover_interrupted_runs(force)?;
            println!("Interrupted executions marked BLOCKED: {count}");
            if force {
                println!("Forced recovery may have interrupted a live process.");
            } else {
                println!("Only runs older than 10 minutes were recovered. Use --force only after stopping all factory processes.");
            }
            println!("Workspace copies were retained; inspect them before any retry.");
            Ok(())
        }
        Some("status") if args.len() == 2 => {
            let store = open_store()?;
            let rows = store.list_plan_tasks(&args[1])?;
            if rows.is_empty() { anyhow::bail!("plan not found or contains no tasks"); }
            for (key, objective, status, worktree, branch) in rows {
                println!("{key}\t{status}\t{objective}");
                if let Some(branch) = branch { println!("  branch: {branch}"); }
                if let Some(path) = worktree { println!("  worktree: {path}"); }
            }
            Ok(())
        }
        _ => anyhow::bail!("usage: software-factory run <next <plan-id>|status <plan-id>|recover [--force]|retry <plan-id> <task-key>>"),
    }
}

fn scheduler_command(args: &[String]) -> Result<()> {
    if args.first().map(String::as_str) != Some("run") {
        anyhow::bail!("usage: software-factory scheduler run [--once] [--interval-secs N]");
    }
    let mut once = false;
    let mut interval = 5u64;
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--once" => once = true,
            "--interval-secs" if index + 1 < args.len() => {
                interval = args[index + 1].parse().context("invalid scheduler interval")?;
                index += 1;
            }
            other => anyhow::bail!("unknown scheduler option: {other}"),
        }
        index += 1;
    }
    if !(1..=3600).contains(&interval) {
        anyhow::bail!("scheduler interval must be between 1 and 3600 seconds");
    }
    let store = open_store()?;
    let cfg = FactoryConfig::from_env()?;
    let recovered = store.recover_interrupted_runs(false)?;
    println!("Scheduler started; interval={interval}s; once={once}; stale_runs_recovered={recovered}");
    loop {
        let plans = store.approved_plan_ids()?;
        let mut worked = false;
        for plan_id in plans {
            if let Some(result) = execution::run_next(&store, &cfg, &plan_id)? {
                worked = true;
                println!(
                    "[{}] plan={} node={} status={}",
                    chrono_free_timestamp(),
                    plan_id,
                    result.task_key,
                    result.status
                );
                println!("{}", result.detail);
            }
        }
        if once { break; }
        if !worked { std::thread::sleep(std::time::Duration::from_secs(interval)); }
    }
    Ok(())
}

fn chrono_free_timestamp() -> String {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default().as_secs().to_string()
}

fn task_command(args: &[String]) -> Result<()> {
    match args.first().map(String::as_str) {
        Some("create") if args.len() >= 4 => {
            let store = open_store()?;
            let task = store.create_task(&args[1], &args[2], &args[3..].join(" "))?;
            println!("Created task {} [{}] in project {}", task.id, task.status.as_str(), task.project_id);
            Ok(())
        }
        Some("show") if args.len() == 2 => {
            let store = open_store()?;
            match store.get_task(&args[1])? {
                Some(task) => {
                    println!("{} — {}", task.id, task.title);
                    println!("Project: {}", task.project_id);
                    println!("Status: {}", task.status.as_str());
                    println!("Objective: {}", task.objective);
                }
                None => anyhow::bail!("task not found: {}", args[1]),
            }
            Ok(())
        }
        Some("transition") if args.len() == 3 => {
            let next = domain::TaskStatus::parse(&args[2].to_ascii_uppercase())
                .context("unknown task status")?;
            let task = open_store()?.transition_task(&args[1], next, "operator")?;
            println!("Task {} -> {}", task.id, task.status.as_str());
            Ok(())
        }
        _ => anyhow::bail!("usage: software-factory task <create <project-id> <title> <objective...>|show <task-id>|transition <task-id> <STATUS>>"),
    }
}


