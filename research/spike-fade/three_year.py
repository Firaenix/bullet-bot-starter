"""Three-year replay (Dec 2023 - Nov 2026) of every strategy set up on the bot, with its live settings.

- spike-fade 0.1.0 on ZEC, ETH, HYPE: backtest2.run_candidate3 (the logic the plugin implements), $15.80 orders,
  $79 cap, 20-minute timed exit, $5 daily stop.
- sol-grid: the starter's grid rules (neutral, $100, range normal), replayed below.
- zec-skew-mm 0.1.0 (dropped): backtest2.run_baseline_usd, re-quoted once a minute as the backtest assumed.
Fills need the price to trade through the order (plus a fill buffer); Bullet fees are zero; prices are
Binance USDT-M futures 1-minute bars.
"""
import glob
import json
import sys
from bisect import bisect_left, bisect_right

import numpy as np
import pandas as pd

sys.path.insert(0, "/home/claude/bt")
from backtest2 import run_baseline_usd, run_candidate3  # noqa: E402

START, END = "2023-12-01", "2026-12-01"
ZEC_DIRS = ["/home/claude/final", "/home/claude/holdout", "/home/claude/data"]


def load_files(files):
    df = pd.concat([pd.read_csv(f) for f in files], ignore_index=True)
    df = df.drop_duplicates("open_time").sort_values("open_time").reset_index(drop=True)
    df["t"] = pd.to_datetime(df["open_time"], unit="ms", utc=True)
    return df


def load_market(sym):
    if sym == "ZECUSDT":
        files = sorted(f for d in ZEC_DIRS for f in glob.glob(f"{d}/ZECUSDT-1m-*.csv"))
    else:
        files = sorted(glob.glob(f"/home/claude/xmkt/{sym}/{sym}-1m-*.csv"))
    return load_files(files)


def window(df, start=START):
    m = (df.t >= start) & (df.t < END)
    return df[m].reset_index(drop=True)


