# Provider contract and migration

## Provider worker contract

The host calls the plugin's `worker` callback with:

- `sync.prepare -> workspace_key, warnings, writable_scope`
- `sync.open -> session_token, capabilities, interval_secs, clean_api_keys, state_dir`
- `sync.head -> revision, entries, unreadable, scope`
- `sync.fetch(paths, revision) -> blobs`
- `sync.commit(expected_revision, puts, deletes) -> committed | conflict | failed`
- optional `sync.set_scope`, `sync.status`
- `sync.close`

The host owns validation, scope filtering, scanning/hashing, planning, conflicts,
atomic local writes, base advancement, retries and session shutdown. Paths not allowed
by host scope validation are ignored or rejected; hooks cannot bypass byte/scope
validation. The plugin reports `interval_secs` (default 60, `0` disables the timer) and
`clean_api_keys` through `sync.open`.

The host also calls sync hooks: `sync.session.before/after`,
`sync.round.before/after`, `sync.plan` (filter/drop actions), `sync.pull.before/after`,
`sync.push.before/after`, `sync.delete.before/after`, `sync.conflict`,
`sync.scope.changed`, and `sync.error`. Host calls `sync.providers`, `sync.status`,
`sync.scope`, and `sync.trigger` expose provider/status/scope and trigger rounds with
completion events.

## Migration from built-in Git sync

| Before | After |
| --- | --- |
| built-in `tarpi git-sync ...` | plugin provider `git`; `tarpi git-sync ...` compatibility alias |
| `sync.git:` config | unchanged raw `sync.git:` config parsed by plugin |
| `remote/git*` caches/workspaces | preserved; plugin adopts existing cache dirs |
| `connect --use git` | requires git plugin; fails with guidance if absent |
| `serve` / `connect --use server` | built into tarpi, works with `--disable-plugins` |

Repo: https://github.com/qxb3/tarpi-git-sync  
Plugin id: `dev.qxb3.tarpi-git-sync` (provider id `git`, release tag `v0.1.0`)

Existing `.item-settings` scope names are preserved. New plugin category names
`x.<plugin-id>.<category>` are additive; old peers ignore unknown names validly. Use
`tarpi sync --provider git --status` or `tarpi git-sync --status`.
