"""Fixes for crash whipsaws on every usable market (fills 2 bps harder, $15 daily stop):
base, no_flip, crash breaker (own price moves >= X% in 5 min -> no new entries for 60 min), both."""
import json, sys
import numpy as np, pandas as pd
sys.path.insert(0, "/home/claude/bt")
from backtest2 import CANDIDATE3, sigma_1m
from all_markets import BULLET, files_for
from all_markets_v3 import SKIP, stats
from signals_bt import hold_mask
from three_year import END, START, load_files


def run(df, no_flip=False, crash_pct=0.0, fb=2.0, daily_loss=15.0):
    import engine6
    c = CANDIDATE3
    hi, lo, cl = (df[k].values.astype(float) for k in ("high", "low", "close"))
    day = (df["open_time"].values // 86400000).astype(np.int64)
    sg = sigma_1m(cl, c["vol_span"]); s = pd.Series(cl)
    ab = s.rolling(c["anchor_n"], min_periods=1).min().values
    aa = s.rolling(c["anchor_n"], min_periods=1).max().values
    n = len(cl); z = np.zeros(n); f = np.zeros(n, dtype=np.bool_)
    m = f
    if crash_pct > 0:
        r5 = np.abs(cl / np.roll(cl, 5) - 1.0); r5[:5] = 0
        m = hold_mask(r5 >= crash_pct / 100, 60)
    lv_k = np.array([c["inner_k"]] + list(c["spike_k"]), dtype=float)
    lv_bps = np.array([c["inner_bps"]] + [c["spike_floor_bps"]] * len(c["spike_k"]), dtype=float)
    eq, nf, nt, nh = engine6.kernel(hi, lo, cl, day, sg, z, ab, aa, True, m, m, f, True, no_flip,
        lv_k, lv_bps, np.full(len(lv_k), 15.8), 79.0, 0.0, 1.0, float(c["requote_bps"]), float(c["requote_frac"]),
        daily_loss, 1, fb / 1e4, 0.0, 0.0, 2.0, int(c["hold_min"]), 0.0, 0.0, 0.0, False, 0.0, 0)
    return eq, int(nf)


VARIANTS = {"base": {}, "no_flip": {"no_flip": True}, "crash10": {"crash_pct": 10.0}, "crash5": {"crash_pct": 5.0},
            "no_flip+crash10": {"no_flip": True, "crash_pct": 10.0}}
rows = {}
for b, sym in BULLET.items():
    if b in SKIP: continue
    fs = files_for(sym)
    if not fs: continue
    df = load_files(fs); df = df[(df.t >= START) & (df.t < END)].reset_index(drop=True)
    if len(df) < 30 * 1440: continue
    rows[b] = {}
    for name, kw in VARIANTS.items():
        for fb in (0, 2):
            eq, nf = run(df, fb=fb, **kw)
            rows[b][f"{name}|{fb}"] = stats(df, eq, nf)
    print(b, {k: (v["pnl"], v["worst"]) for k, v in rows[b].items() if k.endswith("|2")}, flush=True)
json.dump(rows, open("/home/claude/bt/all_markets_v3b.json", "w"), indent=1)
