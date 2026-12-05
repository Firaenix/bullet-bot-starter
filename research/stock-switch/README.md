# stock-switch backtests (Dec 2026)

Binance USDT-M 1-minute bars as the price reference for Bullet's stock perps: NVDA, MU, TSLA (8-10
months), SanDisk (8), SK Hynix (6). The scripts read `/home/claude/xmkt/<SYMBOL>/` (see
`research/spike-fade/fetch_all.sh` on the spike-fade branch).

`stock_switch_bt.py`, the first design (NVDA, MU, TSLA; New York hours, no holidays; fills 2 bps
harder): every grid lost. Closed-hours grid: -$26 (150 bps) to -$166 (20 bps) in total. Open-hours
tight grid: -$560 to -$670. Trading with the opening gap made money (+$15 at 0.5% and at 2%), against
it lost.

`stock_switch_v2_bt.py`, what the plugin does: each stock on its home exchange's clock (New York
with US daylight saving, Seoul), holidays and early closes, $40, out 5 minutes before the close or
at a 2% stop, market orders 2 bps worse. News can't be replayed, so "news and gap agree" is proxied
by the gap alone. With the gap, 0.5%: NVDA +$0.93, MU +$7.72, TSLA +$3.41, SanDisk +$20.42, SK Hynix
+$4.41; +$36.89 in all, positive in both halves (+$16.15, +$20.74). Against the gap: -$24.99. At 1%
and 2% SK Hynix turns the other way (its gaps revert), so the plugin's default is 0.5%. Worst day
per stock: -$0.81 (the stop).
