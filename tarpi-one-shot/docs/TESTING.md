# Testing

Run the plugin unit tests:

```sh
cargo test
```

The tests cover chat-key/legacy metadata detection, settings list/map parsing,
blocked command/operation/generation mappings, and keybind chord parsing/matching
including configuration overrides.

For a full integration check, build tarpi and install this plugin into an isolated
`XDG_CONFIG_HOME`, then run `/one-shot` twice and verify the `one-shot · read-only`
tag and blocked `/undo`, `/regen`, `/swipe`, `/continue`, `/summarize`,
`/deletebranch`, `/new-greeting` and `/del-greeting`.
