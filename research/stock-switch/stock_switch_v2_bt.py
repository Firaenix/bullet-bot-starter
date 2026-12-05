"""stock-switch v2 backtest: each stock on its home exchange's clock (New York with US DST, Seoul),
holidays and early closes as built into the plugin. News can't be replayed, so the news-and-gap
entry is proxied by the gap alone ("the news agreed"): at open+1 min, |gap| >= thr enters $40 in
the gap's direction; out 5 min before the (early) close or at a 2% stop. Market orders cross 0.75 bps
plus `fb` bps. Binance USDT-M 1-minute bars as the price reference."""
import json, sys
import numpy as np, pandas as pd
sys.path.insert(0, "/home/claude/bt")
from three_year import load_files
from all_markets import files_for

US_HOL = ["2024-01-01","2024-01-15","2024-02-19","2024-03-29","2024-05-27","2024-06-19","2024-07-04","2024-09-02",
          "2024-11-28","2024-12-25","2025-01-01","2025-01-09","2025-01-20","2025-02-17","2025-04-18","2025-05-26",
          "2025-06-19","2025-07-04","2025-09-01","2025-11-27","2025-12-25",
          "2026-01-01","2026-01-19","2026-02-16","2026-04-03","2026-05-25","2026-06-19","2026-07-03","2026-09-07",
          "2026-11-26","2026-12-25"]
US_EARLY = {"2024-07-03": 780, "2024-11-29": 780, "2024-12-24": 780, "2025-07-03": 780, "2025-11-28": 780,
            "2025-12-24": 780, "2026-11-27": 780, "2026-12-24": 780}
KR_HOL = ["2026-01-01","2026-02-16","2026-02-17","2026-02-18","2026-03-02","2026-05-01","2026-05-05","2026-05-25",
          "2026-06-03","2026-07-17","2026-08-17","2026-09-24","2026-09-25","2026-10-05","2026-10-09","2026-12-25",
          "2026-12-31","2025-12-31","2025-12-25","2025-10-03","2025-10-06","2025-10-07","2025-10-08","2025-10-09"]
EXCH = {"NY": ("America/New_York", 570, 960, set(US_HOL), US_EARLY),
        "KR": ("Asia/Seoul", 540, 930, set(KR_HOL), {})}
MARKETS = {"NVDA-USD": ("NVDAUSDT", "NY"), "MU-USD": ("MUUSDT", "NY"), "TSLA-USD": ("TSLAUSDT", "NY"),
           "SNDK-USD": ("SNDKUSDT", "NY"), "SKHYNIX-USD": ("SKHYNIXUSDT", "KR")}
HS = 0.75e-4


def sessions(t, ex):
    tz, op, cl, hol, early = EXCH[ex]
    loc = t.dt.tz_convert(tz)
    date = loc.dt.strftime("%Y-%m-%d").values
    wd = loc.dt.weekday.values; mins = (loc.dt.hour * 60 + loc.dt.minute).values
    close = np.array([early.get(d, cl) for d in date])
    is_hol = np.array([d in hol for d in date])
    open_ = (wd < 5) & ~is_hol & (mins >= op) & (mins < close)
    return open_, mins, close, date, op


def run(df, ex, thr, fb, usd=40.0, stop=0.02, mode="go"):
    hi, lo, cl = (df[k].values.astype(float) for k in ("high", "low", "close"))
    open_, mins, close, date, op = sessions(df.t, ex)
    n = len(cl); cash = 0.0; pos = 0.0; avg = 0.0; last_close = np.nan; trades = 0
    eq = np.empty(n); entered = None; prev_open = False; last_open_px = np.nan
    for i in range(n):
        if prev_open and not open_[i]:
            last_close = last_open_px
        if open_[i]:
            last_open_px = cl[i]
            if pos == 0.0 and entered != date[i] and mins[i] == op + 1 and not np.isnan(last_close):
                g = cl[i] / last_close - 1
                if abs(g) >= thr / 100:
                    d = np.sign(g) * (1 if mode == "go" else -1)
                    px = cl[i] * (1 + (HS + fb) * d)
                    pos = d * usd / cl[i]; cash -= pos * px; avg = px; entered = date[i]; trades += 1
            if pos != 0.0:
                stopped = (pos > 0 and lo[i] <= avg * (1 - stop)) or (pos < 0 and hi[i] >= avg * (1 + stop))
                if stopped or close[i] - mins[i] <= 5:
                    px = avg * (1 - stop) if (stopped and pos > 0) else (avg * (1 + stop) if stopped else cl[i])
                    px *= (1 - HS - fb) if pos > 0 else (1 + HS + fb)
                    cash += pos * px; pos = 0.0
        elif pos != 0.0:
            px = cl[i] * ((1 - HS - fb) if pos > 0 else (1 + HS + fb)); cash += pos * px; pos = 0.0
        prev_open = open_[i]
        eq[i] = cash + pos * cl[i]
    s = pd.Series(eq, index=df.t); dly = s.resample("D").last().ffill().diff().fillna(0)
    half = n // 2
    return {"pnl": round(eq[-1], 2), "h1": round(eq[half], 2), "h2": round(eq[-1] - eq[half], 2),
            "worst_day": round(dly.min(), 2), "trades": trades,
            "win_days": int((dly > 0).sum()), "loss_days": int((dly < 0).sum())}


rows = []
for mkt, (sym, ex) in MARKETS.items():
    df = load_files(files_for(sym)).reset_index(drop=True)
    days = (df.t.iloc[-1] - df.t.iloc[0]).days
    for fb in (0.0, 2e-4):
        for thr in (0.5, 1.0, 2.0):
            for mode in ("go", "fade"):
                r = run(df, ex, thr, fb, mode=mode)
                rows.append({"market": mkt, "exchange": ex, "days": days, "fb_bps": int(fb * 1e4), "gap": thr,
                             "mode": mode, **r})
    print(mkt, days, flush=True)
out = pd.DataFrame(rows); out.to_csv("/home/claude/bt/stock_switch_v2.csv", index=False)
pd.set_option("display.width", 200)
print(out[(out.fb_bps == 2)].to_string(index=False))
print(out[(out.fb_bps == 2)].groupby(["mode", "gap"])[["pnl", "h1", "h2", "trades"]].sum())
