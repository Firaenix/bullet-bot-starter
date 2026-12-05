"""Replay of zec-skew-mm 0.1.0 quoting logic over 1-minute ZEC prices.

Model (from the plugin's own description):
- each minute: mid = bar close; bid at spacing + skew*pos/max below mid,
  ask at spacing - skew*pos/max above mid (leans back to flat)
- an order is replaced only when its target moved >= requote_bps
- no new bid if it would push the position past +max, no ask past -max
- a resting order fills in the next bar only if price trades THROUGH it
  (low < bid, high > ask), at the order price; Bullet fees are zero
- daily loss stop: when the day's PnL (UTC) reaches -daily_loss, stop quoting
  for the rest of the day and keep the position
"""
import glob
import sys

import numpy as np
import pandas as pd


def load(data_dir):
    files = sorted(glob.glob(f"{data_dir}/ZECUSDT-1m-*.csv"))
    df = pd.concat([pd.read_csv(f) for f in files], ignore_index=True)
    df = df.drop_duplicates("open_time").sort_values("open_time").reset_index(drop=True)
    df["t"] = pd.to_datetime(df["open_time"], unit="ms", utc=True)
    return df


def run(df, spacing=50, skew=30, requote=15, size=0.02, max_pos=0.1, daily_loss=5.0):
    hi, lo, cl = df["high"].values, df["low"].values, df["close"].values
    day = df["t"].dt.floor("D").values
    n = len(cl)
    pos, cash = 0.0, 0.0
    bid = ask = None
    eq = np.empty(n)
    fills = []  # (i, side, price)
    halted_days = set()
    day_start_eq, cur_day, halted = 0.0, day[0], False
    for i in range(n):
        # 1) fills against orders placed at the end of the previous bar
        if bid is not None and lo[i] < bid:
            pos += size; cash -= size * bid; fills.append((i, 1, bid)); bid = None
        if ask is not None and hi[i] > ask:
            pos -= size; cash += size * ask; fills.append((i, -1, ask)); ask = None
        e = cash + pos * cl[i]
        eq[i] = e
        # 2) daily loss stop
        if day[i] != cur_day:
            cur_day, day_start_eq, halted = day[i], e, False
        if not halted and e - day_start_eq <= -daily_loss:
            halted = True; halted_days.add(cur_day); bid = ask = None
        if halted:
            continue
        # 3) requote
        mid = cl[i]
        frac = max(-1.0, min(1.0, pos / max_pos))
        tb = mid * (1 - (spacing + skew * frac) / 1e4)
        ta = mid * (1 + (spacing - skew * frac) / 1e4)
        if pos + size <= max_pos + 1e-12:
            if bid is None or abs(tb / bid - 1) * 1e4 >= requote:
                bid = tb
        else:
            bid = None
        if pos - size >= -max_pos - 1e-12:
            if ask is None or abs(ta / ask - 1) * 1e4 >= requote:
                ask = ta
        else:
            ask = None
    return eq, fills, halted_days


def summarize(df, eq, fills, halted, label=""):
    s = pd.Series(eq, index=df["t"])
    daily = s.resample("D").last().diff().fillna(s.resample("D").last().iloc[0])
    dd = (s - s.cummax()).min()
    months = s.resample("MS").last().diff()
    months.iloc[0] = s.resample("MS").last().iloc[0]
    nf = len(fills)
    return {
        "label": label,
        "pnl": round(s.iloc[-1], 2),
        "fills": nf,
        "fills_per_day": round(nf / max(1, len(daily)), 1),
        "max_dd": round(dd, 2),
        "worst_day": round(daily.min(), 2),
        "best_day": round(daily.max(), 2),
        "pos_days": int((daily > 0).sum()),
        "neg_days": int((daily < 0).sum()),
        "halted_days": len(halted),
        "months": {k.strftime("%Y-%m"): round(v, 2) for k, v in months.items()},
    }


if __name__ == "__main__":
    df = load(sys.argv[1])
    print("bars", len(df), df["t"].iloc[0], "->", df["t"].iloc[-1])
    print("ZEC", df["close"].iloc[0], "->", df["close"].iloc[-1])
    eq, fills, halted = run(df)
    r = summarize(df, eq, fills, halted, "your settings")
    for k, v in r.items():
        print(k, v)
    pd.Series(eq, index=df["t"]).resample("h").last().to_csv("/home/claude/bt/equity_hourly.csv")
