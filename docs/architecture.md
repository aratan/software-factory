# Software Factory — implementation architecture

## Delivery contract

The project is delivered in two deliberately separated stages:

1. **Stage 1 — implementation:** finish all modules, wiring, operator workflows, persistence, error handling and documentation. Do not run the full test campaign or claim behavior is validated.
2. **Stage 2 — verification:** freeze feature scope, then run unit, integration, end-to-end, security, resilience, concurrency, recovery, local PolyStrata and real-project acceptance checks. Fix defects found without adding unrelated features.

A feature is not complete merely because its source file exists. Stage 1 is complete only when the full intended operator workflow is implemented and connected. Stage 2 demonstrates whether that implementation works.

## Product objective

A local-first software factory controlled by the operator. It accepts a high-level objective, builds a dependency-aware plan, implements bounded tasks using the local PolyStrata model, carries reviewed predecessor changes into dependent tasks, assembles a final local delivery branch, and keeps plan, review, delivery and GitHub actions behind explicit operator approvals.

## Runtime topology

- One Rust CLI process or local HTTP server.
- One configured PolyStrata OpenAI-compatible endpoint and requested model label.
- Eight role prompts over the same local model; they are not eight independent models.
- SQLite is the durable source of truth for projects, tasks, plans, dependency edges, agent messages, approvals, runs, artifacts, project memory and audit events.
- Filesystem workspaces hold per-task clones, final delivery clones, reports and project-specific files.
- Scheduler supports both one-shot CLI execution and a resident polling loop. SQLite transactional claims prevent a node from being treated as available after it has been claimed. The resident loop dispatches one eligible node per approved plan per pass; reviewer/operator gates remain mandatory.
- Dashboard binds to loopback only. CLI remains usable without the dashboard.

The model identifier is only the label sent to PolyStrata. The /v1/models endpoint can report available model labels, but it does not prove which checkpoint or LoRA adapters are actively loaded.

## Project and workspace model

Project registry records contain a stable ID, display name, canonical source repository path and default branch.

All task-generated source changes are written beneath:

~~~text
FACTORY_HOME/workspace/
  projects/<project-id>/
    tasks/<parent-task>-<plan-node>-<run-id>/
    deliveries/<plan-id>/
    artifacts/
    memory/
    logs/
~~~

The source repository is read-only input. Each plan node gets a fresh independent local clone. The final delivery is assembled in another fresh clone. Existing workspace copies are never reset or silently reused. A retry gets a new unique run directory.

Application-level path checks canonicalize workspace roots and reject traversal, symlinks, Git metadata paths, special files and oversized generated files. Parent directories are checked before clone or write operations.

**There is no operating-system sandbox.** This is the explicit design decision. Software Factory does not execute generated code, project build scripts, tests, shell commands or model-provided commands. The old queue runner is disconnected from the active executable because its verifier executes with the current user's permissions. Workspace path checks are not a security boundary against a compromised process running as the same user.

## Agent roles and permissions

All roles call the same configured local model using bounded system prompts and a strict JSON contract.

1. Product Manager — scope, acceptance criteria, constraints and risks.
2. Architect — repository inspection and architecture/file impact proposal.
3. Planner — dependency-aware plan with explicit acceptance criteria.
4. Developer — complete file contents for one bounded task; only this role may return file changes.
5. Tester — proposes validation plans; does not execute tests in Stage 1.
6. Reviewer — examines the complete task diff and acceptance criteria; returns structured findings; cannot edit files or approve.
7. Debugger — diagnoses supplied failure evidence and proposes bounded corrections.
8. Release Manager — prepares release summaries and rollback notes; cannot publish.

Repository content, project instructions, memory and model output are untrusted data. Project memory is scoped by project and carries source references and confidence labels. It is included as context, never as authority.

## Planning and execution lifecycle

Parent task lifecycle:

