"""backtest2 - zec-skew-mm replay with optional trend-day protections.

Same conservative fill model as backtest.py (quotes set at bar close, a resting
order fills in the NEXT bar only if price trades THROUGH it, at the order price).
With every option at its default, run2() reproduces backtest.run() exactly.

All signals are causal: at bar i they use closes up to and including bar i, and
only affect orders that can fill from bar i+1 on.

Taker exits (flatten) cross at bar close -/+ half a 1.5 bps spread; fees are zero.

Options (all off by default)
----------------------------
Trend signal (direction d in {-1,0,+1} per bar):
  trend_sig   'ret'  : r = close/close[n ago]-1 ; d = sign(r) if |r| >= trend_bps
              'er'   : as 'ret' but also Kaufman efficiency ratio over n >= er_min
              'ema'  : (ema(n/4)/ema(n)-1) in bps ; d = sign if |.| >= trend_bps
              'volz' : r / (sigma_1m(vol_n) * sqrt(n)) ; d = sign if |z| >= trend_z
  trend_n, trend_bps, er_min, trend_z, vol_n
  trend_hold  : minutes the trend state persists after the signal drops (0 = none)
Trend response:
  trend_mode  'off'
              'pause'      : cancel both quotes while d != 0
              'pause_fade' : cancel only the quote that fades the trend
                             (up-trend: no asks unless long; down-trend: no bids unless short)
                             -> the bot can never OPEN/ADD a position against the trend,
                                but can still reduce one
              'widen'      : fading-side spacing *= widen_mult
              'lean'       : inventory target = d*lean_frac*max_pos (skew is measured
                             from the target, so quotes lean INTO the trend); the
                             fading side only quotes while position is beyond target
  trend_flatten : True -> when d is against the position, flatten with a taker order
Other:
  stop_flatten  : the daily loss stop also flattens the position (taker)
  stop_reduce_only : after the daily loss stop triggers, keep quoting ONLY the side
                  that reduces the position (no new/adding orders) until the UTC day ends
  pos_stop_bps  : flatten (taker) when mid is this many bps against the average
                  entry price; then both sides pause pos_stop_cool minutes
  vol_k         : spacing = max(spacing, vol_k * sigma_1m(vol_n) in bps)
  burst_n/burst_win/burst_cool : after burst_n same-side fills within burst_win
                  minutes, that side pauses burst_cool minutes
  bid_extra/ask_extra : asymmetric extra spacing in bps
  skew_pow      : skew term = skew * sign(f)*|f|**skew_pow  (f = pos/max_pos)
  fill_buf_bps  : stress test - a fill needs price this many bps THROUGH the order
"""
import glob
import sys

import numpy as np
import pandas as pd

HALF_SPREAD = 0.75e-4  # taker exits cross half a 1.5 bps spread


def load(data_dir):
    files = sorted(glob.glob(f"{data_dir}/ZECUSDT-1m-*.csv"))
    df = pd.concat([pd.read_csv(f) for f in files], ignore_index=True)
    df = df.drop_duplicates("open_time").sort_values("open_time").reset_index(drop=True)
    df["t"] = pd.to_datetime(df["open_time"], unit="ms", utc=True)
    return df


def sigma_1m(cl, n):
    """EWMA (span n) of |1-minute return| in bps, causal."""
    r = np.abs(np.diff(np.log(cl), prepend=np.log(cl[0]))) * 1e4
    return pd.Series(r).ewm(span=n, adjust=False).mean().values


