# tarpi-git-sync

Native tarpi sync provider plugin implementing provider id `git` over the Git CLI
(SDK tag `plugin-sdk-v1.1.0`) with the `git-sync` CLI alias.

Implements `sync.prepare`, `sync.open`, `sync.head`, `sync.fetch`, `sync.commit`,
`sync.set_scope`, `sync.status`, and `sync.close`: branch/path prefix, auth modes
(`auto`, `ssh`, `token`, `helper`), token env, remote tree/blob cache, non-fast-forward
conflict handling, `.item-settings`, and API key cleaning. Preserves existing `sync.git`
configs and `remote/git*` caches/workspaces.

## Install

```sh
tarpi plugin add qxb3/tarpi-plugins   # select tarpi-git-sync in the checklist
```

```yaml
sync:
  use: git
  git:
    remote: https://github.com/me/tarpi-data.git
    branch: main
    path: /tarpi/data/
    auth: auto
    token_env: TARPI_GIT_TOKEN
    clean_api_keys: true
    interval_secs: 60
    max_git_history: 500   # keep at most N recent commits; 0 disables trimming
```

```sh
tarpi git-sync --status      # CLI alias registered by this plugin for provider git
tarpi sync --provider git --once
tarpi sync --provider git --set-items chat,api,formatting,system,config,preset,command_hist
tarpi connect --use git
```

Without this plugin explicit Git requests fail with guidance; background Git sync skips
with a warning while `serve`/server sync and chat continue. `tarpi serve` stays built in.

`sync.git.max_git_history` caps the branch history on the remote (default `500`);
older commits are removed with a forced lease-protected push. Set it to `0` to disable
history trimming.

## Documentation

- [docs/USAGE.md](docs/USAGE.md): configuration, token/SSH auth, sync flow, conflicts and `max_git_history`
- [docs/PROVIDER.md](docs/PROVIDER.md): worker contract and migration from built-in Git sync
- [docs/TESTING.md](docs/TESTING.md): test coverage

## Build and test

```sh
cargo test
cargo build --release
```
