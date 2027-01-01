# tarpi-plugins

Official collection of native [tarpi](https://github.com/qxb3/tarpi) plugins. Each
plugin lives in its own directory, builds as a `cdylib`, and pins a tarpi plugin SDK
tag (`tarpi-git-sync`: `plugin-sdk-v1.1.0`; other plugins currently
`plugin-sdk-v1.0.0`).

Plugins are native trusted code with your full user access: installing one runs
`cargo build` (including build scripts), and loading one runs arbitrary code in-process
with no permissions or sandbox. Only install plugins whose source you trust.

## Plugins

| Plugin | Directory | Description | Documentation |
| --- | --- | --- | --- |
| tarpi-tool-call | [`tarpi-tool-call`](tarpi-tool-call) | Legacy model tools (`roll_dice`, `random_choice`, `tarot_draw`, `search_chat`, `search_lorebook`, `character_info`, `get_time`, `ask`) | [TOOLS](tarpi-tool-call/docs/TOOLS.md), [TESTING](tarpi-tool-call/docs/TESTING.md) |
| tarpi-git-sync | [`tarpi-git-sync`](tarpi-git-sync) | Git sync provider (`git`) | [USAGE](tarpi-git-sync/docs/USAGE.md), [PROVIDER](tarpi-git-sync/docs/PROVIDER.md), [TESTING](tarpi-git-sync/docs/TESTING.md) |
| tarpi-tract-embed | [`tarpi-tract-embed`](tarpi-tract-embed) | LocalOnnx embedding runtime: pure-Rust Tract | [USAGE](tarpi-tract-embed/docs/USAGE.md), [TESTING](tarpi-tract-embed/docs/TESTING.md) |
| tarpi-onnx-embed | [`tarpi-onnx-embed`](tarpi-onnx-embed) | LocalOnnx embedding runtime: ONNX Runtime | [USAGE](tarpi-onnx-embed/docs/USAGE.md), [TESTING](tarpi-onnx-embed/docs/TESTING.md) |
| tarpi-m2v-embed | [`tarpi-m2v-embed`](tarpi-m2v-embed) | LocalM2v embedding provider | [USAGE](tarpi-m2v-embed/docs/USAGE.md), [TESTING](tarpi-m2v-embed/docs/TESTING.md) |

## Install

```sh
tarpi plugin add qxb3/tarpi-plugins
```

The root `tarpi-plugin.toml` declares this as a grouped repository. tarpi fetches the
repository and shows a CLI checklist (`Space` toggles, `Enter` installs, `Esc`
cancels). Install every plugin without prompting with:

```sh
tarpi plugin add qxb3/tarpi-plugins --all
```

Show installed plugins and manage individual group members by repository path:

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

## Development

Each plugin directory is an independent Cargo package:

```sh
cd tarpi-git-sync
cargo test
cargo build --release
```
