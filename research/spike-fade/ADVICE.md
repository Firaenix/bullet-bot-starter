# zec-skew-mm: advice after round 3

Files: `/home/claude/bt/backtest2.py` (entry points), `/home/claude/bt/engine3.py` (dollar-sized ladder engine),
`/home/claude/bt/work2/` (experiment scripts). `/home/claude/xmkt` was not opened.

Dev data, all three used for design: F = Jun 2023 - May 2025 (731 days, ZEC $16-79), H = Jun 2025 - May 2026, D = Jun - Dec 2026.
Sizes are in dollars: $15.80 per order, $79 max position, converted at the mid when quoting.

## Verdict

**Nothing meets the full bar on all three periods.** The blocker is one test: beating the baseline on H at buffer 0 ($136.55).

The best option found, `candidate3`, is profitable at fill buffers of 0, 2 and 5 bps on all three periods, beats the baseline at buffer 0 on F and D,
and beats it at buffers 2 and 5 everywhere. On H at buffer 0 it makes $104.69 against $136.55.

| Period | Buffer | Variant | PnL | Max DD | Worst day | Fills/day | Taker exits/day |
|---|---|---|---|---|---|---|---|
| F (731 d) | 0 | baseline | 38.86 | -45.16 | -9.48 | 32.3 | 0 |
| | | candidate3 | 94.84 | -35.36 | -10.85 | 10.1 | 4.0 |
| | 2 | baseline | -12.29 | -54.81 | -11.03 | 28.3 | 0 |
| | | candidate3 | 58.32 | -44.42 | -10.27 | 9.3 | 3.6 |
| | 5 | baseline | -110.94 | -126.38 | -9.67 | 23.0 | 0 |
| | | candidate3 | 25.64 | -59.16 | -10.44 | 8.3 | 3.2 |
| H (365 d) | 0 | baseline | 136.55 | -31.70 | -5.84 | 93.9 | 0 |
| | | candidate3 | 104.69 | -28.27 | -8.48 | 24.1 | 9.1 |
| | 2 | baseline | 1.74 | -47.49 | -18.97 | 83.5 | 0 |
| | | candidate3 | 87.75 | -29.72 | -8.50 | 22.8 | 8.8 |
| | 5 | baseline | -75.27 | -103.27 | -18.88 | 70.5 | 0 |
| | | candidate3 | 49.30 | -29.80 | -8.37 | 20.8 | 8.1 |
| D (184 d) | 0 | baseline | 31.64 | -14.71 | -10.16 | 60.1 | 0 |
| | | candidate3 | 43.98 | -15.21 | -5.26 | 18.7 | 7.2 |
| | 2 | baseline | -2.64 | -21.17 | -4.46 | 54.6 | 0 |
| | | candidate3 | 28.48 | -15.26 | -5.26 | 17.3 | 6.7 |
| | 5 | baseline | -32.18 | -43.22 | -4.78 | 46.5 | 0 |
| | | candidate3 | 16.30 | -15.21 | -5.26 | 15.5 | 6.1 |

Against the criteria:

1. Beat baseline at buffer 0 on each period: F yes, D yes, **H no**. Drawdown is within 1.5x baseline on all three.
2. Profitable at 2 bps on each: yes (and at 5 bps).
3. Robustness, 120 random joint perturbations of its own parameters:
   profitable at 2 bps on F / H / D in 100% / 100% / 100%; at 5 bps in 100% / 100% / 87%; drawdown within limit in 95%;
   beats baseline at buffer 0 on F / H / D in 100% / 10% / 74%. All criteria together: 9%.

Why H is the blocker: the baseline's $136.55 is at the top of its own noise. Its 27 nearest neighbours (spacing 45-55, skew 25-35, requote 10-20)
average $100.8 on H, range 65 to 146, and $125 of the $137 came in one quarter (Q4 2025). 84% of the candidate's perturbations beat that neighbourhood average.
A variant with a pure 70 bps inner level, no stop and slightly different anchor and hold does clear every test at a point (F 99.65, H 157.53, D 58.24),
but only 11 of 216 neighbouring settings do, so I do not count it.

