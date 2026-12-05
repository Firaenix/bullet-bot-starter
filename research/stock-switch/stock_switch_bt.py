"""stock-switch backtest: Bullet stock perps (Binance USDT-M 1-minute bars as the price reference).

Closed side: a grid while Nasdaq is closed (outside 09:30-16:00 New York, Mon-Fri; weekends closed). Levels every
`spacing` bps around the price when the session closes, `levels` a side, $15.80 a level, $79 cap; a filled buy
re-sells one level up (and a filled sell re-buys one level down). Flat at market 15 minutes before the open.
Open side (news proxy, there is no history of news scores): the opening gap from the last close. A gap of `gap`%
or more trades in its direction ("go") or against it ("fade") at 09:31, $40, held to 15:55 or a 2% stop; a smaller
gap runs a tight grid (`open_spacing` bps) flat at 15:55. Limit fills need the price through the order by `fb` bps;
market orders cross 0.75 bps. Bullet fees are zero.
"""
import itertools, json, sys
import numpy as np, pandas as pd
from numba import njit
sys.path.insert(0, "/home/claude/bt")
from three_year import load_files
from all_markets import files_for

HS = 0.75e-4
MARKETS = {"NVDA-USD": "NVDAUSDT", "MU-USD": "MUUSDT", "TSLA-USD": "TSLAUSDT"}


@njit(cache=True)
def grid_kernel(hi, lo, cl, active, center_reset, flat, spacing_bps, levels, usd, cap_usd, fb):
    n = len(cl)
    eq = np.empty(n)
    pos = 0.0; cash = 0.0; nfill = 0
    center = cl[0]
    # level k (1..levels) below: buy at center*(1-k*s); filled buys re-sell at one level up.
    s = spacing_bps / 1e4
    held = np.zeros(2 * levels + 1)  # +qty long lots bought at level j, -qty short lots
    for i in range(n):
        if center_reset[i]:
            center = cl[i]
        if active[i] and i > 0:
            for k in range(1, levels + 1):
                # buy level -k
                j = levels - k
                bp = center * (1 - k * s)
                q = usd / bp
                if held[j] == 0.0 and lo[i] < bp * (1 - fb) and (pos + q) * cl[i] <= cap_usd + 1e-9 and pos >= -1e-12:
                    held[j] = q; pos += q; cash -= q * bp; nfill += 1
                # its take-profit one level up
                if held[j] > 0.0:
                    tp = center * (1 - (k - 1) * s)
                    if hi[i] > tp * (1 + fb):
                        pos -= held[j]; cash += held[j] * tp; held[j] = 0.0; nfill += 1
                # sell level +k
                j2 = levels + k
                sp = center * (1 + k * s)
                q2 = usd / sp
                if held[j2] == 0.0 and hi[i] > sp * (1 + fb) and (-pos + q2) * cl[i] <= cap_usd + 1e-9 and pos <= 1e-12:
                    held[j2] = -q2; pos -= q2; cash += q2 * sp; nfill += 1
                if held[j2] < 0.0:
                    tp2 = center * (1 + (k - 1) * s)
                    if lo[i] < tp2 * (1 - fb):
                        pos -= held[j2]; cash += held[j2] * tp2; held[j2] = 0.0; nfill += 1
        if flat[i] and abs(pos) > 1e-12:
            px = cl[i] * (1 - HS) if pos > 0 else cl[i] * (1 + HS)
            cash += pos * px; pos = 0.0
            for j in range(2 * levels + 1):
                held[j] = 0.0
        eq[i] = cash + pos * cl[i]
    return eq, nfill


@njit(cache=True)
def momentum_kernel(hi, lo, cl, entry, direction, exit_, usd, stop):
    n = len(cl); eq = np.empty(n); pos = 0.0; cash = 0.0; avg = 0.0; trades = 0
    for i in range(n):
        if entry[i] and pos == 0.0 and direction[i] != 0:
            q = usd / cl[i] * direction[i]
            px = cl[i] * (1 + HS) if q > 0 else cl[i] * (1 - HS)
            pos = q; cash -= q * px; avg = px; trades += 1
        if pos != 0.0:
            stopped = (pos > 0 and lo[i] <= avg * (1 - stop)) or (pos < 0 and hi[i] >= avg * (1 + stop))
            if stopped or exit_[i]:
                px = avg * (1 - stop) if (stopped and pos > 0) else (avg * (1 + stop) if stopped else cl[i])
                px = px * (1 - HS) if pos > 0 else px * (1 + HS)
                cash += pos * px; pos = 0.0
        eq[i] = cash + pos * cl[i]
    return eq, trades


