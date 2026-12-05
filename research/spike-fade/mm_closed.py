"""Market making on Bullet's stock and commodity perps while their home market is closed.

Quotes one post-only buy and one sell at mid -/+ `spacing` bps (re-quoted at each one-minute close, as a plugin
would), $15.80 each, $79 cap, leaning `skew` bps back toward flat at the cap. New positions only while the home
market is closed; 5 minutes before it opens, any position is closed at market. Prices: Binance USDT-M 1-minute bars
(TSLA, NVDA, MU from early 2026; gold, silver, WTI, Brent the same). Fills need the price to trade through the quote
(+0 or 2 bps). Bullet fees are zero.

Closed hours (America/New_York): stocks outside 09:30-16:00 Monday-Friday (weekends closed; US holidays ignored);
gold, silver and oil from Friday 17:00 to Sunday 18:00 and 17:00-18:00 each weekday.
"""
import itertools
import json
import sys

import numpy as np
import pandas as pd

sys.path.insert(0, "/home/claude/bt")
from backtest2 import sigma_1m  # noqa: E402
from three_year import load_files  # noqa: E402
from all_markets import files_for  # noqa: E402

MARKETS = {"TSLA-USD": ("TSLAUSDT", "stock"), "NVDA-USD": ("NVDAUSDT", "stock"), "MU-USD": ("MUUSDT", "stock"),
           "GOLD-USD": ("XAUUSDT", "cme"), "SILVER-USD": ("XAGUSDT", "cme"),
           "WTIOIL-USD": ("CLUSDT", "cme"), "BRENTOIL-USD": ("BZUSDT", "cme")}


def closed_mask(t, kind):
    et = t.dt.tz_convert("America/New_York")
    wd = et.dt.weekday.values  # Mon=0
    mins = (et.dt.hour * 60 + et.dt.minute).values
    if kind == "stock":
        open_ = (wd < 5) & (mins >= 9 * 60 + 30) & (mins < 16 * 60)
        return ~open_, (wd < 5) & (mins == 9 * 60 + 25)          # flatten 5 min before the open
    closed = ((wd == 4) & (mins >= 17 * 60)) | (wd == 5) | ((wd == 6) & (mins < 18 * 60)) \
        | ((wd < 4) & (mins >= 17 * 60) & (mins < 18 * 60)) | ((wd == 6) & (mins >= 18 * 60) & False)
    reopen = ((wd == 6) & (mins == 17 * 60 + 55)) | ((wd < 4) & (mins == 17 * 60 + 55))
    return closed, reopen


def run(df, kind, spacing, skew, fb, closed_only=True):
    import engine6
    hi, lo, cl = (df[k].values.astype(float) for k in ("high", "low", "close"))
    day = (df["open_time"].values // 86400000).astype(np.int64)
    n = len(cl)
    closed, flat_at = closed_mask(df.t, kind)
    if closed_only:
        nb = ~closed
        fl = flat_at
    else:
        nb = np.zeros(n, dtype=np.bool_); fl = np.zeros(n, dtype=np.bool_)
    nb = nb.astype(np.bool_); fl = fl.astype(np.bool_)
    sg = sigma_1m(cl, 240); z = np.zeros(n)
    eq, nf, nt, nh = engine6.kernel(hi, lo, cl, day, sg, z, cl, cl, True, nb, nb, fl, True, False,
        np.array([0.0]), np.array([float(spacing)]), np.array([15.8]), 79.0, float(skew), 1.0, 2.0, 0.0,
        15.0, 1, fb / 1e4, 0.0, 0.0, 2.0, 0, 0.0, 0.0, 0.0, False, 0.0, 0)
    return eq, int(nf), int(nt), float(closed.mean())


def stats(df, eq, nf):
    s = pd.Series(eq, index=df.t); d = s.resample("D").last().ffill(); dp = d.diff().fillna(d.iloc[0])
    w = dp.resample("W").sum()
    return {"pnl": round(float(eq[-1]), 2), "dd": round(float((s - s.cummax()).min()), 2),
            "worst_day": round(float(dp.min()), 2), "up_w": int((w > 0).sum()), "down_w": int((w < 0).sum()),
            "fills_day": round(nf / max(1, len(d)), 1), "days": len(d)}


rows = []
for name, (sym, kind) in MARKETS.items():
    df = load_files(files_for(sym)); df = df[df.t < "2026-12-01"].reset_index(drop=True)
    for spacing, skf, fb, co in itertools.product([5, 10, 20, 40], [0.0, 0.6], [0, 2], [True, False]):
        eq, nf, nt, cf = run(df, kind, spacing, spacing * skf, fb, co)
        r = {"market": name, "spacing": spacing, "skew": spacing * skf, "fb": fb, "closed_only": co,
             "closed_share": round(cf, 2)}
        r.update(stats(df, eq, nf)); rows.append(r)
    print(name, "done", flush=True)
out = pd.DataFrame(rows)
out.to_csv("/home/claude/bt/mm_closed.csv", index=False)
pd.set_option("display.width", 250)
best = out[out.closed_only].sort_values("pnl", ascending=False)
print(best[best.fb == 2].groupby("market").head(3).to_string(index=False))
print(out[(out.fb == 2)].groupby(["closed_only", "spacing"]).pnl.sum().unstack().round(1))
