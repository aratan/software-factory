use anyhow::{Context, Result};
use serde::Deserialize;
use std::{env, fs, path::PathBuf};
use crate::storage::Store;

#[derive(Debug, Clone)]
pub struct FactoryConfig {
    pub endpoint: String,
    pub api_key: Option<String>,
    pub model: String,
    pub temperature: f32,
    pub max_tokens: u32,
    pub repo_dir: PathBuf,
    pub default_branch: String,
    pub projects_dir: PathBuf,
    pub workspace_dir: PathBuf,
    pub worktrees_dir: PathBuf,
    pub queue_dir: PathBuf,
    pub done_dir: PathBuf,
    pub failed_dir: PathBuf,
}

#[derive(Deserialize)]
struct ProjectManifest {
    repository: PathBuf,
}

impl FactoryConfig {
    pub fn from_env() -> Result<Self> {
        let home = env::var_os("FACTORY_HOME").map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(".factory"));
        let repo_dir = env::var_os("TARGET_REPO").map(PathBuf::from).unwrap_or_default();
        let endpoint = env::var("POLYSTRATA_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:8081/v1/chat/completions".into());
        validate_local_endpoint(&endpoint)?;
        Ok(Self {
            endpoint,
            api_key: env::var("POLYSTRATA_API_KEY").ok().filter(|key| !key.is_empty()),
            model: env::var("POLYSTRATA_MODEL")
                .unwrap_or_else(|_| "swift-qwen4-35b-a3b-iq2".into()),
            temperature: 0.15,
            max_tokens: 4096,
            repo_dir,
            default_branch: env::var("DEFAULT_BRANCH").unwrap_or_else(|_| "main".into()),
            projects_dir: home.join("projects"),
            workspace_dir: home.join("workspace"),
            worktrees_dir: home.join("workspace").join("projects"),
            queue_dir: home.join("queue"),
            done_dir: home.join("done"),
            failed_dir: home.join("failed"),
        })
    }

    /// Resolve registered projects from SQLite. Legacy TOML manifests remain a
    /// read-only migration path until existing installations have been imported.
    pub fn for_project(&self, project_id: &str) -> Result<Self> {
        if project_id.is_empty() || !project_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
            anyhow::bail!("invalid project id");
        }
        let db_path = self.projects_dir.parent().unwrap_or(&self.projects_dir)
            .join("software-factory.sqlite3");
        let store = Store::open(&db_path)?;
        let mut project = self.clone();
        if let Some(record) = store.get_project(project_id)? {
            project.repo_dir = PathBuf::from(record.repository);
            project.default_branch = record.default_branch;
        } else if project_id == "default" && self.repo_dir.is_dir() {
            // Environment-based fallback for an unregistered default project.
        } else {
            let manifest_path = self.projects_dir.join(format!("{project_id}.toml"));
            let source = fs::read_to_string(&manifest_path)
                .with_context(|| format!("project not registered and legacy manifest missing: {}", manifest_path.display()))?;
            let manifest: ProjectManifest = toml::from_str(&source)
                .with_context(|| format!("parsing legacy project manifest {}", manifest_path.display()))?;
            project.repo_dir = manifest.repository;
        }
        if !project.repo_dir.is_dir() {
            anyhow::bail!("project repository does not exist: {}", project.repo_dir.display());
        }
        project.worktrees_dir = self.workspace_dir.join("projects").join(project_id).join("tasks");
        Ok(project)
    }
}

fn validate_local_endpoint(endpoint: &str) -> Result<()> {
    let authority = endpoint.strip_prefix("http://")
        .context("PolyStrata endpoint must use plain HTTP to a loopback host")?
        .split('/').next().unwrap_or("");
    if authority.contains('@') {
        anyhow::bail!("PolyStrata endpoint must not embed credentials in its URL");
    }
    let host = if authority.starts_with('[') {
        authority.split_once(']').map(|(name, _)| format!("{name}]")).unwrap_or_default()
    } else {
        authority.split(':').next().unwrap_or("").to_string()
    };
    if !matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]") {
        anyhow::bail!("PolyStrata endpoint must be loopback-only; refusing to send project context to {host}");
    }
    if !endpoint.ends_with("/v1/chat/completions") {
        anyhow::bail!("PolyStrata endpoint must end in /v1/chat/completions");
    }
    Ok(())
}
