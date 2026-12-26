# Software Factory

A local-first software factory written in Rust. It sends coding tasks to an OpenAI-compatible local inference endpoint (for example Strata-Poly-LoRA at `127.0.0.1:8081`), writes the proposed replacement into a dedicated Git worktree, runs a trusted local verification command, and commits successful work to a task branch.

## Scope

- Local model endpoint; no hosted model dependency.
- One or more existing target files per task.
- Bounded retries and isolated Git worktrees.
- Verification without `sh -c`, with a per-attempt timeout and bounded output capture.
- A branch commit on success, plus a JSON run report for every ticket.
- Human approval before a task branch is merged.
- No automatic push, pull request, merge, deployment, dependency installation, or release.

## Configure

```bash
export FACTORY_HOME="$HOME/.local/share/software-factory"
export TARGET_REPO="$HOME/projects/your-repository"
export POLYSTRATA_URL="http://127.0.0.1:8081/v1/chat/completions"
export POLYSTRATA_MODEL="your-loaded-local-model"
```

Set `POLYSTRATA_MODEL` to the exact model identifier accepted by PolyStrata. The default is deliberately generic; it does not assume a particular Qwen checkpoint or LoRA. `POLYSTRATA_TIMEOUT_SECS` sets the HTTP timeout for model requests (default `600`).

### Per-repository profile

You can put a `.software-factory.json` file in the target repository to change the defaults for all tickets in that repository:

```json
{
  "verify": ["cargo", "test", "--locked"],
  "max_attempts": 3,
  "timeout_secs": 600
}
```

Ticket directives override the profile. Unknown fields are rejected.

## Queue a task

Create `$FACTORY_HOME/queue/fix-readme.md`:

```text
target: README.md
verify: cargo test --locked
max_attempts: 3
timeout_secs: 600
Correct the installation instructions and keep the README concise.
```

Directives:

- `target:` — required, repeatable. Each path must be relative and must point to an existing UTF-8 text file inside the worktree.
- `verify:` — optional, whitespace-separated command executed as your user without a shell. Shell metacharacters are rejected.
- `max_attempts:` — optional, `1` to `3`.
- `timeout_secs:` — optional, positive. The verifier process is killed after this time.

Only process trusted queue files: verification programs can execute arbitrary code with your permissions.

### Multiple files

With more than one `target:`, the model must answer with one block per file:

```text
=== FILE: src/a.rs ===
<complete contents>
=== END FILE ===
=== FILE: src/b.rs ===
<complete contents>
=== END FILE ===
```

The factory rejects any block with a path that was not requested, duplicate blocks, and missing targets.

## Run

```bash
cargo run --release
```

For each ticket the factory writes `$FACTORY_HOME/reports/<task-id>.json` with the status (`ready_for_review`, `failed`, `error`, or `invalid`), attempts, branch, worktree path and error text. Successful tickets move to `done/`; failed tickets move to `failed/`, with their worktree retained for inspection.

## Approve and open a pull request

Review the branch first, for example `git -C "$TARGET_REPO" diff main..factory/<task-id>`. The source checkout must be clean.

```bash
cargo run --release -- approve <task-id>
```

`approve` merges the task branch into the current checkout with `--ff-only` and writes `$FACTORY_HOME/reports/<task-id>.approved`. It fails if the merge is not a fast-forward.

A pull request is optional and needs two explicit steps: the task must be approved, and `FACTORY_ALLOW_PUSH=1` must be set.

```bash
FACTORY_ALLOW_PUSH=1 cargo run --release -- pr <task-id>
```

`pr` pushes `factory/<task-id>` to `origin` and runs `gh pr create --fill --head factory/<task-id>`. The GitHub CLI (`gh`) must be installed and authenticated.

## Safety

Use a clean source checkout. The model output is untrusted. Review the generated branch diff before approving it. The factory never pushes or merges without an explicit command. Do not aim it at a production checkout.
