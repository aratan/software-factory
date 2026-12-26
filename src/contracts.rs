use std::path::PathBuf;
#[derive(Debug, Clone)]
pub struct TaskSpec {
    pub id: String, pub target_file: String, pub objective: String,
    pub verify_cmd: Vec<String>, pub max_attempts: u8,
}
#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub success: bool, pub attempts: u8, pub branch: String,
    pub worktree_path: PathBuf, pub last_error: String,
}
