# Self-host your bot

Want Bullet to host your bot instead? See [Hosted by Bullet](../README.md#1-get-your-bot)
(invite-only).

Use these steps with a bot release that serves `/claim` and shows **Connect Claude** at its root.

## Docker

Run the public image `ghcr.io/bulletxyz/bullet-bots` (`linux/amd64` and `linux/arm64`) on any
server outside the US (the bot's price feeds refuse US servers). `:latest` follows the newest
release; pin a release tag such as `:v<N>` where an unplanned upgrade matters.

```sh
docker run -d --name bb -p 3030:3030 -v bb-data:/data \
  -e BB_ALLOWED_WALLETS=<your Solana wallet> \
  ghcr.io/bulletxyz/bullet-bots:latest
docker logs bb   # the bot's address and what to do next
```

Keep the `-v`: the volume holds the bot's trading key, its history and every setting. Without it
they are lost with the container.

The first start makes the bot's trading key and stores it in the state database.

Set up a public HTTPS address before [connecting Claude](#reach-it-from-claude). With
`BB_ALLOWED_WALLETS` set, start at the connection step. For an unowned bot, open its private claim
link from the logs (`/claim#claim=…`) and sign with your wallet first.

When you're ready to go live:

1. Ask Claude to take your instance live.
2. Open the **Go live** link from Claude.
3. Follow the funding and delegation steps shown there.
4. Sign the go-live approval with your wallet.

## One-click on Render

1. Open [Deploy to Render](https://render.com/deploy?repo=https://github.com/bulletxyz/bullet-bot-starter).
2. Approve the service (preconfigured for Singapore).
3. Open **Logs** for `bullet-bot`.
4. Open the claim link (`/claim#claim=…`).
5. Sign with your Solana wallet.
6. Choose **Connect Claude**.
7. Return to Claude.
8. Ask Claude to start on paper.

Keep your claim link private.

Upgrading an existing service? Remove `BB__API__HTTP__PUBLIC_HOST` from its environment in the
Render dashboard. Render keeps variables after they are removed from the blueprint. See
[Render's environment variable reference](https://render.com/docs/blueprint-spec#setting-environment-variables).

## Reach it from Claude

Claude and the signing links need a public HTTPS address. Put the bot behind an HTTPS proxy
such as Caddy and set `BB_PUBLIC_HOST` to its hostname. Have the proxy overwrite one header with
the caller's address and name it in `BB_TRUSTED_CLIENT_IP_HEADER` (Caddy:
`header_up X-Real-IP {remote_host}`, then `X-Real-IP`). Expose the bot only through the proxy.

1. Open the connection page at your HTTPS address (`/`).
2. Choose **Connect Claude**.
3. Return to Claude.
4. Ask Claude to start on paper.

## Variables

The bot reads its startup options from environment variables. It reads no config file.

- `BB_NETWORK` selects the network. The default is mainnet. For testnet, set `BB_NETWORK=testnet`
  or pass `--testnet`.
- `BB_STATE_DIR` sets the state directory. `BB_BULLET_KEY_FILE` points to your Bullet key file
  if you supply one.
- `BB_ALLOWED_WALLETS`: the Solana wallet(s) that own the bot, comma separated. Without one the bot
  is unowned until claimed through the one-time link it logs.
- `BB_PUBLIC_HOST`: the https hostname the bot is reached at.
- `BB_TRUSTED_CLIENT_IP_HEADER`: behind your own proxy, the header it overwrites with the caller's
  address. Never `X-Forwarded-For`.
- `PORT`: the port to listen on (default 3030).

Remove old `BB_MM_*` variables before starting. If you have a `BB__<SECTION>__<KEY>` variable,
the bot refuses to start and names its replacement.

## Change settings

Ask Claude to create an instance or change its settings. Open the signing link from Claude when
your approval is required. The bot saves each settings version in its database.
See [setting paths](API.md#everything-configurable-and-how-to-set-it).
