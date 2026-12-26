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

Projects are stored in SQLite. Registration requires an existing Git repository root and a locally existing default branch; paths are canonicalized. Each registered project receives its own workspace under `$FACTORY_HOME/projects/<id>/` with `worktrees/`, `artifacts/`, `memory/` and `logs/`. The task runner resolves registered repository paths from SQLite; legacy TOML manifests remain a read-only fallback for older installations. Project IDs may contain ASCII letters, digits, hyphens and underscores.

## Persistent state and operator commands

The SQLite database is stored at `$FACTORY_HOME/software-factory.sqlite3` (default: `.factory/software-factory.sqlite3`). It is initialized automatically by the database and project/task commands. Schema migrations are versioned with SQLite's `user_version`.

```bash
software-factory db init
software-factory db status
software-factory project register backend "Backend service" "$HOME/src/backend" main
software-factory project list
software-factory project show backend
software-factory task create backend "Fix login flow" "Inspect and correct the login flow, preserving existing API behavior."
software-factory task show <task-id>
software-factory task transition <task-id> ANALYZING
```

Task state transitions are checked against the lifecycle and recorded in the audit log. Invalid transitions are rejected. The database persists project registration, tasks, plans and dependency edges, agent messages, approvals, scheduler run records and audit events. All task copies and generated source files are stored under `FACTORY_HOME/workspace/`. Artifact indexing remains pending.

The original Markdown queue runner remains available as the default command path. The persistent task workflow is being built in stages and is not yet connected to the agent scheduler.

## Role-based agents

Eight bounded roles use the same configured PolyStrata model: `product_manager`, `architect`, `planner`, `developer`, `tester`, `reviewer`, `debugger` and `release_manager`. Discover them with `software-factory agent roles`.

Run a role against a persisted task:

```bash
software-factory agent run planner <task-id>
software-factory agent run architect <task-id>
```

The agent must return the strict JSON output contract. Outputs are stored in the task's agent-message history and audit log. Planner output is required to contain tasks; developer output is required to contain bounded file changes. The generic `agent run` command records proposals only.

Generate a persisted dependency-aware plan and request operator approval:

```bash
software-factory plan generate <task-id>
software-factory plan show <plan-id>
software-factory plan approve <plan-id>
# or:
software-factory plan reject <plan-id>
```

Plan generation validates unique task IDs, acceptance criteria, known dependencies, self-dependencies and cycles. Plans and their normalized dependency graph are stored transactionally in SQLite. Approval records the operator decision in the approvals and audit tables and moves the parent task to `READY`; rejection returns it to `PLANNED`, allowing a replacement plan to be generated.

Execute one dependency-ready plan node:

```bash
software-factory run next <plan-id>
software-factory run status <plan-id>
```

The scheduler claims a pending node transactionally, creates a dedicated Git branch/worktree, invokes the Developer role, validates its bounded file output and writes the patch only into that worktree. Run records and node status are persisted so failures are visible and existing worktrees are never silently reused or reset. This stage does not execute generated code, run tests, commit, push or merge. Workspace path checks constrain Software Factory file operations; because there is no OS sandbox, this is not a security boundary against arbitrary processes running with the same user permissions.

For safety, only nodes whose dependencies have status `REVIEWED` are eligible. The independent review/approval workflow that advances a prepared node to `REVIEWED` is not implemented yet; therefore dependent nodes remain pending rather than consuming unreviewed predecessor output.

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

Implemented: the original local inference/ticket prototype; SQLite schema migration; project registration; durable task creation and lookup; guarded task lifecycle transitions; and audit records for project/task creation and status changes.

Implemented additionally: eight role contracts and a PolyStrata-backed agent invocation command; structured agent outputs are persisted against their task and audited. Agent invocations currently produce proposals only and are not yet orchestrated by a planner/scheduler.

Implemented additionally: planner output is validated as a DAG, persisted in SQLite with normalized dependency edges, and gated by explicit operator approval/rejection. The scheduler transactionally claims eligible plan nodes, records runs, creates isolated per-node worktrees/branches, invokes the Developer role and writes bounded patches into those worktrees.

Not implemented yet: execution of generated commands/code, real OS sandboxing and resource quotas, independent review that advances plan nodes to `REVIEWED`, automatic downstream scheduling, project memory, delivery approvals, local HTTP API/dashboard, GitHub integration, deployment, or release automation. The SQLite schema includes initial tables for these records, but their workflows are not implemented.
