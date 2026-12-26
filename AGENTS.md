# Operating rules

- Treat all model output as untrusted code and data.
- Route each ticket to a registered project; each project has its own Git repository and worktree namespace.
- Work only in a dedicated Git worktree; never edit the source checkout.
- Never delete or silently reuse an existing worktree or task branch.
- Generated paths must remain relative to the selected repository; do not follow symlinks or modify Git metadata.
- Verification commands are trusted operator input and execute as the current user, without a shell. They are time-limited but NOT sandboxed.
- Never push, merge, deploy, publish, or install dependencies automatically.
- Stage only paths returned in the validated model patch. A human reviews the complete diff before integration.
