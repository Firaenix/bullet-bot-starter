---
name: bullet-build-signal
description: Build a signal source when the user asks for a signal the Bullet bot does not offer.
---

# Build a Bullet bot signal

1. **Define the number.** A signal supplies one number on a schedule. Ask what it should measure. The strategy
   or signal tree decides how to act on it.
2. **Copy the template.** Run `just new-signal <name>` in the starter. Edit the new crate in `signals/<name>/`.
3. **Declare the source's access.** List exact HTTPS hosts in `allowed_hosts`. List owner-chosen endpoint settings
   in `host_settings` and secret names in `secrets`. Keep keys in the bot's secret store. A request can reference
   a secret by name so the bot can attach its header.
4. **Write `poll` in rounds.** Return `Poll::Need` for HTTP or candles. Read the corresponding `Answer` values
   in request order. Return `Poll::Reading` with an event timestamp or `Poll::Nothing` to skip the tick. The bot
   performs I/O, supplies the time, and answers up to three batches.
5. **Test a tick offline.** Save recorded responses under `src/fixtures/` and return them through `testing::run`.
   Cover the numeric value and timestamp, an unavailable source, and an invalid response.
6. **Convert text to a number in `poll`.** Compute a score or count and state its range in `describe`.
7. **Add the source to the bot.** Open a pull request for `signals/<name>/` and arrange for the bot to register
   the source in its list.

If the source needs a key, tell the owner: "Ask Claude for a new page for this key. Enter the key on that page."

See [Signals in the SDK](../../docs/SDK.md#signals) and [docs/MAKE-A-SIGNAL.md](../../docs/MAKE-A-SIGNAL.md).
Work from [Fear & Greed](../../signals/fear-greed/), [news tone](../../signals/news-tone/),
or [AI score](../../signals/ai-score/) for an example.
