# tarpi-one-shot

Native tarpi plugin implementing `/one-shot`: permanently lock the current chat
against editing, undo, regenerate, continue, swipes, greeting changes and summary
branches. Sending new messages still works. The lock cannot be undone.

## Install

```sh
tarpi plugin add qxb3/tarpi-plugins   # select tarpi-one-shot in the checklist (source build default)
tarpi plugin add qxb3/tarpi-plugins:tarpi-one-shot --prebuilt  # opt-in prebuilt release archive
tarpi plugin add ./tarpi-one-shot-0.1.0-<target-triple>.tar.gz --prebuilt  # offline
```

## Usage

Type `/one-shot` once. The status row warns that editing, undo, regenerate,
swipes and branches will be lost for good. Type `/one-shot` again to confirm;
any other submission cancels the confirmation.

Once locked, a muted `one-shot · read-only` tag is drawn over the left end of the
status row. Blocked actions show a status explaining what is turned off:
`/undo` (`/u`), `/regen`, `/swipe`, `/continue` (`/c`), `/deletebranch` (`/db`),
`/summarize` (`/summ`), `/new-greeting` (`/ng`), `/del-greeting` (`/dg`), plus
the matching key shortcuts (configured `keybinds:` are read from `config.yaml`).

Locked chat keys are stored in the plugin's own local settings
(`plugins/data/dev.qxb3.tarpi-one-shot/settings.json`). Chats that carry the
legacy `chat_metadata.tarpi_one_shot` flag are also treated as locked.

## Documentation

- [docs/USAGE.md](docs/USAGE.md)
- [docs/TESTING.md](docs/TESTING.md)

## Build and test

```sh
cargo test
cargo build --release
```

## Prebuilt releases

- Release tag: `tarpi-one-shot-v<version>` (current `tarpi-one-shot-v0.1.0`).
- Supported prebuilt targets: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `armv7-unknown-linux-gnueabihf`, `x86_64-pc-windows-gnu`, `aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`.
- Assets: No extra `lib/` assets are declared.
