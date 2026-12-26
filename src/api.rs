use anyhow::{Context, Result};
use std::{
    env,
    io::{BufRead, BufReader, Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream},
    time::Duration,
};
use uuid::Uuid;

use crate::{artifacts, config::FactoryConfig, storage::Store};

const MAX_HEADERS: usize = 16 * 1024;
const MAX_BODY: usize = 64 * 1024;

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
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
                if let Err(error) = handle(&mut stream, database, &token) {
                    eprintln!("[api] {error:#}");
                }
            }
            Err(error) => eprintln!("[api] accept failed: {error}"),
        }
    }
    Ok(())
}

fn handle(stream: &mut TcpStream, database: &std::path::Path, token: &str) -> Result<()> {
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
    let mut authorized = false;
    for line in headers.lines() {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(MAX_BODY + 1);
            }
            if name.eq_ignore_ascii_case("authorization") {
                authorized = value.trim().strip_prefix("Bearer ").is_some_and(|candidate| candidate == token);
            }
        }
    }
    if content_length > MAX_BODY { return respond(stream, 413, "text/plain", "body too large"); }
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
    if method == "GET" && path == "/health" {
        return json(stream, 200, &serde_json::json!({"ok":true,"service":"software-factory"}));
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

fn json(stream: &mut TcpStream, status: u16, value: &serde_json::Value) -> Result<()> {
    respond(stream, status, "application/json; charset=utf-8", &value.to_string())
}

fn respond(stream: &mut TcpStream, status: u16, content_type: &str, body: &str) -> Result<()> {
    let reason = match status {
        200 => "OK", 401 => "Unauthorized", 404 => "Not Found",
        413 => "Payload Too Large", 414 => "URI Too Long", 431 => "Request Header Fields Too Large",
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
<section class="panel"><div class="row"><label for="token">Operator token</label><input id="token" type="password" autocomplete="off" placeholder="Paste token printed by the service"></div><small>Required only for approve/reject actions. The token is held in this page's memory only.</small></section>
<h2>Projects</h2><section id="projects" class="panel">Loading…</section>
<h2>Tasks</h2><section id="tasks" class="panel">Loading…</section>
<h2>Plan approvals</h2><section id="plans" class="panel">Loading…</section>
<h2>Implementation reviews</h2><section id="reviews" class="panel">Loading…</section>\n<h2>Delivery approval</h2><section id="deliveries" class="panel">Loading…</section>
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
