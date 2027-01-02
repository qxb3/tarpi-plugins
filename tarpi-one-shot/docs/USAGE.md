# Usage

## `/one-shot`

The first `/one-shot` in a chat arms a confirmation and shows a warning. A second
`/one-shot` locks the chat. Any other submission, including another command or a
message, disarms it. If the chat is already locked, `/one-shot` says so; while a
reply is streaming it asks you to finish that first.

## What is blocked once locked

The plugin intercepts the same chat actions the old built-in lock did:

- Editing messages: Ctrl+P/Ctrl+O (or your configured `edit_last` / `edit_user`
  keys), and clicking a message in the transcript.
- `/undo` / `/u`.
- `/regen` and Ctrl+R.
- `/continue` / `/c` and Ctrl+K.
- `/swipe`, Left/Right while the input box is empty, and the swipe-related
  operations.
- `/deletebranch` / `/db`, `/summarize` / `/summ` and Ctrl+Left/Right branch
  switching.
- `/new-greeting` / `/ng` and `/del-greeting` / `/dg`.
- Stopping a reply that is being written (Esc): the reply must finish.

Sending new messages and `/next` still work. The plugin listens to generic
`command.before`, `composer.submit.before`, `generation.before`, `input.*`,
`operation.*.before` and `session.open.after` hooks; custom keybindings under
`keybinds:` in `config.yaml` are honored for the intercepted keys.

## Persistence and migration

The plugin stores locked chat keys (`avatar/file`) in its own local settings,
under `plugins/data/dev.qxb3.tarpi-one-shot/settings.json`. Because this is plugin
data it is local, not synced with chat files. A chat file that still has
`chat_metadata.tarpi_one_shot: true` from older tarpi versions is treated as
locked as well.

## Disagreement with tarpi's built-in behavior

tarpi core no longer knows about one-shot mode at all. Without this plugin,
`/one-shot` is an unknown command and none of these blocks exist.
