# Software Factory

A local-first software factory written in Rust. It sends coding tasks to PolyStrata's OpenAI-compatible local inference API, writes the proposed replacement into a dedicated Git worktree, runs an operator-configured verification command, and commits successful work to a task branch.

## Local inference configuration

The defaults match the local PolyStrata instance used for development:

- API: `http://127.0.0.1:8081/v1/chat/completions`
- Model identifier: `swift-qwen4-35b-a3b-iq2`
- Temperature: `0.15`
- Maximum generated tokens: `4096`

PolyStrata accepts OpenAI-compatible Chat Completions requests. Set `POLYSTRATA_MODEL` only if the server expects a different identifier. If API-key authentication is enabled, set `POLYSTRATA_API_KEY`; the key is read from the environment and is never written to task files or logs.

## Configure

```bash
export FACTORY_HOME="$HOME/.local/share/software-factory"
export TARGET_REPO="$HOME/projects/your-repository"
export POLYSTRATA_URL="http://127.0.0.1:8081/v1/chat/completions"
export POLYSTRATA_MODEL="swift-qwen4-35b-a3b-iq2"
# Optional, only when PolyStrata has API-key authentication enabled:
# export POLYSTRATA_API_KEY="..."
```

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
