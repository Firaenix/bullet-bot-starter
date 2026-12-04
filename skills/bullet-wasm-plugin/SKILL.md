---
name: bullet-wasm-plugin
description: Build and install a Bullet bot strategy plugin (a WASM file) in Claude Code. Claude writes it from the bullet-bot-starter template, tests and builds it, and uploads it to the bot, where the owner approves it. Use when the user wants a strategy the bot doesn't have, or to build, update or install a plugin.
---

# Build and install a Bullet strategy plugin

A plugin is a small Rust crate built to `wasm32-wasip2`. You build it here in Claude Code (on the
web, in the desktop app's Code tab or in a terminal), upload it to the bot, and the owner approves
its fingerprint (its sha256). Nothing runs until they do, and it starts on paper.

Never ask for, accept or print a private key, seed phrase or token. Never take a plugin live: going
live is the owner's signed change. Use these steps with a bot release that offers the dedicated
**Go live** link in Claude.

**When you give the user steps:** numbered, one action per step, the action first; the fewest words;
caveats after, one line, or not at all; never open with what can't be done. Put the exact task link
beside each step list when available. Fill in the link yourself. Where no
link exists, say so in one line.

## 1. Get the code and the toolchain

Clone the starter and read `docs/SDK.md` (every type on one page), the template and the examples
from the checkout, not file by file over the web:

```sh
git clone https://github.com/bulletxyz/bullet-bot-starter   # or the user's own copy, if they have one
cd bullet-bot-starter
rustup toolchain install    # the Rust rust-toolchain.toml pins, with wasm32-wasip2, rustfmt, clippy
```

No `rustup`? Install it from https://rustup.rs. No `just`? The justfile shows the plain commands.

## 2. Pick the strategy and write it

If the user hasn't said what it should do, ask, in their words. Unless they want something else,
start from the template: one buy under the mid and one sell over it, moved with the mid, within a
largest position.

```sh
just new my-strategy      # strategies/my-strategy/ from templates/strategy
```

The folder name is the plugin's name: `Describe::NAME` must be the same. Bump `version` in its
`Cargo.toml` for every change. No I/O, clock, randomness or `tracing`: time is `View::now_ms`. Never
return `Reply`, `Persist`, `ClosePosition`, `SetLimits`, `StandDown` or `Targets`: they are the bot's built-ins' only,
and a plugin that returns one faults (`CancelOwn` crosses as `CancelAll`, `Notify` is dropped). More to copy from:
`strategies/ladder/` (retries, unknown outcomes, venue reads) and `sma` (past candles; up to 999 bars at
start).

Need `bb-strategy-support` (`capped_ioc_price`, `close_reference`, `ClientIdIssuer::own`) or another
crate? Add it to the strategy's `Cargo.toml`, then run `cargo update --workspace --offline` before
any `--locked` command (`just test` and `just lint` use `--locked`, and fail until the lock has it).

## 3. Test and lint

```sh
cargo fmt --all
just test
just lint
```

The lints are strict: every warning fails. Expect:

- `unwrap`, `expect`, `panic!`, `todo!`, `dbg!`: use `?`, `let ... else`, `.get()`, `.ok_or(...)`
  (tests may unwrap).
- `+ - * /` on numbers (`arithmetic_side_effects`): use `checked_add`, `checked_mul`,
  `saturating_sub`; on `Decimal`, `checked_*` and handle `None`.
- an `#[allow]` without a reason: use `#[expect(lint, reason = "...")]`.
- pedantic style: `as` casts (use `try_from` or `From`), `needless_pass_by_value`, missing
  backticks in doc comments, `too_many_lines`, `float_cmp`, identical match arms, redundant clones.

## 4. Build it

```sh
just build my-strategy    # dist/my-strategy.wasm, its .sha256, and a table of name, version, hash
```

The build refuses a file whose name or version label is not the folder's name and the
`Cargo.toml` version. Note the hash.

## 5. Upload it to the bot

**No bot tools in this session?** Ask the user to connect from the bot's connection page (`/`)
or request the upload in the Claude chat that already has the bot connected:

1. Ask Claude for a plugin upload link with the file's name, version, size and sha256.
2. Give the link to the Claude Code session that has the file and can reach the upload host.
3. Ask Claude Code to upload the file.
4. Ask the connected Claude chat to install the uploaded hash.
5. Sign the approval with your wallet.

Verify the returned hash in Claude Code before the install request. Use a local session
when a cloud session cannot reach the upload host.

First check this session can reach the bot. A session on the user's own computer (the desktop app's
Code tab on "Local", or a terminal) needs nothing. A cloud session (claude.ai/code, the mobile app's
Code tab, or the desktop app with a Cloud environment) only reaches the sites its environment's Network access allows:

