# news-regime: the signal settings on the production bot

Applied on Dec 5 2026 as one `apply_change` (config version 7). The names must match the plugin's Descriptor.

| Signal | Source | Settings |
|---|---|---|
| `gold_ai` | `agent` | min -1, max 1, every 1h, max_age 2h. Prompt: "From today's news, score the outlook for the gold price (XAU/USD) over the next few hours: -1 strongly bearish, 0 neutral or no material news, 1 strongly bullish." |
| `nvda_ai` | `agent` | as `gold_ai`, for Nvidia (NVDA) stock |
| `mu_ai` | `agent` | as `gold_ai`, for Micron (MU) stock |
| `zec_ai` | `agent` | as `gold_ai`, for Zcash (ZEC) |
| `gold_news` | `news_tone` | query "gold price", hours 24, interval 30m, max_age 1h |
| `nvda_news` | `news_tone` | query "Nvidia", hours 24, interval 30m, max_age 1h |
| `mu_news` | `news_tone` | query "Micron Technology", hours 24, interval 30m, max_age 1h |
| `zec_news` | `news_tone` | query "Zcash", hours 24, interval 30m, max_age 1h |
| `fng` | `fear_greed` | interval 1h, max_age 2h |

The news tone polls every 30 minutes, not 15, to ease GDELT's HTTP 429s seen on the test bot.

The agent signals are answered by a Claude scheduled task, hourly at :40 Europe/Amsterdam:

> Use the Bullet Bot connector (tools named mcp__Bullet_Bot__*) for bb-<your bot>.fly.dev (address
> https://bb-<your bot>.fly.dev/mcp), not another bot's. Call signal_questions. For each question it lists as due,
> research today's news with web search, then call answer_signal with the question's name, a number in its allowed
> range, and one line (under 280 characters) on why. Don't change any bot settings, instances or positions. If the
> connector is unavailable, say so in one line and stop.
