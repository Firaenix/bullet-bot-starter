# Self-host your bot

Want Bullet to host your bot instead? See [Hosted by Bullet](../README.md#1-get-your-bot)
(invite-only).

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

1. Open the bot page URL from the logs.
2. Sign in with your wallet.
3. Create an instance on paper.

When you're ready to go live:

1. Add the bot's trading public key under *Delegate accounts* in [Bullet's app](https://app.bullet.xyz).
2. Sign the go-live change with your wallet on the bot page.

The bot picks up the delegation without a restart. A delegate can trade your account and never withdraw.

## One-click on Render

1. Open [Deploy to Render](https://render.com/deploy?repo=https://github.com/bulletxyz/bullet-bot-starter)
   and approve the service (preconfigured for Singapore).
2. Open **Logs** for `bullet-bot`, copy the **Open your bot to make it yours** claim link, and
   claim the bot with your Solana wallet. Keep the claim link private.

Upgrading an existing service? Remove `BB__API__HTTP__PUBLIC_HOST` from its environment in the
Render dashboard. Render keeps variables after they are removed from the blueprint. See
[Render's environment variable reference](https://render.com/docs/blueprint-spec#setting-environment-variables).

## Reach it from Claude

Claude, and every sign link the bot sends you, need the bot on a public https address:

1. Put it behind https on a hostname you control (a reverse proxy such as Caddy) and set
   `BB_PUBLIC_HOST=<that hostname>`. Have the proxy overwrite one header with the caller's address
   and name it in `BB_TRUSTED_CLIENT_IP_HEADER` (Caddy: `header_up X-Real-IP {remote_host}`, then
   `X-Real-IP`). The proxy must be the only way to the bot.
2. In Claude: *Settings > Connectors > Add custom connector*, paste `https://<hostname>/mcp`,
   *Connect*, and sign with your wallet. Or open this with your hostname filled in (claude.ai on the
   web): `https://claude.ai/customize/connectors?modal=add-custom-connector&connectorName=Bullet%20Bot&connectorUrl=https%3A%2F%2F<hostname>%2Fmcp`

Never publish the port over plain http on a public address.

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

Create instances on the bot page. Change strategy settings, mode, limits, exchange settings,
plugin settings and account caps there, or use `apply_change` from Claude. The owner signs the
changes, and the bot saves each version in its database.
See [setting paths](API.md#everything-configurable-and-how-to-set-it).
