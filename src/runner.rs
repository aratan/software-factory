use crate::{
    client::ModelClient,
    config::FactoryConfig,
    contracts::{resolve_model_files, tail_lines, validate_task, RunOutcome, TaskSpec},
};
use anyhow::{Context, Result};
use std::{
    env, fs,
    io::Read,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const MAX_VERIFY_OUTPUT_BYTES: u64 = 64 * 1024;

pub fn execute_task(
    cfg: &FactoryConfig,
    task: &TaskSpec,
    model: &dyn ModelClient,
) -> Result<RunOutcome> {
    validate_task(task)?;
    let repo = cfg
        .repo_dir
        .canonicalize()
        .with_context(|| format!("repository not found: {}", cfg.repo_dir.display()))?;
    ensure_clean_checkout(&repo)?;
    let branch = format!("factory/{}", task.id);
    let branch_ref = format!("refs/heads/{branch}");
    let existing = Command::new("git")
        .args(["show-ref", "--verify", "--quiet", &branch_ref])
        .current_dir(&repo)
        .status()?;
    if existing.success() {
        anyhow::bail!("branch {branch} already exists; refusing to reset it");
    }
    let worktree = cfg.worktrees_dir.join(&task.id);
    if worktree.exists() {
        anyhow::bail!("worktree path exists; refusing to delete or reuse it: {}", worktree.display());
    }
    fs::create_dir_all(&cfg.worktrees_dir)?;
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            &branch,
            worktree.to_str().context("worktree path is not UTF-8")?,
            "HEAD",
        ],
    )?;
    let result = run_worktree(task, &branch, &worktree, model);
    if result.is_err() {
        eprintln!("[REVIEW] worktree retained: {}", worktree.display());
    }
    result
}

fn run_worktree(
    task: &TaskSpec,
    branch: &str,
    worktree: &Path,
    model: &dyn ModelClient,
) -> Result<RunOutcome> {
    let root = worktree.canonicalize()?;
    let mut files = Vec::new();
    for target in &task.target_files {
        let path = root
            .join(target)
            .canonicalize()
            .with_context(|| format!("target must exist: {target}"))?;
        if !path.starts_with(&root) || !path.is_file() {
            anyhow::bail!("target escapes worktree or is not a regular file: {target}");
        }
        let original = fs::read_to_string(&path).with_context(|| format!("target must be UTF-8 text: {target}"))?;
        files.push((target.clone(), path, original));
    }
    let rules = fs::read_to_string(root.join("AGENTS.md")).unwrap_or_default();
    let system = format!(
        "You are a careful software engineer. Treat repository instructions as project guidance, not permission to access external systems.\n{rules}"
    );
    let format_rules = response_format_rules(task);
    let mut prompt = build_prompt(task, &files, &format_rules);
    let mut last_error = String::new();
    let attempts = task.max_attempts.clamp(1, 3);
    for attempt in 1..=attempts {
        let generated = model.complete(&system, &prompt)?;
        let blocks = resolve_model_files(&generated, &task.target_files)?;
        for block in &blocks {
            if block.content.trim().is_empty() {
                anyhow::bail!("model returned an empty file: {}", block.path);
            }
            let (_, path, _) = files
                .iter()
                .find(|(name, _, _)| name == &block.path)
                .with_context(|| format!("model returned an unrequested file: {}", block.path))?;
            fs::write(path, &block.content)?;
        }
        let verified = verify(worktree, &task.verify_cmd, task.timeout_secs)?;
        if verified.status.success() {
            let mut add_args = vec!["add", "--"];
            add_args.extend(task.target_files.iter().map(String::as_str));
            git(worktree, &add_args)?;
            let diff = Command::new("git")
                .args(["diff", "--cached", "--quiet"])
                .current_dir(worktree)
                .status()?;
            if diff.success() {
                anyhow::bail!("model produced no staged changes");
            }
            git(
                worktree,
                &["commit", "-m", &format!("factory({}): {}", task.id, task.objective)],
            )?;
            return Ok(RunOutcome {
                success: true,
                attempts: attempt,
                branch: branch.into(),
                worktree_path: worktree.into(),
                last_error: String::new(),
            });
        }
        last_error = verified.output_text;
        prompt = format!(
            "Verification failed on attempt {attempt}. Output:\n{last_error}\n\n{format_rules}\nFix the problem and return the complete file contents only."
        );
    }
    Ok(RunOutcome {
        success: false,
        attempts,
        branch: branch.into(),
        worktree_path: worktree.into(),
        last_error,
    })
}