def sessions(t):
    et = t.dt.tz_convert("America/New_York")
    wd = et.dt.weekday.values; mins = (et.dt.hour * 60 + et.dt.minute).values
    weekday = wd < 5
    open_ = weekday & (mins >= 570) & (mins < 960)
    closed = ~open_
    pre = weekday & (mins == 555)            # 09:15: flatten the closed grid
    wind = weekday & (mins >= 555) & (mins < 570)
    close_bar = weekday & (mins == 960)      # 16:00: the session closes, the grid re-centres
    first = weekday & (mins == 571)          # 09:31: momentum entry
    end = weekday & (mins == 955)            # 15:55: open-side exit
    return open_, closed & ~wind, pre, close_bar, first, end, wd, mins


def daily(df, eq):
    s = pd.Series(eq, index=df.t)
    d = s.resample("D").last().ffill(); dp = d.diff().fillna(d.iloc[0])
    return dp


def summarise(df, eq, n):
    dp = daily(df, eq); w = dp.resample("W").sum(); e = pd.Series(eq)
    half = len(eq) // 2
    return {"pnl": round(float(eq[-1]), 2), "h1": round(float(eq[half]), 2), "h2": round(float(eq[-1] - eq[half]), 2),
            "dd": round(float((e - e.cummax()).min()), 2), "worst_day": round(float(dp.min()), 2),
            "up_w": int((w > 0).sum()), "down_w": int((w < 0).sum()), "n": n}


def gaps(df, open_, close_bar, first):
    cl = df.close.values
    last_close = np.full(len(cl), np.nan); lc = np.nan
    for i in range(len(cl)):
        if close_bar[i]:
            lc = cl[i]
        last_close[i] = lc
    g = cl / last_close - 1.0
    return np.where(first, g, 0.0)


rows = []
for mkt, sym in MARKETS.items():
    df = load_files(files_for(sym)).reset_index(drop=True)
    hi, lo, cl = (df[k].values.astype(float) for k in ("high", "low", "close"))
    open_, closed, pre, close_bar, first, end, wd, mins = sessions(df.t)
    days = (df.t.iloc[-1] - df.t.iloc[0]).days
    for fb in (0, 2):
        for spacing in (20, 40, 80, 150):
            eq, nf = grid_kernel(hi, lo, cl, closed, close_bar, pre, float(spacing), 5, 15.8, 79.0, fb / 1e4)
            rows.append({"market": mkt, "side": "closed grid", "param": f"{spacing} bps", "fb": fb, "days": days,
                         **summarise(df, eq, nf)})
        g = gaps(df, open_, close_bar, first)
        for thr in (0.5, 1.0, 2.0):
            for mode in ("go", "fade"):
                dirn = np.where(np.abs(g) >= thr / 100, np.sign(g), 0).astype(np.int64)
                if mode == "fade":
                    dirn = -dirn
                eq, nt = momentum_kernel(hi, lo, cl, first, dirn, end, 40.0, 0.02)
                rows.append({"market": mkt, "side": f"open gap-{mode}", "param": f"gap {thr}%", "fb": fb, "days": days,
                             **summarise(df, eq, nt)})
        for spacing in (10, 20):
            act = open_ & ~end
            eq, nf = grid_kernel(hi, lo, cl, act, first | (mins == 570), end, float(spacing), 5, 15.8, 79.0, fb / 1e4)
            rows.append({"market": mkt, "side": "open tight grid", "param": f"{spacing} bps", "fb": fb, "days": days,
                         **summarise(df, eq, nf)})
    print(mkt, days, "days", flush=True)

out = pd.DataFrame(rows)
out.to_csv("/home/claude/bt/stock_switch.csv", index=False)
pd.set_option("display.width", 200); pd.set_option("display.max_rows", 200)
print(out[out.fb == 2][["market", "side", "param", "pnl", "h1", "h2", "dd", "worst_day", "up_w", "down_w", "n"]].to_string(index=False))
