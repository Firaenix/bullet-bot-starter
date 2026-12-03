# Signal trees: the guest side (proposal)

**Status: proposal (2026-12-03); nothing built.** The bot runs a **signal tree**: a strategy that switches between
other strategies when signals change (an index, an indicator, Claude reading the news), and hands the position to
the next one. Claude writes the tree from the owner's words; the owner signs it once. This page is what changes for
a plugin author: the strategy world gains a handover, and signal sources become plugins too.

Nothing here edits a released world. Each change is a new world version; a plugin built on an older one keeps
loading (`AGENTS.md`).

## What doesn't change

- A strategy plugin still imports nothing: no network, no clock, no randomness. Its paper report still replays.
- Every order still goes through the bot's gate: limits, the daily loss stop, the kill switch.
- A strategy still reads signals as numbers (`descriptor.signals`, `view.signals`, `event::signal`, 0.6.0).

## Strategies: the handover (a new `bb:strategy` world)

A tree holds several strategy plugins, each its own plugin, each updated on its own. When the tree switches to a
strategy, that strategy may start with a position it didn't open.

- **`start` says when the position was handed over.** The start view gains
  `handed-over: option<handover>`, with `from` (the strategy before it), `position` and `avg-entry`. None at a
  normal start. The strategy decides what to do: keep it, trim it, or close it.
- **`takes-position` in the descriptor.** `false` (the default for plugins on older worlds): the bot closes the
  position before starting the strategy. `true`: the strategy gets the position as it is.
- **Each activation is a fresh start.** A strategy switched in gets a new instance and its warm-up candles
  (`history` / `warm-up`, 0.5.0), as at an instance's start. Nothing carries over from an earlier activation.
- **SDK:** `View::handed_over()` and `Descriptor::takes_position`, with a `testing` helper to start a strategy
  on a handed-over position.

The starter's built-ins get a rule each:

| Strategy | On a handed-over position |
|---|---|
| simple-mm | Takes it as inventory and skews its quotes to work it off. |
| grid | Keeps it as inventory inside its range; closes it outside the range. |
| rsi-momentum | Keeps a position on its own signal's side; closes one on the other side. |

## Signals: three defaults and a template

Signals live here, like strategies: `signals/<name>/` crates over the SDK's `SignalSource` trait, which the bot
imports and runs as it does the built-in strategies, and `templates/signal/` to start a new one from
(`docs/MAKE-A-SIGNAL.md`).

| Signal | What it gives | Source | Key |
|---|---|---|---|
| `fear_greed` | The Crypto Fear & Greed index, 0 to 100 | api.alternative.me, hourly | none |
| `news_tone` | The average tone of recent news matching a query, about -10 to +10 | GDELT, every 15 minutes | none |
| `ai_score` | An AI model's answer to the owner's own prompt as a number, -1 to 1 by default; the owner sets the endpoint (Anthropic or OpenAI-compatible), model and effort; web search with Anthropic | the owner's endpoint, hourly | the owner's own key, held by the bot |

No RSI signal: a strategy computes indicators itself.

An agent building one follows `skills/bullet-build-signal/SKILL.md` (copy the template with `just new-signal
<name>`, declare hosts and secrets, write `poll` in rounds, test on recorded responses), as it follows
`skills/bullet-wasm-plugin/SKILL.md` for a strategy.

## Signal sources as plugins (a new `bb:signal` world)

Anyone can write a signal source. It runs on a schedule the bot keeps, reads outside data and the bot's market
data, and returns numbers under signal names. The same crate runs natively as a built-in or, through the
`bb:signal` world, as a plugin.

- **Exports:** `describe` (the signal names it emits, its interval, the hosts it may reach, its settings) and
  `poll`.
- **No imports.** A signal plugin can't open a connection either. `poll` works in rounds:
  1. It returns what it needs: HTTP requests (to its declared hosts) and candle reads.
  2. The bot performs them and calls `poll` again with the answers.
  3. It returns readings (name, value, event time), or asks again (at most 3 rounds).
- **Only declared hosts, HTTPS only.** The owner approves the hosts together with the plugin's hash. Requests are
  capped in size and time.
- **Secrets stay in the bot.** A request names a secret (`api_key`); the bot adds the header. The plugin
  never sees a key.
- **Numbers out.** A source that reads text (news, posts) turns it into a number before returning it.
- **SDK:** a `SignalSource` trait (`describe`, `poll`), an `export_signal!` macro, and a template beside the
  strategy template.

## The tree itself

A tree is data, not a plugin: Claude writes it, the owner signs it. It names its strategies and signal sources by
plugin name and approved hash, a few conditions (`all`, `any`, `not`, `below`, `above`, `between`, each with a
margin), one set of limits for the whole tree, and a guard against flip-flopping (a minimum time per branch, a cap
on switches per day). Plugin authors don't write trees; they write the strategies and signal sources a tree uses.