**Find the upload host.** Call `plugin_upload_link` with `{name, version, size, sha256}` (`size` is
the file's byte count, `wc -c < dist/my-strategy.wasm`). Use the host of its returned `url` for the
network check. The link allows one upload in 10 minutes. Keep it private.

**Test it.** `curl -sS -o /dev/null -w '%{http_code}' '<upload origin>/health'`. Any normal HTTP status
means it is reachable: carry on and say nothing about it. Blocked looks like HTTP 403 with the
header `x-deny-reason: host_not_allowed`, or a DNS or connection error. On their own computer nothing
is blocked, so this passes and you skip the rest.

**If blocked,** send the user these steps with their host filled in.

In the Claude app or at [claude.ai/code](https://claude.ai/code) (that link opens Claude Code; the
setting itself has no direct link):

1. Click the environment selector (the first button under the message box).
2. Under Cloud, hover your environment and click the settings icon on its right.
3. Click Network access. If it says Full, you're done: nothing to add. If it says None, choose
   Limited.
4. With Limited selected, add `<host>` on its own line under Allowed domains (keep "Allow package
   managers" ticked).
5. Click Save changes, then tell me "done".

No settings icon in the app? Do the same steps at [claude.ai/code](https://claude.ai/code) in a
browser. Access levels: [Claude Code docs](https://code.claude.com/docs/en/cloud-environments#network-access).

It reaches this session within a minute. Shared by an organization? An admin changes it in its
settings (Cloud environments).

**Test again, then upload:**

1. Get a fresh upload link if the first one expired.
2. Upload the file with `curl --upload-file dist/my-strategy.wasm '<url>'`.
3. Check that the returned sha256 matches your file. If it differs, stop and rebuild.
4. Call `install_plugin` with the matching sha256 to request approval.
5. Give the owner the approval card or its `sign.link` where no card shows.
6. Wait for the owner's wallet signature over `approve plugin <name> v<version> sha256 <hash>`.

A plugin someone published at a public link (a shared, ready-made strategy) installs with
`install_plugin_from_url` and its sha256 instead.

## 6. Start it on paper

Find it with the `plugins` tool. The strategy is `plugin:<name>@<sha256>`. No strategy runs yet
(a new bot): start it with `create_instance` {strategy: "plugin:<name>@<sha256>"}. One runs
already: switch it with `propose_change` and `apply_change`. Check what it needs with `describe` or `strategies` first.
Settings must have the right types or the instance crashes:

- numbers as numbers (`10`, `0.5`), not strings;
- booleans as `true` / `false`, never the string `"true"`;
- the market in a list (`["BTC-USD"]`), not a bare string.

Read `paper_report` after a while and tell the owner how it did. If they choose to go live,
give them the instance's **Go live** link from the bot. They review the terms and sign with
their wallet.

### Already live? Run it next to it on paper

If the bot's instances are live, add the plugin as another instance on a free
sub-account (`create_instance`, paper, the live one untouched):

```json
{"id": "<name>-paper", "strategy": "plugin:<name>@<sha256>", "symbols": ["ETH-USD"],
 "limits": {"max_position": 0.5, "daily_loss_usd": 20, "max_notional_usd": 500,
            "stale_secs": 60, "max_orders_per_min": 60},
 "plugins": {"<name>": {"<setting>": 1}}}
```

- `symbols` is the market. Choose one no other instance trades, or the owner signs
  `account.same_symbol` = `allow` (`propose_change`).
- `limits` are the instance's own. A plugin instance needs all five: `max_position`, `daily_loss_usd`,
  `max_notional_usd`, `stale_secs`, `max_orders_per_min`. Give `max_position` once: under
  `plugins.<name>` if the plugin declares it, else in `limits`. Never put limits or plugin settings in
  `params`.
- The plugin's own settings go under `plugins.<name>` (typed, as above).
- Needs the owner's signature (send them the card; the `sign.link` only where no card shows; one
  request at a time: wait for `sign_status` {wait: true} before opening the next) or
  their `agent_manages_instances` unlock, and a free sub-account of their pool (omit `sub_account`
  for the first free one).

Never switch a live instance to a plugin that hasn't run on paper: it takes the live strategy off the market.

## A new version

Change it, bump `version`, test, build and upload it the same way. After the owner approves it,
move the instance with `apply_change` `{instance, set: {strategy: "plugin:<name>@<new sha256>"}}`;
its settings carry over.

Ask the user where they want to keep the source and each `.wasm` with its sha256: a plugin they
lose can't be checked or rolled back to.

A download page is optional: attach the zip in the chat first, then publish an artifact with the
`downloads` capability (`capabilities: {downloads: true}`) that embeds it and saves with
`(await claude.use("downloads")).save({filename, data: blob})`, hiding the button when `use()` returns
`null`. Never a `data:` link: the viewer blocks it. Details: `docs/MAKE-A-STRATEGY.md`.