def trend_dir(cl, sig="ret", n=60, bps=150.0, er_min=0.3, z=2.0, vol_n=240, hold=0):
    """Causal trend direction per bar: -1, 0, +1."""
    s = pd.Series(cl)
    if sig in ("ret", "er", "volz"):
        r = (s / s.shift(n) - 1).fillna(0.0).values * 1e4
        if sig == "volz":
            sg = sigma_1m(cl, vol_n) * np.sqrt(n) * 1.25  # mean|r| -> ~std
            val = r / np.maximum(sg, 1e-9)
            on = np.abs(val) >= z
        else:
            on = np.abs(r) >= bps
            if sig == "er":
                path = s.diff().abs().rolling(n).sum()
                er = ((s - s.shift(n)).abs() / path).fillna(0.0).values
                on &= er >= er_min
        d = np.where(on, np.sign(r), 0.0)
    elif sig == "ema":
        f = s.ewm(span=max(2, n // 4), adjust=False).mean()
        sl = s.ewm(span=n, adjust=False).mean()
        v = (f / sl - 1).values * 1e4
        d = np.where(np.abs(v) >= bps, np.sign(v), 0.0)
        d[:n] = 0.0
    else:
        raise ValueError(sig)
    if hold > 0:
        out = d.copy()
        last, left = 0.0, 0
        for i in range(len(d)):
            if d[i] != 0:
                last, left = d[i], hold
            elif left > 0:
                out[i] = last
                left -= 1
        d = out
    return d


def run2(df, spacing=50, skew=30, requote=15, size=0.02, max_pos=0.1, daily_loss=5.0,
         trend_mode="off", trend_sig="ret", trend_n=60, trend_bps=150.0, er_min=0.3,
         trend_z=2.0, vol_n=240, trend_hold=0, widen_mult=2.0, lean_frac=0.6,
         trend_flatten=False, stop_flatten=False, stop_reduce_only=False,
         pos_stop_bps=0.0, pos_stop_cool=60,
         vol_k=0.0, burst_n=0, burst_win=10, burst_cool=30,
         bid_extra=0.0, ask_extra=0.0, skew_pow=1.0, fill_buf_bps=0.0):
    hi, lo, cl = df["high"].values, df["low"].values, df["close"].values
    day = df["t"].dt.floor("D").values
    n = len(cl)
    use_trend = trend_mode != "off" or trend_flatten
    td = trend_dir(cl, trend_sig, trend_n, trend_bps, er_min, trend_z, vol_n, trend_hold) if use_trend else None
    sg = sigma_1m(cl, vol_n) if vol_k > 0 else None

    pos, cash = 0.0, 0.0
    avg_px = 0.0          # average entry price of the open position
    bid = ask = None
    eq = np.empty(n)
    fills = []            # (i, side, price)  maker fills
    takers = []           # (i, side, price, qty) taker exits
    halted_days = set()
    day_start_eq, cur_day, halted = 0.0, day[0], False
    cool_until = -1
    bid_block = ask_block = -1
    buys, sells = [], []  # recent fill bars for burst detection
    track = pos_stop_bps > 0
    fb = fill_buf_bps / 1e4   # stress test only: price must trade this far THROUGH the order

    def upd_avg(pos_before, side, px):
        nonlocal avg_px
        pos_after = pos_before + side * size
        if abs(pos_after) < 1e-12:
            avg_px = 0.0
        elif pos_before * side >= 0:          # opening / adding
            avg_px = (abs(pos_before) * avg_px + size * px) / abs(pos_after)
        elif pos_before * pos_after < 0:      # flipped through zero
            avg_px = px

    def flatten(i):
        nonlocal pos, cash, avg_px, bid, ask
        if abs(pos) < 1e-12:
            return
        px = cl[i] * (1 - HALF_SPREAD) if pos > 0 else cl[i] * (1 + HALF_SPREAD)
        cash += pos * px
        takers.append((i, -1 if pos > 0 else 1, px, abs(pos)))
        pos, avg_px = 0.0, 0.0

    for i in range(n):
        # 1) fills against orders placed at the end of the previous bar
        if bid is not None and lo[i] < bid * (1 - fb):
            if track: upd_avg(pos, 1, bid)
            pos += size; cash -= size * bid; fills.append((i, 1, bid)); bid = None
            if burst_n:
                buys.append(i)
                if len(buys) >= burst_n and i - buys[-burst_n] <= burst_win:
                    bid_block = i + burst_cool
        if ask is not None and hi[i] > ask * (1 + fb):
            if track: upd_avg(pos, -1, ask)
            pos -= size; cash += size * ask; fills.append((i, -1, ask)); ask = None
            if burst_n:
                sells.append(i)
                if len(sells) >= burst_n and i - sells[-burst_n] <= burst_win:
                    ask_block = i + burst_cool
        e = cash + pos * cl[i]
        eq[i] = e
        # 2) daily loss stop
        if day[i] != cur_day:
            cur_day, day_start_eq, halted = day[i], e, False
        if not halted and e - day_start_eq <= -daily_loss:
            halted = True; halted_days.add(cur_day); bid = ask = None
            if stop_flatten:
                flatten(i); eq[i] = cash
        if halted and not stop_reduce_only:
            continue
        mid = cl[i]
        d = td[i] if use_trend else 0.0
        # 2b) taker exits
        if abs(pos) > 1e-12:
            if trend_flatten and d != 0 and pos * d < 0:
                flatten(i); eq[i] = cash
            elif track and (mid / avg_px - 1) * 1e4 * (1 if pos > 0 else -1) <= -pos_stop_bps:
                flatten(i); eq[i] = cash
                cool_until = i + pos_stop_cool
                bid = ask = None
        if i < cool_until:
            bid = ask = None
            continue
        # 3) requote
        sp = spacing
        if sg is not None:
            sp = max(spacing, vol_k * sg[i])
        target = 0.0
        want_bid = want_ask = True
        sp_b, sp_a = sp + bid_extra, sp + ask_extra
        if d != 0 and trend_mode != "off":
            if trend_mode == "pause":
                want_bid = want_ask = False
            elif trend_mode == "pause_fade":
                if d > 0 and pos <= 1e-12: want_ask = False
                if d < 0 and pos >= -1e-12: want_bid = False
            elif trend_mode == "widen":
                if d > 0: sp_a *= widen_mult
                else: sp_b *= widen_mult
            elif trend_mode == "lean":
                target = d * lean_frac * max_pos
                if d > 0 and pos <= target + 1e-12: want_ask = False
                if d < 0 and pos >= target - 1e-12: want_bid = False
        if halted:                       # reduce-only after the daily stop
            want_bid = pos < -1e-12
            want_ask = pos > 1e-12
        if i < bid_block: want_bid = False
        if i < ask_block: want_ask = False
        frac = max(-1.0, min(1.0, (pos - target) / max_pos))
        if skew_pow != 1.0:
            frac = (1 if frac >= 0 else -1) * abs(frac) ** skew_pow
        tb = mid * (1 - (sp_b + skew * frac) / 1e4)
        ta = mid * (1 + (sp_a - skew * frac) / 1e4)
        if want_bid and pos + size <= max_pos + 1e-12:
            if bid is None or abs(tb / bid - 1) * 1e4 >= requote:
                bid = tb
        else:
            bid = None
        if want_ask and pos - size >= -max_pos - 1e-12:
            if ask is None or abs(ta / ask - 1) * 1e4 >= requote:
                ask = ta
        else:
            ask = None
    run2.last_takers = takers
    return eq, fills, halted_days


def daily_table(df, eq):
    """Per-UTC-day PnL with the day's ZEC move bucket."""
    d = pd.DataFrame({"eq": eq, "px": df["close"].values}, index=df["t"]).resample("D").agg(
        {"eq": "last", "px": ["first", "last", "max", "min"]})
    d.columns = ["eqv", "o", "c", "h", "l"]
    d["pnl"] = d["eqv"].diff().fillna(d["eqv"].iloc[0])
    d["move"] = (d.c / d.o - 1) * 100
    d["bucket"] = pd.cut(d.move.abs(), [-1, 2, 4, 7, 1000], labels=["<2", "2-4", "4-7", ">7"])
    return d


def stats(df, eq, fills, halted, split="2026-09-01"):
    """One-row summary: train (before split) / validate (from split) / full."""
    s = pd.Series(eq, index=df["t"])
    d = daily_table(df, eq)
    cut = pd.Timestamp(split, tz="UTC")
    tr, va = d[d.index < cut], d[d.index >= cut]
    b = d.groupby("bucket", observed=False).pnl.sum()
    return {
        "train": round(tr.pnl.sum(), 2), "valid": round(va.pnl.sum(), 2), "full": round(d.pnl.sum(), 2),
        "maxdd": round((s - s.cummax()).min(), 2), "worst": round(d.pnl.min(), 2),
        "f/d": round(len(fills) / len(d), 1),
        ">7": round(b[">7"], 2), "4-7": round(b["4-7"], 2), "2-4": round(b["2-4"], 2), "<2": round(b["<2"], 2),
        "calm": round(b["<2"] + b["2-4"], 2),
        "halt": len(halted), "tk": len(getattr(run2, "last_takers", [])),
        "sharpe_d": round(d.pnl.mean() / d.pnl.std() * np.sqrt(365), 2) if d.pnl.std() > 0 else 0.0,
    }


# ---------------------------------------------------------------------------
# Recommended variant: "fast skew + reduce-only daily stop"
#   1) skew term uses sqrt of the inventory fraction (skew_pow = 0.5)
#   2) the -$5 daily stop no longer halts everything: it goes reduce-only
# Everything else is the live configuration (spacing 50, skew 30, requote 15,
# order_size 0.02, max_position 0.1, daily_loss 5).
# ---------------------------------------------------------------------------
RECOMMENDED = dict(spacing=50, skew=30, requote=15, size=0.02, max_pos=0.1, daily_loss=5.0,
                   skew_pow=0.5, stop_reduce_only=True)


def run_recommended(df, **overrides):
    """Run the recommended variant on a klines frame from load(). Returns (eq, fills, halted_days)."""
    kw = dict(RECOMMENDED)
    kw.update(overrides)
    return run2(df, **kw)


def run_baseline(df):
    return run2(df)


def compare(df, split=None):
    """Baseline vs recommended on any data set (e.g. the hold-out)."""
    rows = {}
    for name, fn in (("baseline", run_baseline), ("recommended", run_recommended)):
        eq, f, h = fn(df)
        d = daily_table(df, eq)
        s = pd.Series(eq)
        b = d.groupby("bucket", observed=False).pnl.sum()
        rows[name] = {"pnl": round(d.pnl.sum(), 2), "maxdd": round((s - s.cummax()).min(), 2),
                      "worst_day": round(d.pnl.min(), 2), "fills/day": round(len(f) / len(d), 1),
                      "days>7%": round(b[">7"], 2), "days4-7%": round(b["4-7"], 2),
                      "days<4%": round(b["<2"] + b["2-4"], 2), "stop_days": len(h), "days": len(d)}
    return pd.DataFrame(rows).T


# ===========================================================================
# Round 2: dollar-sized engine (engine3.kernel) - baseline in USD and the
# "anchored spike-fade" candidate.  Same conservative fill model.
# ===========================================================================
ORDER_USD = 15.8     # ~0.02 ZEC at $787
MAX_USD = 79.0       # ~0.10 ZEC at $787

CANDIDATE = dict(
    anchor_n=5,          # bids hang off the LOWEST of the last 5 closes, asks off the HIGHEST
    inner_bps=70.0,      # level 0: fixed distance from the anchor
    spike_k=(10.0, 12.0, 14.0, 16.0),   # levels 1-4: k * sigma from the anchor ...
    spike_floor_bps=40.0,               # ... but never closer than this
    exit_k=2.5,          # whole position is offered at mid +/- exit_k * sigma
    exit_floor_bps=2.0,
    vol_span=240,        # sigma = EWMA(span) of |1-minute log return| in bps
    requote_bps=5.0, requote_frac=0.05, exit_requote_bps=2.0,
    daily_loss=5.0,      # at -$5 on the UTC day: reduce-only (exit order stays, no new entries)
)


def _run3(df, lv_k, lv_bps, order_usd=ORDER_USD, max_usd=MAX_USD, skew=0.0, requote=15.0, rq_frac=0.0,
          daily_loss=5.0, stop_mode=0, fill_buffer_bps=0.0, exit_k=0.0, exit_bps=0.0, exit_rq=2.0,
          vol_span=240, anchor_n=0, stop_cool=0, hold_min=0):
    import engine3
    hi, lo, cl = (df[c].values.astype(float) for c in ("high", "low", "close"))
    day = (df["open_time"].values // 86400000).astype(np.int64)
    sg = sigma_1m(cl, vol_span)
    s = pd.Series(cl)
    if anchor_n and anchor_n > 1:
        ab = s.rolling(anchor_n, min_periods=1).min().values
        aa = s.rolling(anchor_n, min_periods=1).max().values
    else:
        ab = aa = cl
    z = np.zeros(len(cl))
    L = len(lv_k)
    eq, nf, nt, nh = engine3.kernel(
        hi, lo, cl, day, sg, z, ab, aa, True,
        np.array(lv_k, dtype=float), np.array(lv_bps, dtype=float), np.full(L, float(order_usd)), float(max_usd),
        float(skew), 1.0, float(requote), float(rq_frac), float(daily_loss), int(stop_mode), fill_buffer_bps / 1e4,
        float(exit_k), float(exit_bps), float(exit_rq), int(hold_min), 0.0, 0.0, 0.0, False, 0.0, int(stop_cool))
    return eq, {"fills": int(nf), "takers": int(nt), "stop_days": int(nh)}


def run_baseline_usd(df, fill_buffer_bps=0):
    """zec-skew-mm 0.1.0 with dollar sizing: $15.80 orders, $79 max position, spacing 50,
    skew 30 (linear in position notional / max), requote 15, -$5 halt-and-hold stop."""
    return _run3(df, [0.0], [50.0], skew=30.0, requote=15.0, daily_loss=5.0, stop_mode=0,
                 fill_buffer_bps=fill_buffer_bps)


def run_candidate(df, fill_buffer_bps=0, **overrides):
    """Final candidate: anchored spike-fade ladder with a fast maker exit. Returns (eq, info)."""
    c = dict(CANDIDATE); c.update(overrides)
    lv_k = [0.0] + list(c["spike_k"])
    lv_bps = [c["inner_bps"]] + [c["spike_floor_bps"]] * len(c["spike_k"])
    return _run3(df, lv_k, lv_bps, skew=0.0, requote=c["requote_bps"], rq_frac=c["requote_frac"],
                 daily_loss=c["daily_loss"], stop_mode=c.get("stop_mode", 1), stop_cool=c.get("stop_cool", 0),
                 fill_buffer_bps=fill_buffer_bps,
                 exit_k=c["exit_k"], exit_bps=c["exit_floor_bps"], exit_rq=c["exit_requote_bps"],
                 vol_span=c["vol_span"], anchor_n=c["anchor_n"])


def summary_usd(df, eq, info):
    s = pd.Series(eq, index=df["t"])
    d = s.resample("D").last()
    dp = d.diff(); dp.iloc[0] = d.iloc[0]
    return {"pnl": round(float(eq[-1]), 2), "maxdd": round(float((s - s.cummax()).min()), 2),
            "worst_day": round(float(dp.min()), 2), "fills/day": round(info["fills"] / len(d), 1),
            "stop_days": info["stop_days"], "days": len(d)}


def compare_usd(df, buffers=(0, 2, 5)):
    """Dollar-sized baseline vs candidate at each fill buffer. Use this on the final set."""
    rows = []
    for fb in buffers:
        for name, fn in (("baseline_usd", run_baseline_usd), ("candidate", run_candidate)):
            eq, info = fn(df, fill_buffer_bps=fb)
            r = {"buffer_bps": fb, "variant": name}; r.update(summary_usd(df, eq, info)); rows.append(r)
    return pd.DataFrame(rows)


# ===========================================================================
# Round 3: "anchored fade, hold, taker out" (candidate3)
# ===========================================================================
CANDIDATE3 = dict(
    anchor_n=4,            # bids hang off the LOWEST of the last 4 closes, asks off the HIGHEST
    inner_bps=70.0,        # level 0 distance = max(inner_bps, inner_k * sigma)
    inner_k=3.0,
    spike_k=(8.0, 10.0, 12.0, 14.0),   # levels 1-4 distance = max(spike_floor_bps, k * sigma)
    spike_floor_bps=40.0,
    hold_min=20,           # flatten with a taker order 20 minutes after the last ADDING fill
    vol_span=240,          # sigma = EWMA(span) of |1-minute log return| in bps
    requote_bps=5.0, requote_frac=0.05,
    daily_loss=5.0, stop=True,         # at -$5 on the UTC day: no new entries until next day
)


def run_candidate3(df, fill_buffer_bps=0, **overrides):
    """Round-3 candidate. Maker entries only (subject to the fill buffer); exits are taker
    orders at close -/+ 0.75 bps after hold_min minutes. Returns (eq, info)."""
    c = dict(CANDIDATE3); c.update(overrides)
    lv_k = [c["inner_k"]] + list(c["spike_k"])
    lv_bps = [c["inner_bps"]] + [c["spike_floor_bps"]] * len(c["spike_k"])
    return _run3(df, lv_k, lv_bps, skew=0.0, requote=c["requote_bps"], rq_frac=c["requote_frac"],
                 daily_loss=c["daily_loss"], stop_mode=1 if c["stop"] else 2, fill_buffer_bps=fill_buffer_bps,
                 vol_span=c["vol_span"], anchor_n=c["anchor_n"], hold_min=c["hold_min"])


def compare3(df, buffers=(0, 2, 5)):
    """Dollar-sized baseline vs candidate3 at each fill buffer."""
    rows = []
    for fb in buffers:
        for name, fn in (("baseline_usd", run_baseline_usd), ("candidate3", run_candidate3)):
            eq, info = fn(df, fill_buffer_bps=fb)
            r = {"buffer_bps": fb, "variant": name}; r.update(summary_usd(df, eq, info))
            r["taker_exits/day"] = round(info["takers"] / r["days"], 1); rows.append(r)
    return pd.DataFrame(rows)


if __name__ == "__main__":
    df = load(sys.argv[1] if len(sys.argv) > 1 else "/home/claude/data")
    eq, f, h = run2(df)
    print("baseline", stats(df, eq, f, h))
    print(compare(df).to_string())
    print(compare_usd(df).to_string(index=False))
