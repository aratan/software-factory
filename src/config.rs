use anyhow::{Context, Result};
use serde::Deserialize;
use std::{env, fs, path::{Path, PathBuf}};

pub const PROFILE_FILE: &str = ".software-factory.json";

#[derive(Debug, Clone)]
pub struct FactoryConfig {
    pub endpoint: String,
    pub model: String,
    pub temperature: f32,
    pub max_tokens: u32,
    pub model_timeout_secs: u64,
    pub repo_dir: PathBuf,
    pub worktrees_dir: PathBuf,
    pub queue_dir: PathBuf,
    pub done_dir: PathBuf,
    pub failed_dir: PathBuf,
    pub reports_dir: PathBuf,
}

impl FactoryConfig {
    pub fn from_env() -> Result<Self> {
        let home = env::var_os("FACTORY_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(".factory"));
        let repo_dir = env::var_os("TARGET_REPO")
            .map(PathBuf::from)
            .context("TARGET_REPO must point to the Git repository to modify")?;
        let model_timeout_secs = match env::var("POLYSTRATA_TIMEOUT_SECS") {
            Ok(value) => value
                .parse()
                .context("POLYSTRATA_TIMEOUT_SECS must be a positive integer")?,
            Err(_) => 600,
        };
        Ok(Self {
            endpoint: env::var("POLYSTRATA_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:8081/v1/chat/completions".into()),
            model: env::var("POLYSTRATA_MODEL")
                .unwrap_or_else(|_| "swift-qwen4-35b-a3b-uncensored-heretic-gsq-rco-iq3_xxs".into()),
            temperature: 0.15,
            max_tokens: 4096,
            model_timeout_secs,
            worktrees_dir: home.join("worktrees"),
            queue_dir: home.join("queue"),
            done_dir: home.join("done"),
            failed_dir: home.join("failed"),
            reports_dir: home.join("reports"),
            repo_dir,
        })
    }
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepoProfile {
    pub verify: Option<Vec<String>>,
    pub max_attempts: Option<u8>,
    pub timeout_secs: Option<u64>,
}

pub fn load_profile(repo_dir: &Path) -> Result<Option<RepoProfile>> {
    let path = repo_dir.join(PROFILE_FILE);
    if !path.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let profile: RepoProfile =
        serde_json::from_str(&raw).with_context(|| format!("invalid repository profile: {}", path.display()))?;
    Ok(Some(profile))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_profile_returns_none_when_absent() {
        let dir = env::temp_dir().join(format!("sf-profile-absent-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(load_profile(&dir).unwrap().is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_profile_parses_valid_file() {
        let dir = env::temp_dir().join(format!("sf-profile-valid-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(PROFILE_FILE), r#"{"verify":["cargo","build"],"max_attempts":2,"timeout_secs":45}"#).unwrap();
        let profile = load_profile(&dir).unwrap().unwrap();
        assert_eq!(profile.verify, Some(vec!["cargo".into(), "build".into()]));
        assert_eq!(profile.max_attempts, Some(2));
        assert_eq!(profile.timeout_secs, Some(45));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_profile_rejects_unknown_fields() {
        let dir = env::temp_dir().join(format!("sf-profile-invalid-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(PROFILE_FILE), r#"{"unknown":true}"#).unwrap();
        assert!(load_profile(&dir).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
