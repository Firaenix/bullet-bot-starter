# Make a signal

A signal is a number the bot reads on a schedule. A strategy or signal tree decides how to use it.

1. Copy [`templates/signal/`](../templates/signal/) to `signals/<name>/`.
2. Replace `__NAME__` with the lowercase signal name and `__TYPE__` with its Rust type in the copied files.
3. Declare the exact HTTPS hosts in `allowed_hosts`. Use `host_settings` for owner-chosen endpoint settings and
   `secrets` for any secret names the bot should attach. Put credentials in the bot's secret store.
4. Implement `poll` to return `Need`, handle the matching `Answer`, then return a numeric `Reading` or `Nothing`.
5. Test a tick with `signal::testing::run` and recorded answers. Run `cargo test -p bb-signal-<name>`.
6. Ask for the new source to be added to the bot's list of available signals.

See [Signals in the SDK](SDK.md#signals) and the [Fear & Greed example](../signals/fear-greed/).
