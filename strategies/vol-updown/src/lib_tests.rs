//! The windows through the SDK's simulated host: warm-up, an entry on a high chance, one a window,
//! and each way out (the window's end, the chance turning, the stop, the bot winding down).

use bb_strategy_sdk::testing::{Market, SimHost, book, closed_candles, d, fill_of, placed};
use bb_strategy_sdk::{
    CandleInterval, Event, FromSettings, StrategyAdapter, StrategyReport, Warmup,
};

use super::*;

/// 2026-11-08 12:00 UTC: a 5-minute window opens.
const NOW: u64 = 1_794_398_400_000;
const MIN: u64 = 60_000;

fn strategy(settings: &str) -> VolUpDown {
    VolUpDown::from_settings(settings).unwrap()
}

/// A market at `now_ms` with a mid of 100 and a 0.001 size step.
fn market(now_ms: u64) -> Market {
    let mut m = Market::new("ETH-USD", "99.99", "100.01", now_ms);
    m.market.step_size = Some(d("0.001"));
    m
}

/// 31 calm 1m closes (100 and 100.1 in turn, ending at 100): a full long lookback.
fn calm() -> Warmup {
    let closes: Vec<&str> = (0..31).map(|i| if i % 2 == 0 { "100" } else { "100.1" }).collect();
    Warmup::Loaded {
        candles: closed_candles(CandleInterval::M1, NOW, &closes),
        source: "Bullet".into(),
        now_ms: NOW,
    }
}

/// Warmed up and started at the window's open.
fn host_at(now_ms: u64) -> SimHost<VolUpDown> {
    let mut host = SimHost::new(strategy("{}"), market(now_ms));
    host.warm_up(calm());
    assert_eq!(host.start().unwrap(), [], "nothing to do at the open");
    host
}

/// A tick at `now_ms` with the book around `mid`.
fn tick(host: &mut SimHost<VolUpDown>, now_ms: u64, mid: &str) -> Vec<Intent> {
    let m = d(mid);
    let cent = d("0.01");
    host.market.now_ms = now_ms;
    host.market.book =
        Some(book(&m.saturating_sub(cent).to_string(), &m.saturating_add(cent).to_string(), "10"));
    host.send(&Event::Tick)
}

/// Starts at the open and buys on a 0.3% rise a minute in; the entry filled.
fn long_host() -> (SimHost<VolUpDown>, NewOrder) {
    let mut host = host_at(NOW);
    let sent = tick(&mut host, NOW + MIN, "100.3");
    let buy = placed(&sent)[0].clone();
    host.send(&fill_of(&buy));
    (host, buy)
}

#[test]
fn its_name_is_its_folders() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).file_name().unwrap();
    assert_eq!(folder.to_str(), Some(<VolUpDown as Describe>::NAME));
}

#[test]
fn it_asks_for_the_long_lookback_of_one_minute_bars() {
    let need = strategy("{}").history().unwrap();
    assert_eq!((need.interval, need.need), (CandleInterval::M1, 31));
}

#[test]
fn a_rise_past_the_strike_buys_trade_usd_with_a_stop() {
    let mut host = host_at(NOW);
    let sent = tick(&mut host, NOW + MIN, "100.3");
    let orders = placed(&sent);
    assert_eq!(orders.len(), 1, "{sent:?}");
    let buy = orders[0];
    assert_eq!((buy.side, buy.order_type, buy.reduce_only), (Side::Buy, OrderType::Market, false));
    assert_eq!(buy.quantity, d("0.498"), "50 USD at 100.3, down to the step");
    assert!(buy.price > d("100.31") && buy.price <= d("100.3") * d("1.02"), "{}", buy.price);
    let stop = buy.protect.as_ref().and_then(|p| p.stop).unwrap();
    assert_eq!(stop, d("100.3") - d("100.3") * d("40") / d("10000"));
    let report = host.strategy.report();
    assert!(report.p_up.unwrap() > d("0.9"), "{report:?}");
    assert!(report.headline().contains("bought"), "{}", report.headline());
}

#[test]
fn a_fall_past_the_strike_sells() {
    let mut host = host_at(NOW);
    let sent = tick(&mut host, NOW + MIN, "99.7");
    assert_eq!(placed(&sent)[0].side, Side::Sell);
}

#[test]
fn near_the_strike_it_waits() {
    let mut host = host_at(NOW);
    assert_eq!(tick(&mut host, NOW + MIN, "100.01"), []);
}

#[test]
fn it_enters_once_a_window() {
    let (mut host, buy) = long_host();
    // Flat again inside the same window (closed elsewhere): no second entry.
    host.market.position = Decimal::ZERO;
    let _ = buy;
    assert_eq!(tick(&mut host, NOW + MIN + 10_000, "100.4"), []);
}

