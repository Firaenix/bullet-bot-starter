#!/usr/bin/env bash
# Download Binance USDT-M 1-minute klines, Dec 2023 - Nov 2026, for candidate symbols of every Bullet market.
# Usage: fetch_all.sh SYMBOL...   (files go to /home/claude/xmkt/<SYMBOL>/)
set -u
for s in "$@"; do
  dir="/home/claude/xmkt/${s:?}"
  mkdir -p "$dir"
  got=0
  for y in 2023 2024 2025 2026; do
    for mm in 01 02 03 04 05 06 07 08 09 10 11 12; do
      m="$y-$mm"
      [[ "$m" < "2023-12" || "$m" > "2026-11" ]] && continue
      if [ -f "$dir/$s-1m-$m.csv" ]; then got=$((got+1)); continue; fi
      code=$(curl -sS -m 120 -o "$dir/$m.zip" -w "%{http_code}" \
        "https://data.binance.vision/data/futures/um/monthly/klines/$s/1m/$s-1m-$m.zip")
      if [ "$code" = 200 ]; then unzip -oq "$dir/$m.zip" -d "$dir" && got=$((got+1)); fi
    done
  done
  echo "$s $got"
done
