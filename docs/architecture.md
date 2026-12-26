# Software Factory — target architecture

## Delivery contract

The project is delivered in two deliberately separated stages:

1. **Stage 1 — implementation:** build the complete product surface and all intended modules. Do not spend this stage running the test campaign or claiming behavior is validated. Code review, type/API consistency, documentation and implementation checks are allowed.
2. **Stage 2 — verification:** freeze feature work and run the complete validation matrix: unit, integration, end-to-end, security, resilience, concurrency, recovery, local PolyStrata and real-project acceptance tests. Fix defects found here without adding unrelated features.

A feature is not "done" merely because its source file exists. Stage 1 completion means all modules are wired into the executable, configuration and operator workflows; Stage 2 completion means their behavior has been demonstrated.

## Product objective

A local-first software factory, controlled by the operator, that can work on multiple independent Git repositories using the local PolyStrata OpenAI-compatible API and the configured Qwen model. It should turn a high-level objective into a planned, reviewed, implemented, and packaged change while keeping the operator in control of privileged actions.

## Runtime topology

- One local Rust service/CLI process.
- One configured PolyStrata endpoint and model identifier. The model identifier is a request label, not proof of the loaded checkpoint or adapters.
- A project registry. Every project has its own canonical repository, metadata, worktrees, task history, artifacts, and memory.
- A scheduler with bounded concurrency. Default model concurrency is one because the local inference server may serialize requests; make the limit configurable only after Stage 2 establishes safe behavior.
- SQLite as the durable source of truth for projects, tasks, plans, agent messages, approvals, runs, artifacts, and audit events.
- Filesystem workspaces for Git worktrees, logs, generated artifacts, and per-project memory snapshots.
- Local HTTP API and browser dashboard for operator control; CLI remains fully usable without the dashboard.

## Agent roles

Agents are role configurations over the same local model, not claims of independent models or consciousness. Each role has a narrow contract, context budget, output schema, and allowed tools.

1. **Product/Project Manager:** turns the request into acceptance criteria, scope, risks and milestones.
2. **Architect:** inspects repository structure and proposes module/API/data changes; cannot edit files.
3. **Planner:** creates a dependency-aware task graph with explicit completion criteria.
4. **Developer:** implements one bounded task in its assigned worktree and returns structured file changes.
5. **Tester:** prepares test plans and, in Stage 2, runs approved validation commands.
6. **Reviewer:** reviews diffs against requirements, security rules and repository conventions; cannot approve its own changes.
7. **Debugger:** diagnoses failed verification and proposes/implements bounded corrections.
8. **Release Manager:** assembles changelog, versioning and release artifacts; publication remains approval-gated.

Agents are orchestrated sequentially by default. A task may only be delegated when its dependencies are satisfied. Every agent output is stored with role, model label, prompt version, task, project, timestamps, and token/latency metadata when available.

## Task lifecycle

`REQUESTED -> ANALYZING -> PLANNED -> AWAITING_PLAN_APPROVAL -> READY -> RUNNING -> AWAITING_REVIEW -> AWAITING_OPERATOR_APPROVAL -> COMPLETED`

Failure and interruption states: `BLOCKED`, `FAILED`, `CANCELLED`, `PAUSED`. State changes are persisted and audited. Resume must recover from the last durable checkpoint without duplicating commits or external side effects.

- Planning approval is configurable per project; default required for broad or destructive changes.
- Every task gets an immutable ID, project ID, parent plan ID, dependencies, acceptance criteria, risk classification and execution budget.
- Each implementation task receives a separate worktree/branch and bounded file/command permissions.
- A task cannot mark itself complete. The reviewer and workflow engine determine readiness; the operator authorizes privileged integration.

## Project isolation and memory

Project registry entries include a stable ID, display name, repository path, default branch, language/toolchain hints, policy profile, and workspace root. Reject duplicate IDs and ambiguous repository paths.

Each project has isolated:
- Git worktrees and task branches;
- SQLite-linked task/agent/run history;
- architecture map and repository instructions;
- decisions, conventions, dependency map and known hazards;
- artifacts, logs and generated reports.

Memory is evidence-backed and versioned. Store source file/commit references and confidence. Do not silently convert model guesses into facts. Cross-project memory sharing is disabled by default.

## Execution and security

- No shell interpolation. Commands are executable plus argument arrays.
- Every command must match a project allowlist or receive explicit operator approval.
- A real sandbox backend is required before untrusted model-generated code can be executed. Linux backend target: bubblewrap or an equivalent namespace/container boundary, with read-only base filesystem, writable task worktree only, no host secrets, no network by default, resource limits, process-group termination and bounded logs. If sandbox prerequisites are unavailable, execution is blocked rather than silently downgraded.
- Sandbox profiles define CPU, memory, process, disk, wall-clock, network and filesystem limits.
- Secrets are never included in model context or task worktrees by default.
- Generated changes are restricted to repository-relative paths; reject traversal, symlinks, Git metadata and special files.
- All actions are audited. No autonomous signing, contract acceptance, payment, account changes, merge, release publication, deployment, or outbound communication.
- GitHub read operations may be automatic. Push, PR creation, merge, release and deployment require explicit operator policy/approval.
- Cancellation kills the complete task process group and records partial work for inspection.

## Git and delivery