Without the daily stop, candidate3 makes 116.52 / 110.92 / 59.20 at buffer 0 on F / H / D (`run_candidate3(df, fb, stop=False)`).

## Candidate3 logic (per 1-minute bar close; mid = close)

Parameters: `anchor_n 4`, `inner_bps 70`, `inner_k 3`, `spike_k [8, 10, 12, 14]`, `spike_floor_bps 40`, `hold_min 20`, `vol_span 240`,
`requote_bps 5`, `requote_frac 0.05`, `order_usd 15.8`, `max_usd 79`, `daily_loss 5`.

```
// signals (causal)
r      = abs(ln(close / prev_close)) * 10000
sigma  = sigma + (2 / (vol_span + 1)) * (r - sigma)      // EWMA of |1m return| in bps; starts at 0
lo_ref = min(last anchor_n closes, including this one)
hi_ref = max(last anchor_n closes, including this one)

// fills since the last bar: remember when the position was last ADDED to
//   a bid fill while position >= 0, or an ask fill while position <= 0, sets last_add = now

// daily stop (UTC)
equity = cash + position * mid
if new UTC day: day_start = equity; stopped = false
if equity - day_start <= -daily_loss: stopped = true      // no new entries until the next UTC day

// timed exit: taker
if position != 0 and minutes_since(last_add) >= hold_min:
    market order to flatten the whole position

// entry ladder: 5 post-only levels per side, each order_usd / mid ZEC
dist[0] = max(inner_bps, inner_k * sigma)
dist[l] = max(spike_floor_bps, spike_k[l-1] * sigma)      // l = 1..4
qty     = order_usd / mid

run = position
for l in 0..4:                                            // bids
    ok = (run + qty) * mid <= max_usd  and not (stopped and position >= 0)
    if ok:
        run += qty
        target = lo_ref * (1 - dist[l]/10000)
        (re)place level l if empty or |target/old_px - 1| * 10000 >= max(requote_bps, requote_frac * dist[l])
    else: cancel level l

run = position
for l in 0..4:                                            // asks, mirrored
    ok = (run - qty) * mid >= -max_usd  and not (stopped and position <= 0)
    if ok:
        run -= qty
        target = hi_ref * (1 + dist[l]/10000)
        (re)place as above
    else: cancel level l
```

No skew and no resting exit order. The opposite-side ladder stays live while a position is held, so a reversal spike can also close or flip it.
In the replay the taker exit crosses at close -/+ 0.75 bps and is not subject to the fill buffer.

Run it: `compare3(load(dir))` prints baseline against candidate3 at buffers 0, 2 and 5. `run_candidate3(df, fill_buffer_bps=0)` returns `(equity_array, info)`.

## What the three periods agree on

Event studies, with buy and sell fills averaged so drift cancels:

- **Spike fills revert within about 15 minutes in every period.** A fill 8 sigma from the mid is worth about +7 bps after 15 minutes at a 2 bps buffer
  on F, H and D alike (6.7 / 7.5 / 6.9); 10 sigma gives 7 to 13 bps, 14 sigma 14 to 21 bps.
- **The first minute differs by regime.** On F the price keeps going for a minute after the fill (-6 to -15 bps at one minute) before reverting;
  on H and D it reverts at once. That is why round 2's exit, which chased the mid from the first minute, lost $52 on F while the same entries held for 15-30 minutes make money.
- **Anchoring entries to the recent extreme matters most.** Across 216 settings, ladders quoted off the current mid averaged 32 / 90 / 31 on F / H / D at buffer 0
  and -19 / 37 / 4 at buffer 2; the same ladders anchored to the 3-5 minute extreme averaged about 104 / 129 / 35 and 68 / 90 / 20.
