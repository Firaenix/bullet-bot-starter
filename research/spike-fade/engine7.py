"""engine3 - numba ladder engine with dollar sizing (used by backtest2.run3).

Same conservative fill model as backtest.py: quotes are set at bar close; a resting
order fills in a later bar only if price trades THROUGH it (low < bid*(1-fb),
high > ask*(1+fb)), at the order price. Taker exits cross at close -/+ 0.75 bps.
"""
import numpy as np
try:
    from numba import njit
except Exception:                      # pure-python fallback (slow but identical)
    def njit(*a, **k):
        if len(a) == 1 and callable(a[0]):
            return a[0]
        return lambda f: f

HALF_SPREAD = 0.75e-4


@njit(cache=True)
def kernel(hi, lo, cl, day, sig, tr, ab, aa, anchor_reduce, nobuy, nosell, flat, cost_cap, no_flip,
           lv_k, lv_bps, lv_usd, max_usd, skew, skew_pow, requote, rq_frac,
           daily_loss, stop_mode, fb,
           exit_k, exit_bps, exit_rq, tmax, size_zec, max_zec,
           lean_usd, trend_gate, exit_decay, stop_cool, exit_delay=0, stop_pct=0.0, stop_slip=10e-4):
    n = len(cl); L = len(lv_k)
    bid_px = np.zeros(L); bid_q = np.zeros(L); ask_px = np.zeros(L); ask_q = np.zeros(L)
    ex_px = 0.0; ex_q = 0.0  # exit order (sell if pos>0, buy if pos<0)
    pos = 0.0; cash = 0.0; avg = 0.0
    eq = np.empty(n)
    nfill = 0; ntaker = 0; nhalt = 0; nstop = 0
    day_start = 0.0; cur_day = day[0]; halted = False
    last_add = -1
    halt_until = -1
    for i in range(n):
        # 1) fills
        if ex_q > 0.0:
            if pos > 0 and hi[i] > ex_px * (1 + fb):
                q = min(ex_q, pos); pos -= q; cash += q * ex_px; nfill += 1; ex_q = 0.0
            elif pos < 0 and lo[i] < ex_px * (1 - fb):
                q = min(ex_q, -pos); pos += q; cash -= q * ex_px; nfill += 1; ex_q = 0.0
        for l in range(L):
            if bid_q[l] > 0.0 and lo[i] < bid_px[l] * (1 - fb):
                if pos >= -1e-12: last_add = i
                np_ = pos + bid_q[l]
                if pos >= -1e-12:
                    avg = (pos * avg + bid_q[l] * bid_px[l]) / np_
                elif np_ > 1e-12:
                    avg = bid_px[l]
                pos = np_; cash -= bid_q[l] * bid_px[l]; nfill += 1; bid_q[l] = 0.0
            if ask_q[l] > 0.0 and hi[i] > ask_px[l] * (1 + fb):
                if pos <= 1e-12: last_add = i
                np_ = pos - ask_q[l]
                if pos <= 1e-12:
                    avg = (-pos * avg + ask_q[l] * ask_px[l]) / (-np_)
                elif np_ < -1e-12:
                    avg = ask_px[l]
                pos = np_; cash += ask_q[l] * ask_px[l]; nfill += 1; ask_q[l] = 0.0
        # 1b) venue-held stop: whole position closes when price crosses stop_pct past avg entry
        if stop_pct > 0.0 and abs(pos) > 1e-12:
            if pos > 0 and lo[i] <= avg * (1 - stop_pct):
                px = min(avg * (1 - stop_pct), hi[i]) * (1 - stop_slip)
                cash += pos * px; pos = 0.0; ntaker += 1; nstop += 1; ex_q = 0.0
            elif pos < 0 and hi[i] >= avg * (1 + stop_pct):
                px = max(avg * (1 + stop_pct), lo[i]) * (1 + stop_slip)
                cash += pos * px; pos = 0.0; ntaker += 1; nstop += 1; ex_q = 0.0
        mid = cl[i]
        e = cash + pos * mid
        eq[i] = e
        # 2) daily stop
        if day[i] != cur_day:
            cur_day = day[i]; day_start = e; halted = False
        if (not halted) and stop_mode != 2 and e - day_start <= -daily_loss:
            halted = True; nhalt += 1; halt_until = i + stop_cool
            if stop_mode == 0:
                for l in range(L):
                    bid_q[l] = 0.0; ask_q[l] = 0.0
                ex_q = 0.0
        if halted and stop_cool > 0 and i >= halt_until:
            halted = False; day_start = e          # cool-off over: resume, loss budget restarts
        if halted and stop_mode == 0:
            continue
        # 3) time stop (taker)
        if tmax > 0 and abs(pos) > 1e-12 and i - last_add >= tmax:
            px = mid * (1 - HALF_SPREAD) if pos > 0 else mid * (1 + HALF_SPREAD)
            cash += pos * px; pos = 0.0; ntaker += 1; ex_q = 0.0
            eq[i] = cash
        if flat[i] and abs(pos) > 1e-12:
            px = mid * (1 - HALF_SPREAD) if pos > 0 else mid * (1 + HALF_SPREAD)
            cash += pos * px; pos = 0.0; ntaker += 1; ex_q = 0.0
            eq[i] = cash
        # 4) requote
        s = sig[i]
        d = tr[i]
        target = d * lean_usd / mid          # inventory target in ZEC (lean into trend)
        if size_zec > 0:
            frac = (pos - target) / max_zec
        else:
            frac = (pos - target) * mid / max_usd
        if frac > 1.0: frac = 1.0
        if frac < -1.0: frac = -1.0
        g = frac
        if skew_pow != 1.0:
            g = (1.0 if frac >= 0 else -1.0) * abs(frac) ** skew_pow
        use_exit = (exit_k > 0.0 or exit_bps > 0.0)
        dev = pos - target
        # exit order
        if use_exit and abs(dev) * mid > 0.5 and i - last_add >= exit_delay:
            ed = max(exit_bps, exit_k * s)
            if exit_decay > 0 and last_add >= 0:
                ed = ed * max(0.0, 1.0 - (i - last_add) / exit_decay)
            t = mid * (1 + ed / 1e4) if dev > 0 else mid * (1 - ed / 1e4)
            if ex_q <= 0.0 or abs(t / ex_px - 1) * 1e4 >= exit_rq or abs(ex_q - abs(dev)) > 1e-9:
                ex_px = t; ex_q = abs(dev)
            # an exit order must be on the reducing side of the actual position
            if (dev > 0 and pos <= 1e-12) or (dev < 0 and pos >= -1e-12):
                ex_q = 0.0
        else:
            ex_q = 0.0
        cb = pos; ca = pos
        for l in range(L):
            dl = max(lv_bps[l], lv_k[l] * s)
            q = size_zec if size_zec > 0 else lv_usd[l] / mid
            # bids
            ok = True
            if size_zec > 0:
                ok = cb + q <= max_zec + 1e-12
            else:
                if cost_cap and pos > 1e-12:
                    ok = pos * max(mid, avg) + (cb - pos + q) * mid <= max_usd + 1e-6
                else:
                    ok = (cb + q) * mid <= max_usd + 1e-6
            if halted and pos >= -1e-12: ok = False
            if no_flip and pos < -1e-12 and cb + q > 1e-12: ok = False   # buys only close a short          # reduce-only
            if trend_gate and d < 0: ok = False               # do not buy into a down-trend
            if nobuy[i] and pos >= -1e-12: ok = False         # signal pause: no new longs
            if ok:
                cb += q
                bb = ab[i] if (anchor_reduce or pos >= -1e-12) else mid
                t = bb * (1 - (dl + skew * g) / 1e4)
                rq = max(requote, rq_frac * dl)
                if bid_q[l] <= 0.0 or abs(t / bid_px[l] - 1) * 1e4 >= rq:
                    bid_px[l] = t; bid_q[l] = q
            else:
                bid_q[l] = 0.0
            ok = True
            if size_zec > 0:
                ok = ca - q >= -max_zec - 1e-12
            else:
                if cost_cap and pos < -1e-12:
                    ok = -pos * max(mid, avg) + (pos - ca + q) * mid <= max_usd + 1e-6
                else:
                    ok = (ca - q) * mid >= -max_usd - 1e-6
            if halted and pos <= 1e-12: ok = False
            if no_flip and pos > 1e-12 and ca - q < -1e-12: ok = False   # sells only close a long
            if trend_gate and d > 0: ok = False               # do not sell into an up-trend
            if nosell[i] and pos <= 1e-12: ok = False         # signal pause: no new shorts
            if ok:
                ca -= q
                ba = aa[i] if (anchor_reduce or pos <= 1e-12) else mid
                t = ba * (1 + (dl - skew * g) / 1e4)
                rq = max(requote, rq_frac * dl)
                if ask_q[l] <= 0.0 or abs(t / ask_px[l] - 1) * 1e4 >= rq:
                    ask_px[l] = t; ask_q[l] = q
            else:
                ask_q[l] = 0.0
    return eq, nfill, ntaker, nhalt, nstop
