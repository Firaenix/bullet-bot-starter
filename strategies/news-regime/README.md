# news-regime 0.2.2: a Bullet bot strategy plugin driven by signals

Built against bullet-bot-starter branch `feat/signals`, commit `7be2ff960607a51243db621f187392db7dee4594`.

- WASM: `news-regime.wasm`, sha256 `b4356306ecedf398cd2dbe26befbc8776fa4f55122f334f9782e1997901ec576`
- Install id: `plugin:news-regime@b4356306ecedf398cd2dbe26befbc8776fa4f55122f334f9782e1997901ec576`
- Tests: `cargo test -p bb-strategy-news-regime` (25 tests, SimHost, no network)

## What it does

One plugin and one instance per market, with `asset` = `gold`, `nvda`, `mu` or `zec`. Each tick it picks a regime:

| Regime | When | Orders |
|---|---|---|
| Idle | no mid price, venue halt or path stop | none; restores the previous regime afterwards |
| WideMaker | the market is closed (NY hours with US DST: stocks Mon-Fri 09:30-16:00; gold Sun 18:00 to Fri 17:00 with a daily 17:00-18:00 break; ZEC always open) | post-only both sides at `closed_spread_bps` |
| Maker | open, no strong news | post-only both sides at `open_spread_bps` |
| Long / Short | score >= `bull_above` and price >= trend EMA (short: <= `bear_below`, <= trend, `allow_short`) | capped market orders toward `max_position` (or `-max_position`) |
| Standby | a maker regime with `quote = false`, or a fast-moving market | none |

Exits: held while the score stays beyond `exit_band`, otherwise back to Maker, which unwinds while the market is open. A stop-loss (`stop_loss_pct` from avg entry) covers any position, in every regime, and starts a `cooldown_secs` cool-off.

## Signals it reads (declared in its Descriptor)

| Signal | Source | Max age | Use |
|---|---|---|---|
| `gold_ai`, `nvda_ai`, `mu_ai`, `zec_ai` | `agent` (Claude answers -1..1 hourly) | 2 h | main news score |
| `gold_news`, `nvda_news`, `mu_news`, `zec_news` | `news_tone` (GDELT, -10..10, scaled /10) | 1 h | blended in with `ai_weight` |
| `fng` | `fear_greed` | 2 h | crypto only: blocks longs at or above `greed_max`, shorts at or below 100 - `greed_max` |

Only fresh signals count; with both stale the score is 0 ("no fresh news") and it stays a maker.
Funding rate (from the market view) blocks longs at or above `funding_max_bps` and shorts at or below its negative.

## Settings

`asset, order_size, max_position, closed_spread_bps, open_spread_bps, bull_above, bear_below, exit_band, ai_weight,
allow_short, trend_secs, slippage_bps, stop_loss_pct, cooldown_secs`, plus optional `quote` (true), `vol_window_secs`
(300), `vol_pull_bps` (0 = off), `vol_cooldown_secs` (600), `greed_max` (100 = off), `funding_max_bps` (0 = off).

## Versions

- 0.1.0 `a5e9a1b8db2e…`: first tree.
- 0.2.0 `8b4ac5f5…`: ZEC, fast-market pull, greed and funding crowding guards, `quote` switch.
- 0.2.1 `12154112…`: an Idle pause no longer resets the regime (fixed ZEC churn after fast-market stops).
- 0.2.2 `b4356306…`: the stop covers positions built while quoting and after the market closes (fixed the MU overnight loss).

## Paper results so far (honest)

About a day on paper across gold, NVDA, MU and ZEC: no proven edge. ZEC maker quotes were picked off (about -22 bps
markout), so ZEC runs `quote = false`. Not ready for live.
