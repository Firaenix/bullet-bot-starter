"""spike-fade 0.2.0's logic on every Bullet market with a Binance USDT-M history, Dec 2023 - Nov 2026.

Same settings as the live instance ($15.80 orders, $79 cap per market, 4-bar anchor, 70 bps / 3 sigma inner level,
8-14 sigma outer levels, 20-minute timed exit). No per-market daily stop: the live instance shares one $15 stop
across its markets. Fills need the price to trade through the order (plus 0 or 2 bps); Bullet fees are zero.
"""
import glob
import json
import sys

import numpy as np
import pandas as pd

sys.path.insert(0, "/home/claude/bt")
from backtest2 import run_candidate3  # noqa: E402
from three_year import END, START, load_files  # noqa: E402

ZEC_DIRS = ["/home/claude/final", "/home/claude/holdout", "/home/claude/data"]
BULLET = {  # Bullet market -> Binance USDT-M symbol
    "SOL-USD": "SOLUSDT", "BTC-USD": "BTCUSDT", "ZEC-USD": "ZECUSDT", "ETH-USD": "ETHUSDT", "HYPE-USD": "HYPEUSDT",
    "NEAR-USD": "NEARUSDT", "DOGE-USD": "DOGEUSDT", "XRP-USD": "XRPUSDT", "UNI-USD": "UNIUSDT",
    "ONDO-USD": "ONDOUSDT", "TIA-USD": "TIAUSDT", "ENA-USD": "ENAUSDT", "TAO-USD": "TAOUSDT", "PUMP-USD": "PUMPUSDT",
    "LIT-USD": "LITUSDT", "RAY-USD": "RAYSOLUSDT", "BNC-USD": "BNCUSDT", "ANT-USD": "ANTUSDT",
    "GOLD-USD": "XAUUSDT", "SILVER-USD": "XAGUSDT", "TSLA-USD": "TSLAUSDT", "NVDA-USD": "NVDAUSDT", "MU-USD": "MUUSDT",
    "US100-USD": "NDXUSDT", "WTIOIL-USD": "CLUSDT", "BRENTOIL-USD": "BZUSDT",
}


def files_for(sym):
    if sym == "ZECUSDT":
        return sorted(f for d in ZEC_DIRS for f in glob.glob(f"{d}/ZECUSDT-1m-*.csv"))
    return sorted(glob.glob(f"/home/claude/xmkt/{sym}/{sym}-1m-*.csv"))


def run_market(sym):
    fs = files_for(sym)
    if not fs:
        return None
    df = load_files(fs)
    df = df[(df.t >= START) & (df.t < END)].reset_index(drop=True)
    if len(df) < 30 * 1440:
        return None
    first, last = df.t.iloc[0], df.t.iloc[-1]
    mid = first + (last - first) / 2
    out = {"from": str(first.date()), "days": int((last - first).days) + 1}
    r = np.abs(np.diff(np.log(df.close.values.astype(float)))) * 1e4
    out["vol_bps_1m"] = round(float(np.median(r)), 2)
    for fb in (0, 2):
        eq, info = run_candidate3(df, fill_buffer_bps=fb, stop=False)
        s = pd.Series(eq, index=df.t)
        d = s.resample("D").last().ffill()
        dp = d.diff().fillna(d.iloc[0])
        h1 = float(s[s.index < mid].iloc[-1])
        out[f"pnl{fb}"] = round(float(eq[-1]), 2)
        out[f"h1_{fb}"] = round(h1, 2)
        out[f"h2_{fb}"] = round(float(eq[-1]) - h1, 2)
        out[f"dd{fb}"] = round(float((s - s.cummax()).min()), 2)
        out[f"worst{fb}"] = round(float(dp.min()), 2)
        out[f"fills_day{fb}"] = round(info["fills"] / out["days"], 1)
        if fb == 2:
            m = dp.resample("MS").sum()
            out["up_months"], out["down_months"] = int((m > 0).sum()), int((m < 0).sum())
            out["per_year2"] = round(float(eq[-1]) / out["days"] * 365, 2)
    return out


def main():
    rows = {}
    for bullet, sym in BULLET.items():
        r = run_market(sym)
        print(bullet, sym, "no history" if r is None else r, flush=True)
        if r is not None:
            rows[bullet] = r
    json.dump(rows, open("/home/claude/bt/all_markets.json", "w"), indent=1)


if __name__ == "__main__":
    main()