# ---------------------------------------------------------------- grid
def grid_plan(hist, mid, dollars=100.0, lot=0.01, tick=0.001):
    """Range, levels and size per the starter's derive.rs / plan.rs (neutral, range normal)."""
    daily = hist.set_index("t").close.resample("D").last().dropna().iloc[-31:]
    r = daily.pct_change().dropna()
    sigma = r.std(ddof=1)
    h = min(max(3 * sigma, 0.03), 0.47)
    lower, upper = round(mid * (1 - h) / tick) * tick, round(mid * (1 + h) / tick) * tick
    hr = hist.set_index("t").resample("h").agg({"high": "max", "low": "min", "close": "last"}).dropna().iloc[-15:]
    pc = hr.close.shift(1)
    tr = pd.concat([hr.high - hr.low, (hr.high - pc).abs(), (hr.low - pc).abs()], axis=1).max(axis=1).iloc[1:]
    atr = tr.mean()
    step = max(0.77 * atr, 5 * tick, mid / 1000)
    step = np.ceil(step / tick) * tick
    n = min(int((upper - lower) // step) + 1, 50, int(dollars // (lot * mid)) + 1)
    prices = [lower + i * step for i in range(n)]
    below = [p for p in prices if p < mid - step / 2]
    size = np.floor(dollars / mid / max(1, len(below)) / lot) * lot
    return lower, upper, prices, size


def run_grid(df, fill_buffer_bps=0.0, daily_loss=5.0, dollars=100.0):
    """Neutral grid: buys below the start mid, sells above; a filled buy re-arms a sell one level up and a
    filled sell a buy one level down. Hard stop 0.5 range widths past either edge and the $5 daily loss
    stop both close the position at market and stop the grid; a new grid starts at the next UTC day's
    open (assumption: the owner resumes it daily). Returns (equity per bar, info)."""
    t = df.t.values
    hi, lo, cl = df.high.values, df.low.values, df.close.values
    day = df.t.dt.floor("D").values
    fb = fill_buffer_bps / 1e4
    n = len(cl)
    eq = np.empty(n)
    cash = pos = 0.0
    state = None  # (prices, orders[], size, lo_stop, hi_stop)
    stopped_day = None
    cur_day, day_start = None, 0.0
    fills = stops = grids = 0
    hist_all = df  # history for derivation comes from the same frame (with the warm-up months)
    for i in range(n):
        if day[i] != cur_day:
            cur_day = day[i]
            day_start = cash + pos * cl[i]
            if state is None and (stopped_day is None or day[i] > stopped_day) and t[i] >= np.datetime64(START):
                mid = cl[i]
                lower, upper, prices, size = grid_plan(hist_all.iloc[max(0, i - 31 * 1440):i], mid, dollars)
                width = upper - lower
                orders = [1 if p < mid - (prices[1] - prices[0]) / 2 else (-1 if p > mid + (prices[1] - prices[0]) / 2 else 0)
                          for p in prices]
                state = [prices, orders, size, lower - 0.5 * width, upper + 0.5 * width]
                grids += 1
        if state is not None:
            prices, orders, size, lo_stop, hi_stop = state
            rearm = []
            a = bisect_right(prices, lo[i] / (1 - fb)) if fb else bisect_right(prices, lo[i])
            for k in range(a, len(prices)):  # buys priced above the low fill
                if prices[k] > cl[i - 1] if i else False:
                    break
                if orders[k] == 1:
                    pos += size; cash -= size * prices[k]; fills += 1; orders[k] = 0
                    if k + 1 < len(prices):
                        rearm.append((k + 1, -1))
            b = bisect_left(prices, hi[i] / (1 + fb)) if fb else bisect_left(prices, hi[i])
            for k in range(b - 1, -1, -1):  # sells priced below the high fill
                if i and prices[k] < cl[i - 1]:
                    break
                if orders[k] == -1:
                    pos -= size; cash += size * prices[k]; fills += 1; orders[k] = 0
                    if k - 1 >= 0:
                        rearm.append((k - 1, 1))
            for k, side in rearm:
                if orders[k] == 0:
                    orders[k] = side
            e = cash + pos * cl[i]
            if cl[i] < lo_stop or cl[i] > hi_stop or e - day_start <= -daily_loss:
                cash += pos * cl[i]; pos = 0.0
                state = None; stopped_day = day[i]; stops += 1
        eq[i] = cash + pos * cl[i]
    return eq, {"fills": fills, "stops": stops, "grids": grids}


# ---------------------------------------------------------------- run
def daily(df, eq):
    s = pd.Series(eq, index=df.t)
    return s.resample("D").last()


def main():
    out = {}
    runs = []
    zec = window(load_market("ZECUSDT"))
    eth = window(load_market("ETHUSDT"))
    hype = window(load_market("HYPEUSDT"))
    sol_full = load_market("SOLUSDT")
    sol = sol_full[(sol_full.t >= "2023-10-01") & (sol_full.t < END)].reset_index(drop=True)
    for fb in (0, 2):
        for name, market, df, fn in (
            ("spike-zec", "ZEC", zec, run_candidate3),
            ("spike-hype", "HYPE", hype, run_candidate3),
            ("spike-eth", "ETH", eth, run_candidate3),
            ("zec-skew (dropped)", "ZEC", zec, run_baseline_usd),
        ):
            eq, info = fn(df, fill_buffer_bps=fb)
            runs.append((name, market, fb, daily(df, eq), info))
            print(name, fb, round(eq[-1], 2), flush=True)
        eq, info = run_grid(sol, fill_buffer_bps=fb)
        d = daily(sol, eq)
        d = d[d.index >= START]
        runs.append(("sol-grid", "SOL", fb, d, info))
        print("sol-grid", fb, round(d.iloc[-1], 2), info, flush=True)
    rows = []
    for name, market, fb, d, info in runs:
        d = d.ffill()
        dpnl = d.diff().fillna(d.iloc[0])
        m = dpnl.resample("MS").sum()
        for k, v in m.items():
            rows.append({"strategy": name, "market": market, "fill_buffer_bps": fb, "month": k.strftime("%Y-%m"),
                         "pnl_usd": round(float(v), 4)})
        dd = (d - d.cummax()).min()
        out[f"{name}|{fb}"] = {
            "total": round(float(d.iloc[-1]), 2), "max_dd": round(float(dd), 2),
            "worst_day": round(float(dpnl.min()), 2), "best_day": round(float(dpnl.max()), 2),
            "up_months": int((m > 0).sum()), "down_months": int((m < 0).sum()),
            "first_day": str(d.index[0].date()), "days": int(len(d)),
            "info": {k: (int(v) if isinstance(v, (int, np.integer)) else v) for k, v in info.items()
                     if isinstance(v, (int, float, np.integer, np.floating))},
        }
    pd.DataFrame(rows).to_csv("/home/claude/bt/three_year_monthly.csv", index=False)
    json.dump(out, open("/home/claude/bt/three_year_summary.json", "w"), indent=1, default=float)
    print(json.dumps(out, indent=1, default=float))


if __name__ == "__main__":
    main()
