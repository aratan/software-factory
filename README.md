# Software Factory

A local-first software factory written in Rust. It sends coding tasks to an OpenAI-compatible local inference endpoint (for example Strata-Poly-LoRA at `127.0.0.1:8081`), writes the proposed replacement into a dedicated Git worktree, runs a trusted local verification command, and commits successful work to a task branch.

## MVP scope

- Local model endpoint; no hosted model dependency.
- One existing target file per task.
- Bounded retries and isolated Git worktrees.
- Verification without `sh -c` and a branch commit on success.
- No automatic push, pull request, merge, deployment, dependency installation, or release.

## Configure

```bash
export FACTORY_HOME="$HOME/.local/share/software-factory"
export TARGET_REPO="$HOME/projects/your-repository"
export POLYSTRATA_URL="http://127.0.0.1:8081/v1/chat/completions"
export POLYSTRATA_MODEL="your-loaded-local-model"
```

Set `POLYSTRATA_MODEL` to the exact model identifier accepted by PolyStrata. The default is deliberately generic; it does not assume a particular Qwen checkpoint or LoRA.

## Queue a task

Create `$FACTORY_HOME/queue/fix-readme.md`:

```text
target: README.md
verify: cargo test --locked
Correct the installation instructions and keep the README concise.
```

`target:` must refer to an existing text file. `verify:` is an operator-authored command and executes as your user, without a shell. Only process trusted queue files: verification programs can execute arbitrary code with your permissions.

Run with `cargo run --release`. Successful tickets move to `done/`; failed tickets move to `failed/`, with their worktree retained for inspection.

## Safety

Use a clean source checkout. The model output is untrusted. Review the generated branch diff before integrating it. The factory never pushes or merges automatically. Do not aim it at a production checkout.

## Roadmap

1. Multi-file patch output with strict diff validation.
2. Per-repository build profiles, process timeouts and resource limits.
3. Human approval workflow and structured run reports.
4. Optional GitHub PR creation only after explicit configuration and approval.
