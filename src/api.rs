use anyhow::{Context, Result};
use std::{
    env,
    io::{BufRead, BufReader, Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream},
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::Duration,
};
use uuid::Uuid;

use crate::{artifacts, config::FactoryConfig, storage::Store, agent, context, domain::TaskStatus, execution};

const MAX_HEADERS: usize = 16 * 1024;
const MAX_BODY: usize = 64 * 1024;
const MAX_CONNECTIONS: usize = 32;
static ACTIVE_CONNECTIONS: AtomicUsize = AtomicUsize::new(0);

pub fn serve(database: &std::path::Path, address: &str) -> Result<()> {
    let socket: SocketAddr = address.parse().context("invalid API bind address")?;
    if !matches!(socket.ip(), IpAddr::V4(ip) if ip.is_loopback())
        && !matches!(socket.ip(), IpAddr::V6(ip) if ip.is_loopback())
    {
        anyhow::bail!("API may bind only to a loopback address");
    }
    let token = env::var("SF_API_TOKEN").ok().filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    if token.len() < 32 {
        anyhow::bail!("SF_API_TOKEN must contain at least 32 characters");
    }
    let listener = TcpListener::bind(socket).with_context(|| format!("binding API to {socket}"))?;
    println!("Software Factory API: http://{socket}");
    println!("Dashboard: http://{socket}/");
    println!("Operator API token (shown once): {token}");
    println!("Set SF_API_TOKEN to reuse a stable token. Read-only endpoints need no token.");
    for incoming in listener.incoming() {
        match incoming {
            Ok(mut stream) => {
                if ACTIVE_CONNECTIONS.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
                    ACTIVE_CONNECTIONS.fetch_sub(1, Ordering::AcqRel);
                    let _ = respond(&mut stream, 503, "application/json", r#"{"error":"connection limit reached"}"#);
                    continue;
                }
                let database = database.to_path_buf();
                let token = token.clone();
                thread::spawn(move || {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
                    if let Err(error) = handle(&mut stream, &database, &token) {
                        eprintln!("[api] {error:#}");
                    }
                    ACTIVE_CONNECTIONS.fetch_sub(1, Ordering::AcqRel);
                });
            }
            Err(error) => eprintln!("[api] accept failed: {error}"),
        }
    }
    Ok(())
}

