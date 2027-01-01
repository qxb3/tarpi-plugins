# Model tools

`tarpi-tool-call` restores the eight legacy model tools for tarpi through the
`plugin-sdk-v1.0.0` worker-op contract. Tool calling works on chat-completion
connections: generic chat, OpenAI Chat, Anthropic and Gemini. Text completion and
Cohere report an error rather than ignoring tools.

Install with:

```sh
tarpi plugin add qxb3/tarpi-plugins   # select tarpi-tool-call in the checklist
```

## Tools

| Tool | What it does |
| --- | --- |
| `roll_dice` | Roll dice in standard notation |
| `random_choice` | Pick one item from a list |
| `tarot_draw` | Draw from a 78-card tarot deck |
| `search_chat` | Search this chat |
| `search_lorebook` | Search the card's lorebook and active `/lore` books, skipping disabled books and entries |
| `character_info` | Read the card's fields |
| `get_time` | Read the current time |
| `ask` | Ask you a question with choices, plus an optional custom answer. It replaces the input box until you answer. |

The plugin runs the calls locally through the host worker lane and sends the results
back so the model can continue. Dice, choices and tarot draws use the operating
system's secure random source. Tool calls and their results are temporary. Only the
final prose of the reply is saved and replayed. Tool rows appear in the transcript, and
`tools.hide: true` hides them while still running the tools.

Tools are **off by default**. Turn them on for one chat with `/tools on`, or set
`tools.enabled: true` in `config.yaml`. `/tools off` and `/tools default` reverse that
for a chat. In `ask`, Up and Down choose, and Enter or a click answers. Esc cancels the
tool turn without sending a result.

```yaml
tools:
  enabled: false
  max_rounds: 4          # tool-to-model rounds per turn (1 to 16)
  max_result_chars: 8000 # longer results are cut and marked truncated (256 to 100000)
  hide: false            # true hides tool rows in the transcript
```

In `ask`, the model can pass `allow_custom: true` to add a typed custom-answer row. If
the model still asks for tools after the last allowed round, tarpi asks once more
without tools. If it still asks, the round stops with an error. A backend that rejects
tools with a 400 or 422 error shows that error and suggests `/tools off`. The error is
not retried silently.

## Migration from built-in tools

tarpi core keeps only wire types, the runner, hooks, and test fixtures. With this
plugin enabled, all eight legacy tools are offered with matching definitions, results
and traces; `ask` uses the generic pending input path.

Without the plugin, or with `--disable-plugins`, no tools are offered and tool calls
get normal missing-tool errors.

| Before (built in) | After |
| --- | --- |
| tools always available | install/enable `tarpi-tool-call` |
| no plugin flag | `tarpi plugin disable qxb3/tarpi-plugins/tarpi-tool-call` or `--disable-plugins` for no tools |

## Prebuilt releases

- Release tag: `tarpi-tool-call-v<version>` — Prebuilt release tag is `tarpi-tool-call-v<version>` (current `tarpi-tool-call-v0.1.0`).
- Supported prebuilt targets: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `armv7-unknown-linux-gnueabihf`, `x86_64-pc-windows-gnu`, `aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`.
- Assets: No extra `lib/` assets are declared.
- Install from the GitHub Release (no cargo/rustc; source build stays the default, no
  `--source` flag and no auto-prebuilt fallback):
  ```sh
  tarpi plugin add qxb3/tarpi-plugins:tarpi-tool-call --prebuilt
  tarpi plugin add qxb3/tarpi-plugins:tarpi-tool-call --prebuilt --rev <rev>
  ```
- Offline archive install (no clone/network):
  ```sh
  tarpi plugin add ./tarpi-tool-call-0.1.0-<target-triple>.tar.gz --prebuilt
  tarpi plugin list --json   # verify origin=prebuilt, target, release_tag, archive sha256, offline
  ```
- The release publishes one combined `prebuilt.json` (schema 1) describing plugin
  `dev.qxb3.tarpi-tool-call` version and target artifacts, plus deterministic `.tar.gz` archives
  containing `plugin.<ext>`, `lib/...`, `manifest.json`, and `build.json`. The installer
  verifies target/source commit/size/SHA-256/manifest/descriptor/declared `lib/` assets
  and extracts strictly; unsupported targets or missing entries fail with the available
  targets listed and never fall back to source. Prebuilt binaries are trusted native code;
  checksums/source-commit binding are not signatures.
- Cut a release: update `tarpi-plugin.toml` and `Cargo.toml` versions consistently,
  run `cargo test` and `cargo build --release`, bump/pin the SDK tag
  (`plugin-sdk-v1.0.0`), commit, then create and push tag `tarpi-tool-call-v<version>` to run
  `.github/workflows/release.yml` in this collection repo.
- Verify locally: `python3 scripts/prebuilt.py validate-tag --root . --tag tarpi-tool-call-v<version>`,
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
