"""Backtest outside signals on spike-fade (ZEC, ETH, HYPE), Dec 2023 - Nov 2026.

A signal only pauses new entries (both sides, or one side) or flattens; the timed exit keeps running, as the plugin
would. Signals and their push lag:
- macro: CPI / jobs / FOMC release times (known in advance, no lag): pause from `pre` minutes before to `post` after.
- btc: Binance BTCUSDT move over `w` minutes, seen `lag` minutes late; past `th` %, pause for `hold` minutes
  (both sides, or only the side that would fade BTC's move).
- vol: the coin's own Binance volume over 15 minutes vs its 24-hour average, seen `lag` minutes late; past `k` times,
  pause for `hold` minutes. (Bullet streams no public trades, so this would be pushed.)
"""
import itertools
import json
import sys

import numpy as np
import pandas as pd

sys.path.insert(0, "/home/claude/bt")
from backtest2 import CANDIDATE3, sigma_1m  # noqa: E402
from macro_events import events  # noqa: E402
from three_year import END, START, load_files, load_market, window  # noqa: E402
import glob  # noqa: E402

SPLIT = pd.Timestamp("2025-06-01", tz="UTC")


def run_sig(df, nobuy=None, nosell=None, flat=None, fb=0.0):
    import engine4
    c = CANDIDATE3
    hi, lo, cl = (df[k].values.astype(float) for k in ("high", "low", "close"))
    day = (df["open_time"].values // 86400000).astype(np.int64)
    sg = sigma_1m(cl, c["vol_span"])
    s = pd.Series(cl)
    ab = s.rolling(c["anchor_n"], min_periods=1).min().values
    aa = s.rolling(c["anchor_n"], min_periods=1).max().values
    n = len(cl)
    z = np.zeros(n)
    f = np.zeros(n, dtype=np.bool_)
    lv_k = np.array([c["inner_k"]] + list(c["spike_k"]), dtype=float)
    lv_bps = np.array([c["inner_bps"]] + [c["spike_floor_bps"]] * len(c["spike_k"]), dtype=float)
    eq, nf, nt, nh = engine4.kernel(
        hi, lo, cl, day, sg, z, ab, aa, True,
        f if nobuy is None else nobuy, f if nosell is None else nosell, f if flat is None else flat,
        lv_k, lv_bps, np.full(len(lv_k), 15.8), 79.0,
        0.0, 1.0, float(c["requote_bps"]), float(c["requote_frac"]), float(c["daily_loss"]), 1, fb / 1e4,
        0.0, 0.0, 2.0, int(c["hold_min"]), 0.0, 0.0, 0.0, False, 0.0, 0)
    return eq, {"fills": int(nf), "takers": int(nt)}


def stats(df, eq):
    s = pd.Series(eq, index=df.t)
    d = s.resample("D").last().ffill()
    dp = d.diff().fillna(d.iloc[0])
    h1 = float(s[s.index < SPLIT].iloc[-1]) if (s.index < SPLIT).any() else 0.0
    return {"pnl": float(eq[-1]), "h1": h1, "h2": float(eq[-1]) - h1,
            "dd": float((s - s.cummax()).min()), "worst": float(dp.min())}


# ---------------------------------------------------------------- masks
def macro_mask(df, pre, post, kinds=("cpi", "jobs", "fomc"), flatten=False):
    t = df.open_time.values
    m = np.zeros(len(t), dtype=np.bool_)
    fl = np.zeros(len(t), dtype=np.bool_)
    for _, ms in events(kinds):
        a, b = np.searchsorted(t, ms - pre * 60000), np.searchsorted(t, ms + post * 60000)
        m[a:b] = True
        if flatten and a < len(t):
            fl[a] = True
    return m, fl


def hold_mask(trigger, hold):
    """True for `hold` bars from each trigger bar."""
    n = len(trigger)
    idx = np.flatnonzero(trigger)
    out = np.zeros(n, dtype=np.int32)
    np.add.at(out, idx, 1)
    end = idx + hold
    end = end[end < n]
    np.add.at(out, end, -1)
    return np.cumsum(out) > 0


def btc_masks(df, btc_close, w, th, lag, hold):
    r = btc_close / np.roll(btc_close, w) - 1.0
    r[:w] = 0.0
    r = np.roll(r, lag)
    r[:lag] = 0.0
    up = hold_mask(r > th / 100, hold)
    dn = hold_mask(r < -th / 100, hold)
    return up, dn


def vol_mask(vol, k, lag, hold):
    v = pd.Series(vol)
    v15 = v.rolling(15, min_periods=15).sum()
    base = v.rolling(1440, min_periods=720).mean() * 15
    ratio = (v15 / base).fillna(0.0).values
    ratio = np.roll(ratio, lag)
    ratio[:lag] = 0.0
    return hold_mask(ratio > k, hold)


def main():
    mk = {}
    for sym, name in (("ZECUSDT", "ZEC"), ("ETHUSDT", "ETH"), ("HYPEUSDT", "HYPE")):
        mk[name] = window(load_market(sym))
    btc = window(load_files(sorted(glob.glob("/home/claude/xmkt/BTCUSDT/BTCUSDT-1m-*.csv"))))
    btc_s = btc.set_index("open_time").close
    rows = []

    def record(variant, params, masks_for):
        for name, df in mk.items():
            nb, ns, fl = masks_for(name, df)
            for fb in (0, 2):
                eq, info = run_sig(df, nb, ns, fl, fb)
                r = {"variant": variant, "params": json.dumps(params), "market": name, "fb": fb}
                r.update(stats(df, eq)); r.update(info)
                paused = 0.0 if nb is None else float(np.mean(nb | (ns if ns is not None else nb)))
                r["paused_pct"] = round(100 * paused, 2)
                rows.append(r)
        print(variant, params, flush=True)

    record("baseline", {}, lambda name, df: (None, None, None))

    for kinds, pre, post, flat in itertools.product(
            [("cpi", "jobs", "fomc"), ("fomc",), ("cpi", "jobs")], [15, 60], [30, 60, 120, 240], [False, True]):
        def f(name, df, kinds=kinds, pre=pre, post=post, flat=flat):
            m, fl = macro_mask(df, pre, post, kinds, flat)
            return m, m, (fl if flat else None)
        record("macro", {"kinds": "+".join(kinds), "pre": pre, "post": post, "flatten": flat}, f)

    for w, th, lag, hold, mode in itertools.product([15, 60], [1.0, 2.0, 3.0], [2, 60], [60, 240], ["both", "side"]):
        def f(name, df, w=w, th=th, lag=lag, hold=hold, mode=mode):
            bc = btc_s.reindex(df.open_time.values).ffill().bfill().values
            up, dn = btc_masks(df, bc, w, th, lag, hold)
            if mode == "both":
                m = up | dn
                return m, m, None
            return dn, up, None          # BTC falling: don't buy (fade) it; rising: don't sell into it
        record("btc", {"w": w, "th": th, "lag": lag, "hold": hold, "mode": mode}, f)

    for k, lag, hold in itertools.product([3.0, 5.0, 8.0], [2, 60], [60, 240]):
        def f(name, df, k=k, lag=lag, hold=hold):
            m = vol_mask(df.volume.values.astype(float), k, lag, hold)
            return m, m, None
        record("vol", {"k": k, "lag": lag, "hold": hold}, f)

    out = pd.DataFrame(rows)
    out.to_csv("/home/claude/bt/signals_results.csv", index=False)
    print("rows", len(out))


if __name__ == "__main__":
    main()
