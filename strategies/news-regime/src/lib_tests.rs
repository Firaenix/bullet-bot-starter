use bb_strategy_sdk::SignalValue;
use bb_strategy_sdk::testing::{Market, SimHost, book, d, fill_of, on_bullet, placed};

use super::*;

/// Thursday 2026-12-03, 15:00 UTC: 10:00 in New York (EST). Nasdaq and COMEX open.
const THU_OPEN: u64 = 1_796_310_000_000;
/// Thursday 2026-12-03, 22:30 UTC: 17:30 in New York. Nasdaq closed, COMEX in its daily break.
const THU_EVENING: u64 = 1_796_337_000_000;
const SYM: &str = "NVDA-USD";

fn settings(asset: &str) -> String {
    format!(
        r#"{{"asset": "{asset}", "order_size": "1", "max_position": "4",
            "closed_spread_bps": "80", "open_spread_bps": "25",
            "bull_above": "0.4", "bear_below": "-0.4", "exit_band": "0.1", "ai_weight": "0.6",
            "allow_short": false, "trend_secs": 1800, "slippage_bps": "15",
            "stop_loss_pct": "0.02", "cooldown_secs": 3600}}"#
    )
}

fn sim_at(now_ms: u64) -> SimHost<NewsRegime> {
    let strategy = NewsRegime::from_settings(&settings("nvda")).unwrap();
    SimHost::new(strategy, Market::new(SYM, "99.9", "100.1", now_ms))
}

fn signal(name: &str, value: &str, stale: bool) -> SignalValue {
    SignalValue {
        name: name.into(),
        value: d(value),
        event_at_ms: THU_OPEN,
        observed_at_ms: THU_OPEN,
        stale,
    }
}

fn book_event() -> Event {
    on_bullet(SYM, MarketEvent::Book)
}

// --- hours ---

#[test]
fn nasdaq_hours_follow_new_york_time_with_daylight_saving() {
    let open = |ms| hours::is_open(Asset::Nvda, ms);
    assert!(open(THU_OPEN), "10:00 EST Thursday");
    assert!(!open(1_796_308_140_000), "09:29 EST Thursday");
    assert!(!open(1_796_331_600_000), "16:00 EST Thursday");
    assert!(!open(1_796_472_000_000), "Saturday");
    assert!(open(1_782_913_500_000), "09:45 EDT in July");
    assert!(!open(1_782_911_700_000), "09:15 EDT in July");
}

#[test]
fn comex_trades_sunday_evening_to_friday_with_a_daily_break() {
    let open = |ms| hours::is_open(Asset::Gold, ms);
    assert!(open(THU_OPEN));
    assert!(!open(THU_EVENING), "17:30 daily break");
    assert!(open(1_796_340_600_000), "18:30 Thursday");
    assert!(!open(1_796_423_400_000), "17:30 Friday: closed for the weekend");
    assert!(!open(1_796_472_000_000), "Saturday");
    assert!(open(1_796_599_800_000), "18:30 Sunday: the week opens");
}

// --- the score ---

#[test]
fn the_score_blends_fresh_signals_and_scales_news_tone() {
    let w = d("0.6");
    let ai = signal("nvda_ai", "0.8", false);
    let news = signal("nvda_news", "5", false);
    assert_eq!(tree::score(Some(&ai), Some(&news), w), Some(d("0.68")));
    assert_eq!(tree::score(None, Some(&news), w), Some(d("0.5")));
    let loud = signal("nvda_news", "25", false);
    assert_eq!(tree::score(None, Some(&loud), w), Some(Decimal::ONE), "clamped to 1");
    let stale = signal("nvda_ai", "0.8", true);
    assert_eq!(tree::score(Some(&stale), Some(&news), w), Some(d("0.5")), "stale is left out");
    assert_eq!(tree::score(Some(&stale), None, w), None);
}

// --- the tree ---

