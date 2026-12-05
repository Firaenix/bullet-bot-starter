# spike-fade backtests

The research behind `strategies/spike-fade`, as run in Claude's sandbox (Dec 2026). Python 3 with numpy, pandas
and numba. The scripts were written for one sandbox: they read Binance USDT-M 1-minute klines from
`/home/claude/xmkt/<SYMBOL>/` (`fetch_all.sh` downloads them from data.binance.vision) and import each other from
`/home/claude/bt`. Change those paths to run them elsewhere.

## Fill model

A resting order fills in a later bar only if the price trades *through* it (low below the bid, high above the
ask), at the order's price. The fill buffer (0, 2 or 5 bps) makes that harder still. Taker exits cross at the
close plus or minus 0.75 bps. No fees. It ignores queue position, so it is optimistic.

## Files

- `engine3.py` ... `engine7.py`: the numba ladder kernels (engine6 is what spike-fade 0.3.0 matches; engine7 adds
  a venue-held stop).
- `backtest2.py`: the entry points and `CANDIDATE3`, the parameters spike-fade ships with.
- `three_year.py`: Dec 2023 to Nov 2026 loading and daily stats; `three_year_summary.json`, `three_year_monthly.csv`.
- `all_markets.py`, `all_markets_v3.py`, `all_markets_v3b.py`: every Bullet market with a Binance reference;
  `all_markets_v3b.json` (variants: base, no_flip, crash breakers at 5% and 10%, fill buffer 0 and 2).
- `signals_bt.py`, `macro_events.py`: signal and macro-calendar pauses (none helped enough to keep).
- `stop_bt.py`: a venue-held stop on top of the shipped setup; `stop_bt.json`, `stop_bt_15_20_25.json`.
- `mm_closed.py`, `mm_closed.csv`: market making on stocks and commodities while their home market is closed (it
  loses; not built).
- `ADVICE.md`: an independent review of an earlier round (ZEC skew market maker).

## Results (fills 2 bps harder, crash pause 5% in 5 min, $15.80 a level, $79 per market)

| Market | 3-year P&L | Worst day |
|---|---|---|
| ZEC | +$180 | -$11.60 |
| TAO | +$167 | -$12.50 |
| TIA | +$162 | -$10.59 |
| NEAR | +$83 | -$14.46 |
| ENA | +$65 | -$8.49 |
| HYPE | +$28 | -$13.43 |
| Six together | +$685 | -$62.43 (max drawdown -$79) |

Excluded: ETH and SOL (recent half flat or negative), ONDO, RAY, PUMP, UNI, XRP, every stock and commodity; US500
(Binance SPXUSDT is a memecoin), ANT and LIT (relisting jumps).

A venue-held stop costs money at every distance tried (3% to 25%): it sells the dips the strategy buys. Only a
wide (about 25%) safety stop for a bot outage is worth it live (about 4% of profit).

## First live and paper results (Dec 3-5 2026)

- The bot's fast-market guard (30 bps in 10 s, on any of the markets) pulled every ladder during the spikes the
  strategy trades: 2 fills in 16 hours. Loosened to 200 bps in 2 s: about 5 fills an hour.
- Live 16:38-20:40 Dec 4: 45 fills, about flat. A hosted upgrade restarted the bot on paper and left a real TIA
  long unmanaged; TIA then fell 20%.
- Paper lost about $21 in the TIA crash of Dec 4 22:00-00:00 UTC, a one-coin dump the per-market crash pause
  only partly caught.
