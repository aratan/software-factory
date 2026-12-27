use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;
use uuid::Uuid;

use crate::{agent::PlannedTask, domain::{Project, Task, TaskStatus}, planning};

pub type PlanTaskRecord = (String, String, String, Option<String>, Option<String>);
pub type ReviewedPlanTaskRecord = (String, String, String, String);
pub type MemoryRecord = (String, String, String, String, String);
pub type PendingPlanRecord = (String, String, String);
pub type TaskMessageRecord = (String, String, String, i64);
pub type TaskAuditRecord = (i64, String, String, String, i64);

pub struct Store {
    connection: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating database directory {}", parent.display()))?;
        }
        let connection = Connection::open(path)
            .with_context(|| format!("opening database {}", path.display()))?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.pragma_update(None, "synchronous", 2i64)?;
        connection.busy_timeout(std::time::Duration::from_secs(10))?;
        let store = Self { connection };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<()> {
        let version: i64 = self.connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version > 4 {
            bail!("database schema version {version} is newer than this binary supports");
        }
        if version == 0 {
            let tx = self.connection.unchecked_transaction()?;
            tx.execute_batch(
                "CREATE TABLE projects (
                    id TEXT PRIMARY KEY NOT NULL,
                    name TEXT NOT NULL,
                    repository TEXT NOT NULL UNIQUE,
                    default_branch TEXT NOT NULL DEFAULT 'main',
                    created_at INTEGER NOT NULL
                );
                CREATE TABLE tasks (
                    id TEXT PRIMARY KEY NOT NULL,
                    project_id TEXT NOT NULL REFERENCES projects(id),
                    title TEXT NOT NULL,
                    objective TEXT NOT NULL,
                    status TEXT NOT NULL,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL
                );
                CREATE INDEX tasks_project_status ON tasks(project_id, status, created_at);
                CREATE TABLE plans (
                    id TEXT PRIMARY KEY NOT NULL,
                    task_id TEXT NOT NULL REFERENCES tasks(id),
                    content_json TEXT NOT NULL,
                    approved_at INTEGER,
                    created_at INTEGER NOT NULL
                );
                CREATE TABLE agent_messages (
                    id TEXT PRIMARY KEY NOT NULL,
                    task_id TEXT NOT NULL REFERENCES tasks(id),
                    role TEXT NOT NULL,
                    model TEXT NOT NULL,
                    prompt_version TEXT NOT NULL,
                    content TEXT NOT NULL,
                    created_at INTEGER NOT NULL
                );
                CREATE TABLE approvals (
                    id TEXT PRIMARY KEY NOT NULL,
                    task_id TEXT NOT NULL REFERENCES tasks(id),
                    kind TEXT NOT NULL,
                    decision TEXT NOT NULL,
                    actor TEXT NOT NULL,
                    details TEXT NOT NULL DEFAULT '',
                    created_at INTEGER NOT NULL
                );
                CREATE TABLE runs (
                    id TEXT PRIMARY KEY NOT NULL,
                    task_id TEXT NOT NULL REFERENCES tasks(id),
                    status TEXT NOT NULL,
                    branch TEXT,
                    worktree TEXT,
                    started_at INTEGER NOT NULL,
                    finished_at INTEGER
                );
                CREATE TABLE artifacts (
                    id TEXT PRIMARY KEY NOT NULL,
                    project_id TEXT NOT NULL REFERENCES projects(id),
                    task_id TEXT REFERENCES tasks(id),
                    kind TEXT NOT NULL,
                    path TEXT NOT NULL,
                    sha256 TEXT,
                    created_at INTEGER NOT NULL
                );
                CREATE TABLE audit_events (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    project_id TEXT REFERENCES projects(id),
                    task_id TEXT REFERENCES tasks(id),
                    event TEXT NOT NULL,
                    actor TEXT NOT NULL,
                    payload_json TEXT NOT NULL DEFAULT '{}',
                    created_at INTEGER NOT NULL
                );
                PRAGMA user_version = 1;"
            )?;
            tx.commit()?;
        }
        let current: i64 = self.connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if current == 1 {
            let tx = self.connection.unchecked_transaction()?;
            tx.execute_batch(
                "ALTER TABLE plans ADD COLUMN status TEXT NOT NULL DEFAULT 'PENDING';
                 CREATE TABLE plan_tasks (
                    plan_id TEXT NOT NULL REFERENCES plans(id) ON DELETE CASCADE,
                    task_key TEXT NOT NULL,
                    objective TEXT NOT NULL,
                    acceptance_json TEXT NOT NULL,
                    position INTEGER NOT NULL,
                    status TEXT NOT NULL DEFAULT 'PENDING',
                    PRIMARY KEY(plan_id, task_key)
                 );
                 CREATE TABLE plan_dependencies (
                    plan_id TEXT NOT NULL,
                    task_key TEXT NOT NULL,
                    depends_on TEXT NOT NULL,
                    PRIMARY KEY(plan_id, task_key, depends_on),
                    FOREIGN KEY(plan_id, task_key) REFERENCES plan_tasks(plan_id, task_key) ON DELETE CASCADE,
                    FOREIGN KEY(plan_id, depends_on) REFERENCES plan_tasks(plan_id, task_key) ON DELETE CASCADE
                 );
                 CREATE INDEX plan_tasks_order ON plan_tasks(plan_id, position);
                 PRAGMA user_version = 2;"
            )?;
            tx.commit()?;
        }
        let current: i64 = self.connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if current == 2 {
            let tx = self.connection.unchecked_transaction()?;
            tx.execute_batch(
                "ALTER TABLE plan_tasks ADD COLUMN worktree TEXT;
                 ALTER TABLE plan_tasks ADD COLUMN branch TEXT;
                 ALTER TABLE plan_tasks ADD COLUMN error TEXT;
                 ALTER TABLE runs ADD COLUMN plan_id TEXT REFERENCES plans(id);
                 ALTER TABLE runs ADD COLUMN plan_task_key TEXT;
                 ALTER TABLE runs ADD COLUMN error TEXT;
                 CREATE INDEX runs_plan_task ON runs(plan_id, plan_task_key);
                 PRAGMA user_version = 3;"
            )?;
            tx.commit()?;
        }
        let current: i64 = self.connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if current == 3 {
            let tx = self.connection.unchecked_transaction()?;
            tx.execute_batch(
                "ALTER TABLE plan_tasks ADD COLUMN review_json TEXT;
                 CREATE TABLE project_memory (
                    id TEXT PRIMARY KEY NOT NULL,
                    project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                    kind TEXT NOT NULL,
                    key TEXT NOT NULL,
                    content TEXT NOT NULL,
                    source_ref TEXT NOT NULL,
                    confidence TEXT NOT NULL DEFAULT 'unverified',
                    version INTEGER NOT NULL DEFAULT 1,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL,
                    UNIQUE(project_id, kind, key)
                 );
                 CREATE INDEX project_memory_lookup ON project_memory(project_id, kind, key);
                 PRAGMA user_version = 4;"
            )?;
            tx.commit()?;
        }
        Ok(())
    }

    pub fn register_project(&self, id: &str, name: &str, repository: &str, branch: &str) -> Result<Project> {
        validate_id(id)?;
        if name.trim().is_empty() || repository.trim().is_empty() || branch.trim().is_empty() {
            bail!("project name, repository and default branch are required");
        }
        let now = now_ms();
        self.connection.execute(
            "INSERT INTO projects(id,name,repository,default_branch,created_at) VALUES(?1,?2,?3,?4,?5)",
            params![id, name.trim(), repository, branch, now],
        ).with_context(|| format!("registering project {id}"))?;
        self.audit(Some(id), None, "PROJECT_REGISTERED", "operator", &format!(r#"{{"repository":{}}}"#, serde_json::to_string(repository)?))?;
        Ok(Project { id: id.into(), name: name.trim().into(), repository: repository.into(), default_branch: branch.into(), created_at: now })
    }

    pub fn get_project(&self, project_id: &str) -> Result<Option<Project>> {
        self.connection.query_row(
            "SELECT id,name,repository,default_branch,created_at FROM projects WHERE id=?1",
            [project_id],
            |row| Ok(Project {
                id: row.get(0)?, name: row.get(1)?, repository: row.get(2)?,
                default_branch: row.get(3)?, created_at: row.get(4)?,
            }),
        ).optional().map_err(Into::into)
    }

    pub fn list_projects(&self) -> Result<Vec<Project>> {
        let mut statement = self.connection.prepare(
            "SELECT id,name,repository,default_branch,created_at FROM projects ORDER BY id"
        )?;
        let rows = statement.query_map([], |row| Ok(Project {
            id: row.get(0)?, name: row.get(1)?, repository: row.get(2)?,
            default_branch: row.get(3)?, created_at: row.get(4)?,
        }))?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn create_task(&self, project_id: &str, title: &str, objective: &str) -> Result<Task> {
        if title.trim().is_empty() || objective.trim().is_empty() {
            bail!("task title and objective are required");
        }
        let exists: bool = self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM projects WHERE id=?1)", [project_id], |row| row.get(0)
        )?;
        if !exists { bail!("unknown project: {project_id}"); }
        let task = Task {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.into(),
            title: title.trim().into(),
            objective: objective.trim().into(),
            status: TaskStatus::Requested,
            created_at: now_ms(),
            updated_at: now_ms(),
        };
        self.connection.execute(
            "INSERT INTO tasks(id,project_id,title,objective,status,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![task.id, task.project_id, task.title, task.objective, task.status.as_str(), task.created_at, task.updated_at],
        )?;
        self.audit(Some(project_id), Some(&task.id), "TASK_CREATED", "operator", "{}")?;
        Ok(task)
    }

    pub fn transition_task(&self, task_id: &str, next: TaskStatus, actor: &str) -> Result<Task> {
        let task = self.get_task(task_id)?.context("task not found")?;
        if !task.status.can_transition_to(next) {
            bail!("invalid task transition: {} -> {}", task.status.as_str(), next.as_str());
        }
        if next == TaskStatus::Ready && matches!(task.status, TaskStatus::Planned | TaskStatus::AwaitingPlanApproval) {
            bail!("READY requires an approved persisted plan; use 'plan approve <plan-id>'");
        }
        let now = now_ms();
        let tx = self.connection.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE tasks SET status=?1, updated_at=?2 WHERE id=?3 AND status=?4",
            params![next.as_str(), now, task_id, task.status.as_str()],
        )?;
        if changed != 1 { bail!("task changed concurrently; reload before retrying"); }
        tx.execute(
            "INSERT INTO audit_events(project_id,task_id,event,actor,payload_json,created_at) VALUES(?1,?2,'TASK_STATUS_CHANGED',?3,?4,?5)",
            params![task.project_id, task_id, actor, format!(r#"{{"from":"{}","to":"{}"}}"#, task.status.as_str(), next.as_str()), now],
        )?;
        tx.commit()?;
        self.get_task(task_id)?.context("task disappeared after transition")
    }

    pub fn get_task(&self, task_id: &str) -> Result<Option<Task>> {
        self.connection.query_row(
            "SELECT id,project_id,title,objective,status,created_at,updated_at FROM tasks WHERE id=?1",
            [task_id],
            |row| {
                let status: String = row.get(4)?;
                let status = TaskStatus::parse(&status).ok_or_else(|| rusqlite::Error::InvalidColumnType(
                    4, "status".into(), rusqlite::types::Type::Text
                ))?;
                Ok(Task {
                    id: row.get(0)?, project_id: row.get(1)?, title: row.get(2)?,
                    objective: row.get(3)?, status, created_at: row.get(5)?, updated_at: row.get(6)?,
                })
            }
        ).optional().map_err(Into::into)
    }

    pub fn save_agent_message(&self, task_id: &str, role: &str, model: &str, content: &str) -> Result<()> {
        let task = self.get_task(task_id)?.context("task not found")?;
        self.connection.execute(
            "INSERT INTO agent_messages(id,task_id,role,model,prompt_version,content,created_at) VALUES(?1,?2,?3,?4,'v1',?5,?6)",
            params![Uuid::new_v4().to_string(), task_id, role, model, content, now_ms()],
        )?;
        self.audit(Some(&task.project_id), Some(task_id), "AGENT_MESSAGE_RECORDED", role, "{}")?;
        Ok(())
    }


    pub fn save_plan(&self, task_id: &str, content_json: &str, tasks: &[PlannedTask]) -> Result<String> {
        planning::validate(tasks)?;
        let task = self.get_task(task_id)?.context("task not found")?;
        if !matches!(task.status, TaskStatus::Requested | TaskStatus::Analyzing | TaskStatus::Planned) {
            bail!("plan generation requires a REQUESTED, ANALYZING or PLANNED task");
        }
        let plan_id = Uuid::new_v4().to_string();
        let now = now_ms();
        let tx = self.connection.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO plans(id,task_id,content_json,approved_at,created_at,status) VALUES(?1,?2,?3,NULL,?4,'PENDING')",
            params![plan_id, task_id, content_json, now],
        )?;
        for (position, item) in tasks.iter().enumerate() {
            tx.execute(
                "INSERT INTO plan_tasks(plan_id,task_key,objective,acceptance_json,position,status) VALUES(?1,?2,?3,?4,?5,'PENDING')",
                params![plan_id, item.id, item.objective, serde_json::to_string(&item.acceptance_criteria)?, position as i64],
            )?;
        }
        for item in tasks {
            for dependency in &item.depends_on {
                tx.execute(
                    "INSERT INTO plan_dependencies(plan_id,task_key,depends_on) VALUES(?1,?2,?3)",
                    params![plan_id, item.id, dependency],
                )?;
            }
        }
        tx.execute(
            "INSERT INTO audit_events(project_id,task_id,event,actor,payload_json,created_at) VALUES(?1,?2,'PLAN_CREATED','planner',?3,?4)",
            params![task.project_id, task_id, serde_json::json!({"plan_id":plan_id,"task_count":tasks.len()}).to_string(), now],
        )?;
        tx.commit()?;
        Ok(plan_id)
    }

    pub fn get_plan_json(&self, plan_id: &str) -> Result<Option<(String, String, String)>> {
        self.connection.query_row(
            "SELECT task_id, content_json, status FROM plans WHERE id=?1",
            [plan_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).optional().map_err(Into::into)
    }

    pub fn decide_plan(&self, plan_id: &str, approve: bool, actor: &str) -> Result<Task> {
        let tx = self.connection.unchecked_transaction()?;
        let (task_id, status): (String, String) = tx.query_row(
            "SELECT task_id,status FROM plans WHERE id=?1",
            [plan_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?.context("plan not found")?;
        if status != "PENDING" {
            bail!("plan is not pending (status: {status})");
        }
        let task = self.get_task(&task_id)?.context("task not found")?;
        if task.status != TaskStatus::AwaitingPlanApproval {
            bail!("task is not awaiting plan approval");
        }
        let decision = if approve { "APPROVED" } else { "REJECTED" };
        let next = if approve { TaskStatus::Ready } else { TaskStatus::Planned };
        let now = now_ms();
        tx.execute(
            "UPDATE plans SET status=?1, approved_at=?2 WHERE id=?3 AND status='PENDING'",
            params![decision, if approve { Some(now) } else { None }, plan_id],
        )?;
        tx.execute(
            "INSERT INTO approvals(id,task_id,kind,decision,actor,details,created_at) VALUES(?1,?2,'PLAN',?3,?4,?5,?6)",
            params![Uuid::new_v4().to_string(), task_id, decision, actor, plan_id, now],
        )?;
        let changed = tx.execute(
            "UPDATE tasks SET status=?1,updated_at=?2 WHERE id=?3 AND status='AWAITING_PLAN_APPROVAL'",
            params![next.as_str(), now, task_id],
        )?;
        if changed != 1 { bail!("task state changed concurrently; approval not applied"); }
        tx.execute(
            "INSERT INTO audit_events(project_id,task_id,event,actor,payload_json,created_at) VALUES(?1,?2,'PLAN_DECIDED',?3,?4,?5)",
            params![task.project_id, task_id, actor, serde_json::json!({"plan_id":plan_id,"decision":decision}).to_string(), now],
        )?;
        tx.commit()?;
        self.get_task(&task_id)?.context("task disappeared after plan decision")
    }


    pub fn plan_task(&self, plan_id: &str, task_key: &str) -> Result<Option<PlanTaskRecord>> {
        self.connection.query_row(
            "SELECT objective,acceptance_json,status,worktree,branch FROM plan_tasks WHERE plan_id=?1 AND task_key=?2",
            params![plan_id, task_key],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?)),
        ).optional().map_err(Into::into)
    }

    pub fn claim_next_plan_task(&self, plan_id: &str) -> Result<Option<(String, String, String)>> {
        let tx = self.connection.unchecked_transaction()?;
        let (task_id, parent_status): (String, String) = tx.query_row(
            "SELECT p.task_id,t.status FROM plans p JOIN tasks t ON t.id=p.task_id WHERE p.id=?1",
            [plan_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?.context("plan not found")?;
        if !matches!(parent_status.as_str(), "READY" | "RUNNING") {
            bail!("parent task is not runnable (status: {parent_status})");
        }
        let candidate: Option<(String,String)> = tx.query_row(
            "SELECT pt.task_key,pt.objective FROM plan_tasks pt
             WHERE pt.plan_id=?1 AND pt.status='PENDING'
             AND NOT EXISTS (
               SELECT 1 FROM plan_dependencies d
               JOIN plan_tasks dep ON dep.plan_id=d.plan_id AND dep.task_key=d.depends_on
               WHERE d.plan_id=pt.plan_id AND d.task_key=pt.task_key
               AND dep.status!='REVIEWED'
             )
             ORDER BY pt.position LIMIT 1",
            [plan_id], |row| Ok((row.get(0)?,row.get(1)?))
        ).optional()?;
        let Some((key, objective)) = candidate else { tx.commit()?; return Ok(None); };
        let changed = tx.execute(
            "UPDATE plan_tasks SET status='RUNNING' WHERE plan_id=?1 AND task_key=?2 AND status='PENDING'",
            params![plan_id,key],
        )?;
        if changed != 1 { bail!("plan task was claimed concurrently"); }
        let now = now_ms();
        let parent_changed = tx.execute(
            "UPDATE tasks SET status='RUNNING',updated_at=?1 WHERE id=?2 AND status='READY'",
            params![now, task_id],
        )?;
        if parent_changed == 1 {
            let project_id: String = tx.query_row("SELECT project_id FROM tasks WHERE id=?1", [&task_id], |row| row.get(0))?;
            tx.execute(
                "INSERT INTO audit_events(project_id,task_id,event,actor,payload_json,created_at)
                 VALUES(?1,?2,'TASK_EXECUTION_STARTED','scheduler',?3,?4)",
                params![project_id, task_id, serde_json::json!({"plan_id":plan_id}).to_string(), now],
            )?;
        }
        let run_id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO runs(id,task_id,status,started_at,plan_id,plan_task_key) VALUES(?1,?2,'RUNNING',?3,?4,?5)",
            params![run_id,task_id,now_ms(),plan_id,key],
        )?;
        tx.commit()?;
        Ok(Some((key,objective,run_id)))
    }

    pub fn set_plan_task_workspace(&self, plan_id: &str, task_key: &str, worktree: &str, branch: &str) -> Result<()> {
        let tx = self.connection.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE plan_tasks SET worktree=?1,branch=?2 WHERE plan_id=?3 AND task_key=?4 AND status='RUNNING'",
            params![worktree, branch, plan_id, task_key],
        )?;
        if changed != 1 { bail!("cannot record workspace for a node that is not RUNNING"); }
        let run_changed = tx.execute(
            "UPDATE runs SET worktree=?1,branch=?2 WHERE plan_id=?3 AND plan_task_key=?4 AND status='RUNNING'",
            params![worktree, branch, plan_id, task_key],
        )?;
        if run_changed != 1 { bail!("cannot record workspace because the active run record is missing"); }
        tx.commit()?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn finish_plan_task(&self, plan_id: &str, task_key: &str, run_id: &str, status: &str, worktree: Option<&str>, branch: Option<&str>, error: Option<&str>) -> Result<()> {
        if !matches!(status, "PATCH_READY" | "FAILED" | "BLOCKED") { bail!("invalid execution result status"); }
        let tx = self.connection.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE plan_tasks SET status=?1,worktree=COALESCE(?2,worktree),branch=COALESCE(?3,branch),error=?4 WHERE plan_id=?5 AND task_key=?6 AND status='RUNNING'",
            params![status,worktree,branch,error,plan_id,task_key],
        )?;
        if changed != 1 { bail!("plan task is not RUNNING or was changed concurrently"); }
        let run_changed = tx.execute(
            "UPDATE runs SET status=?1,finished_at=?2,error=?3 WHERE id=?4 AND status='RUNNING' AND plan_id=?5 AND plan_task_key=?6",
            params![status,now_ms(),error,run_id,plan_id,task_key],
        )?;
        if run_changed != 1 { bail!("execution run record is missing or no longer RUNNING"); }
        tx.commit()?;
        Ok(())
    }

    pub fn list_plan_tasks(&self, plan_id: &str) -> Result<Vec<PlanTaskRecord>> {
        let mut statement = self.connection.prepare(
            "SELECT task_key,objective,status,worktree,branch FROM plan_tasks WHERE plan_id=?1 ORDER BY position"
        )?;
        let rows = statement.query_map([plan_id], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?)))?;
        rows.collect::<std::result::Result<Vec<_>,_>>().map_err(Into::into)
    }

    pub fn save_review_result(&self, plan_id: &str, task_key: &str, review_json: &str, actor: &str) -> Result<()> {
        let tx = self.connection.unchecked_transaction()?;
        let changed = tx.execute(
            "UPDATE plan_tasks SET status='AWAITING_OPERATOR_APPROVAL', review_json=?1
             WHERE plan_id=?2 AND task_key=?3 AND status='PATCH_READY'",
            params![review_json, plan_id, task_key],
        )?;
        if changed != 1 { bail!("review requires a PATCH_READY task; review may already exist or execution is incomplete"); }
        let task_id: String = tx.query_row("SELECT task_id FROM plans WHERE id=?1", [plan_id], |row| row.get(0))?;
        let project_id: String = tx.query_row("SELECT project_id FROM tasks WHERE id=?1", [&task_id], |row| row.get(0))?;
        let now = now_ms();
        tx.execute(
            "INSERT INTO audit_events(project_id,task_id,event,actor,payload_json,created_at)
             VALUES(?1,?2,'NODE_REVIEW_COMPLETED',?3,?4,?5)",
            params![project_id, task_id, actor, serde_json::json!({"plan_id":plan_id,"task_key":task_key}).to_string(), now],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn decide_plan_task_review(&self, plan_id: &str, task_key: &str, approve: bool, actor: &str) -> Result<()> {
        let tx = self.connection.unchecked_transaction()?;
        let (task_id, status): (String, String) = tx.query_row(
            "SELECT p.task_id, pt.status FROM plans p JOIN plan_tasks pt ON pt.plan_id=p.id
             WHERE p.id=?1 AND pt.task_key=?2",
            params![plan_id, task_key], |row| Ok((row.get(0)?, row.get(1)?))
        ).optional()?.context("plan task not found")?;
        if status != "AWAITING_OPERATOR_APPROVAL" {
            bail!("operator decision requires AWAITING_OPERATOR_APPROVAL (current: {status})");
        }
        let next = if approve { "REVIEWED" } else { "REJECTED" };
        let now = now_ms();
        let changed = tx.execute(
            "UPDATE plan_tasks SET status=?1 WHERE plan_id=?2 AND task_key=?3 AND status='AWAITING_OPERATOR_APPROVAL'",
            params![next, plan_id, task_key],
        )?;
        if changed != 1 { bail!("review decision lost a concurrent update"); }
        tx.execute(
            "INSERT INTO approvals(id,task_id,kind,decision,actor,details,created_at)
             VALUES(?1,?2,'NODE_REVIEW',?3,?4,?5,?6)",
            params![Uuid::new_v4().to_string(), task_id, next, actor, format!("{plan_id}:{task_key}"), now],
        )?;
        let project_id: String = tx.query_row("SELECT project_id FROM tasks WHERE id=?1", [&task_id], |row| row.get(0))?;
        tx.execute(
            "INSERT INTO audit_events(project_id,task_id,event,actor,payload_json,created_at)
             VALUES(?1,?2,'NODE_REVIEW_DECIDED',?3,?4,?5)",
            params![project_id, task_id, actor, serde_json::json!({"plan_id":plan_id,"task_key":task_key,"decision":next}).to_string(), now],
        )?;
        if approve {
            let remaining: i64 = tx.query_row(
                "SELECT COUNT(*) FROM plan_tasks WHERE plan_id=?1 AND status!='REVIEWED'",
                [plan_id], |row| row.get(0)
            )?;
            if remaining == 0 {
                let first = tx.execute(
                    "UPDATE tasks SET status='AWAITING_REVIEW',updated_at=?1 WHERE id=?2 AND status='RUNNING'",
                    params![now, task_id],
                )?;
                if first == 1 {
                    tx.execute(
                        "INSERT INTO audit_events(project_id,task_id,event,actor,payload_json,created_at)
                         VALUES(?1,?2,'TASK_REVIEW_COMPLETED','workflow',?3,?4)",
                        params![project_id, task_id, serde_json::json!({"plan_id":plan_id}).to_string(), now],
                    )?;
                    tx.execute(
                        "UPDATE tasks SET status='AWAITING_OPERATOR_APPROVAL',updated_at=?1 WHERE id=?2 AND status='AWAITING_REVIEW'",
                        params![now, task_id],
                    )?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn recover_interrupted_runs(&self, force: bool) -> Result<usize> {
        let tx = self.connection.unchecked_transaction()?;
        let now = now_ms();
        let cutoff = if force { now } else { now.saturating_sub(10 * 60 * 1000) };
        let count = tx.execute(
            "UPDATE plan_tasks SET status='BLOCKED', error='Process stopped while task was RUNNING; inspect workspace before retry.'
             WHERE status='RUNNING' AND EXISTS (
                SELECT 1 FROM runs r WHERE r.plan_id=plan_tasks.plan_id
                AND r.plan_task_key=plan_tasks.task_key AND r.status='RUNNING' AND r.started_at<=?1
             )",
            [cutoff],
        )?;
        tx.execute(
            "UPDATE runs SET status='INTERRUPTED', finished_at=?1,
             error='Process stopped while task was RUNNING; workspace retained for inspection.'
             WHERE status='RUNNING' AND started_at<=?2",
            params![now, cutoff],
        )?;
        if count > 0 {
            tx.execute(
                "INSERT INTO audit_events(project_id,task_id,event,actor,payload_json,created_at)
                 SELECT t.project_id,t.id,'RUNS_RECOVERED','recovery',
                 json_object('interrupted_nodes',?1),?2
                 FROM tasks t WHERE EXISTS (SELECT 1 FROM plans p JOIN plan_tasks pt ON pt.plan_id=p.id
                 WHERE p.task_id=t.id AND pt.status='BLOCKED' AND pt.error LIKE 'Process stopped%')",
                params![count as i64, now],
            )?;
        }
        tx.commit()?;
        Ok(count)
    }

    pub fn ordered_reviewed_plan_tasks(&self, plan_id: &str) -> Result<Vec<ReviewedPlanTaskRecord>> {
        let mut statement = self.connection.prepare(
            "WITH RECURSIVE depths(task_key, depth) AS (
                SELECT pt.task_key, 0 FROM plan_tasks pt
                WHERE pt.plan_id=?1 AND NOT EXISTS (
                    SELECT 1 FROM plan_dependencies d WHERE d.plan_id=pt.plan_id AND d.task_key=pt.task_key
                )
                UNION ALL
                SELECT d.task_key, depths.depth+1 FROM plan_dependencies d
                JOIN depths ON d.depends_on=depths.task_key WHERE d.plan_id=?1
             ), ranked AS (
                SELECT task_key, MAX(depth) AS depth FROM depths GROUP BY task_key
             )
             SELECT pt.task_key,pt.objective,pt.worktree,pt.branch
             FROM ranked r JOIN plan_tasks pt ON pt.plan_id=?1 AND pt.task_key=r.task_key
             WHERE pt.status='REVIEWED' AND pt.worktree IS NOT NULL AND pt.branch IS NOT NULL
             ORDER BY r.depth,pt.position"
        )?;
        let rows = statement.query_map([plan_id], |row| {
            Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?))
        })?;
        rows.collect::<std::result::Result<Vec<_>,_>>().map_err(Into::into)
    }

    pub fn reviewed_ancestor_workspaces(&self, plan_id: &str, task_key: &str) -> Result<Vec<(String,String)>> {
        let mut statement = self.connection.prepare(
            "WITH RECURSIVE ancestors(task_key) AS (
                SELECT depends_on FROM plan_dependencies WHERE plan_id=?1 AND task_key=?2
                UNION
                SELECT d.depends_on FROM plan_dependencies d
                JOIN ancestors a ON d.task_key=a.task_key
                WHERE d.plan_id=?1
             )
             SELECT pt.task_key,pt.worktree FROM ancestors a
             JOIN plan_tasks pt ON pt.plan_id=?1 AND pt.task_key=a.task_key
             WHERE pt.status='REVIEWED' AND pt.worktree IS NOT NULL
             ORDER BY pt.position"
        )?;
        let rows = statement.query_map(params![plan_id, task_key], |row| {
            Ok((row.get(0)?,row.get(1)?))
        })?;
        rows.collect::<std::result::Result<Vec<_>,_>>().map_err(Into::into)
    }

    pub fn plan_task_review(&self, plan_id: &str, task_key: &str) -> Result<Option<String>> {
        self.connection.query_row(
            "SELECT COALESCE(review_json, '') FROM plan_tasks WHERE plan_id=?1 AND task_key=?2",
            params![plan_id, task_key], |row| row.get(0)
        ).optional().map(|value| value.filter(|text: &String| !text.is_empty())).map_err(Into::into)
    }

    pub fn save_memory(&self, project_id: &str, kind: &str, key: &str, content: &str, source_ref: &str, confidence: &str) -> Result<()> {
        if !matches!(confidence, "verified" | "observed" | "inferred" | "unverified") {
            bail!("memory confidence must be verified, observed, inferred or unverified");
        }
        if kind.trim().is_empty() || key.trim().is_empty() || content.trim().is_empty() || source_ref.trim().is_empty() {
            bail!("memory kind, key, content and source reference are required");
        }
        let now = now_ms();
        self.connection.execute(
            "INSERT INTO project_memory(id,project_id,kind,key,content,source_ref,confidence,version,created_at,updated_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,1,?8,?8)
             ON CONFLICT(project_id,kind,key) DO UPDATE SET content=excluded.content,
             source_ref=excluded.source_ref, confidence=excluded.confidence,
             version=project_memory.version+1, updated_at=excluded.updated_at",
            params![Uuid::new_v4().to_string(), project_id, kind, key, content, source_ref, confidence, now],
        )?;
        self.audit(Some(project_id), None, "PROJECT_MEMORY_UPSERTED", "operator",
            &serde_json::json!({"kind":kind,"key":key,"confidence":confidence}).to_string())?;
        Ok(())
    }

    pub fn search_memory(&self, project_id: &str, query: &str, limit: usize) -> Result<Vec<MemoryRecord>> {
        let pattern = format!("%{}%", query.replace('%', "\\%").replace('_', "\\_"));
        let mut statement = self.connection.prepare(
            "SELECT kind,key,content,source_ref,confidence FROM project_memory
             WHERE project_id=?1 AND (key LIKE ?2 ESCAPE '\\' OR content LIKE ?2 ESCAPE '\\')
             ORDER BY updated_at DESC LIMIT ?3"
        )?;
        let rows = statement.query_map(params![project_id, pattern, limit.min(100) as i64],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?)))?;
        rows.collect::<std::result::Result<Vec<_>,_>>().map_err(Into::into)
    }

    pub fn retry_plan_task(&self, plan_id: &str, task_key: &str, actor: &str) -> Result<()> {
        let tx = self.connection.unchecked_transaction()?;
        let status: String = tx.query_row(
            "SELECT status FROM plan_tasks WHERE plan_id=?1 AND task_key=?2",
            params![plan_id, task_key], |row| row.get(0)
        ).optional()?.context("plan task not found")?;
        if !matches!(status.as_str(), "BLOCKED" | "FAILED" | "REJECTED") {
            bail!("only BLOCKED, FAILED or REJECTED nodes can be retried (current: {status})");
        }
        tx.execute(
            "UPDATE plan_tasks SET status='PENDING', error=NULL, worktree=NULL, branch=NULL
             WHERE plan_id=?1 AND task_key=?2",
            params![plan_id, task_key],
        )?;
        let task_id: String = tx.query_row("SELECT task_id FROM plans WHERE id=?1", [plan_id], |row| row.get(0))?;
        let project_id: String = tx.query_row("SELECT project_id FROM tasks WHERE id=?1", [&task_id], |row| row.get(0))?;
        tx.execute(
            "INSERT INTO audit_events(project_id,task_id,event,actor,payload_json,created_at)
             VALUES(?1,?2,'PLAN_NODE_RETRIED',?3,?4,?5)",
            params![project_id, task_id, actor, serde_json::json!({"plan_id":plan_id,"task_key":task_key,"previous_status":status}).to_string(), now_ms()],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn list_tasks(&self, project_id: Option<&str>, limit: usize) -> Result<Vec<Task>> {
        let mut statement = self.connection.prepare(
            "SELECT id,project_id,title,objective,status,created_at,updated_at FROM tasks
             WHERE (?1 IS NULL OR project_id=?1) ORDER BY updated_at DESC LIMIT ?2"
        )?;
        let rows = statement.query_map(params![project_id, limit.min(500) as i64], |row| {
            let status_text: String = row.get(4)?;
            let status = TaskStatus::parse(&status_text).ok_or_else(|| rusqlite::Error::InvalidColumnType(
                4, "status".into(), rusqlite::types::Type::Text
            ))?;
            Ok(Task {
                id: row.get(0)?, project_id: row.get(1)?, title: row.get(2)?,
                objective: row.get(3)?, status, created_at: row.get(5)?, updated_at: row.get(6)?,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>,_>>().map_err(Into::into)
    }

    pub fn list_task_messages(&self, task_id: &str, limit: usize) -> Result<Vec<TaskMessageRecord>> {
        let mut statement = self.connection.prepare(
            "SELECT role,model,content,created_at FROM agent_messages
             WHERE task_id=?1 ORDER BY created_at DESC LIMIT ?2"
        )?;
        let rows = statement.query_map(params![task_id, limit.clamp(1, 200) as i64], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn list_task_events(&self, task_id: &str, limit: usize) -> Result<Vec<TaskAuditRecord>> {
        let mut statement = self.connection.prepare(
            "SELECT id,event,actor,payload_json,created_at FROM audit_events
             WHERE task_id=?1 ORDER BY id DESC LIMIT ?2"
        )?;
        let rows = statement.query_map(params![task_id, limit.clamp(1, 500) as i64], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn approved_plan_ids(&self) -> Result<Vec<String>> {
        let mut statement = self.connection.prepare(
            "SELECT p.id FROM plans p JOIN tasks t ON t.id=p.task_id
             WHERE p.status='APPROVED' AND t.status IN ('READY','RUNNING')
             ORDER BY p.created_at ASC"
        )?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut ids = Vec::new();
        for row in rows { ids.push(row?); }
        Ok(ids)
    }

    pub fn pending_plans(&self) -> Result<Vec<PendingPlanRecord>> {
        let mut statement = self.connection.prepare(
            "SELECT id,task_id,content_json FROM plans WHERE status='PENDING' ORDER BY created_at"
        )?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)))?;
        rows.collect::<std::result::Result<Vec<_>,_>>().map_err(Into::into)
    }

    pub fn pending_node_reviews(&self) -> Result<Vec<(String,String,String)>> {
        let mut statement = self.connection.prepare(
            "SELECT plan_id,task_key,COALESCE(review_json,'{}') FROM plan_tasks
             WHERE status='AWAITING_OPERATOR_APPROVAL' ORDER BY rowid"
        )?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)))?;
        rows.collect::<std::result::Result<Vec<_>,_>>().map_err(Into::into)
    }

    pub fn get_artifact(&self, task_id: &str, kind: &str) -> Result<Option<(String,Option<String>)>> {
        self.connection.query_row(
            "SELECT path,sha256 FROM artifacts WHERE task_id=?1 AND kind=?2 ORDER BY created_at DESC, rowid DESC LIMIT 1",
            params![task_id, kind], |row| Ok((row.get(0)?,row.get(1)?))
        ).optional().map_err(Into::into)
    }

    pub fn record_external_action(&self, project_id: &str, task_id: &str, event: &str, actor: &str, payload: &str) -> Result<()> {
        self.audit(Some(project_id), Some(task_id), event, actor, payload)
    }

    pub fn record_artifact(&self, project_id: &str, task_id: &str, kind: &str, path: &str, digest: &str) -> Result<()> {
        self.connection.execute(
            "INSERT INTO artifacts(id,project_id,task_id,kind,path,sha256,created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![Uuid::new_v4().to_string(), project_id, task_id, kind, path, digest, now_ms()],
        )?;
        self.audit(Some(project_id), Some(task_id), "ARTIFACT_RECORDED", "artifact-builder",
            &serde_json::json!({"kind":kind,"path":path,"sha256":digest}).to_string())?;
        Ok(())
    }

    pub fn approve_delivery(&self, plan_id: &str, actor: &str) -> Result<()> {
        let tx = self.connection.unchecked_transaction()?;
        let task_id: String = tx.query_row("SELECT task_id FROM plans WHERE id=?1 AND status='APPROVED'",
            [plan_id], |row| row.get(0)).optional()?.context("approved plan not found")?;
        let pending: i64 = tx.query_row(
            "SELECT COUNT(*) FROM plan_tasks WHERE plan_id=?1 AND status!='REVIEWED'",
            [plan_id], |row| row.get(0)
        )?;
        if pending != 0 { bail!("delivery approval requires every plan node to be REVIEWED"); }
        let report_exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM artifacts WHERE task_id=?1 AND kind='DELIVERY_REPORT')",
            [&task_id], |row| row.get(0)
        )?;
        let commit_exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM artifacts WHERE task_id=?1 AND kind='DELIVERY_COMMIT')",
            [&task_id], |row| row.get(0)
        )?;
        if !report_exists || !commit_exists {
            bail!("assemble a delivery workspace and prepare its report before approving delivery");
        }
        let task = self.get_task(&task_id)?.context("parent task not found")?;
        if task.status != TaskStatus::AwaitingOperatorApproval {
            bail!("delivery approval requires AWAITING_OPERATOR_APPROVAL (current: {})", task.status.as_str());
        }
        let now = now_ms();
        let changed = tx.execute(
            "UPDATE tasks SET status='COMPLETED',updated_at=?1 WHERE id=?2 AND status='AWAITING_OPERATOR_APPROVAL'",
            params![now, task_id],
        )?;
        if changed != 1 { bail!("delivery task changed concurrently"); }
        tx.execute(
            "INSERT INTO approvals(id,task_id,kind,decision,actor,details,created_at)
             VALUES(?1,?2,'DELIVERY','APPROVED',?3,?4,?5)",
            params![Uuid::new_v4().to_string(), task_id, actor, plan_id, now],
        )?;
        tx.execute(
            "INSERT INTO audit_events(project_id,task_id,event,actor,payload_json,created_at)
             VALUES(?1,?2,'DELIVERY_APPROVED',?3,?4,?5)",
            params![task.project_id, task_id, actor, serde_json::json!({"plan_id":plan_id}).to_string(), now],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn ready_delivery_plans(&self) -> Result<Vec<(String,String)>> {
        let mut statement = self.connection.prepare(
            "SELECT p.id,t.id FROM plans p JOIN tasks t ON t.id=p.task_id
             WHERE p.status='APPROVED' AND t.status='AWAITING_OPERATOR_APPROVAL'
             AND NOT EXISTS (SELECT 1 FROM plan_tasks pt WHERE pt.plan_id=p.id AND pt.status!='REVIEWED')
             ORDER BY p.created_at"
        )?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?,row.get(1)?)))?;
        rows.collect::<std::result::Result<Vec<_>,_>>().map_err(Into::into)
    }

    pub fn task_count(&self) -> Result<i64> {
        Ok(self.connection.query_row("SELECT COUNT(*) FROM tasks", [], |row| row.get(0))?)
    }

    fn audit(&self, project_id: Option<&str>, task_id: Option<&str>, event: &str, actor: &str, payload: &str) -> Result<()> {
        self.connection.execute(
            "INSERT INTO audit_events(project_id,task_id,event,actor,payload_json,created_at) VALUES(?1,?2,?3,?4,?5,?6)",
            params![project_id, task_id, event, actor, payload, now_ms()],
        )?;
        Ok(())
    }
}

fn validate_id(value: &str) -> Result<()> {
    if value.is_empty() || !value.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        bail!("IDs may contain only ASCII letters, digits, '-' and '_'");
    }
    Ok(())
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default().as_millis().min(i64::MAX as u128) as i64
}