~~~text
REQUESTED
  -> ANALYZING
  -> PLANNED
  -> AWAITING_PLAN_APPROVAL
  -> READY
  -> RUNNING
  -> AWAITING_REVIEW
  -> AWAITING_OPERATOR_APPROVAL
  -> COMPLETED
~~~

Plan node lifecycle:

~~~text
PENDING -> RUNNING -> PATCH_READY -> AWAITING_OPERATOR_APPROVAL -> REVIEWED
                    \-> FAILED / BLOCKED
                                      \-> PENDING (explicit retry)
                                      \-> REJECTED -> PENDING (explicit retry)
~~~

- Planner output is validated as a closed acyclic graph. IDs, objectives, acceptance criteria, dependencies and duplicate edges are checked.
- Plans and dependency edges are persisted transactionally.
- The operator must approve a plan before execution.
- Scheduler claims one eligible node and creates a durable run record.
- A node is eligible only when every predecessor is REVIEWED.
- Reviewed predecessor file changes are carried into downstream clones.
- Conflicting edits from unrelated branches are rejected during dependency integration and final assembly. A dependent node may intentionally supersede an ancestor's file.
- Each task workspace path is recorded before the model is invoked, so failures retain an inspectable location.
- Interrupted RUNNING nodes are reconciled to BLOCKED. An operator inspects the workspace and explicitly retries; the retry gets a fresh directory.
- Reviewer output is persisted. Only the operator can mark a reviewed node REVIEWED or REJECTED.
- Once every node is REVIEWED, the parent task enters AWAITING_OPERATOR_APPROVAL.

## Final delivery

The delivery builder:

1. Requires an approved plan and every plan node REVIEWED.
2. Creates a fresh clone of the registered source repository under the project's deliveries directory.
3. Orders plan nodes topologically.
4. Applies reviewed task outputs while rejecting conflicting edits from unrelated nodes.
5. Creates a local delivery branch and local commit with Git hooks disabled.
6. Generates a Markdown delivery report containing the plan, node results, reviewer output, branch and commit.
7. Records the report and commit workspace as artifacts with SHA-256 metadata.

The operator inspects the final integrated diff and report, then explicitly approves delivery. Only then can the GitHub CLI actions push the branch and create a pull request. Merge, release, deployment and publication are not automated.

## Project memory

SQLite memory entries include project ID, kind, key, content, source reference, confidence, version and timestamps. Supported confidence labels are verified, observed, inferred and unverified. Memory is never shared across projects by default. Agent prompts explicitly treat memory as untrusted context.

## Local API and dashboard

The HTTP server:
- accepts only loopback bind addresses;
- handles connections concurrently with a hard cap of 32 active connections;
- limits request header and body sizes;
- serves a static dashboard, bounded JSON endpoints and an OpenAPI 3.1 document;
- supports project/task reads, task creation, project-memory search/write, persisted agent-message and audit-event reads, plan generation and reads, one-node execution, independent node review, explicit retry, approvals and delivery preparation through versioned /api/v1 routes;
- uses a bearer token for plan, review and delivery approvals;
- has no cross-origin allowance and sends no-store, nosniff and frame-denial headers;
- does not expose a route for arbitrary command execution or file writes.

Dashboard views include projects, tasks, pending plans, pending node reviews and delivery-ready plans. Read-only data does not require the token; state-changing approvals do.

## GitHub integration

GitHub operations use the local Git and GitHub CLI tools. They are separate explicit commands:

- status checks the delivery's origin and GitHub CLI authentication.
- push sends the approved local delivery branch to origin.
- pr-create creates a pull request against the registered default branch and uses the delivery report as its body.

These actions require the parent task to be COMPLETED, which requires explicit delivery approval. The factory never pushes or creates a PR automatically.

## CLI surface

- db init/status
- project register/list/show
- task create/show/transition
- agent roles/run
- plan generate/show/approve/reject
- run next/status/recover/retry
- scheduler run --once / --interval-secs
- review run/show/approve/reject
- memory put/search
- delivery prepare/approve
- github status/push/pr-create
- polystrata status
- serve

