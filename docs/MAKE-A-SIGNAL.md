# Make a signal

A signal is a number the bot reads on a schedule. A strategy or signal tree decides how to use it.

1. Generate a crate with `just new-signal <name>`.
2. Declare the exact HTTPS hosts, secret slot names and default interval in `DescribeSignal` and
   `export_signal!`. Use the same constants for both. Keep key values out of the crate.
3. Implement `poll` to return a request, read its answer and return a numeric reading or skip the tick.
4. Test a tick with `signal::testing::run` and recorded answers. Run `just test`.
5. Build the WASM component and SHA-256 with `just build-signal <name>`.
6. Install `dist/<name>.wasm` on your bot as a plugin.
7. Sign its SHA-256 after checking the hosts and secret names on the approval page.
8. Set `signals.<name>.source` to `plugin:<name>@<sha256>`. Set its settings under `signals.<name>`.
9. Enter any secret values on the signal's key card.

A request's `auth` list names each secret slot and header. The bot fills those headers in and refuses
a response that contains any attached secret. The source receives the response body after this check.

Revoke the plugin by its SHA-256 to stop the source and mark its signal stale.

See [Signals in the SDK](SDK.md#signals), the [template](../templates/signal/) and
[plugin installation](INSTALL.md).