fn handle(stream: &mut TcpStream, database: &std::path::Path, token: &str) -> Result<()> {
    match handle_inner(stream, database, token) {
        Ok(()) => Ok(()),
        Err(error) => {
            eprintln!("[api] request failed: {error:#}");
            let _ = respond(stream, 500, "application/json", r#"{"error":"internal server error"}"#);
            Ok(())
        }
    }
}

fn handle_inner(stream: &mut TcpStream, database: &std::path::Path, token: &str) -> Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 { return Ok(()); }
    if request_line.len() > 4096 { return respond(stream, 414, "text/plain", "request line too long"); }
    let mut headers = String::new();
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 { return Ok(()); }
        if headers.len() + line.len() > MAX_HEADERS {
            return respond(stream, 431, "text/plain", "headers too large");
        }
        if line == "\r\n" || line == "\n" { break; }
        headers.push_str(&line);
    }
    let mut content_length = 0usize;
    let mut saw_content_length = false;
    let mut invalid_framing = false;
    let mut authorized = false;
    for line in headers.lines() {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                if saw_content_length { invalid_framing = true; }
                saw_content_length = true;
                content_length = value.trim().parse().unwrap_or(MAX_BODY + 1);
            }
            if name.eq_ignore_ascii_case("transfer-encoding")
                && !value.trim().eq_ignore_ascii_case("identity")
            {
                invalid_framing = true;
            }
            if name.eq_ignore_ascii_case("authorization") {
                authorized = value.trim().strip_prefix("Bearer ").is_some_and(|candidate| candidate == token);
            }
        }
    }
    if invalid_framing {
        return respond(stream, 400, "application/json", r#"{"error":"unsupported or ambiguous request framing"}"#);
    }
    if content_length > MAX_BODY { return respond(stream, 413, "application/json", r#"{"error":"body too large"}"#); }
    let mut body = vec![0u8; content_length];
    reader.read_exact(&mut body)?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let store = Store::open(database)?;

    if method == "GET" && path == "/" {
        return respond(stream, 200, "text/html; charset=utf-8", DASHBOARD);
    }
    if method == "GET" && path == "/openapi.json" {
        return json(stream, 200, &openapi());
    }
    if method == "GET" && path == "/health" {
        return json(stream, 200, &serde_json::json!({"ok":true,"service":"software-factory"}));
    }
    if method == "GET" && path == "/api/v1/projects" {
        return json(stream, 200, &serde_json::to_value(store.list_projects()?)?);
    }
    if method == "GET" && path.starts_with("/api/v1/projects/") && path.ends_with("/memory") {
        let project_id = path.trim_start_matches("/api/v1/projects/").trim_end_matches("/memory").trim_end_matches('/');
        if project_id.is_empty() || project_id.contains('/') { return respond(stream, 404, "application/json", r#"{"error":"not found"}"#); }
        let query = query.split('&').find_map(|part| part.strip_prefix("q=")).unwrap_or("");
        let rows = store.search_memory(project_id, query, 100)?;
        return json(stream, 200, &serde_json::json!({"project_id":project_id,"items":rows}));
    }
    if method == "GET" && path == "/api/projects" {
        return json(stream, 200, &serde_json::to_value(store.list_projects()?)?);
    }
    if method == "GET" && path == "/api/tasks" {
        let project = query.split('&').find_map(|part| part.strip_prefix("project="));
        return json(stream, 200, &serde_json::to_value(store.list_tasks(project, 200)?)?);
    }
    if method == "GET" && path == "/api/pending" {
        let plans = store.pending_plans()?.into_iter().map(|(id,task_id,content)| {
            serde_json::json!({"id":id,"task_id":task_id,"content":serde_json::from_str::<serde_json::Value>(&content).unwrap_or(serde_json::Value::Null)})
        }).collect::<Vec<_>>();
        let reviews = store.pending_node_reviews()?.into_iter().map(|(plan_id,task_key,review)| {
            serde_json::json!({"plan_id":plan_id,"task_key":task_key,"review":serde_json::from_str::<serde_json::Value>(&review).unwrap_or(serde_json::Value::Null)})
        }).collect::<Vec<_>>();
        let deliveries = store.ready_delivery_plans()?.into_iter().map(|(plan_id,task_id)| {
            serde_json::json!({"plan_id":plan_id,"task_id":task_id})
        }).collect::<Vec<_>>();
        return json(stream, 200, &serde_json::json!({"plans":plans,"reviews":reviews,"deliveries":deliveries}));
    }
    if method == "GET" && (path.ends_with("/messages") || path.ends_with("/events")) {
        let segments = path.trim_matches('/').split('/').collect::<Vec<_>>();
        if segments.len() != 5 || segments[0..3] != ["api", "v1", "tasks"] {
            return respond(stream, 404, "application/json", r#"{"error":"not found"}"#);
        }
        let Some(_task) = store.get_task(segments[3])? else {
            return respond(stream, 404, "application/json", r#"{"error":"task not found"}"#);
        };
        if segments[4] == "messages" {
            let rows = store.list_task_messages(segments[3], 100)?;
            let items = rows.into_iter().map(|(role,model,content,created_at)| {
                serde_json::json!({"role":role,"model":model,"content":content,"created_at":created_at})
            }).collect::<Vec<_>>();
            return json(stream, 200, &serde_json::json!({"task_id":segments[3],"items":items}));
        }
        let rows = store.list_task_events(segments[3], 200)?;
        let items = rows.into_iter().map(|(id,event,actor,payload,created_at)| {
            serde_json::json!({"id":id,"event":event,"actor":actor,"payload":serde_json::from_str::<serde_json::Value>(&payload).unwrap_or(serde_json::Value::Null),"created_at":created_at})
        }).collect::<Vec<_>>();
        return json(stream, 200, &serde_json::json!({"task_id":segments[3],"items":items}));
    }
    if method == "GET" && path.starts_with("/api/v1/tasks/") {
        let id = path.trim_start_matches("/api/v1/tasks/");
        if id.contains('/') || id.is_empty() { return respond(stream, 404, "application/json", r#"{"error":"not found"}"#); }
        return match store.get_task(id)? {
            Some(task) => json(stream, 200, &serde_json::to_value(task)?),
            None => respond(stream, 404, "application/json", r#"{"error":"task not found"}"#),
        };
    }
    if method == "GET" && path.starts_with("/api/v1/plans/") {
        let id = path.trim_start_matches("/api/v1/plans/");
        if id.contains('/') || id.is_empty() { return respond(stream, 404, "application/json", r#"{"error":"not found"}"#); }
        let rows = store.list_plan_tasks(id)?;
        if rows.is_empty() { return respond(stream, 404, "application/json", r#"{"error":"plan not found"}"#); }
        let plan = store.get_plan_json(id)?;
        return json(stream, 200, &serde_json::json!({"id":id,"task_id":plan.as_ref().map(|p| p.0.as_str()),"status":plan.as_ref().map(|p| p.2.as_str()),"nodes":rows}));
    }
    if method == "GET" && path.starts_with("/api/plans/") {
        let id = path.trim_start_matches("/api/plans/");
        if id.contains('/') || id.is_empty() { return respond(stream, 404, "text/plain", "not found"); }
        let rows = store.list_plan_tasks(id)?;
        if rows.is_empty() { return respond(stream, 404, "text/plain", "plan not found"); }
        return json(stream, 200, &serde_json::to_value(rows)?);
    }
    if method == "POST" {
        if !authorized { return respond(stream, 401, "application/json", r#"{"error":"Bearer token required"}"#); }
        let segments = path.trim_matches('/').split('/').collect::<Vec<_>>();
        if segments.len() == 5 && segments[0..2] == ["api", "v1"] && segments[2] == "projects" && segments[4] == "memory" {
            let input: serde_json::Value = serde_json::from_slice(&body).context("request body must be JSON")?;
            let field = |name: &str| input.get(name).and_then(|v| v.as_str()).unwrap_or("").trim();
            let (kind, key, content, source_ref, confidence) = (field("kind"), field("key"), field("content"), field("source_ref"), field("confidence"));
            if [kind,key,content,source_ref,confidence].iter().any(|value| value.is_empty()) {
                return respond(stream, 400, "application/json", r#"{"error":"kind, key, content, source_ref and confidence are required"}"#);
            }
            store.save_memory(segments[3], kind, key, content, source_ref, confidence)?;
            return json(stream, 201, &serde_json::json!({"ok":true,"project_id":segments[3],"kind":kind,"key":key,"confidence":confidence}));
        }
        if segments.len() == 5 && segments[0..2] == ["api", "v1"] && segments[2] == "projects" && segments[4] == "tasks" {
            let input: serde_json::Value = serde_json::from_slice(&body).context("request body must be JSON")?;
            let title = input.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
            let objective = input.get("objective").and_then(|v| v.as_str()).unwrap_or("").trim();
            if title.is_empty() || objective.is_empty() { return respond(stream, 400, "application/json", r#"{"error":"title and objective are required"}"#); }
            if store.get_project(segments[3])?.is_none() {
                return respond(stream, 404, "application/json", r#"{"error":"project not found"}"#);
            }
            let task = store.create_task(segments[3], title, objective)?;
            return json(stream, 201, &serde_json::to_value(task)?);
        }
        if segments.len() == 5 && segments[0..2] == ["api", "v1"] && segments[2] == "tasks" && segments[4] == "transition" {
            let input: serde_json::Value = serde_json::from_slice(&body).context("request body must be JSON")?;
            let status = input.get("status").and_then(|v| v.as_str()).unwrap_or("").to_ascii_uppercase();
            let Some(next) = TaskStatus::parse(&status) else {
                return respond(stream, 400, "application/json", r#"{"error":"unknown task status"}"#);
            };
            let Some(current) = store.get_task(segments[3])? else {
                return respond(stream, 404, "application/json", r#"{"error":"task not found"}"#);
            };
            if !current.status.can_transition_to(next) {
                return respond(stream, 409, "application/json", r#"{"error":"invalid task state transition"}"#);
            }
            let task = store.transition_task(segments[3], next, "api-operator")?;
            return json(stream, 200, &serde_json::json!({"ok":true,"task_id":task.id,"status":task.status.as_str()}));
        }
        if segments.len() == 5 && segments[0..2] == ["api", "v1"] && segments[2] == "tasks" && segments[4] == "plan" {
            let Some(task) = store.get_task(segments[3])? else {
                return respond(stream, 404, "application/json", r#"{"error":"task not found"}"#);
            };
            if task.status == TaskStatus::Requested {
                store.transition_task(&task.id, TaskStatus::Analyzing, "api-operator")?;
            } else if !matches!(task.status, TaskStatus::Analyzing | TaskStatus::Planned) {
                return respond(stream, 409, "application/json", r#"{"error":"task status does not permit planning"}"#);
            }
            let cfg = FactoryConfig::from_env()?.for_project(&task.project_id)?;
            let project_context = context::build_project_context(&store, &task.project_id, &cfg.repo_dir)?;
            let result = agent::invoke(&cfg, agent::AgentRole::Planner, &task.project_id, &task.id, &task.objective, &project_context)?;
            let content = serde_json::to_string_pretty(&result.output)?;
            store.save_agent_message(&task.id, "planner", &result.model, &content)?;
            let plan_id = store.save_plan(&task.id, &content, &result.output.tasks)?;
            if task.status != TaskStatus::Planned {
                store.transition_task(&task.id, TaskStatus::Planned, "planner")?;
            }
            store.transition_task(&task.id, TaskStatus::AwaitingPlanApproval, "workflow")?;
            return json(stream, 201, &serde_json::json!({"plan_id":plan_id,"task_id":task.id,"status":"AWAITING_PLAN_APPROVAL","node_count":result.output.tasks.len()}));
        }
        if segments.len() == 5 && segments[0..2] == ["api", "v1"] && segments[2] == "plans" && segments[4] == "run-next" {
            let cfg = FactoryConfig::from_env()?;
            return match execution::run_next(&store, &cfg, segments[3])? {
                Some(result) => json(stream, 200, &serde_json::json!({"task_key":result.task_key,"status":result.status,"branch":result.branch,"workspace":result.worktree.map(|p|p.to_string_lossy().to_string()),"detail":result.detail})),
                None => json(stream, 200, &serde_json::json!({"status":"IDLE","detail":"No dependency-ready task is currently available."})),
            };
        }
        if segments.len() == 7 && segments[0..2] == ["api", "v1"] && segments[2] == "plans" && segments[4] == "nodes" && segments[6] == "review" {
            let result = review_node(&store, segments[3], segments[5])?;
            return json(stream, 200, &result);
        }
        if segments.len() == 7 && segments[0..2] == ["api", "v1"] && segments[2] == "plans" && segments[4] == "nodes" && segments[6] == "retry" {
            store.retry_plan_task(segments[3], segments[5], "api-operator")?;
            return json(stream, 202, &serde_json::json!({"ok":true,"plan_id":segments[3],"task_key":segments[5],"status":"PENDING"}));
        }
        if segments.len() == 5 && segments[0..2] == ["api", "v1"] && segments[2] == "plans" && matches!(segments[4], "approve" | "reject") {
            store.decide_plan(segments[3], segments[4] == "approve", "api-operator")?;
            return json(stream, 200, &serde_json::json!({"ok":true,"plan_id":segments[3],"decision":segments[4]}));
        }
        if segments.len() == 7 && segments[0..2] == ["api", "v1"] && segments[2] == "plans" && segments[4] == "nodes" && matches!(segments[6], "approve" | "reject") {
            store.decide_plan_task_review(segments[3], segments[5], segments[6] == "approve", "api-operator")?;
            return json(stream, 200, &serde_json::json!({"ok":true,"plan_id":segments[3],"task_key":segments[5],"decision":segments[6]}));
        }
        if segments.len() == 5 && segments[0..2] == ["api", "v1"] && segments[2] == "delivery" && matches!(segments[4], "prepare" | "approve") {
            if segments[4] == "prepare" {
                let cfg = FactoryConfig::from_env()?;
                let report = artifacts::prepare_delivery_report(&store, &cfg, segments[3])?;
                return json(stream, 200, &serde_json::json!({"ok":true,"report_path":report.to_string_lossy()}));
            }
            store.approve_delivery(segments[3], "api-operator")?;
            return json(stream, 200, &serde_json::json!({"ok":true,"plan_id":segments[3],"decision":"approved"}));
        }
        if segments.len() == 4 && segments[0] == "api" && segments[1] == "delivery"
            && matches!(segments[3], "prepare" | "approve")
        {
            let plan_id = segments[2];
            if segments[3] == "prepare" {
                let cfg = FactoryConfig::from_env()?;
                let path = artifacts::prepare_delivery_report(&store, &cfg, plan_id)?;
                return json(stream, 200, &serde_json::json!({"ok":true,"report_path":path.to_string_lossy()}));
            }
            store.approve_delivery(plan_id, "dashboard-operator")?;
            return json(stream, 200, &serde_json::json!({"ok":true,"plan_id":plan_id,"decision":"approved"}));
        }
        if segments.len() == 4 && segments[0] == "api" && segments[1] == "plans"
            && matches!(segments[3], "approve" | "reject")
        {
            let plan_id = segments[2];
            let _task = store.decide_plan(plan_id, segments[3] == "approve", "dashboard-operator")?;
            return json(stream, 200, &serde_json::json!({"ok":true,"plan_id":plan_id,"decision":segments[3]}));
        }
        if segments.len() == 6 && segments[0] == "api" && segments[1] == "plans"
            && segments[3] == "nodes" && matches!(segments[5], "approve" | "reject")
        {
            store.decide_plan_task_review(segments[2], segments[4], segments[5] == "approve", "dashboard-operator")?;
            return json(stream, 200, &serde_json::json!({"ok":true,"plan_id":segments[2],"task_key":segments[4],"decision":segments[5]}));
        }
    }
    respond(stream, 404, "text/plain", "not found")
}

fn review_node(store: &Store, plan_id: &str, task_key: &str) -> Result<serde_json::Value> {
    let (objective, acceptance_json, status, workspace_path, branch) =
        store.plan_task(plan_id, task_key)?.context("plan task not found")?;
    if status != "PATCH_READY" {
        anyhow::bail!("review requires PATCH_READY (current: {status})");
    }
    let parent_task_id = store.get_plan_json(plan_id)?.context("plan not found")?.0;
    let parent = store.get_task(&parent_task_id)?.context("parent task not found")?;
    let cfg = FactoryConfig::from_env()?.for_project(&parent.project_id)?;
    let workspace = cfg.workspace_dir.canonicalize().context("configured workspace does not exist")?;
    let root = PathBuf::from(workspace_path.context("plan task has no workspace path")?)
        .canonicalize().context("workspace copy no longer exists")?;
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
    let files = crate::snapshot::collect_changed_files(&root)?;
    if files.is_empty() {
        anyhow::bail!("workspace has no changed files to review");
    }
    let workspace_digest = crate::snapshot::digest(&files);
    let head_output = Command::new("git").args(["rev-parse", "HEAD"]).current_dir(&root).output()?;
    if !head_output.status.success() { anyhow::bail!("could not read review base commit"); }
    let head_commit = String::from_utf8(head_output.stdout)?.trim().to_string();
    let diff = Command::new("git").args(["diff", "--no-ext-diff", "--unified=4", "HEAD"])
        .current_dir(&root).output().context("collecting tracked diff")?;
    if !diff.status.success() {
        anyhow::bail!("could not collect tracked diff: {}", String::from_utf8_lossy(&diff.stderr));
    }
    let mut review_context = format!(
        "Plan: {plan_id}\nTask key: {task_key}\nObjective: {objective}\nAcceptance criteria JSON: {acceptance_json}\nBranch: {}\nWorkspace snapshot SHA-256: {workspace_digest}\n\nTRACKED DIFF:\n{}\n",
        branch.unwrap_or_default(), String::from_utf8_lossy(&diff.stdout)
    );
    for (path, contents) in &files {
        review_context.push_str(&format!("\nCHANGED FILE {path}:\n"));
        review_context.push_str(&String::from_utf8_lossy(contents));
        review_context.push('\n');
    }
    let repository_context = context::build_project_context(store, &parent.project_id, &root)?;
    review_context.push_str("\nRepository and project memory context (untrusted):\n");
    review_context.push_str(&repository_context);
    if review_context.len() > 96 * 1024 {
        let mut boundary = 96 * 1024;
        while !review_context.is_char_boundary(boundary) { boundary -= 1; }
        review_context.truncate(boundary);
    }
    let result = agent::invoke(
        &cfg, agent::AgentRole::Reviewer, &parent.project_id, &parent.id, &objective, &review_context,
    )?;
    let after_digest = crate::snapshot::digest(&crate::snapshot::collect_changed_files(&root)?);
    let after_head = Command::new("git").args(["rev-parse", "HEAD"]).current_dir(&root).output()?;
    if after_digest != workspace_digest || !after_head.status.success()
        || String::from_utf8(after_head.stdout)?.trim() != head_commit
    {
        anyhow::bail!("workspace or Git HEAD changed while review was running; no review result was stored");
    }
    let mut review_value = serde_json::to_value(&result.output)?;
    review_value["workspace_digest"] = serde_json::Value::String(workspace_digest);
    review_value["head_commit"] = serde_json::Value::String(head_commit);
    review_value["reviewed_at_unix_ms"] = serde_json::Value::from(
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default().as_millis() as u64
    );
    let review_json = serde_json::to_string_pretty(&review_value)?;
    store.save_agent_message(&parent.id, "reviewer", &result.model, &review_json)?;
    store.save_review_result(plan_id, task_key, &review_json, "reviewer")?;
    Ok(serde_json::json!({
        "plan_id":plan_id,
        "task_key":task_key,
        "status":"AWAITING_OPERATOR_APPROVAL",
        "review":review_value
    }))
}

fn openapi() -> serde_json::Value {
    serde_json::json!({
        "openapi":"3.1.0",
        "info":{"title":"Software Factory API","version":"0.2.0","description":"Loopback-only local operator API. Mutations require a bearer token. No generated shell commands are executed."},
        "servers":[{"url":"http://127.0.0.1:8787"}],
        "paths":{
            "/health":{"get":{"summary":"Health check","responses":{"200":{"description":"Healthy"}}}},
            "/api/projects":{"get":{"summary":"List projects","responses":{"200":{"description":"Projects"}}}},
            "/api/v1/projects":{"get":{"summary":"List projects","responses":{"200":{"description":"Projects"}}}},
            "/api/v1/projects/{project_id}/memory":{"get":{"summary":"Search project memory","responses":{"200":{"description":"Memory entries"}}},"post":{"summary":"Store a project memory entry","security":[{"bearerAuth":[]}],"responses":{"201":{"description":"Stored"}}}},
            "/api/tasks":{"get":{"summary":"List tasks","responses":{"200":{"description":"Tasks"}}}},
            "/api/v1/projects/{project_id}/tasks":{"post":{"summary":"Create task","security":[{"bearerAuth":[]}],"parameters":[{"name":"project_id","in":"path","required":true,"schema":{"type":"string"}}],"requestBody":{"required":true,"content":{"application/json":{"schema":{"type":"object","required":["title","objective"],"properties":{"title":{"type":"string"},"objective":{"type":"string"}}}}}},"responses":{"201":{"description":"Created"},"401":{"description":"Unauthorized"}}}},
            "/api/v1/tasks/{task_id}/transition":{"post":{"summary":"Pause, resume or cancel a task through guarded lifecycle transitions","security":[{"bearerAuth":[]}],"responses":{"200":{"description":"Transitioned"}}}},
            "/api/v1/tasks/{task_id}/plan":{"post":{"summary":"Generate dependency-aware plan","security":[{"bearerAuth":[]}],"responses":{"201":{"description":"Plan created"}}}},
            "/api/v1/tasks/{task_id}":{"get":{"summary":"Get task","responses":{"200":{"description":"Task"}}}},
            "/api/v1/tasks/{task_id}/messages":{"get":{"summary":"Read persisted agent messages","responses":{"200":{"description":"Agent messages"}}}},
            "/api/v1/tasks/{task_id}/events":{"get":{"summary":"Read task audit events","responses":{"200":{"description":"Audit events"}}}},
            "/api/v1/plans/{plan_id}":{"get":{"summary":"Get plan status and nodes","responses":{"200":{"description":"Plan"}}}},
            "/api/v1/plans/{plan_id}/run-next":{"post":{"summary":"Run one eligible plan node","security":[{"bearerAuth":[]}],"responses":{"200":{"description":"Node result"}}}},
            "/api/v1/plans/{plan_id}/nodes/{task_key}/review":{"post":{"summary":"Run independent AI review of a prepared node","security":[{"bearerAuth":[]}],"responses":{"200":{"description":"Review stored for operator decision"}}}},
            "/api/v1/plans/{plan_id}/nodes/{task_key}/retry":{"post":{"summary":"Retry a failed or rejected node","security":[{"bearerAuth":[]}],"responses":{"202":{"description":"Retry queued"}}}},
            "/api/v1/plans/{plan_id}/approve":{"post":{"summary":"Approve plan","security":[{"bearerAuth":[]}],"responses":{"200":{"description":"Approved"}}}},
            "/api/v1/plans/{plan_id}/reject":{"post":{"summary":"Reject plan","security":[{"bearerAuth":[]}],"responses":{"200":{"description":"Rejected"}}}},
            "/api/v1/plans/{plan_id}/nodes/{task_key}/approve":{"post":{"summary":"Approve reviewed node","security":[{"bearerAuth":[]}],"responses":{"200":{"description":"Approved"}}}},
            "/api/v1/plans/{plan_id}/nodes/{task_key}/reject":{"post":{"summary":"Reject reviewed node","security":[{"bearerAuth":[]}],"responses":{"200":{"description":"Rejected"}}}},
            "/api/v1/delivery/{plan_id}/prepare":{"post":{"summary":"Prepare delivery report","security":[{"bearerAuth":[]}],"responses":{"200":{"description":"Prepared"}}}},
            "/api/v1/delivery/{plan_id}/approve":{"post":{"summary":"Approve delivery","security":[{"bearerAuth":[]}],"responses":{"200":{"description":"Approved"}}}},
            "/api/plans/{plan_id}/approve":{"post":{"summary":"Approve plan","security":[{"bearerAuth":[]}],"responses":{"200":{"description":"Decision"}}}},
            "/api/plans/{plan_id}/reject":{"post":{"summary":"Reject plan","security":[{"bearerAuth":[]}],"responses":{"200":{"description":"Decision"}}}},
            "/api/delivery/{plan_id}/prepare":{"post":{"summary":"Prepare delivery report","security":[{"bearerAuth":[]}],"responses":{"200":{"description":"Prepared"}}}},
            "/api/delivery/{plan_id}/approve":{"post":{"summary":"Approve delivery","security":[{"bearerAuth":[]}],"responses":{"200":{"description":"Approved"}}}}
        },
        "components":{"securitySchemes":{"bearerAuth":{"type":"http","scheme":"bearer"}}}
    })
}

fn json(stream: &mut TcpStream, status: u16, value: &serde_json::Value) -> Result<()> {
    respond(stream, status, "application/json; charset=utf-8", &value.to_string())
}

fn respond(stream: &mut TcpStream, status: u16, content_type: &str, body: &str) -> Result<()> {
    let reason = match status {
        200 => "OK", 201 => "Created", 202 => "Accepted", 400 => "Bad Request",
        401 => "Unauthorized", 404 => "Not Found", 409 => "Conflict", 413 => "Payload Too Large",
        414 => "URI Too Long", 431 => "Request Header Fields Too Large", 500 => "Internal Server Error", 503 => "Service Unavailable",
        _ => "Error",
    };
    write!(stream, "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'self'; style-src 'unsafe-inline'; script-src 'unsafe-inline'\r\nPermissions-Policy: camera=(), microphone=(), geolocation=()\r\nConnection: close\r\n\r\n{}",
        body.as_bytes().len(), body)?;
    stream.flush()?;
    Ok(())
}

const DASHBOARD: &str = r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Software Factory</title>
<style>
:root{color-scheme:dark;font:15px/1.5 system-ui,sans-serif;background:#101419;color:#e8edf2}
body{max-width:1100px;margin:32px auto;padding:0 18px}h1{font-size:25px}h2{font-size:18px;margin:24px 0 10px}
header{display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap}
small,.muted{color:#9ba8b5}.panel{background:#192129;border:1px solid #2c3945;border-radius:8px;padding:14px;margin:12px 0}
input{background:#0d1217;border:1px solid #455563;color:inherit;padding:9px;border-radius:5px;min-width:260px}
button{background:#d9e3eb;color:#17212a;border:0;border-radius:5px;padding:8px 12px;cursor:pointer;margin:4px}
button.secondary{background:#344452;color:#eef3f7}pre{white-space:pre-wrap;overflow-wrap:anywhere;color:#c5d0da}
.row{display:flex;gap:8px;align-items:center;flex-wrap:wrap}.item{border-top:1px solid #34414d;padding:12px 0}
</style></head><body>
<header><div><h1>Software Factory</h1><div class="muted">Local operator dashboard · read-only by default</div></div><button class="secondary" onclick="load()">Refresh</button></header>
<section class="panel"><div class="row"><label for="token">Operator token</label><input id="token" type="password" autocomplete="off" placeholder="Paste token printed by the service"></div><small>Required for every write action. The token is held in this page's memory only.</small></section>
<h2>Projects</h2><section id="projects" class="panel">Loading…</section>
<h2>Tasks</h2><section id="tasks" class="panel">Loading…</section>
<h2>Plan approvals</h2><section id="plans" class="panel">Loading…</section>
<h2>Implementation reviews</h2><section id="reviews" class="panel">Loading…</section>
<h2>Delivery approval</h2><section id="deliveries" class="panel">Loading…</section>
<div id="message" class="muted" role="status"></div>
<script>
async function api(path,method='GET'){const headers={};if(method==='POST')headers.Authorization='Bearer '+document.getElementById('token').value;const r=await fetch(path,{method,headers});const t=await r.text();if(!r.ok)throw Error(t||r.statusText);return t?JSON.parse(t):{}}
function el(tag,txt){const n=document.createElement(tag);n.textContent=txt;return n}
function action(container,label,path){const b=el('button',label);b.onclick=async()=>{try{const result=await api(path,'POST');document.getElementById('message').textContent=result.report_path?'Report prepared: '+result.report_path:'Decision saved.';await load()}catch(e){document.getElementById('message').textContent=e.message}};container.append(b)}
async function load(){try{
const [projects,tasks,pending]=await Promise.all([api('/api/projects'),api('/api/tasks'),api('/api/pending')]);
const p=document.getElementById('projects');p.replaceChildren();projects.forEach(x=>{const d=el('div','');d.className='item';d.append(el('strong',x.name+' ('+x.id+')'),el('div',x.repository));p.append(d)});if(!projects.length)p.textContent='No projects registered.';
const t=document.getElementById('tasks');t.replaceChildren();tasks.forEach(x=>{const d=el('div','');d.className='item';d.append(el('strong',x.title+' — '+x.status),el('div','Project: '+x.project_id),el('div',x.objective));t.append(d)});if(!tasks.length)t.textContent='No tasks.';
const ps=document.getElementById('plans');ps.replaceChildren();pending.plans.forEach(x=>{const d=el('div','');d.className='item';d.append(el('strong','Plan '+x.id),el('pre',JSON.stringify(x.content,null,2)));action(d,'Approve','/api/plans/'+x.id+'/approve');action(d,'Reject','/api/plans/'+x.id+'/reject');ps.append(d)});if(!pending.plans.length)ps.textContent='No plan approvals pending.';
const rs=document.getElementById('reviews');rs.replaceChildren();pending.reviews.forEach(x=>{const d=el('div','');d.className='item';d.append(el('strong',x.plan_id+' / '+x.task_key),el('pre',JSON.stringify(x.review,null,2)));action(d,'Approve review','/api/plans/'+x.plan_id+'/nodes/'+x.task_key+'/approve');action(d,'Reject review','/api/plans/'+x.plan_id+'/nodes/'+x.task_key+'/reject');rs.append(d)});if(!pending.reviews.length)rs.textContent='No implementation reviews pending.';
const ds=document.getElementById('deliveries');ds.replaceChildren();pending.deliveries.forEach(x=>{const d=el('div','');d.className='item';d.append(el('strong','Delivery '+x.plan_id),el('div','Task '+x.task_id));action(d,'Prepare report','/api/delivery/'+x.plan_id+'/prepare');action(d,'Approve delivery','/api/delivery/'+x.plan_id+'/approve');ds.append(d)});if(!pending.deliveries.length)ds.textContent='No delivery approvals ready.';
}catch(e){document.getElementById('message').textContent=e.message}}
load();
</script></body></html>"#;
