"""Venue-held stop on top of spike6's setup (crash5, fills 2 bps harder): none, 3, 5, 8, 12 %."""
import json, sys
import numpy as np, pandas as pd
sys.path.insert(0, "/home/claude/bt")
from backtest2 import CANDIDATE3, sigma_1m
from all_markets import BULLET, files_for
from signals_bt import hold_mask
from three_year import END, START, load_files

def stats(df, eq, nf):
    s = pd.Series(eq, index=df.t); d = s.resample("D").last().ffill(); dp = d.diff().fillna(d.iloc[0])
    first, last = df.t.iloc[0], df.t.iloc[-1]; mid = first + (last - first) / 2
    h1 = float(s[s.index < mid].iloc[-1]); m = dp.resample("MS").sum()
    return {"pnl": round(float(eq[-1]), 2), "h1": round(h1, 2), "h2": round(float(eq[-1]) - h1, 2),
            "dd": round(float((s - s.cummax()).min()), 2), "worst": round(float(dp.min()), 2),
            "up_m": int((m > 0).sum()), "down_m": int((m < 0).sum())}, dp

def run(df, stop_pct, fb=2.0, crash_pct=5.0, daily_loss=15.0):
    import engine7
    c = CANDIDATE3
    hi, lo, cl = (df[k].values.astype(float) for k in ("high", "low", "close"))
    day = (df["open_time"].values // 86400000).astype(np.int64)
    sg = sigma_1m(cl, c["vol_span"]); s = pd.Series(cl)
    ab = s.rolling(c["anchor_n"], min_periods=1).min().values
    aa = s.rolling(c["anchor_n"], min_periods=1).max().values
    n = len(cl); z = np.zeros(n); f = np.zeros(n, dtype=np.bool_)
    r5 = np.abs(cl / np.roll(cl, 5) - 1.0); r5[:5] = 0
    m = hold_mask(r5 >= crash_pct / 100, 60)
    lv_k = np.array([c["inner_k"]] + list(c["spike_k"]), dtype=float)
    lv_bps = np.array([c["inner_bps"]] + [c["spike_floor_bps"]] * len(c["spike_k"]), dtype=float)
    eq, nf, nt, nh, ns = engine7.kernel(hi, lo, cl, day, sg, z, ab, aa, True, m, m, f, True, False,
        lv_k, lv_bps, np.full(len(lv_k), 15.8), 79.0, 0.0, 1.0, float(c["requote_bps"]), float(c["requote_frac"]),
        daily_loss, 1, fb / 1e4, 0.0, 0.0, 2.0, int(c["hold_min"]), 0.0, 0.0, 0.0, False, 0.0, 0, 0, stop_pct / 100, 10e-4)
    return eq, int(nf), int(ns)

COINS = ["ZEC-USD", "TAO-USD", "TIA-USD", "NEAR-USD", "ENA-USD", "HYPE-USD"]
SPS = tuple(float(x) for x in sys.argv[1:]) or (0, 2, 3, 5, 8, 12)
rows = {}; daily = {}
for b in COINS:
    df = load_files(files_for(BULLET[b])); df = df[(df.t >= START) & (df.t < END)].reset_index(drop=True)
    rows[b] = {}
    for sp in SPS:
        eq, nf, ns = run(df, sp)
        st, dp = stats(df, eq, nf); st["stops"] = ns
        rows[b][sp] = st; daily.setdefault(sp, []).append(dp)
    print(b, {k: (v["pnl"], v["worst"], v["stops"]) for k, v in rows[b].items()}, flush=True)
tot = {}
for sp, ds in daily.items():
    d = pd.concat(ds, axis=1).fillna(0).sum(axis=1); e = d.cumsum()
    tot[sp] = {"pnl": round(float(e.iloc[-1]), 2), "dd": round(float((e - e.cummax()).min()), 2),
               "worst_day": round(float(d.min()), 2), "up_m": int((d.resample('MS').sum() > 0).sum()),
               "stops": sum(rows[b][sp]["stops"] for b in COINS)}
print("TOTAL", json.dumps(tot, indent=1))
json.dump({"coins": rows, "total": tot}, open("stop_bt_%s.json" % "_".join(sys.argv[1:]), "w"), indent=1)
