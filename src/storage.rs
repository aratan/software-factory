use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;
use uuid::Uuid;

use crate::domain::{Project, Task, TaskStatus};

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
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        let store = Self { connection };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<()> {
        let version: i64 = self.connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version > 1 {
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
