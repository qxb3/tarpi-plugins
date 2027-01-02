# AGENTS.md

- Plugin id `dev.qxb3.tarpi-one-shot`; pin SDK tag `plugin-sdk-v1.1.0`.
- Do not move one-shot logic back into tarpi core; implement it with generic plugin
  hooks, commands, layers and plugin settings only.
- The lock is stored in the plugin data settings file; legacy chats with
  `chat_metadata.tarpi_one_shot` stay locked.
- Run `cargo test` before committing.

## Prebuilt releases

- Release tag: `tarpi-one-shot-v<version>` (current `tarpi-one-shot-v0.1.0`).
- Supported prebuilt targets: all 7 release targets (`x86_64-unknown-linux-gnu`,
  `aarch64-unknown-linux-gnu`, `armv7-unknown-linux-gnueabihf`, `x86_64-pc-windows-gnu`,
  `aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`).
- Assets: No extra `lib/` assets are declared.
- Offline/disabled behavior follows the collection rules: disabled gates never load
  or call the plugin, and plugin binaries/registry never sync.