- Never edit a user's source checkout; use worktrees.
- Branch naming is deterministic and collision-safe.
- Preserve all existing worktrees/branches; never reset or delete without explicit operator authorization.
- Reviewer sees complete diff, changed-file inventory, commands, logs, risks and acceptance criteria.
- Approved task can create a local commit. Push/PR/merge/release are separate approval-gated actions.
- Produce a delivery report with summary, files, commit, test evidence, known limitations and rollback instructions.

## Operator interfaces

### CLI
- `sf init`, `sf project add/list/show`
- `sf task create/list/show/cancel/resume`
- `sf plan approve/reject`
- `sf review show/approve/reject`
- `sf run`, `sf status`, `sf logs`
- `sf policy show/set`
- `sf report`

### Local dashboard
- Project overview and recent activity.
- Task queue, plans, dependencies and progress.
- Agent activity and model request telemetry.
- Diff/review view with explicit approvals.
- Logs, artifacts, reports and policy configuration.
- Service health and PolyStrata connectivity/model metadata.

Dashboard binds to loopback by default. Remote access requires explicit configuration and authentication.

## Main modules

- `domain`: IDs, states, policies, task/project contracts.
- `storage`: SQLite migrations, repositories, audit/event log.
- `projects`: registry, repository discovery, project profiles.
- `llm`: PolyStrata client, timeouts, response parsing, model metadata.
- `agents`: role prompts, structured outputs, context assembly.
- `planning`: requirements, task graph, dependency scheduler.
- `memory`: project facts, decisions, architecture index, provenance.
- `git`: worktree/branch/diff/commit operations.
- `sandbox`: Linux isolation backend and policy enforcement.
- `execution`: command registry, budgets, cancellation, logs.
- `review`: independent review and approval gates.
- `github`: read-only discovery plus separately approved write operations.
- `artifacts`: reports, changelogs, release bundles.
- `api` and `dashboard`: local operator interface.
- `cli`: operator commands and service lifecycle.
- `telemetry`: audit events, request timing, cost/resource metrics.

## Stage 1 implementation order

1. Replace the prototype ticket runner with a proper domain model, SQLite persistence and migrations.
2. Project registry and isolated workspaces.
3. PolyStrata client and role-based agent runtime with strict structured contracts.
4. Planner, task graph and resumable scheduler.
5. Git worktree engine and multi-file patch application.
6. Sandbox and command policy enforcement.
7. Independent review, approval workflow and audit trail.
8. Project memory with provenance.
9. CLI, local API and dashboard.
10. GitHub integration and delivery/report generation.
11. Complete operator documentation, configuration examples and packaging.

### Implementation progress (not validation)

- [x] Domain task lifecycle and guarded state transitions.
- [x] Initial SQLite schema and migration versioning.
- [x] SQLite project registry and project lookup/list operations.
- [x] Canonical Git repository-root validation at project registration.
- [x] Per-project workspace directories for worktrees, artifacts, memory and logs.
- [x] Runner configuration resolves registered repositories from SQLite; legacy TOML manifests remain a read-only fallback.
- [x] PolyStrata role-based agent runtime with eight role contracts and strict JSON output.
- [x] CLI invocation of a role against a persisted task; outputs are stored in agent history and audit log.
- [x] Planner output validation, DAG persistence and normalized dependency edges in SQLite.
- [x] Plan inspection and explicit operator approval/rejection with approval/audit records.
- [x] Transactional claim and persistent run records for plan nodes.
- [x] Developer patch preparation in independent per-node Git clones under `FACTORY_HOME/workspace/`; source repositories are not modified by task branches or generated files.
- [x] Scheduler blocks dependent nodes until predecessor status is REVIEWED.
- [ ] Independent review workflow to mark nodes REVIEWED, plus automatic downstream scheduling.
- [ ] Optional OS sandbox and resource quotas (not part of current workspace-only decision); process recovery/reconciliation.
- [ ] Sandbox, review/approval workflow, API/dashboard and delivery tooling.

These checkboxes record implementation presence only, not verified behavior. The full Stage 2 campaign remains pending.

No stage-1 feature may be represented as validated until Stage 2.

## Stage 2 verification matrix

- Build, formatting, lint and dependency/license review.
- Domain/state transition and SQLite migration tests.
- Multi-project isolation and path/symlink traversal tests.
- Agent schema, prompt-injection and malformed-output tests.
- PolyStrata health/models/chat-completions compatibility with the actual local service.
- Planner DAG correctness, cycle detection, dependency scheduling and resume.
- Git worktree collision, dirty checkout, partial commit and recovery cases.
- Sandbox escape attempts, secret isolation, network policy and resource limits.
- Process-tree cancellation, timeout, log truncation and disk exhaustion.
- Reviewer disagreement, approval denial and audit completeness.
- Dashboard/API authentication, loopback binding and CSRF/request validation.
- GitHub permission boundaries and approval-gated write operations.
- End-to-end acceptance on disposable Rust, Go and Python repositories.
- Recovery after process crash/reboot and interrupted inference.
- Performance/memory/concurrency profiling on the user's actual hardware.

## Definition of complete

The factory is complete only when an operator can register multiple repositories, submit a high-level goal, inspect and approve a plan, watch role-based agents implement bounded tasks in isolated worktrees, review diffs and evidence, approve delivery, and recover or resume interrupted work. Stage 2 must demonstrate this flow against the user's actual PolyStrata/Qwen setup.
