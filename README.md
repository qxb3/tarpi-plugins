# tarpi-plugins

Official collection of native [tarpi](https://github.com/qxb3/tarpi) plugins. Each
plugin lives in its own directory, builds as a `cdylib`, and pins a tarpi plugin SDK
tag (`tarpi-git-sync` and `tarpi-one-shot`: `plugin-sdk-v1.1.0`; other plugins
currently `plugin-sdk-v1.0.0`).

Plugins are native trusted code with your full user access: installing from source
runs `cargo build` (including build scripts), installing prebuilt release archives
extracts native binaries, and loading either form runs arbitrary code in-process with no
permissions or sandbox. Checksums/source-commit binding are integrity checks, not
signatures. Only install plugins and release archives you trust.

## Plugins

| Plugin | Directory | Description | Documentation |
| --- | --- | --- | --- |
| tarpi-tool-call | [`tarpi-tool-call`](tarpi-tool-call) | Legacy model tools (`roll_dice`, `random_choice`, `tarot_draw`, `search_chat`, `search_lorebook`, `character_info`, `get_time`, `ask`) | [TOOLS](tarpi-tool-call/docs/TOOLS.md), [TESTING](tarpi-tool-call/docs/TESTING.md) |
| tarpi-git-sync | [`tarpi-git-sync`](tarpi-git-sync) | Git sync provider (`git`) | [USAGE](tarpi-git-sync/docs/USAGE.md), [PROVIDER](tarpi-git-sync/docs/PROVIDER.md), [TESTING](tarpi-git-sync/docs/TESTING.md) |
| tarpi-tract-embed | [`tarpi-tract-embed`](tarpi-tract-embed) | LocalOnnx embedding runtime: pure-Rust Tract | [USAGE](tarpi-tract-embed/docs/USAGE.md), [TESTING](tarpi-tract-embed/docs/TESTING.md) |
| tarpi-onnx-embed | [`tarpi-onnx-embed`](tarpi-onnx-embed) | LocalOnnx embedding runtime: ONNX Runtime | [USAGE](tarpi-onnx-embed/docs/USAGE.md), [TESTING](tarpi-onnx-embed/docs/TESTING.md) |
| tarpi-m2v-embed | [`tarpi-m2v-embed`](tarpi-m2v-embed) | LocalM2v embedding provider | [USAGE](tarpi-m2v-embed/docs/USAGE.md), [TESTING](tarpi-m2v-embed/docs/TESTING.md) |
| tarpi-one-shot | [`tarpi-one-shot`](tarpi-one-shot) | `/one-shot` permanent chat lock (no editing, undo, regen, swipes or branches) | [USAGE](tarpi-one-shot/docs/USAGE.md), [TESTING](tarpi-one-shot/docs/TESTING.md) |

## Install

Source build is the default:

```sh
tarpi plugin add qxb3/tarpi-plugins
```

The root `tarpi-plugin.toml` declares this as a grouped repository. tarpi fetches the
repository and shows a CLI checklist (`Space` toggles, `Enter` installs, `Esc`
cancels). Install every plugin without prompting with:

```sh
tarpi plugin add qxb3/tarpi-plugins --all
```

Opt into prebuilt release archives with `--prebuilt` (no cargo/rustc required; there is
no `--source` flag and no auto-prebuilt fallback):

```sh
tarpi plugin add qxb3/tarpi-plugins --prebuilt
tarpi plugin add qxb3/tarpi-plugins --all --prebuilt --quiet
tarpi plugin add qxb3/tarpi-plugins:tarpi-git-sync --prebuilt
# Offline local archive (no clone or network):
tarpi plugin add ./tarpi-git-sync-0.4.1-x86_64-unknown-linux-gnu.tar.gz --prebuilt
```

Show installed plugins (including `ORIGIN`/`TARGET`) and manage individual group
members by repository path:

```sh
tarpi plugin list
tarpi plugin disable qxb3/tarpi-plugins/tarpi-git-sync
tarpi plugin enable qxb3/tarpi-plugins/tarpi-git-sync
tarpi plugin remove qxb3/tarpi-plugins/tarpi-git-sync          # keeps plugin data
tarpi plugin remove qxb3/tarpi-plugins/tarpi-git-sync --purge
```

For full URLs and local paths, append the member path with `#`, for example
`https://github.com/qxb3/tarpi-plugins#tarpi-git-sync` or
`file:///path/to/tarpi-plugins#tarpi-git-sync`.

## Prebuilt releases

Each grouped member has its own release tag `<member-dir>-v<version>` (for example
`tarpi-git-sync-v0.4.1`). A release contains deterministic per-target `.tar.gz` archives
(`plugin.<ext>`, resolved `lib/...` assets, `manifest.json`, `build.json`) plus one
combined `prebuilt.json` metadata asset. Source builds remain the default; only
`--prebuilt` (or an offline `.tar.gz --prebuilt`) uses these assets, and unsupported
targets/missing entries fail with available targets listed.

Target matrix (mirrors tarpi's release binaries; Android/Termux distinct from Linux
GNU):

| Plugin | Release tag | Supported prebuilt targets | Notes / assets |
| --- | --- | --- | --- |
| tarpi-git-sync | `tarpi-git-sync-v<version>` | all 7: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `armv7-unknown-linux-gnueabihf`, `x86_64-pc-windows-gnu`, `aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android` | No extra `lib/` assets; Git CLI must be installed at runtime. |
| tarpi-tool-call | `tarpi-tool-call-v<version>` | all 7 | No extra `lib/` assets. |
| tarpi-m2v-embed | `tarpi-m2v-embed-v<version>` | all 7 | No extra `lib/` assets; models are user-supplied. |
| tarpi-tract-embed | `tarpi-tract-embed-v<version>` | all 7 | No extra `lib/` assets; models are user-supplied. |
| tarpi-onnx-embed | `tarpi-onnx-embed-v<version>` | 2: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` (Windows GNU and Android/ARMv7 omitted: pinned ONNX Runtime rc API does not build there; use source build) | `manifest.assets = ["*webgpu_dawn*"]` packages resolved `libwebgpu_dawn.so` under `lib/` on Linux x86_64; aarch64 resolves zero wildcard assets. |
| tarpi-one-shot | `tarpi-one-shot-v<version>` | all 7 | No extra `lib/` assets. |

Release workflow: `.github/workflows/release.yml` validates the tag against the member
directory/manifest/Cargo version/SDK pin (`scripts/prebuilt.py validate-tag`), builds
the supported target matrix on Linux (cross linkers, Windows GNU MinGW, Android NDK
r30), packages archives with `scripts/prebuilt.py package`, uploads artifacts, then
merges metadata fragments into one `prebuilt.json` with
`scripts/prebuilt.py collect`, verifies each archive with
`scripts/prebuilt.py verify-archive`, and publishes all assets to the GitHub Release.
Per-plugin release checklist and verification commands are also in each plugin's
`README.md`, `AGENTS.md`, and `docs/*.md`.

Release a plugin from a clean, up-to-date `main`:

```sh
./release.sh <plugin> <major|minor|patch>
```

`<plugin>` is a member directory (for example `tarpi-git-sync`) or its plugin id/name.
The script bumps `Cargo.toml`, `Cargo.lock`, `tarpi-plugin.toml`, the source `VERSION`
constant and versioned docs, runs the plugin tests and release build, commits and
creates the annotated `<member-dir>-v<version>` tag, pushes `main` and the tag, and
waits for the GitHub Actions Release workflow to finish.

## Development

Each plugin directory is an independent Cargo package:

```sh
cd tarpi-git-sync
cargo test
cargo build --release
```