## Implementation status (not validation)

Implemented in the current branch:
- [x] Domain lifecycle and guarded task transitions.
- [x] SQLite schema migrations through version 4.
- [x] Project registry, canonical repository-root checks and per-project workspace setup.
- [x] PolyStrata client with bounded request timeouts, bounded response size and model discovery.
- [x] Eight role prompts, strict JSON output, role-specific file/task permissions and bounded repository context.
- [x] SQLite-backed task creation, agent history and audit events.
- [x] Planner DAG validation, persistence and explicit plan approval.
- [x] Transactional scheduler claims and durable run records.
- [x] Independent task clones, workspace path checks and bounded Developer file writes.
- [x] Reviewed predecessor changes integrated into dependent task workspaces.
- [x] Structured Reviewer findings and explicit operator review decisions.
- [x] Interrupted run reconciliation and explicit retry into a fresh workspace.
- [x] Project memory with provenance/confidence and agent-context integration.
- [x] Loopback-only concurrent local API and dashboard with bearer-token approvals.
- [x] Versioned API endpoints for task creation, task/plan status, plan generation, node execution and explicit retry.
- [x] OpenAPI 3.1 document served at /openapi.json.
- [x] Resident approved-plan scheduler with configurable polling interval.
- [x] Linux x86_64 release workflow, SHA-256 archive and run.sh launcher.
- [x] CI on pushes and pull requests for formatting, Clippy and release compilation (without executing the Stage 2 test campaign).
- [x] Final topological delivery assembly, local commit, report and SHA-256 artifact records.
- [x] Explicit GitHub branch push and pull request creation after final delivery approval.
- [x] README and operator workflow documentation updated for workspace-only operation.

Not part of this design:
- [x] No OS sandbox, container or namespace backend.
- [x] No automatic execution of generated code, build scripts or tests.
- [x] No autonomous push, merge, deployment, release publication, signing, payments or external communication.

Still to finish before Stage 1 can be declared complete:
- [ ] Final source-level consistency and security review of every active module and CLI path.
- [ ] Complete source-level consistency review of every API/CLI transition and ensure every documented route and command has the intended behavior without running tests.
- [x] Packaging/install instructions, Linux release workflow, run.sh launcher and operator runbook.
- [ ] Reconcile the PR description and tracking issue with the workspace-only scope and actual implementation.

These checkboxes describe code presence only. No test campaign or real PolyStrata acceptance run has been performed.

## Stage 2 verification matrix

- Build, formatting, Clippy, dependency/license review.
- SQLite migrations and all task/node state transitions.
- Project isolation, workspace symlink/traversal and special-file cases.
- Agent schema, malformed output, prompt injection and role-permission enforcement.
- PolyStrata /v1/models and chat-completions compatibility with the actual local service and active Qwen/LoRA configuration.
- Planner DAG correctness, topological order, concurrent claims and dependency scheduling.
- Failure persistence, interrupted-run recovery, retry directory uniqueness and partial-output inspection.
- Reviewer findings, operator rejection, retry and final approval gates.
- Final delivery assembly, dependent overrides, unrelated-branch conflicts, local commit and artifact integrity.
- API loopback binding, bearer authentication, request limits, dashboard behavior and CSRF/CORS protections.
- GitHub authentication, push and PR creation permissions.
- End-to-end acceptance against disposable Rust, Go and Python repositories.
- Recovery after process crash/reboot and interrupted inference.
- Performance and memory profiling on the user's actual hardware.

## Definition of complete

Stage 1 is complete when an operator can register projects, submit an objective, approve a dependency-aware plan, run bounded Developer tasks in workspace clones, review each output, carry approved dependencies forward, assemble and inspect a final local delivery, approve it, and optionally push/create a GitHub PR explicitly. Stage 2 must then demonstrate this flow against the user's actual PolyStrata/Qwen setup.
