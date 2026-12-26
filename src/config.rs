use anyhow::{Context, Result};
use std::{env, path::PathBuf};

#[derive(Debug, Clone)]
pub struct FactoryConfig {
    pub endpoint: String,
    pub api_key: Option<String>,
    pub model: String,
    pub temperature: f32,
    pub max_tokens: u32,
    pub repo_dir: PathBuf,
    pub worktrees_dir: PathBuf,
    pub queue_dir: PathBuf,
    pub done_dir: PathBuf,
    pub failed_dir: PathBuf,
}

impl FactoryConfig {
    pub fn from_env() -> Result<Self> {
        let home = env::var_os("FACTORY_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(".factory"));
        let repo_dir = env::var_os("TARGET_REPO")
            .map(PathBuf::from)
            .context("TARGET_REPO must point to the Git repository to modify")?;
        Ok(Self {
            endpoint: env::var("POLYSTRATA_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:8081/v1/chat/completions".into()),
            api_key: env::var("POLYSTRATA_API_KEY").ok().filter(|key| !key.is_empty()),
            model: env::var("POLYSTRATA_MODEL")
                .unwrap_or_else(|_| "swift-qwen4-35b-a3b-iq2".into()),
            temperature: 0.15,
            max_tokens: 4096,
            worktrees_dir: home.join("worktrees"),
            queue_dir: home.join("queue"),
            done_dir: home.join("done"),
            failed_dir: home.join("failed"),
            repo_dir,
        })
    }
}
