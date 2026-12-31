# tarpi-tool-call

Native tarpi plugin restoring the eight legacy model tools through the stable
`tarpi-plugin` worker-op contract:

`roll_dice`, `random_choice`, `tarot_draw`, `search_chat`, `search_lorebook`,
`character_info`, `get_time`, and interactive `ask`.

Plugin id: `dev.qxb3.tarpi-tool-call`. Pins SDK tag `plugin-sdk-v1.0.0`.

## Install

```sh
tarpi plugin add https://github.com/qxb3/tarpi-tool-call
tarpi plugin list
```

Without this plugin (or with `--disable-plugins`) tarpi offers no model tools.
Disable with `tarpi plugin disable dev.qxb3.tarpi-tool-call`.

## Documentation

- [docs/TOOLS.md](docs/TOOLS.md): tool behavior, configuration and legacy migration
- [docs/TESTING.md](docs/TESTING.md): test coverage and host integration test

## Build and test

```sh
cargo test
cargo build --release
```
