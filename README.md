# Software Factory

Local-first Rust software factory driven by the PolyStrata OpenAI-compatible API. It uses one local model through bounded role contracts, SQLite-backed planning and scheduling, isolated project workspaces, independent review, operator approvals, and explicit GitHub delivery actions.

## Runtime configuration

Defaults:

- PolyStrata API: http://127.0.0.1:8081/v1/chat/completions
- Requested model label: swift-qwen4-35b-a3b-iq2
- Temperature: 0.15
- Maximum generated tokens: 4096
- Connect/write/read timeouts: 10s / 30s / 240s
- Default workspace home: .factory/
- Dashboard/API: http://127.0.0.1:8787 (loopback only)

Configure:

~~~bash
export FACTORY_HOME="$HOME/.local/share/software-factory"
export POLYSTRATA_URL="http://127.0.0.1:8081/v1/chat/completions"
export POLYSTRATA_MODEL="swift-qwen4-35b-a3b-iq2"
# Optional if PolyStrata authentication is enabled:
# export POLYSTRATA_API_KEY="..."
# Optional when registering an unregistered default project:
# export TARGET_REPO="$HOME/src/my-project"
# export DEFAULT_BRANCH="main"
# Optional stable dashboard token; otherwise an ephemeral token is printed:
# export SF_API_TOKEN="..."
~~~

## Build and install

~~~bash
cargo build --release
install -Dm755 target/release/software-factory "$HOME/.local/bin/software-factory"
install -Dm755 run.sh "$HOME/.local/bin/software-factory-run"
software-factory-run --help
~~~

Ensure "$HOME/.local/bin" is in PATH. The release archive contains the executable and run.sh. From an extracted archive, launch the exact packaged binary with `bash run.sh --help` or `bash run.sh serve`. The launcher never silently downloads or installs software.

The model value is the identifier sent in the request. It does not prove which checkpoint or LoRA adapters PolyStrata has actually loaded. Use software-factory polystrata status to inspect the server's /v1/models response; verify active adapters in PolyStrata itself.

## First-time setup

~~~bash
software-factory db init
software-factory polystrata status
software-factory project register backend "Backend service" "$HOME/src/backend" main
software-factory project list
software-factory task create backend "Improve authentication" "Inspect the authentication flow and implement the requested corrections while preserving API compatibility."
~~~

Projects are stored in SQLite. Registration requires an existing Git repository root and a locally available default branch. Each project receives a dedicated workspace under:

~~~text
FACTORY_HOME/
  software-factory.sqlite3
  workspace/
    projects/<project-id>/
      tasks/
      deliveries/
      artifacts/
      memory/
      logs/
~~~

The original repository is used as read-only input. Each implementation node receives a fresh local Git clone under workspace/projects/<project-id>/tasks/. The final assembled delivery receives another fresh clone under deliveries/<plan-id>/. No task branch or generated source file is written into the original checkout.

## Complete implementation workflow

~~~bash
# 1. Ask the Planner to create a dependency-aware plan.
software-factory plan generate <task-id>
software-factory plan show <plan-id>

# 2. Approve the plan explicitly.
software-factory plan approve <plan-id>

# 3. Execute one dependency-ready node at a time.
software-factory run next <plan-id>
software-factory run status <plan-id>

# Pause, resume or cancel the parent task using guarded transitions.
software-factory task transition <task-id> PAUSED
software-factory task transition <task-id> RUNNING
software-factory task transition <task-id> CANCELLED

# 4. Independently review each PATCH_READY node.
software-factory review run <plan-id> <task-key>
software-factory review show <plan-id> <task-key>
software-factory review approve <plan-id> <task-key>
# Or reject it, correct/retry it, and review the new output:
software-factory review reject <plan-id> <task-key>
software-factory run retry <plan-id> <task-key>

# 5. Once all nodes are REVIEWED, assemble the delivery.
software-factory delivery prepare <plan-id>
# Inspect the integrated branch and report under workspace/projects/<project-id>/.
# Final operator approval is separate:
software-factory delivery approve <plan-id>

# 6. Optional GitHub actions, each explicitly invoked by the operator.
software-factory github status <plan-id>
software-factory github push <plan-id>
software-factory github pr-create <plan-id> "Implement authentication improvements"
~~~

The scheduler persists node claims and run records. Run one scheduling pass with `software-factory scheduler run --once`, or keep a resident dispatcher running with `software-factory scheduler run --interval-secs 5`. It dispatches at most one dependency-ready node per approved plan per pass. It does not bypass reviewer or operator gates. Dependencies are not eligible until all predecessor nodes are REVIEWED. Their reviewed file changes are carried into downstream workspaces. When assembling the final delivery, downstream changes may supersede ancestor changes; conflicting edits from unrelated branches are rejected instead of silently overwritten.

If the process stops while a node is running:

~~~bash
software-factory run recover
software-factory run status <plan-id>
~~~

Interrupted workspaces are retained and marked BLOCKED. Inspect the saved workspace before retrying. A retry creates a new unique workspace; it does not reset or reuse the previous one.

## Project memory

Memory is project-scoped, versioned and carries a source reference and confidence label. It is included in agent context as untrusted evidence, not as instructions.

