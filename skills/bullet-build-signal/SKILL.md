---
name: bullet-build-signal
description: Build a WASM signal source when the user asks for a signal the Bullet bot does not offer.
---

# Build a Bullet bot signal

1. **Define the number.** Ask what the signal should measure. The strategy or signal tree decides how to use it.
2. **Generate the crate.** Run `just new-signal <name>`. Edit `signals/<name>/`.
3. **Declare the source's access.** Set exact HTTPS hosts, secret slot names and the interval in
   `DescribeSignal` and `export_signal!`. Use the same constants in both.
4. **Implement one reading.** Return `Poll::Need` for HTTP or candles. Read the corresponding
   `Answer` values in request order. Return `Poll::Reading` with an event timestamp or `Poll::Nothing`.
5. **Test a tick offline.** Use `testing::run` with fixtures. Check the value, timestamp and bad responses.
6. **Build the component.** Run `just build-signal <name>` and give the owner the printed SHA-256.
7. **Install the plugin.** Use the bot's plugin installer.
8. **Ask the owner to sign the hash.** The approval page lists the hosts and secret names.
9. **Configure the source.** Set `signals.<name>.source` to `plugin:<name>@<sha256>`.
10. **Open the key card for the owner.** The owner enters each secret on that page.

Use `HttpRequest.auth` to send several secret headers. Put each slot name, header and optional prefix
in its own entry. The bot attaches their values and performs the I/O.

Use `revoke_plugin` with the full SHA-256 to stop the source. Its signal becomes stale.

See [Make a signal](../../docs/MAKE-A-SIGNAL.md) and [Signals in the SDK](../../docs/SDK.md#signals).
