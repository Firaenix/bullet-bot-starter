"""spike-fade on every usable Bullet market, old cap (valued at the current price) vs the 0.3.0 cap
(the held position valued at the higher of price and average entry), Dec 2023 - Nov 2026, fills 2 bps
harder, a $15 daily stop per market as a stand-in for the instance's shared stop."""
import json, sys
import numpy as np, pandas as pd
sys.path.insert(0, "/home/claude/bt")
from backtest2 import CANDIDATE3, sigma_1m
from all_markets import BULLET, files_for
from three_year import END, START, load_files

SKIP = {"ANT-USD", "LIT-USD", "US100-USD"}


def run(df, cost_cap, fb=2.0, daily_loss=15.0):
    import engine5
    c = CANDIDATE3
    hi, lo, cl = (df[k].values.astype(float) for k in ("high", "low", "close"))
    day = (df["open_time"].values // 86400000).astype(np.int64)
    sg = sigma_1m(cl, c["vol_span"]); s = pd.Series(cl)
    ab = s.rolling(c["anchor_n"], min_periods=1).min().values
    aa = s.rolling(c["anchor_n"], min_periods=1).max().values
    n = len(cl); z = np.zeros(n); f = np.zeros(n, dtype=np.bool_)
    lv_k = np.array([c["inner_k"]] + list(c["spike_k"]), dtype=float)
    lv_bps = np.array([c["inner_bps"]] + [c["spike_floor_bps"]] * len(c["spike_k"]), dtype=float)
    eq, nf, nt, nh = engine5.kernel(hi, lo, cl, day, sg, z, ab, aa, True, f, f, f, cost_cap,
        lv_k, lv_bps, np.full(len(lv_k), 15.8), 79.0, 0.0, 1.0, float(c["requote_bps"]), float(c["requote_frac"]),
        daily_loss, 1, fb / 1e4, 0.0, 0.0, 2.0, int(c["hold_min"]), 0.0, 0.0, 0.0, False, 0.0, 0)
    return eq, int(nf)


def stats(df, eq, nf):
    s = pd.Series(eq, index=df.t); d = s.resample("D").last().ffill(); dp = d.diff().fillna(d.iloc[0])
    first, last = df.t.iloc[0], df.t.iloc[-1]; mid = first + (last - first) / 2
    h1 = float(s[s.index < mid].iloc[-1])
    m = dp.resample("MS").sum()
    return {"pnl": round(float(eq[-1]), 2), "h1": round(h1, 2), "h2": round(float(eq[-1]) - h1, 2),
            "dd": round(float((s - s.cummax()).min()), 2), "worst": round(float(dp.min()), 2),
            "worst_day": str(dp.idxmin().date()), "up_m": int((m > 0).sum()), "down_m": int((m < 0).sum()),
            "fills_day": round(nf / max(1, (last - first).days), 1), "days": int((last - first).days) + 1}


rows = {}
for b, sym in BULLET.items():
    if b in SKIP: continue
    fs = files_for(sym)
    if not fs: continue
    df = load_files(fs); df = df[(df.t >= START) & (df.t < END)].reset_index(drop=True)
    if len(df) < 30 * 1440: continue
    r = {}
    for name, cc in (("old", False), ("v3", True)):
        eq, nf = run(df, cc)
        r[name] = stats(df, eq, nf)
    rows[b] = r
    print(b, r["old"]["pnl"], r["old"]["worst"], "->", r["v3"]["pnl"], r["v3"]["worst"], r["v3"]["dd"], flush=True)
json.dump(rows, open("/home/claude/bt/all_markets_v3.json", "w"), indent=1)
