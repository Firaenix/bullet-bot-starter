import sys; sys.path.insert(0, "/home/claude/bt")
import numpy as np, pandas as pd
from backtest import load, run
df = load(sys.argv[1]); size=0.02
eq, fills, halted = run(df)
cl = df["close"].values; t = df["t"]
f = pd.DataFrame(fills, columns=["i","side","px"])
# edge vs the price at the end of the fill minute, and markouts later
for h in [0, 5, 60, 240]:
    j = np.minimum(f.i + h, len(cl)-1)
    f[f"m{h}"] = f.side * (cl[j] - f.px) * size   # +ve = good for us
print("fills", len(f))
for h in [0,5,60,240]:
    print(f"value after {h:>3} min: total ${f[f'm{h}'].sum():8.2f}  per fill ${f[f'm{h}'].mean():.4f}")
# spread captured: half the round trip distance vs mid at quote time ~ fill px vs previous close
prev = cl[np.maximum(f.i-1,0)]
f["edge_quote"] = f.side * (prev - f.px) * size
print("edge vs mid when quoted: $%.2f (%.1f bps avg)" % (f.edge_quote.sum(), (f.side*(prev-f.px)/prev*1e4).mean()))
total = eq[-1]
print("total", round(total,2), "=> inventory/trend effect", round(total - f.edge_quote.sum(),2))
# daily attribution by ZEC move
d = pd.DataFrame({"eq": eq, "px": cl}, index=t).resample("D").agg({"eq":"last","px":["first","last","max","min"]})
d.columns=["eqv","o","c","h","l"]
d["pnl"] = d["eqv"].diff().fillna(d["eqv"].iloc[0])
d["move"] = (d.c/d.o-1)*100
d["range"] = (d.h/d.l-1)*100
d["fills"] = f.groupby(t.iloc[f.i].dt.floor("D").values).size().reindex(d.index).fillna(0)
d["bucket"] = pd.cut(d.move.abs(), [0,2,4,7,100], labels=["calm <2%","2-4%","4-7%","big >7%"])
print(d.groupby("bucket", observed=True).agg(days=("pnl","size"), pnl=("pnl","sum"), avg=("pnl","mean"), fills=("fills","mean")).round(2))
d["dir"] = np.where(d.move>0,"ZEC up","ZEC down")
print(d.groupby("dir").agg(days=("pnl","size"), pnl=("pnl","sum")).round(2))
print("\nworst days"); print(d.nsmallest(6,"pnl")[["pnl","move","range","fills"]].round(2))
print("\nbest days"); print(d.nlargest(6,"pnl")[["pnl","move","range","fills"]].round(2))
# position stats
pos = np.cumsum(np.bincount(f.i, weights=f.side*size, minlength=len(cl)))
print("\ntime at full position (|pos|>=0.1):", round((np.abs(pos)>=0.0999).mean()*100,1), "%; flat:", round((np.abs(pos)<1e-9).mean()*100,1), "%")