- **Fills near 50 bps have no edge at a 2 bps buffer** in any period. The baseline's buffer-0 profit comes from them, which is why it turns negative or flat at 2 bps everywhere.
- **Following did not show up.** Sign-of-past-return times next return is negative at 5 and 15 minutes in all three periods (short-horizon reversal, not momentum).
  At one day it is +25 bps (t 1.5) on F, +115 (t 2.9) on H and -54 (t -1.1) on D; at three days +100, +92, +44 with t-stats of 2.0, 0.7 and 0.3.
  That is too weak and too inconsistent to carry a $79 position inside the drawdown limits, so I did not build a taker trend-follower.

## Tried in round 3

| Idea | Outcome (buffer 0, F / H / D) |
|---|---|
| Round-2 candidate | -52 / 159 / 52. Fails F |
| Round-2 entries with exit delayed 15 min | 40 / 113 / 46; -3 on F at 2 bps |
| Baseline spacing 60, 70, 80 | 13 / 57-97 / 11-23. Below baseline everywhere |
| Baseline without stop | -8 / 71 / 23 |
| Unanchored spike ladders with 15-30 min taker exit | 26-55 / 63-104 / 37-44. Positive at 2 bps on all three, H too low |
| Unanchored 50-70 bps inner quote + spike levels, timed exit | 21-55 / 78-110 / 32-52; negative at 2 bps on F |
| Anchored, fully sigma-scaled ladders (144 settings) | average 110 / 80 / 41; 2 bps: 76 / 60 / 30; none beat H |
| Anchored, 70 bps inner + sigma spikes (candidate3 family) | average 108 / 121 / 48 with no stop; H beaten in 21% |
| Hold time 15 / 20 / 30 / 60 min | 15-30 similar; 60 clearly worse |
| Reduce-only daily stop | costs 3-25% of PnL depending on period (ensemble means 108 / 121 / 48 fall to 94 / 117 / 36); drawdown breaches fall from 26% to 5% of perturbations |

## Caveats

- **Three periods of one coin shaped this design.** Hundreds of settings were looked at. Other markets are the only clean test.
- **H profit is still one quarter.** Candidate3 makes $102 of its $105 on H in Q4 2025. On F it is spread out: 6 of 9 quarters positive, worst quarter -$17.
- **Worst day is no better than baseline** on F (-10.85 vs -9.48) and H (-8.48 vs -5.84).
- **Low-volatility coins.** Entry distances have floors of 70 and 40 bps. On a coin whose 1-minute moves are 3-4 bps these are 10-20 sigma, so it will trade rarely and earn little.
  The fixed taker cost and buffer are also a larger share of the edge there.
- **Taker exit assumption.** Exits cross at the bar close -/+ 0.75 bps for up to $79. On a thin book after a spike the real cost may be several bps;
  each extra 1 bp of exit cost is roughly $3 a year on F and $7 a year on H, assuming about $20 per exit.
- **Fill model, tick size, venue.** Entries still rely on wicks trading through resting orders. Prices are not rounded to the tick (about 1-6 bps on F). Data is Binance, not Bullet.

## What kind of strategy would clear the bar

The bar on H is set by a quarter in which ZEC rose fivefold on very high volume. Clearing it needs volume near the mid during such a phase,
and fills near the mid carry no edge once a 2 bps buffer is applied. The two requirements pull against each other for any passive strategy at this size.
What could plausibly do both is something with information the bars do not hold: order-book imbalance or trade-flow signals to pick which near-mid fills to accept,
or a larger position cap so the spike edge (about 7-20 bps per fill, a few fills a day) is worth more dollars. Neither can be tested on 1-minute klines.

## Earlier rounds (superseded)

- Round 1: sqrt skew plus reduce-only stop on ZEC-sized orders. Failed the hold-out (+25.18 vs baseline +52.42).
- Round 2: anchored spike-fade ladder with an immediate maker exit near the mid (`run_candidate`). Passed H and D, failed the final set (-52.19 vs +38.86) because of the exit.
- `run2()` with all options off still reproduces the original ZEC-sized +$11.33 exactly; `run_recommended` and `run_candidate` remain for reference.
