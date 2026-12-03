# SDK cheat sheet

Everything a strategy touches, on one page. The source is `sdk/src/` (`strategy/adapter.rs`, `types.rs`,
`host/calls.rs`, `host/exchanges.rs`, `host/signals.rs`, `history/`, `strategy/describe.rs`, `testing.rs`); the template
(`templates/strategy/`) uses most of it.

Agents: clone the repo first (`git clone https://github.com/<owner>/bullet-bot-starter`, the
user's copy if they have one, else this one) and read `sdk/src/`, the template and the examples from
the checkout, not file by file over the web.

## The three traits

- `StrategyAdapter`: `start(view)` once before any event (an `Err` stops the build),
  `on_event(event, view)` for each event, `stop(view)` when the bot winds down (return
  `CancelAll`), `report()` for the owner's page. Optional: `history()` and `warm_up(warmup)` for past
  candles (below).
- `FromSettings::from_settings(json)`: build the strategy from the owner's settings (JSON text). An
  `Err` names what it can't use; the bot refuses the load.
- `Describe`: `NAME` (the folder's name: lowercase letters, digits, `-`, `_`), `VERSION` (use
  `env!("CARGO_PKG_VERSION")`) and `describe()`, which runs before the settings exist.

`export_strategy!(MyStrategy)` at the crate root makes it a component.

## `View`: what every call sees

| Field | What |
|---|---|
| `now_ms` | The bot's clock (Unix ms). The only clock a strategy has. |
| `exchanges` | One `ExchangeView` per venue the strategy declared, Bullet always among them. `view.exchange(venue)`, `view.market(venue, symbol)`; `view.sole_market(venue)` is the one market declared there (a strategy with no symbol setting trades Bullet's). |
| `signals` | The latest value of each signal you declared (below), in declaration order; `view.signal(name)` finds one. |
| `limits`, `stop` | The bot's built-ins only (`None` for a plugin): the hard limits the bot holds the orders to (live), and its own stop, typed (what `path_stop` says in words). |

An `ExchangeView` (`BULLET` is `"bullet"`):

| Field | What |
|---|---|
| `venue` | What its intents and events carry. |
| `markets` | One `MarketView` per market declared on it; `market(symbol)` finds one. |
| `open_orders` | `Some` only on the view `start` gets and on a tick's first round when the venue read worked; `None` means unknown, never "no orders". |
| `positions` | The venue's positions from that same read, same freshness. `venue_position(symbol)` gives one signed size. |
| `read_started_ms` | When that read began; `None` without a fresh read. |
| `reconnected` | The venue stream reconnected since the last tick: events may be missing, so reconcile. True on one tick. |
| `venue_halt`, `path_stop` | Why the venue, or the bot's own order path (its stop), refuses new orders now. While either is `Some`, don't quote. |

A `MarketView`:

| Field | What |
|---|---|
| `symbol` | The market. |
| `book()`, `book_at_ms` | `Option<&OrderBook>`: `bids` and `asks` (price to size), `best_bid()`, `best_ask()`, `midpoint()`; when it came. |
| `mark`, `funding_rate` | The last mark price and funding rate (per 8h), when the venue sent them. |
| `position`, `avg_entry`, `realized_pnl` | The bot's inventory from fills, seeded from the venue's position at start. Signed: short is negative. |
| `facts` | `tick_size`, `step_size`, `maker_fee_bps`, `taker_fee_bps`, `fee_tier`, `venue_name` (each optional). |

## `Event`: what happens

| Event | Carries |
|---|---|
| `Market { exchange, symbol, event }` | Something in one market; `event` is one of the four below. |
| `Book` | Nothing: the new book is in `view.market(exchange, symbol)`. |
| `Mark(price)` | The venue's mark price for the symbol. |
| `Fill(Trade)` | One fill: `client_id`, `order_id`, `side`, `price`, `quantity` (this fill only, so it may be part of the order), `timestamp`. |
| `Order(Order)` | An order update: `client_id`, `status` (`Open`, `PartiallyFilled`, `Filled`, `Cancelled`, `Rejected`), `quantity`, `filled_quantity`. |
| `Tick` | Nothing. A tick's first round may carry a fresh `open_orders` / `positions` read. |
| `Outcome { intent, result }` | The answer to one of your intents: `result.success`, `result.error`, `result.order_id` (`None`: not known yet). |
| `Unknown { intent, error }` | The call for a place or amend failed after it may have reached the venue: the order may rest or have filled. |
| `Answer { id, reply }` | The one answer to your `Request` with that `id`. |
| `Signal(name)` | The signal `name` has a new value: it is in `view.signal(name)`. |

The bot's built-in strategies run on the same trait and also get `Reference`, `Control`, `Persisted`,
`Closed` and `Failed`; a plugin is never sent them (match them with `_ => Vec::new()`).

## `Intent`: what you ask for

- `On { exchange, intent }` (`Intent::on(BULLET, ..)`): an order intent on one exchange you declared, for one of
  its markets. `intent` is one of the six below.
- `Place(NewOrder)`: `symbol`, `side`, `order_type` (`Limit`, `PostOnly`, `Market`), `price`,
  `quantity`, `client_id`, `reduce_only`, `protect` (a stop and take-profit the venue holds for the
  position once it fills; paper sends none).
- `Cancel(CancelOrder)`: by venue `order_id`, or **by client id with `order_id` empty**
  (`order_id: String::new(), client_id: Some(id)`).
- `Amend(AmendOrder)`: a cancel and a new order in one.
- `CancelAll(symbol)`: your own orders only, never the owner's; every market of the exchange with `None`.
- `Flatten(symbols)`: close the venue's position in each (reduce-only IOCs); refused on the
  owner's main account.
- `Request { id, exchange, call }`: a venue read (`Positions`, `OpenOrders`, `Book`, `AccountEquity`,
  `MarginRatio`, `FundingHistory`, `OpenInterest`, `RefreshMetadata`), a batch write, or `Wait {
  until_ms }`. Answered once by `Event::Answer` with the same `id`; don't reuse an id in flight.
- `Shutdown`: never; the bot faults a plugin that sends it. To stop, cancel and send nothing more.
- `Reply`, `Persist`, `ClosePosition`, `SetLimits`, `StandDown`, `Targets`: for the bot's built-in strategies only.
  A plugin that returns one faults (the component traps): never return them. A plugin's `CancelOwn` crosses as
  `CancelAll` and its `Notify` is dropped.

At most 64 intents a call.

## Patterns

- **Client ids.** Give every order one and match events by it. The bot takes printable ASCII of
  at most 64 bytes, so leave the strategy's name out. Start them with `view.now_ms` from `start`
  (the template: `<start ms>-<n>`) so a new run never repeats an id from an earlier one.
- **Partial fills.** A `Fill` is one piece. Add up `quantity` per client id; the order is done when
  the sum reaches its size, or when `Order` says `Filled`.
- **Cancel and replace.** Send `Cancel` by client id and mark the order as cancelling. The template
  and ladder treat the order as gone on its `Order` update (`Cancelled`), then place the new one;
  a fill can still come in for it until then.
- **`Unknown`.** Never place again as if refused: keep the order's slot until its events come, or
  until a fresh read that started after you sent it lists it (it rests) or leaves it out (gone).
  The template waits 30 s (`LIST_LAG_MS`); see `strategies/ladder/src/retry.rs` for more.
- **Freshness.** Act on `open_orders` / `positions` only when they are `Some`, and decide that an
  order is gone only from a read whose `read_started_ms` is after you sent it (plus a lag).
- **Position.** `market.position` is the bot's from fills; size closes on the venue's
  (`exchange.venue_position(symbol)?`) when you have a fresh read.
- **Numbers.** `Decimal` and `RoundingStrategy` are both exported by the SDK: round a size down with
  `size.round_dp_with_strategy(8, RoundingStrategy::ToZero)`, no `rust_decimal` dependency needed.

## Settings and `describe()`

`Settings` is a serde struct (`#[serde(deny_unknown_fields)]`); `from_settings` checks it.
`describe()` returns a `Descriptor`: `summary`, `settings` (one `SettingSpec` each, from
`SettingSpec::decimal(path, default, range, help)`, `::int(...)`, `::flag(path, default, help)` or
`::choice(path, choices, default_index, help)`, then `.tier(Tier::Limit)`,
`.loosening(Loosening::Up)`, `.required()`), `settings_schema: schemars::schema_for!(Settings)`, and
`exchanges` (`ExchangeNeed::new(venue)` per venue, `ExchangeNeed::new(BULLET)` always; the bot refuses a
descriptor without it). `Tier::Limit` with `Loosening::Up` means
raising it needs the owner's signature. Name settings as you like: the bot never reads one as its
own limit (only a built-in names the bot limit a setting sets, with `Setting::caps`).

## Signals

Signals carry outside data (a CPI print, a filing count, a score) as numbers. A strategy reads
them from the bot. Use `SimHost` to test a strategy against canned signals.

1. Declare it in `describe()`: `signals: vec![SignalNeed::new("cpi", 40 * 86_400)]` (the name, then the most
   seconds without a new value before it is stale).
2. Read it: `view.signal("cpi")` is the latest `SignalValue` (`value`, `event_at_ms` at the source,
   `observed_at_ms` on the bot's clock, `stale`), or `None` before the first value.
3. Check `stale` before acting on `value`.
4. React to `Event::Signal(name)` if you want to act as soon as a value comes.

Names are 1-64 characters of `a-z`, `0-9` and `_`, each once, at most 32 (`Descriptor::check`). Most
strategies declare none (`signals: Vec::new()`).

### Write a signal source

Implement `signal::SignalSource`, `signal::DescribeSignal` and `FromSettings`. In the description,
name the settings, allowed HTTPS hosts, any owner-controlled URL settings, and any secrets the
bot should attach to requests. The bot holds the secrets and performs the requests.

The bot calls `poll(now_ms, &[])` at the start of a tick. Return `Poll::Need` to ask for HTTP
responses or candles. The next call receives one `Answer` per need, in the same order. Return
`Poll::Reading` with a `Decimal` and the event time in Unix milliseconds, or `Poll::Nothing` to
skip the tick. A tick can request up to three batches. Use `signal::testing::run` with recorded
answers to test a complete tick.

## Past candles

`history()` returns `Some(HistoryNeed { interval, want, need })` (`CandleInterval::M1` to `D1`, at
most 999 bars). Before `start`, `warm_up` gets `Warmup::Loaded { candles, .. }` (oldest first) or
`Warmup::Unavailable(why)`. See `strategies/sma/`. A built-in that needs more than one interval lists them in
`histories()` and gets each in `warm_up_for(need, warmup)` (native only; a plugin has the one `history()`).

## The report

`report()` returns your own type implementing `StrategyReport`: `headline()` (one line) and
`fields()` (`ReportField::number`, `::text`, `::flag`, `.unit(..)`): at most 128 fields, names 1-64
characters, texts at most 200, units at most 16, or the bot faults the plugin. Position and P&L are
the bot's: don't report them.

## Testing with `SimHost`

With the SDK's `testing` feature (a dev-dependency):

```rust
use bb_strategy_sdk::testing::{Market, SimHost, book, d, fill_of, on_bullet, outcome, placed};

let mut sim = SimHost::new(strategy, Market::new("BTC-USD", "99", "101", NOON));
let sent = sim.start()?;                 // every intent sent, outcomes fed back
let buy = placed(&sent)[0].clone();
sim.send(&fill_of(&buy));                // a full fill on Bullet; it moves the market's position
sim.market.set_book(Some(book("101", "103", "10")));
let next = sim.send(&on_bullet("BTC-USD", MarketEvent::Book));
```

`SimHost` answers every place (taken, unless `refuse` says why not), cancel and amend with an
`Outcome`, up to 3 rounds deep, cancels before amends before places; the views of those answer
rounds carry no `open_orders`. It sends no `Order` updates, `Unknown` or `Answer`: build those events
yourself (`outcome(&intent, Ok("id"))` or `Err("why")` makes an `Outcome`) and
`send` them. Shape the view through `Market`: `main_mut()` is Bullet's market (`position`, `facts`, ...),
`bullet_mut()` its exchange (`open_orders`, `read_started_ms`, `path_stop`, ...), `market_mut` /
`exchange_mut` any other.