~~~bash
software-factory memory put backend decision auth-library "Keep the existing authentication library" "docs/architecture.md@commit-sha" verified
software-factory memory search backend authentication
~~~

Confidence values: verified, observed, inferred, unverified.

## Local dashboard and API

Start the local operator interface:

~~~bash
software-factory serve
# Or choose another loopback address:
software-factory serve 127.0.0.1:8787
~~~

Open the dashboard URL printed by the process. Read-only views show projects, tasks, pending plans and implementation reviews. Plan, review and delivery approvals require the bearer token printed at startup (or configured through SF_API_TOKEN). The dashboard holds the token only in page memory. The API refuses non-loopback bind addresses.

Read-only endpoints:

- GET /health
- GET /openapi.json — OpenAPI 3.1 document
- GET /api/projects
- GET /api/tasks
- GET /api/pending
- GET /api/plans/<plan-id>
- GET /api/v1/projects
- GET /api/v1/projects/<project-id>/memory?q=<term>
- GET /api/v1/tasks/<task-id>
- GET /api/v1/tasks/<task-id>/messages — persisted agent responses
- GET /api/v1/tasks/<task-id>/events — audit trail
- GET /api/v1/plans/<plan-id> — plan status and node rows

Versioned workflow endpoints (all mutations require Authorization: Bearer <token>):

- POST /api/v1/projects/<project-id>/tasks — JSON body: { "title": "...", "objective": "..." }
- POST /api/v1/tasks/<task-id>/transition — guarded PAUSED/RUNNING/CANCELLED lifecycle transitions (JSON body: { "status": "PAUSED" })
- POST /api/v1/tasks/<task-id>/plan — generate and persist a dependency-aware plan through PolyStrata
- POST /api/v1/plans/<plan-id>/run-next — execute one dependency-ready node
- POST /api/v1/plans/<plan-id>/nodes/<task-key>/review — run the independent Reviewer agent and store its findings for operator approval
- POST /api/v1/plans/<plan-id>/nodes/<task-key>/retry — explicitly queue a retry
- POST /api/v1/projects/<project-id>/memory — store a project-scoped memory entry
- POST /api/v1/plans/<plan-id>/approve|reject — decide on a plan
- POST /api/v1/plans/<plan-id>/nodes/<task-key>/approve|reject — decide on an existing review
- POST /api/v1/delivery/<plan-id>/prepare|approve — prepare and approve a delivery
- Existing compatibility approval routes: POST /api/plans/<plan-id>/approve|reject, POST /api/plans/<plan-id>/nodes/<task-key>/approve|reject, and POST /api/delivery/<plan-id>/prepare|approve

The server handles requests concurrently with a 32-connection cap, bounded request sizes and loopback-only binding. Long-running planning/execution requests occupy one connection while they run; use the CLI scheduler for continuous dispatch. The dashboard remains a lightweight operator view, not a replacement for the CLI's complete review and GitHub workflows.

## Agent roles

Eight role prompts use the configured local model; they are role-separated calls, not eight independent models:

- product_manager
- architect
- planner
- developer
- tester
- reviewer
- debugger
- release_manager

Run an individual role with software-factory agent run <role> <task-id>. The Planner alone can create plan nodes; the Developer alone can return file changes; the Reviewer can return structured findings but cannot edit files or approve its own work. All agent outputs are persisted and audited.

## Safety boundary and limitations

**There is no OS sandbox.** This is the explicit workspace-only design decision.

- Software Factory file creation and generated source changes are restricted to canonical paths beneath FACTORY_HOME/workspace/.
- Each task and final delivery use independent Git clones; source checkouts are not modified by the factory.
- Relative paths, traversal, .git access, symlinks, non-regular files and oversized generated files are rejected.
- The factory does not execute generated code, build scripts, tests, shell commands or model-provided commands.
- The old queue runner is not connected to the active CLI because its verifier executes with the current user's permissions.
- This is not a security boundary against a compromised process running as the same OS user. Such a process could still access files outside the workspace. Do not treat workspace path checks as a substitute for OS isolation.
- GitHub push and PR creation are explicit operator commands and require final delivery approval. The factory never merges, deploys, publishes releases, installs dependencies, signs documents, accepts contracts, pays invoices or sends outbound communications.

The delivery commit is local to the workspace until the operator explicitly pushes it. Review the final integrated diff before approving delivery or using the GitHub commands.

## Stage separation

**Stage 1 — implementation:** complete the modules and operator workflow. Do not run the full test campaign or claim behavior is validated.

**Stage 2 — verification:** freeze feature scope, then run unit, integration, end-to-end, security, resilience, concurrency, recovery, actual PolyStrata/Qwen and disposable-project acceptance checks. No Stage 2 test campaign has been run as part of this implementation work.

A generated delivery report records review evidence and explicitly states that no tests were run. Review approval is not proof that generated code works.


## Linux release

Push a version tag such as `v0.2.0` to trigger the Linux x86_64 release workflow. It publishes a tar.gz containing the release binary, run.sh and README, plus SHA256SUMS. CI runs formatting, Clippy and a release build on pushes and pull requests; it deliberately does not execute the Stage 2 test campaign.

```bash
git tag v0.2.0
git push origin v0.2.0
```