#[test]
fn closed_market_quotes_wide_on_both_sides() {
    let mut sim = sim_at(THU_EVENING);
    let sent = sim.start().unwrap();
    let orders = placed(&sent);
    assert_eq!(orders.len(), 2);
    assert!(orders.iter().all(|o| o.order_type == OrderType::PostOnly));
    let buy = orders.iter().find(|o| o.side == Side::Buy).unwrap();
    let sell = orders.iter().find(|o| o.side == Side::Sell).unwrap();
    assert_eq!(buy.price, d("99.2"));
    assert_eq!(sell.price, d("100.8"));
    assert_eq!(sim.strategy.regime(), Regime::WideMaker);
}

#[test]
fn closed_market_ignores_good_news() {
    let mut sim = sim_at(THU_EVENING);
    sim.market.signals = vec![signal("nvda_ai", "1", false), signal("nvda_news", "9", false)];
    let sent = sim.start().unwrap();
    assert!(placed(&sent).iter().all(|o| o.order_type == OrderType::PostOnly));
    assert_eq!(sim.strategy.regime(), Regime::WideMaker);
}

#[test]
fn open_market_without_fresh_news_quotes_tighter() {
    let mut sim = sim_at(THU_OPEN);
    sim.market.signals = vec![signal("nvda_ai", "1", true)];
    let sent = sim.start().unwrap();
    let orders = placed(&sent);
    assert_eq!(orders.len(), 2);
    let buy = orders.iter().find(|o| o.side == Side::Buy).unwrap();
    assert_eq!(buy.price, d("99.75"));
    assert_eq!(sim.strategy.regime(), Regime::Maker);
}

#[test]
fn open_market_with_good_news_and_trend_buys_to_the_limit() {
    let mut sim = sim_at(THU_OPEN);
    sim.market.signals = vec![signal("nvda_ai", "0.8", false), signal("nvda_news", "5", false)];
    let sent = sim.start().unwrap();
    let orders = placed(&sent);
    assert_eq!(orders.len(), 1);
    let buy = orders[0];
    assert_eq!((buy.side, buy.order_type, buy.quantity), (Side::Buy, OrderType::Market, d("4")));
    assert!(!buy.reduce_only);
    assert!(buy.price <= d("100.25015"), "within slippage of the ask: {}", buy.price);
    assert_eq!(sim.strategy.regime(), Regime::Long);
}

#[test]
fn mixed_news_stays_a_maker() {
    let mut sim = sim_at(THU_OPEN);
    sim.market.signals = vec![signal("nvda_ai", "-0.5", false), signal("nvda_news", "2", false)];
    let sent = sim.start().unwrap();
    assert!(placed(&sent).iter().all(|o| o.order_type == OrderType::PostOnly));
    assert_eq!(sim.strategy.regime(), Regime::Maker);
}

