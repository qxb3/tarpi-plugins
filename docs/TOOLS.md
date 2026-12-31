# Model tools

`tarpi-tool-call` restores the eight legacy model tools for tarpi through the
`plugin-sdk-v1.0.0` worker-op contract. Tool calling works on chat-completion
connections: generic chat, OpenAI Chat, Anthropic and Gemini. Text completion and
Cohere report an error rather than ignoring tools.

Plugin id: `dev.qxb3.tarpi-tool-call`. Install with:

```sh
tarpi plugin add https://github.com/qxb3/tarpi-tool-call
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
| no plugin flag | `tarpi plugin disable dev.qxb3.tarpi-tool-call` or `--disable-plugins` for no tools |
