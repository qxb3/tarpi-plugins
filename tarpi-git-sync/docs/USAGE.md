# Git sync provider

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

## Configuration

```yaml
sync:
  use: git
  git:
    remote: https://github.com/me/tarpi-data.git
    branch: main
    path: /tarpi/data/
    auth: auto        # auto | ssh | token | helper
    token_env: TARPI_GIT_TOKEN
    clean_api_keys: true
    interval_secs: 60
    max_git_history: 500   # keep at most N recent commits; 0 disables history trimming
```

`max_git_history` defaults to `500`. When a branch has more commits than the limit,
the plugin rewrites the retained chain of recent commits and force-pushes it with a
lease against the commit it read; commits older than the limit are removed. Set it to
`0` to disable history trimming.

If the git plugin is absent or disabled, explicit git requests fail with install
guidance; background git sync skips with a warning while server sync and chat keep
working. There is no silent fallback. `tarpi serve` stays built in.

## Provider behavior

The Git provider stores the shared files in any Git repository: GitHub, GitLab,
Codeberg, a self-hosted Gitea or Forgejo, or a bare repository reached over `file://`,
SSH or HTTPS. tarpi keeps a bare cache and uses Git's low-level commands. It fetches the
branch, reads the remote file tree, transfers only the files that changed, and makes one
commit and push per round. No working tree is checked out.

**Commands.**

```text
tarpi git-sync --once       # one two-way sync round (the default)
tarpi git-sync --pull       # one-way: remote changes into local data
tarpi git-sync --push       # one-way: local changes to the remote
tarpi git-sync --status     # provider, branch, path, scope, key cleaning, last commit
tarpi git-sync --set-items chat,api,formatting,system,config,preset,command_hist
                            # save the items every client syncs in .item-settings
tarpi sync --provider git --once
tarpi connect --use git
```

`git-sync` syncs this device's own `~/.config/tarpi` data and keeps its cache in
`~/.config/tarpi/remote/git/repo.git`.

**What is synced.** The items a Git repository syncs are stored in the repository
itself as `.item-settings` (under `path:` when a path is configured), not in each
device's `config.yaml`. Set them once with `tarpi git-sync --set-items chat,api,formatting`;
every client reads that file and uses the same selection. Valid names are `chat`, `api`,
`formatting`, `system`, `config`, `preset`, and `command_hist`. A missing or empty
`.item-settings` selects nothing. Changing `.item-settings` takes effect on every
client's next sync round without deleting local files that are no longer selected.
`--set-items` writes one commit containing `.item-settings` and does not sync files in
the same command; run `tarpi git-sync --once` (or let a connected session sync)
afterwards.

**Connected sessions.** `tarpi connect --use git` works on a separate copy under
`~/.config/tarpi/remote/git-<hash>/`, one for each remote, branch and path. This keeps a
plain session and a connected session from sharing chat files. A new copy is seeded
from local data only when the repository has no files in scope yet. Otherwise the
repository's data wins. Before the chat opens, the copy runs an initial sync. If that
fails, `connect --use git` stops. A connected session syncs in the background while the
chat runs. The scanner notices saves and starts a round after about 350 ms. A timer, set
by `interval_secs` (default 60), runs rounds as a safety net. Setting it to `0` turns off
only the timer. `max_git_history` (default `500`) caps the number of recent commits kept
in the remote branch: older commits are removed by rewriting the retained chain and
force-pushing it; set it to `0` to disable trimming. Quitting does **not** run a final
round. Anything not yet synced goes out at the next session, so quitting never waits on
the network. Every Git command has a time limit: 30 seconds for network operations and
60 seconds for local ones.

**Plain sessions.** Plain `tarpi` never starts Git sync. It runs no round at startup,
none in the background, and none on quit, and it uses this device's own data. Clearing a
chat in a plain session therefore cannot delete it from the repository. `tarpi -l` does
not sync either. Explicit `tarpi git-sync` commands always sync.

**Only changed data moves.** tarpi caches each local file's size, modification time and
hash, and the last remote tree. A round with no changes makes no commit and transfers
nothing. Changing one file uploads one file in one commit. A `path:` setting leaves the
rest of the repository alone, and a missing branch is created on the first push.