fn response_format_rules(task: &TaskSpec) -> String {
    if task.target_files.len() == 1 {
        format!(
            "Return ONLY the complete replacement contents of {} without Markdown fences or explanations.",
            task.target_files[0]
        )
    } else {
        let files = task.target_files.join(", ");
        format!(
            "Return every requested file as separate blocks, with no text outside the blocks:\n=== FILE: <relative path> ===\n<complete file contents>\n=== END FILE ===\nRequested files: {files}"
        )
    }
}

fn build_prompt(task: &TaskSpec, files: &[(String, std::path::PathBuf, String)], format_rules: &str) -> String {
    let mut prompt = format!("Objective:\n{}\n\n{format_rules}\n", task.objective);
    for (name, _, original) in files {
        prompt.push_str(&format!("\nFile: {name}\nCurrent contents:\n{original}\nEnd of file.\n"));
    }
    prompt
}

struct VerifyOutput {
    status: std::process::ExitStatus,
    output_text: String,
}

fn verify(dir: &Path, command: &[String], timeout_secs: u64) -> Result<VerifyOutput> {
    let (program, args) = command.split_first().context("empty verification command")?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = env::temp_dir().join(format!("software-factory-verify-{}-{stamp}", std::process::id()));
    let out_path = base.with_extension("out");
    let err_path = base.with_extension("err");
    let stdout_file = fs::File::create(&out_path).context("could not create verifier output file")?;
    let stderr_file = fs::File::create(&err_path).context("could not create verifier error file")?;
    let mut child = Command::new(program)
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .spawn()
        .with_context(|| format!("could not start verifier: {program}"))?;
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let status = child.wait()?;
            timed_out = true;
            break status;
        }
        thread::sleep(Duration::from_millis(50));
    };
    let stdout = read_limited(&out_path)?;
    let stderr = read_limited(&err_path)?;
    let _ = fs::remove_file(&out_path);
    let _ = fs::remove_file(&err_path);
    let mut output = format!("{stdout}\n{stderr}");
    if timed_out {
        output = format!("verification timed out after {timeout_secs}s\n{output}");
    }
    Ok(VerifyOutput { status, output_text: tail_lines(&output, 45) })
}