#[test]
fn bad_news_does_not_short_unless_allowed() {
    let mut sim = sim_at(THU_OPEN);
    sim.market.signals = vec![signal("nvda_ai", "-0.9", false)];
    sim.start().unwrap();
    assert_eq!(sim.strategy.regime(), Regime::Maker);

    let allowed = settings("nvda").replace(r#""allow_short": false"#, r#""allow_short": true"#);
    let strategy = NewsRegime::from_settings(&allowed).unwrap();
    let mut sim = SimHost::new(strategy, Market::new(SYM, "99.9", "100.1", THU_OPEN));
    sim.market.signals = vec![signal("nvda_ai", "-0.9", false)];
    let sent = sim.start().unwrap();
    let sell = placed(&sent)[0];
    assert_eq!((sell.side, sell.quantity), (Side::Sell, d("4")));
    assert_eq!(sim.strategy.regime(), Regime::Short);
}

#[test]
fn fading_news_closes_the_long_then_quotes() {
    let mut sim = sim_at(THU_OPEN);
    sim.market.signals = vec![signal("nvda_ai", "0.8", false)];
    let sent = sim.start().unwrap();
    let buy = placed(&sent)[0].clone();
    sim.send(&fill_of(&buy));
    assert_eq!(sim.market.main_mut().unwrap().position, d("4"));

    sim.market.signals = vec![signal("nvda_ai", "0.05", false)];
    let sent = sim.send(&Event::Signal("nvda_ai".into()));
    let close = placed(&sent)[0].clone();
    assert_eq!((close.side, close.quantity, close.reduce_only), (Side::Sell, d("4"), true));
    assert_eq!(sim.strategy.regime(), Regime::Maker);

    sim.send(&fill_of(&close));
    let sent = sim.send(&book_event());
    assert!(placed(&sent).iter().all(|o| o.order_type == OrderType::PostOnly));
    assert_eq!(placed(&sent).len(), 2);
}

#[test]
fn a_stop_loss_closes_and_blocks_reentry_while_cooling() {
    let mut sim = sim_at(THU_OPEN);
    sim.market.signals = vec![signal("nvda_ai", "0.9", false)];
    let sent = sim.start().unwrap();
    let buy = placed(&sent)[0].clone();
    sim.send(&fill_of(&buy));
    sim.market.main_mut().unwrap().avg_entry = Some(d("100"));

    sim.market.set_book(Some(book("97.9", "98.1", "10")));
    let sent = sim.send(&book_event());
    let close = placed(&sent)[0].clone();
    assert_eq!((close.side, close.reduce_only), (Side::Sell, true));
    sim.send(&fill_of(&close));

    sim.market.set_book(Some(book("99.9", "100.1", "10")));
    sim.market.now_ms = THU_OPEN.saturating_add(600_000);
    let sent = sim.send(&book_event());
    assert!(
        placed(&sent).iter().all(|o| o.order_type == OrderType::PostOnly),
        "no re-entry while cooling"
    );
    assert_eq!(sim.strategy.regime(), Regime::Maker);
    assert_eq!(sim.strategy.report().stops, 1);
}

#[test]
fn market_closing_on_a_long_quotes_only_the_side_that_shrinks_it() {
    let mut sim = sim_at(THU_OPEN);
    sim.market.signals = vec![signal("nvda_ai", "0.8", false)];
    let sent = sim.start().unwrap();
    let buy = placed(&sent)[0].clone();
    sim.send(&fill_of(&buy));

    sim.market.now_ms = THU_EVENING;
    let sent = sim.send(&book_event());
    let orders = placed(&sent);
    assert_eq!(orders.len(), 1);
    assert_eq!((orders[0].side, orders[0].order_type), (Side::Sell, OrderType::PostOnly));
    assert_eq!(sim.strategy.regime(), Regime::WideMaker);
}

#[test]
fn no_book_is_idle_and_cancels() {
    let mut sim = sim_at(THU_EVENING);
    sim.start().unwrap();
    sim.market.set_book(None);
    let sent = sim.send(&book_event());
    let cancels = sent
        .iter()
        .filter(|i| matches!(i, Intent::On { intent: ExchangeIntent::Cancel(_), .. }))
        .count();
    assert_eq!(cancels, 2);
    assert_eq!(sim.strategy.regime(), Regime::Idle);
}

// --- settings and description ---

#[test]
fn bad_settings_are_refused() {
    for (from, to) in [
        (r#""bull_above": "0.4""#, r#""bull_above": "0.05""#),
        (r#""bear_below": "-0.4""#, r#""bear_below": "0.2""#),
        (r#""max_position": "4""#, r#""max_position": "0.5""#),
        (r#""ai_weight": "0.6""#, r#""ai_weight": "1.5""#),
        (r#""asset": "nvda""#, r#""asset": "oil""#),
    ] {
        let bad = settings("nvda").replace(from, to);
        assert!(NewsRegime::from_settings(&bad).is_err(), "{to}");
    }
    assert!(NewsRegime::from_settings(&settings("gold")).is_ok());
}

#[test]
fn it_declares_its_signals_and_valid_settings() {
    let desc = NewsRegime::describe();
    let names: Vec<_> = desc.signals.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "gold_ai",
            "gold_news",
            "nvda_ai",
            "nvda_news",
            "mu_ai",
            "mu_news",
            "zec_ai",
            "zec_news",
            "fng"
        ]
    );
    assert!(desc.check().is_ok(), "{:?}", desc.check());
}

// --- v0.2: crypto, swings, crowding, momentum only ---

/// Saturday 2026-12-05, 12:00 UTC.
const SATURDAY: u64 = 1_796_472_000_000;

fn zec_settings(extra: &str) -> String {
    settings("zec").replace(
        r#""cooldown_secs": 3600"#,
        &format!(r#""cooldown_secs": 3600, "vol_window_secs": 300, "vol_pull_bps": "150", "vol_cooldown_secs": 600, "greed_max": "80", "funding_max_bps": "5"{extra}"#),
    )
}

fn zec_sim(extra: &str, now_ms: u64) -> SimHost<NewsRegime> {
    let strategy = NewsRegime::from_settings(&zec_settings(extra)).unwrap();
    SimHost::new(strategy, Market::new("ZEC-USD", "899.9", "900.1", now_ms))
}

fn cancels(sent: &[Intent]) -> usize {
    sent.iter()
        .filter(|i| matches!(i, Intent::On { intent: ExchangeIntent::Cancel(_), .. }))
        .count()
}

#[test]
fn zcash_never_closes_and_old_settings_still_load() {
    assert!(hours::is_open(Asset::Zec, SATURDAY));
    assert!(!hours::is_open(Asset::Mu, SATURDAY));
    // The v0.1 settings, without any v0.2 field, still load with every new switch off.
    let old = NewsRegime::from_settings(&settings("gold")).unwrap();
    assert!(old.settings.quote);
    assert_eq!(old.settings.vol_pull_bps, Decimal::ZERO);
    assert_eq!(old.settings.greed_max, Decimal::ONE_HUNDRED);
}

#[test]
fn zcash_quotes_tight_on_a_weekend() {
    let mut sim = zec_sim("", SATURDAY);
    let sent = sim.start().unwrap();
    assert_eq!(placed(&sent).len(), 2);
    assert_eq!(sim.strategy.regime(), Regime::Maker);
}

#[test]
fn a_sharp_swing_pulls_the_quotes_until_the_cooldown_ends() {
    let mut sim = zec_sim("", SATURDAY);
    sim.start().unwrap();
    // 2% up within a minute: past the 150 bps swing.
    sim.market.now_ms = SATURDAY.saturating_add(60_000);
    sim.market.set_book(Some(book("917.9", "918.1", "10")));
    let sent = sim.send(&on_bullet("ZEC-USD", MarketEvent::Book));
    assert_eq!(cancels(&sent), 2);
    assert!(placed(&sent).is_empty());
    assert_eq!(sim.strategy.regime(), Regime::Standby);
    assert!(sim.strategy.report().volatile);
    // Still pulled 5 minutes later; quoting again once the 10-minute cooldown has passed.
    sim.market.now_ms = SATURDAY.saturating_add(360_000);
    let sent = sim.send(&Event::Tick);
    assert!(placed(&sent).is_empty());
    sim.market.now_ms = SATURDAY.saturating_add(720_000);
    sim.send(&Event::Tick);
    assert_eq!(sim.strategy.regime(), Regime::Maker);
}

#[test]
fn a_neutral_fear_and_greed_lets_a_crypto_long_through() {
    let mut sim = zec_sim("", SATURDAY);
    sim.market.signals = vec![signal("zec_ai", "0.9", false), signal("fng", "50", false)];
    sim.start().unwrap();
    assert_eq!(sim.strategy.regime(), Regime::Long);
}

#[test]
fn extreme_greed_blocks_a_crypto_long() {
    let mut sim = zec_sim("", SATURDAY);
    sim.market.signals = vec![signal("zec_ai", "0.9", false), signal("fng", "85", false)];
    let sent = sim.start().unwrap();
    assert!(placed(&sent).iter().all(|o| o.order_type == OrderType::PostOnly));
    assert_eq!(sim.strategy.regime(), Regime::Maker);
    assert!(sim.strategy.report().crowded_long);
}

#[test]
fn high_funding_blocks_a_long() {
    let mut sim = zec_sim("", SATURDAY);
    sim.market.main_mut().unwrap().funding_rate = Some(d("0.0006"));
    sim.market.signals = vec![signal("zec_ai", "0.9", false)];
    sim.start().unwrap();
    assert_eq!(sim.strategy.regime(), Regime::Maker);
    assert!(sim.strategy.report().crowded_long);
}

#[test]
fn momentum_only_places_nothing_without_news() {
    let mut sim = zec_sim(r#", "quote": false"#, SATURDAY);
    let sent = sim.start().unwrap();
    assert!(placed(&sent).is_empty());
    assert_eq!(sim.strategy.regime(), Regime::Standby);
    sim.market.signals = vec![signal("zec_ai", "0.9", false)];
    let sent = sim.send(&Event::Signal("zec_ai".into()));
    assert_eq!(placed(&sent)[0].order_type, OrderType::Market);
    assert_eq!(sim.strategy.regime(), Regime::Long);
}

#[test]
fn a_halt_pauses_a_momentum_long_without_ending_it() {
    let mut sim = zec_sim("", SATURDAY);
    sim.market.signals = vec![signal("zec_ai", "0.8", false)];
    let sent = sim.start().unwrap();
    let buy = placed(&sent)[0].clone();
    sim.send(&fill_of(&buy));
    // The bot's fast-market stop pulls the order path for a moment: idle.
    sim.market.bullet_mut().unwrap().path_stop = Some("fast market".into());
    sim.send(&Event::Tick);
    assert_eq!(sim.strategy.regime(), Regime::Idle);
    // Back, with the price a little under its trend: the long is still held, nothing is sold.
    sim.market.bullet_mut().unwrap().path_stop = None;
    sim.market.set_book(Some(book("898.9", "899.1", "10")));
    let sent = sim.send(&on_bullet("ZEC-USD", MarketEvent::Book));
    assert!(placed(&sent).is_empty(), "{sent:?}");
    assert_eq!(sim.strategy.regime(), Regime::Long);
}

#[test]
fn the_stop_still_works_after_the_market_closes() {
    // Long on news while Nasdaq is open (MU, 3 December).
    let strategy = NewsRegime::from_settings(&settings("mu")).unwrap();
    let mut sim = SimHost::new(strategy, Market::new("MU-USD", "99.9", "100.1", THU_OPEN));
    sim.market.signals = vec![signal("mu_ai", "0.8", false)];
    let sent = sim.start().unwrap();
    let buy = placed(&sent)[0].clone();
    sim.send(&fill_of(&buy));
    sim.market.main_mut().unwrap().avg_entry = Some(d("100"));
    // Nasdaq closes: it holds the long and quotes wide.
    sim.market.now_ms = THU_EVENING;
    sim.send(&on_bullet("MU-USD", MarketEvent::Book));
    assert_eq!(sim.strategy.regime(), Regime::WideMaker);
    // Overnight the perp falls 3%, past the 2% stop: it closes now, not at the open.
    sim.market.set_book(Some(book("96.9", "97.1", "10")));
    let sent = sim.send(&on_bullet("MU-USD", MarketEvent::Book));
    let close = placed(&sent)
        .into_iter()
        .find(|o| o.order_type == OrderType::Market)
        .expect("a close")
        .clone();
    assert_eq!((close.side, close.quantity, close.reduce_only), (Side::Sell, d("4"), true));
    assert_eq!(sim.strategy.report().stops, 1);
    // It fires once, not on every book while the close is under way.
    sim.send(&on_bullet("MU-USD", MarketEvent::Book));
    assert_eq!(sim.strategy.report().stops, 1);
}

#[test]
fn the_stop_also_covers_a_position_built_by_quoting() {
    let mut sim = zec_sim("", SATURDAY);
    sim.start().unwrap();
    sim.market.main_mut().unwrap().position = d("3");
    sim.market.main_mut().unwrap().avg_entry = Some(d("900"));
    sim.market.set_book(Some(book("861.9", "862.1", "10")));
    sim.market.now_ms = SATURDAY.saturating_add(3_600_000);
    let sent = sim.send(&on_bullet("ZEC-USD", MarketEvent::Book));
    let close = placed(&sent)
        .into_iter()
        .find(|o| o.order_type == OrderType::Market)
        .expect("a close")
        .clone();
    assert_eq!((close.side, close.reduce_only), (Side::Sell, true));
}