#[test]
fn the_window_end_closes_the_position() {
    let (mut host, buy) = long_host();
    assert_eq!(tick(&mut host, NOW + 2 * MIN, "100.35"), [], "it holds while the chance holds");
    let sent = tick(&mut host, NOW + 5 * MIN, "100.4");
    let close = placed(&sent)[0].clone();
    assert_eq!((close.side, close.reduce_only, close.quantity), (Side::Sell, true, buy.quantity));
    assert!(host.strategy.report().last.contains("the window ended"));
    host.send(&fill_of(&close));
    tick(&mut host, NOW + 5 * MIN + 1_000, "100.4");
    assert_eq!(host.strategy.report().exits, 1);
}

#[test]
fn a_close_not_filled_is_sent_again_crossing_wider() {
    let (mut host, _) = long_host();
    let first = placed(&tick(&mut host, NOW + 5 * MIN, "100.4"))[0].clone();
    assert_eq!(tick(&mut host, NOW + 5 * MIN + 1_000, "100.4"), [], "too soon to resend");
    let again = placed(&tick(&mut host, NOW + 5 * MIN + CLOSE_RETRY_MS, "100.4"))[0].clone();
    assert!(again.reduce_only && again.price < first.price, "{} vs {}", again.price, first.price);
}

#[test]
fn the_chance_turning_closes_early() {
    let (mut host, _) = long_host();
    let sent = tick(&mut host, NOW + 2 * MIN, "99.7");
    let close = placed(&sent)[0];
    assert_eq!((close.side, close.reduce_only), (Side::Sell, true));
    assert!(host.strategy.report().last.contains("the chance turned"));
}

#[test]
fn the_stop_closes_on_paper_too() {
    let (mut host, _) = long_host();
    host.market.avg_entry = Some(d("100.3"));
    // The same bar: 0.45% under the entry, past the 40 bps stop.
    let sent = tick(&mut host, NOW + MIN + 10_000, "99.85");
    assert!(placed(&sent)[0].reduce_only);
    assert!(host.strategy.report().last.contains("the stop"));
}

#[test]
fn a_window_joined_late_is_not_traded() {
    let mut host = host_at(NOW + 90_000);
    assert_eq!(tick(&mut host, NOW + 2 * MIN, "100.5"), []);
    assert!(host.strategy.report().strike.is_none());
}

#[test]
fn no_entry_too_close_to_the_window_end() {
    let mut host = host_at(NOW);
    assert_eq!(tick(&mut host, NOW + 4 * MIN + 30_000, "100.3"), []);
}

#[test]
fn no_entry_while_the_bot_refuses_orders() {
    let mut host = host_at(NOW);
    host.market.path_stop = Some("daily loss stop".into());
    assert_eq!(tick(&mut host, NOW + MIN, "100.3"), []);
}

#[test]
fn a_position_left_from_before_closes_at_start() {
    let mut m = market(NOW);
    m.position = d("0.2");
    let mut host = SimHost::new(strategy("{}"), m);
    host.warm_up(calm());
    let sent = host.start().unwrap();
    assert_eq!((placed(&sent)[0].reduce_only, placed(&sent)[0].quantity), (true, d("0.2")));
}

#[test]
fn winding_down_cancels_and_closes() {
    let (mut host, buy) = long_host();
    let out = host.stop();
    assert_eq!(out[0], Intent::CancelAll);
    let close = placed(&out)[0];
    assert_eq!((close.reduce_only, close.quantity), (true, buy.quantity));
}

#[test]
fn without_past_bars_it_warms_up_live() {
    let mut host = SimHost::new(strategy("{}"), market(NOW));
    host.warm_up(Warmup::Unavailable("no source".into()));
    host.start().unwrap();
    assert_eq!(tick(&mut host, NOW + MIN, "100.3"), []);
    assert!(host.strategy.report().headline().starts_with("Warming up"));
}

#[test]
fn settings_it_cannot_run_with_are_refused() {
    for bad in [
        r#"{"window_mins": 0}"#,
        r#"{"entry_prob": "0.5"}"#,
        r#"{"exit_prob": "0.7"}"#,
        r#"{"trade_usd": "200"}"#,
        r#"{"entry_min_left_secs": 300}"#,
        r#"{"stop_bps": "0"}"#,
        r#"{"max_position": "1"}"#,
    ] {
        assert!(VolUpDown::from_settings(bad).is_err(), "{bad}");
    }
    assert!(VolUpDown::from_settings(r#"{"window_mins": 15, "trade_usd": "65"}"#).is_ok());
}

#[test]
fn the_descriptor_checks() {
    let d = VolUpDown::describe();
    assert_eq!(d.settings.len(), 10);
}

#[test]
fn decimals_may_come_as_numbers_or_text() {
    let s = VolUpDown::from_settings(r#"{"trade_usd": 65, "cap_usd": "130"}"#).unwrap();
    assert_eq!((s.s.trade_usd, s.s.cap_usd), (d("65"), d("130")));
}