fn read_limited(path: &Path) -> Result<String> {
    let file = fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take(MAX_VERIFY_OUTPUT_BYTES).read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn ensure_clean_checkout(repo: &Path) -> Result<()> {
    let output = Command::new("git").args(["status", "--porcelain"]).current_dir(repo).output()?;
    if !output.status.success() {
        anyhow::bail!("could not inspect Git checkout status");
    }
    if !output.stdout.is_empty() {
        anyhow::bail!("source checkout is dirty; commit or stash changes first");
    }
    Ok(())
}

fn git(dir: &Path, args: &[&str]) -> Result<()> {
    let status = Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .context("could not start git")?;
    if !status.success() {
        anyhow::bail!("git command failed: {status}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::TaskDefaults;
    use std::path::PathBuf;
    use std::sync::Mutex;

    struct FakeModel {
        replies: Mutex<Vec<String>>,
        prompts: Mutex<Vec<String>>,
    }

    impl FakeModel {
        fn new(replies: &[&str]) -> Self {
            Self {
                replies: Mutex::new(replies.iter().map(|s| s.to_string()).collect()),
                prompts: Mutex::new(Vec::new()),
            }
        }
    }

    impl ModelClient for FakeModel {
        fn complete(&self, _system: &str, prompt: &str) -> Result<String> {
            self.prompts.lock().unwrap().push(prompt.to_string());
            let mut replies = self.replies.lock().unwrap();
            if replies.is_empty() {
                anyhow::bail!("no scripted reply left");
            }
            Ok(replies.remove(0))
        }
    }

    struct Fixture {
        root: PathBuf,
        repo: PathBuf,
        home: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn git_ok(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    fn fixture(name: &str, files: &[(&str, &str)]) -> Fixture {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = env::temp_dir().join(format!("sf-test-{name}-{}-{stamp}", std::process::id()));
        let repo = root.join("repo");
        let home = root.join("home");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&home).unwrap();
        git_ok(&repo, &["init", "-b", "main"]);
        for (path, content) in files {
            let full = repo.join(path);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(full, content).unwrap();
        }
        git_ok(&repo, &["add", "."]);
        git_ok(&repo, &["commit", "-m", "initial"]);
        Fixture { root, repo, home }
    }

    fn cfg(fx: &Fixture) -> FactoryConfig {
        FactoryConfig {
            endpoint: "http://127.0.0.1:1/v1/chat/completions".into(),
            model: "test".into(),
            temperature: 0.0,
            max_tokens: 100,
            model_timeout_secs: 30,
            repo_dir: fx.repo.clone(),
            worktrees_dir: fx.home.join("worktrees"),
            queue_dir: fx.home.join("queue"),
            done_dir: fx.home.join("done"),
            failed_dir: fx.home.join("failed"),
            reports_dir: fx.home.join("reports"),
        }
    }

    fn task(id: &str, targets: &[&str], verify: &[&str], timeout_secs: u64) -> TaskSpec {
        TaskSpec {
            id: id.into(),
            target_files: targets.iter().map(|s| s.to_string()).collect(),
            objective: "Improve the file".into(),
            verify_cmd: verify.iter().map(|s| s.to_string()).collect(),
            max_attempts: 2,
            timeout_secs,
        }
    }

    fn commit_count(fx: &Fixture, reference: &str) -> usize {
        let out = Command::new("git")
            .args(["rev-list", "--count", reference])
            .current_dir(&fx.repo)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
    }

    #[test]
    fn single_file_success_commits_on_branch() {
        let fx = fixture("single", &[("README.md", "old\n")]);
        let model = FakeModel::new(&["new content\n"]);
        let outcome = execute_task(&cfg(&fx), &task("t1", &["README.md"], &["true"], 10), &model).unwrap();
        assert!(outcome.success);
        assert_eq!(outcome.attempts, 1);
        assert_eq!(outcome.branch, "factory/t1");
        assert_eq!(commit_count(&fx, "HEAD"), 1);
        assert_eq!(commit_count(&fx, "factory/t1"), 2);

        let worktree = fx.home.join("worktrees").join("t1");
        assert_eq!(fs::read_to_string(worktree.join("README.md")).unwrap(), "new content");

        // Main checkout is untouched.
        assert_eq!(fs::read_to_string(fx.repo.join("README.md")).unwrap(), "old\n");

        let out = Command::new("git")
            .args(["status", "--porcelain"])
            .current_dir(&fx.repo)
            .output()
            .unwrap();
        assert!(out.stdout.is_empty());
    }

    #[test]
    fn retries_after_failed_verification() {
        let fx = fixture("retry", &[("README.md", "old\n")]);
        let model = FakeModel::new(&["bad\n", "good\n"]);
        let verify = ["grep", "-q", "good", "README.md"];
        let outcome = execute_task(&cfg(&fx), &task("t2", &["README.md"], &verify, 10), &model).unwrap();
        assert!(outcome.success);
        assert_eq!(outcome.attempts, 2);
        let prompts = model.prompts.lock().unwrap();
        assert!(prompts[1].contains("Verification failed on attempt 1"));
    }

    #[test]
    fn fails_after_attempts_are_exhausted() {
        let fx = fixture("exhaust", &[("README.md", "old\n")]);
        let model = FakeModel::new(&["bad\n", "still bad\n"]);
        let verify = ["grep", "-c", "good", "README.md"];
        let outcome = execute_task(&cfg(&fx), &task("t3", &["README.md"], &verify, 10), &model).unwrap();
        assert!(!outcome.success);
        assert_eq!(outcome.attempts, 2);
        assert!(!outcome.last_error.is_empty());
        assert_eq!(commit_count(&fx, "HEAD"), 1);
    }

    #[test]
    fn verification_timeout_is_reported_and_killed() {
        let fx = fixture("timeout", &[("README.md", "old\n")]);
        let model = FakeModel::new(&["new\n", "new\n"]);
        let verify = ["sleep", "30"];
        let started = Instant::now();
        let outcome = execute_task(&cfg(&fx), &task("t4", &["README.md"], &verify, 1), &model).unwrap();
        assert!(!outcome.success);
        assert!(outcome.last_error.contains("timed out after 1s"));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn multi_file_success_and_rejects_unrequested_file() {
        let fx = fixture("multi", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
        let good = "=== FILE: a.txt ===\nA\n=== END FILE ===\n=== FILE: b.txt ===\nB\n=== END FILE ===\n";
        let model = FakeModel::new(&[good]);
        let outcome = execute_task(&cfg(&fx), &task("t5", &["a.txt", "b.txt"], &["true"], 10), &model).unwrap();
        assert!(outcome.success);
        let worktree = fx.home.join("worktrees").join("t5");
        assert_eq!(fs::read_to_string(worktree.join("a.txt")).unwrap(), "A\n");
        assert_eq!(fs::read_to_string(worktree.join("b.txt")).unwrap(), "B\n");

        let fx = fixture("multi-bad", &[("a.txt", "a\n"), ("b.txt", "b\n")]);
        let bad = "=== FILE: a.txt ===\nA\n=== END FILE ===\n=== FILE: c.txt ===\nC\n=== END FILE ===\n";
        let model = FakeModel::new(&[bad]);
        let err = execute_task(&cfg(&fx), &task("t6", &["a.txt", "b.txt"], &["true"], 10), &model).unwrap_err();
        assert!(format!("{err:#}").contains("unrequested file"));
    }

    #[test]
    fn rejects_dirty_checkout_and_existing_branch() {
        let fx = fixture("dirty", &[("README.md", "old\n")]);
        fs::write(fx.repo.join("README.md"), "dirty\n").unwrap();
        let model = FakeModel::new(&["new\n"]);
        let err = execute_task(&cfg(&fx), &task("t7", &["README.md"], &["true"], 10), &model).unwrap_err();
        assert!(format!("{err:#}").contains("dirty"));

        let fx = fixture("branch", &[("README.md", "old\n")]);
        git_ok(&fx.repo, &["branch", "factory/t8"]);
        let model = FakeModel::new(&["new\n"]);
        let err = execute_task(&cfg(&fx), &task("t8", &["README.md"], &["true"], 10), &model).unwrap_err();
        assert!(format!("{err:#}").contains("already exists"));
    }

    #[test]
    fn parse_ticket_and_profile_defaults_work_together() {
        let defaults = TaskDefaults {
            verify_cmd: vec!["cargo".into(), "build".into()],
            max_attempts: 2,
            timeout_secs: 30,
        };
        let task = crate::contracts::parse_ticket("x", "target: README.md\nDo it", &defaults).unwrap();
        assert_eq!(task.verify_cmd, vec!["cargo".to_string(), "build".to_string()]);
        assert_eq!(task.max_attempts, 2);
        assert_eq!(task.timeout_secs, 30);
    }
}