**Conflicts** follow the same file-level rules as the server provider. There is no merge
inside a file. If only one side changed a file, that version wins. If both changed it,
or both created it, the newer one wins by modification time, and a tie goes to the
remote. The losing version is kept locally as `<file>.conflict-<time>` and is never
committed. A modified file beats a deleted one, and an unchanged deletion is passed on.
A rejected push is fetched again, replanned and retried a limited number of times.
Normal sync pushes are never forced; only `max_git_history` trimming force-pushes the
rewritten branch with a lease against the commit it read. Authentication and
protected-branch errors fail at once.

**Shared `config.yaml`.** Syncing the `config` item never overwrites a device's `sync:`
block. Git stores the shared config without that block and merges it back in when
pulling.

**Key cleaning and local embedding fields.** `clean_api_keys` is on by default. Synced
`api.yaml` and `embeddings.yaml` files keep their connections, addresses, models,
Runtime and settings, but every `api_key` field is blank. Each device keeps its own keys
locally. `embeddings.yaml` never stores `model_path` or `onnx_device` in the synced copy:
each device keeps its own model path and CPU/GPU choice locally, and pulling merges them
back for matching connections. Setting `clean_api_keys: false` syncs raw API keys, which
is risky; it does not sync embedding model paths or device choices. `--status` reports
`api keys: NOT cleaned` when raw keys are shared. For the Git provider, each device's own
setting applies.

## Getting a Git token

For an HTTPS remote (`https://...`), create a token in the hosting service's settings.
Give it write access to the data repository, and copy it when it is shown, since most
services show it only once.

| Host | Where to create it | Permissions |
| --- | --- | --- |
| GitHub or GitHub Enterprise | Settings, Developer settings, Personal access tokens. Choose Fine-grained (or Tokens classic). | Fine-grained: select the repository and grant **Contents: Read and write**. Classic: `repo` for a private repository, or `public_repo` for a public one. |
| GitLab or self-managed GitLab | Preferences, Access Tokens, Add new token. Or a project or group token with a role that can push. | `write_repository`, and optionally `read_repository`. |
| Codeberg, Gitea or Forgejo | Settings, Applications or Access Tokens | Repository write access, such as `write:repository`. |
| Self-hosted Git over HTTP | Your server's user or token settings | Push and fetch access to the repository. |

Then set the HTTPS URL and `auth: token`:

```yaml
sync:
  git:
    remote: https://github.com/you/tarpi-data.git
    auth: token
    # token_env: TARPI_GIT_TOKEN   # the default; change it to read another variable
```

Export the token in the environment where tarpi runs, not in `config.yaml`:

```bash
export TARPI_GIT_TOKEN=your_token_here
tarpi git-sync --once                  # check that authentication works
```

If tarpi runs from a terminal, put the export in your shell profile. If a service or
launcher starts it, set the variable there. The token reaches only the Git process,
through a private helper. It is never written to the config, the repository or the
command line. The helper sends `TARPI_GIT_USERNAME` if set, which defaults to
`x-access-token`. On GitLab, `export TARPI_GIT_USERNAME=oauth2` is the usual HTTPS
username. With `auth: token`, credential helpers configured in Git (such as
`credential.helper=store`, a credential cache, or a credential manager) are ignored, so
stored credentials cannot override the token.

**Using SSH instead.** Create a key with `ssh-keygen -t ed25519`, and add the `.pub`
file to the host's SSH keys page. Then use an SSH remote, such as
`git@github.com:you/tarpi-data.git`, with `auth: auto` or `auth: ssh`. `auth: ssh` never
prompts for a password or passphrase, so use a key without a passphrase or one loaded in
ssh-agent.

`auth: token` and `auth: helper` require an `http(s)://` remote. `auth: ssh` requires an
SSH remote (`user@host:path` or `ssh://...`). `auth: auto` accepts any remote. A
mismatch is refused in `/config` and when Git sync starts.

## Automatic sync flow

Setting `sync.git.remote` turns Git sync on. `sync.use: git` only chooses Git as the
provider for `tarpi connect`. When sync is set up, the flow is:

1. **At startup.** `tarpi connect --use git` prepares the copy and runs its first round
   before the chat opens. A failed first round stops the command. The round reads
   `.item-settings` from the repository to decide what to sync; if the repository has no
   files yet in that scope, the copy is seeded from local data. Otherwise the repository
   is pulled. A connected chat keeps its copy if a round fails, and it retries in the
   background. A configuration error, such as a missing token variable, is printed and
   auto-sync stays off until it is fixed. If both providers are configured and `connect`
   uses the server, the Git provider also runs for that session.
2. **While chatting.** Local saves trigger rounds, and a timer runs them periodically.
   Each round checks `.item-settings` when the remote head changes, compares files with
   the saved state, uploads only what changed, and commits and pushes only when something
   was uploaded. When both providers are configured, a shared lock makes them take turns,
   so their changes converge instead of racing.
3. **Manual control.** `tarpi git-sync --once` runs the same two-way round and exits.
   The `--pull`, `--push`, `--status` and `--set-items` options are optional extras, not
   a required part of the flow.

## Prebuilt releases

- Release tag: `tarpi-git-sync-v<version>` — Prebuilt release tag is `tarpi-git-sync-v<version>` (current `tarpi-git-sync-v0.4.0`).
- Supported prebuilt targets: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `armv7-unknown-linux-gnueabihf`, `x86_64-pc-windows-gnu`, `aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`.
- Assets: No extra `lib/` assets are declared; the plugin invokes the system `git` CLI at runtime.
- Install from the GitHub Release (no cargo/rustc; source build stays the default, no
  `--source` flag and no auto-prebuilt fallback):
  ```sh
  tarpi plugin add qxb3/tarpi-plugins:tarpi-git-sync --prebuilt
  tarpi plugin add qxb3/tarpi-plugins:tarpi-git-sync --prebuilt --rev <rev>
  ```
- Offline archive install (no clone/network):
  ```sh
  tarpi plugin add ./tarpi-git-sync-0.4.0-<target-triple>.tar.gz --prebuilt
  tarpi plugin list --json   # verify origin=prebuilt, target, release_tag, archive sha256, offline
  ```
- The release publishes one combined `prebuilt.json` (schema 1) describing plugin
  `dev.qxb3.tarpi-git-sync` version and target artifacts, plus deterministic `.tar.gz` archives
  containing `plugin.<ext>`, `lib/...`, `manifest.json`, and `build.json`. The installer
  verifies target/source commit/size/SHA-256/manifest/descriptor/declared `lib/` assets
  and extracts strictly; unsupported targets or missing entries fail with the available
  targets listed and never fall back to source. Prebuilt binaries are trusted native code;
  checksums/source-commit binding are not signatures.
- Cut a release: update `tarpi-plugin.toml` and `Cargo.toml` versions consistently,
  run `cargo test` and `cargo build --release`, bump/pin the SDK tag
  (`plugin-sdk-v1.1.0`), commit, then create and push tag `tarpi-git-sync-v<version>` to run
  `.github/workflows/release.yml` in this collection repo.
- Verify locally: `python3 scripts/prebuilt.py validate-tag --root . --tag tarpi-git-sync-v<version>`,
  `python3 scripts/prebuilt.py verify-archive --archive <downloaded>.tar.gz`,
  and `tarpi plugin add <downloaded>.tar.gz --prebuilt` in an isolated
  `XDG_CONFIG_HOME`. `tarpi plugin list` shows `ORIGIN`/`TARGET`; `/plugins` shows
  origin/target/prebuilt details and includes an add-form Prebuilt toggle.
- Supported target matrix mirrors tarpi release binaries (Linux GNU x86_64/aarch64/armv7,
  Windows GNU x86_64, Android aarch64/armv7/x86_64). Android/Termux targets stay
  distinct from Linux GNU; unsupported targets are omitted from `prebuilt.json`.
- Offline/disabled behavior: offline archive installs do not clone/fetch; disabled runs
  (`--disable-plugins`, `TARPI_DISABLE_PLUGINS=1`, master/per-plugin switches) never
  load or fetch prebuilt binaries, and plugin binaries/archives/registry never sync.
