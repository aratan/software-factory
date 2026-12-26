# Software Factory

A local-first software factory written in Rust. It uses the local PolyStrata OpenAI-compatible Chat Completions API and the configured Qwen4 model. Tasks run in dedicated Git worktrees, can update up to eight files, run an operator-selected verifier with a timeout, and commit only the listed generated files on a task branch.

## Local model

Defaults:

- API: `http://127.0.0.1:8081/v1/chat/completions`
- Model identifier: `swift-qwen4-35b-a3b-iq2`
- Temperature: `0.15`
- Maximum generated tokens: `4096`
- HTTP connect/write/read timeouts: 10s / 30s / 240s

The model identifier is sent to PolyStrata; it does not prove which checkpoint or adapter the server has loaded. Confirm the loaded model in your PolyStrata instance. Override `POLYSTRATA_MODEL` only if its API expects another identifier.

## Configure

```bash
export FACTORY_HOME="$HOME/.local/share/software-factory"
export TARGET_REPO="$HOME/projects/default-repository"
export POLYSTRATA_URL="http://127.0.0.1:8081/v1/chat/completions"
export POLYSTRATA_MODEL="swift-qwen4-35b-a3b-iq2"
# Optional, only if PolyStrata authentication is enabled:
# export POLYSTRATA_API_KEY="..."
```

The `default` project uses `TARGET_REPO`. Additional repositories are registered independently:

```text
$FACTORY_HOME/
  projects/
    backend.toml
    frontend.toml
  queue/
  worktrees/
```

Example `$FACTORY_HOME/projects/backend.toml`:

```toml
repository = "/home/user/projects/backend"
```

Each project gets its own worktree namespace and Git branches. Project IDs may contain ASCII letters, digits, hyphens and underscores. Repository paths in manifests should be absolute paths to existing Git checkouts.

## Queue a task

Create `$FACTORY_HOME/queue/fix-readme.md`:

```text
project: default
target: README.md
verify: cargo test
timeout: 300
attempts: 3

Improve the installation instructions and update any related configuration examples.
```

- `project:` is optional and defaults to `default`.
- `target:` must name an existing UTF-8 text file and anchors the task.
- `verify:` is a trusted operator command, split into executable and arguments; it is never run through a shell.
- `timeout:` is optional, in seconds (default 300; maximum 3600).
- `attempts:` is optional (default 3; maximum 3).

The model returns a JSON object containing 1–8 complete file contents. It may create files and update existing files, but cannot delete files. Paths are checked for traversal, duplicate entries, Git metadata access, and symlinks. Each generated file is limited to 512 KiB.

Run with `cargo run --release`. Successful tickets move to `done/`; failed tickets move to `failed/`. Worktrees are retained for inspection. Existing branches and worktree directories are never reset or silently reused.

## Safety boundary

**This is not a security sandbox.** The verifier runs with the current user's permissions. Its direct child process is terminated after the configured timeout, and captured stdout and stderr are each limited to 1 MiB when read, but this does not impose CPU, memory, disk, network, or descendant-process isolation. Only process trusted queue files and trusted verifier commands. Use a dedicated low-privilege OS account/container for untrusted projects.

The factory does not push, create pull requests, merge, deploy, install dependencies, or publish releases. Review the complete worktree diff and test results before integrating changes. The model output is untrusted.

## Validation

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```

CI runs tests and Clippy on pull requests. Run `cargo fmt --all` locally before committing. A green CI run validates compilation and automated tests only; it does not validate connectivity to your local PolyStrata instance or prove the loaded model identity.

## Current scope

Implemented: local inference configuration, optional bearer token, multiple independent repositories, per-task worktrees, validated multi-file create/update, bounded HTTP and verifier timeouts, bounded verifier log reads, retry prompts containing the latest generated files, and unit tests for patch validation and ticket parsing.

Not implemented: OS-level sandboxing/resource quotas, role-separated agents, autonomous architecture planning, persistent project memory, automatic dependency installation, GitHub PR creation, human approval UI, deployment, or release automation.
