# Bullet Bot Starter

Run your own trading bot on [Bullet](https://bullet.xyz) perpetuals from Claude, and build custom
WASM strategies for it.

## 1. Get your bot

### Option A: Hosted by Bullet (recommended)

[![Start with Claude][start-badge]][start]

[start-badge]: https://img.shields.io/badge/Start%20with-Claude-D97757?logo=claude&logoColor=white
[start]: https://mcp.bullet.xyz/

1. **Click Start with Claude** and follow the two steps to connect Bullet Bot.
2. **Pick a strategy** in Claude (or build your own). Every bot starts on paper: real prices, no money.

Hosted bots are invite-only while in beta — [request access](https://app.bullet.xyz/trade?r=AGENTS)
to whitelist your wallet.

### Option B: Self-host with Docker

Run the public image on any server outside the US:

```sh
docker run -d --name bb -p 3030:3030 -v bb-data:/data \
  -e BB_ALLOWED_WALLETS=<your Solana wallet> \
  ghcr.io/bulletxyz/bullet-bots:latest
```

See [docs/DEPLOY.md](docs/DEPLOY.md) for HTTPS setup, connecting Claude, environment variables, and
one-click [Render](https://render.com/deploy?repo=https://github.com/bulletxyz/bullet-bot-starter)
deployment.

## 2. Trade

Start a strategy on paper to use Bullet's live prices with zero orders sent. Ask Claude:

- *"How's my bot doing?"*
- *"Stop if it loses $10 today."*
- *"Go live with $100."* — going live always requires your wallet's signature, and you can switch
  back to paper anytime.

Built-in strategies: **market maker** (start here), **grid**, and **RSI momentum**.

## 3. Build your own strategy

[![Build a strategy with Claude Code][build-badge]][build]

[build-badge]: https://img.shields.io/badge/Build%20a%20strategy-Claude%20Code-D97757?logo=claude&logoColor=white
[build]: https://bulletxyz.github.io/bullet-bot-starter/build/

1. **Connect your bot to Claude** (step 1).
2. **Click Build a strategy** to open Claude Code and describe what you want to trade.
3. **Approve the plugin** with your wallet. It starts on paper.

Prefer building by hand? See [Make a strategy](docs/MAKE-A-STRATEGY.md) and
[Install it](docs/INSTALL.md), or paste
[SKILL.md](skills/bullet-wasm-plugin/SKILL.md) into Claude Code.

## How your money stays safe

- **Paper first:** No real orders until you sign to go live.
- **No withdrawals:** The bot trades with its own delegated key that can place orders and never
  withdraw funds. Revoke it anytime.
- **Wallet-signed changes:** Going live, raising risk limits, and installing new strategy code
  require your wallet's signature.
- **Hard limits:** Position caps and daily loss stops hold for every strategy, including custom
  plugins.

## What's here

| Path | What |
|---|---|
| [strategies/](strategies/) | Example WASM plugins ([ladder](strategies/ladder/), [sma](strategies/sma/)) and built-in strategy crates |
| [signals/](signals/) | Fear & Greed, news tone, and AI score signal sources |
| [templates/strategy/](templates/strategy/) | Starter template for a new WASM strategy |
| [templates/signal/](templates/signal/) | [Build a signal source](docs/MAKE-A-SIGNAL.md) |
| [sdk/](sdk/) | Strategy and signal SDK ([cheat sheet](docs/SDK.md)) |
| [skills/bullet-wasm-plugin/](skills/bullet-wasm-plugin/SKILL.md) | Guide Claude Code follows to build and install plugins |

## Risk

> This software trades real money: you can lose money, and the losses are yours. Start small, on
> paper. Bullet's terms apply to anything you trade there. The bot's delegated key can never
> withdraw, but it trades your whole Bullet account, so a loss can reach all of it.

Licensed under [Apache-2.0](LICENSE). No warranty of any kind. Not financial advice.
