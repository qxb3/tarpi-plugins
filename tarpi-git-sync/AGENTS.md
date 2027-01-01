# AGENTS.md

- Plugin id `dev.qxb3.tarpi-git-sync`; provider id `git`; CLI alias `git-sync`; pin SDK tag `plugin-sdk-v1.1.0`.
- Do not put Git transport code back into tarpi core.
- Preserve `sync.git` schema and `remote/git*` workspace keys/caches and `.item-settings`.
- All Git invocations must use `GIT_TERMINAL_PROMPT=0`, timeouts, remote URL redaction,
  and path validation (no traversal). Run `cargo test` before committing.
