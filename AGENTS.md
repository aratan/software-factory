# Operating rules

- Treat model output as untrusted code.
- Work only in a dedicated Git worktree; never edit the source checkout.
- Never delete or silently reuse an existing worktree or task branch.
- Ticket paths must be relative and resolve inside the worktree.
- Verification commands are trusted operator input and execute as the current user, without a shell. Never process untrusted queue files.
- Never push, merge, deploy, publish, or install dependencies automatically.
- Keep changes scoped to the ticket target. A human reviews the diff before integration.

# reglas
- Motodologia KISS
- arquitectura hexagonal
- Patrones de diseño adecuados al proyecto.
