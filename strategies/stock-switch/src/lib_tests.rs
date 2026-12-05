#![expect(clippy::arithmetic_side_effects, reason = "test clock arithmetic on small values")]

use bb_strategy_sdk::SignalValue;
use bb_strategy_sdk::testing::{Market, SimHost, d, exchange, fill_of, market, on_bullet, placed};

use super::calendar::{Exchange, Zone, days_of};
use super::*;

/// Unix ms of a UTC time.
fn utc(y: i64, m: i64, day: i64, h: i64, mi: i64) -> u64 {
    let min = days_of(y, m, day) * 1_440 + h * 60 + mi;
    u64::try_from(min * 60_000).unwrap()
}

// --- the calendar ---

#[test]
fn new_york_follows_us_daylight_saving() {
    let ny = Zone::named("America/New_York").unwrap();
    let at = |ms: u64| ny.offset_min(i64::try_from(ms / 60_000).unwrap());
    assert_eq!(at(utc(2026, 12, 3, 15, 0)), -300, "EST in December");
    assert_eq!(at(utc(2026, 7, 1, 15, 0)), -240, "EDT in July");
    assert_eq!(at(utc(2026, 3, 8, 6, 59)), -300, "before 02:00 EST on 8 March");
    assert_eq!(at(utc(2026, 3, 8, 7, 0)), -240, "from 02:00 EST on 8 March");
    assert_eq!(at(utc(2026, 11, 1, 5, 59)), -240, "before 02:00 EDT on 1 November");
    assert_eq!(at(utc(2026, 11, 1, 6, 0)), -300, "from 02:00 EDT on 1 November");
}

#[test]
fn europe_and_australia_have_their_own_rules() {
    let london = Zone::named("Europe/London").unwrap();
    let at = |z: Zone, ms: u64| z.offset_min(i64::try_from(ms / 60_000).unwrap());
    assert_eq!(at(london, utc(2027, 3, 28, 0, 59)), 0);
    assert_eq!(at(london, utc(2027, 3, 28, 1, 0)), 60, "BST from the last Sunday of March");
    assert_eq!(at(london, utc(2027, 10, 31, 1, 0)), 0, "GMT from the last Sunday of October");
    let sydney = Zone::named("Australia/Sydney").unwrap();
    assert_eq!(at(sydney, utc(2027, 1, 15, 0, 0)), 660, "AEDT in January");
    assert_eq!(at(sydney, utc(2027, 6, 15, 0, 0)), 600, "AEST in June");
    let seoul = Zone::named("Asia/Seoul").unwrap();
    assert_eq!(at(seoul, utc(2027, 6, 15, 0, 0)), 540, "Seoul has no daylight saving");
}

#[test]
fn each_exchange_opens_on_its_own_clock() {
    let nasdaq = Exchange::preset("XNAS").unwrap();
    let krx = Exchange::preset("XKRX").unwrap();
    // Thursday 3 December 2026.
    assert!(!nasdaq.session(utc(2026, 12, 3, 14, 29)).open, "09:29 New York");
    assert!(nasdaq.session(utc(2026, 12, 3, 14, 30)).open, "09:30 New York");
    assert!(!nasdaq.session(utc(2026, 12, 3, 21, 0)).open, "16:00 New York");
    assert!(krx.session(utc(2026, 12, 3, 0, 0)).open, "09:00 Seoul");
    assert!(!krx.session(utc(2026, 12, 3, 6, 30)).open, "15:30 Seoul");
    assert!(!krx.session(utc(2026, 12, 3, 14, 30)).open, "23:30 Seoul, while New York opens");
    let s = nasdaq.session(utc(2026, 12, 3, 20, 50));
    assert_eq!((s.since_open, s.to_close), (380, 10));
    assert!(!nasdaq.session(utc(2026, 12, 5, 15, 0)).open, "Saturday");
}

#[test]
fn holidays_and_early_closes_are_known() {
    let nasdaq = Exchange::preset("XNAS").unwrap();
    let thanksgiving = nasdaq.session(utc(2026, 11, 26, 15, 0));
    assert!(!thanksgiving.open && thanksgiving.holiday);
    let friday = nasdaq.session(utc(2026, 11, 27, 17, 30));
    assert!(friday.open && friday.to_close == 30, "12:30, early close at 13:00");
    assert!(!nasdaq.session(utc(2026, 11, 27, 18, 0)).open, "13:00: closed early");
    assert!(!nasdaq.session(utc(2026, 12, 25, 15, 0)).open, "Christmas");
    let krx = Exchange::preset("XKRX").unwrap();
    assert!(!krx.session(utc(2026, 12, 31, 1, 0)).open, "KRX year-end holiday");
    assert!(!krx.session(utc(2027, 9, 15, 1, 0)).open, "Chuseok 2027");
}

#[test]
fn markets_take_codes_or_zones_and_extra_holidays() {
    let mut m =
        calendar::parse_markets("NVDA-USD=XNAS; foo-usd=Europe/London 08:00-16:30").unwrap();
    assert_eq!(m["NVDA-USD"].code, "XNAS");
    assert_eq!(m["FOO-USD"].open_min, 480);
    // 08:30 BST on Monday 7 June 2027 is 07:30 UTC.
    assert!(m["FOO-USD"].session(utc(2027, 6, 7, 7, 30)).open);
    calendar::add_holidays(&mut m, "FOO-USD=2027-06-07; XNAS=2027-06-08").unwrap();
    assert!(!m["FOO-USD"].session(utc(2027, 6, 7, 7, 30)).open);
    assert!(!m["NVDA-USD"].session(utc(2027, 6, 8, 15, 0)).open);
    assert!(calendar::parse_markets("X-USD=Mars/Olympus 09:00-10:00").is_err());
    assert!(calendar::parse_markets("X-USD=XNOPE").is_err());
    assert!(calendar::parse_markets("X-USD=Europe/London 16:00-08:00").is_err());
}

// --- the strategy ---

const NVDA: &str = "NVDA-USD";
const HYNIX: &str = "SKHYNIX-USD";

fn signal(name: &str, value: &str) -> SignalValue {
    SignalValue {
        name: name.into(),
        value: d(value),
        event_at_ms: 0,
        observed_at_ms: 0,
        stale: false,
    }
}

fn sim(settings: &str, now: u64) -> SimHost<StockSwitch> {
    let strategy = StockSwitch::from_settings(settings).unwrap();
    let markets = vec![market(NVDA, "99.95", "100.05"), market(HYNIX, "499.9", "500.1")];
    SimHost::new(strategy, Market::of(now, vec![exchange(BULLET, markets)]))
}

fn set_mid(sim: &mut SimHost<StockSwitch>, symbol: &str, bid: &str, ask: &str) {
    let m = sim.market.market_mut(BULLET, symbol).unwrap();
    m.book = market(symbol, bid, ask).book;
}

fn at(sim: &mut SimHost<StockSwitch>, now: u64) -> Vec<Intent> {
    sim.market.now_ms = now;
    sim.send(&Event::Tick)
}

fn on(sent: &[Intent], symbol: &str) -> Vec<NewOrder> {
    placed(sent).into_iter().filter(|o| o.symbol == symbol).cloned().collect()
}

/// Wednesday's close at 100, then Thursday's open: NVDA at `open_bid` / `open_ask`.
fn to_thursday_open(sim: &mut SimHost<StockSwitch>, open_bid: &str, open_ask: &str) -> Vec<Intent> {
    sim.start().unwrap();
    at(sim, utc(2026, 12, 2, 20, 55));
    at(sim, utc(2026, 12, 2, 21, 5));
    set_mid(sim, NVDA, open_bid, open_ask);
    at(sim, utc(2026, 12, 3, 14, 31))
}

#[test]
fn good_news_with_a_gap_up_buys_at_the_open() {
    let mut sim = sim("{}", utc(2026, 12, 2, 20, 0));
    sim.market.signals = vec![signal("nvda_ai", "0.6")];
    let sent = to_thursday_open(&mut sim, "100.95", "101.05");
    let buy = on(&sent, NVDA);
    assert_eq!(buy.len(), 1, "{buy:?}");
    assert_eq!(
        (buy[0].side, buy[0].order_type, buy[0].reduce_only),
        (Side::Buy, OrderType::Market, false)
    );
    assert!(buy[0].quantity * d("101") <= d("40.01"));
    assert_eq!(sim.strategy.state_of(NVDA), Some(State::Long));
    let gap = sim.strategy.report().of(NVDA).unwrap().gap_pct.unwrap();
    assert_eq!(gap.round_dp(1), d("1.0"));
}

#[test]
fn news_without_a_matching_gap_stands_aside() {
    // Good news, but the stock opened down.
    let mut sim = sim("{}", utc(2026, 12, 2, 20, 0));
    sim.market.signals = vec![signal("nvda_ai", "0.6")];
    assert!(on(&to_thursday_open(&mut sim, "98.95", "99.05"), NVDA).is_empty());
    assert_eq!(sim.strategy.state_of(NVDA), Some(State::Waiting));
    // Earnings: the prompt answers 0.
    let mut sim2 = self::sim("{}", utc(2026, 12, 2, 20, 0));
    sim2.market.signals = vec![signal("nvda_ai", "0")];
    assert!(on(&to_thursday_open(&mut sim2, "101.95", "102.05"), NVDA).is_empty());
}

#[test]
fn bad_news_with_a_gap_down_shorts_unless_the_market_is_risk_on() {
    let mut sim = sim("{}", utc(2026, 12, 2, 20, 0));
    sim.market.signals = vec![signal("nvda_ai", "-0.7")];
    let short = on(&to_thursday_open(&mut sim, "97.95", "98.05"), NVDA);
    assert_eq!(short.len(), 1);
    assert_eq!(short[0].side, Side::Sell);
    let mut sim2 = self::sim("{}", utc(2026, 12, 2, 20, 0));
    sim2.market.signals = vec![signal("nvda_ai", "-0.7"), signal(MACRO, "0.6")];
    assert!(on(&to_thursday_open(&mut sim2, "97.95", "98.05"), NVDA).is_empty());
}

#[test]
fn a_risk_off_market_blocks_longs() {
    let mut sim = sim("{}", utc(2026, 12, 2, 20, 0));
    sim.market.signals = vec![signal("nvda_ai", "0.8"), signal(MACRO, "-0.6")];
    assert!(on(&to_thursday_open(&mut sim, "101.95", "102.05"), NVDA).is_empty());
}

#[test]
fn a_long_closes_before_the_close_on_fading_news_or_the_stop() {
    for case in ["close", "fade", "stop"] {
        let mut sim = sim("{}", utc(2026, 12, 2, 20, 0));
        sim.market.signals = vec![signal("nvda_ai", "0.6")];
        let buy = on(&to_thursday_open(&mut sim, "100.95", "101.05"), NVDA).remove(0);
        sim.send(&fill_of(&buy));
        sim.market.market_mut(BULLET, NVDA).unwrap().avg_entry = Some(d("101"));
        assert!(on(&at(&mut sim, utc(2026, 12, 3, 16, 0)), NVDA).is_empty(), "{case}: held");
        let when = match case {
            "close" => utc(2026, 12, 3, 20, 55),
            "fade" => {
                sim.market.signals = vec![signal("nvda_ai", "0.05")];
                utc(2026, 12, 3, 17, 0)
            }
            _ => {
                set_mid(&mut sim, NVDA, "98.75", "98.85");
                utc(2026, 12, 3, 17, 0)
            }
        };
        let sell = on(&at(&mut sim, when), NVDA);
        assert_eq!(sell.len(), 1, "{case}");
        assert!(sell[0].reduce_only && sell[0].side == Side::Sell, "{case}");
        assert_eq!(sell[0].quantity, buy.quantity, "{case}");
        sim.send(&fill_of(&sell[0]));
        // One entry a session: still good news, no second buy.
        sim.market.signals = vec![signal("nvda_ai", "0.9")];
        assert!(on(&at(&mut sim, utc(2026, 12, 3, 17, 5)), NVDA).is_empty(), "{case}: once");
    }
}

#[test]
fn the_entry_window_and_the_first_session_without_a_close_wait() {
    let mut sim = sim(r#"{"entry_window_min": 30}"#, utc(2026, 12, 2, 20, 0));
    sim.market.signals = vec![signal("nvda_ai", "0.6")];
    sim.start().unwrap();
    // Started mid-session: no close seen yet, so no gap: done for today.
    assert_eq!(sim.strategy.state_of(NVDA), Some(State::Done));
    at(&mut sim, utc(2026, 12, 2, 21, 5));
    set_mid(&mut sim, NVDA, "101.95", "102.05");
    // 45 minutes after Thursday's open: past the window.
    assert!(on(&at(&mut sim, utc(2026, 12, 3, 15, 15)), NVDA).is_empty());
    assert_eq!(sim.strategy.state_of(NVDA), Some(State::Done));
}

#[test]
fn sk_hynix_trades_on_seoul_time_while_new_york_sleeps() {
    let mut sim = sim("{}", utc(2026, 12, 2, 10, 0));
    sim.market.signals = vec![signal("skhynix_ai", "0.7")];
    sim.start().unwrap();
    // 19:00 Seoul Wednesday (closed): the first mid stands in for the close.
    set_mid(&mut sim, HYNIX, "509.9", "510.1");
    // 09:05 Seoul Thursday is 00:05 UTC: KRX open, Nasdaq closed.
    let sent = at(&mut sim, utc(2026, 12, 3, 0, 5));
    assert_eq!(on(&sent, HYNIX).len(), 1, "{sent:?}");
    assert_eq!(sim.strategy.state_of(NVDA), Some(State::Closed));
    assert_eq!(sim.strategy.state_of(HYNIX), Some(State::Long));
}

#[test]
fn a_position_left_while_closed_is_closed() {
    let mut sim = sim("{}", utc(2026, 12, 5, 12, 0));
    sim.market.market_mut(BULLET, NVDA).unwrap().position = d("0.4");
    let sent = sim.start().unwrap();
    let close = on(&sent, NVDA);
    assert_eq!(close.len(), 1);
    assert!(close[0].reduce_only && close[0].side == Side::Sell);
}

#[test]
fn markets_need_a_signal_and_an_exchange() {
    let strategy = StockSwitch::from_settings("{}").unwrap();
    let mut sim = SimHost::new(
        strategy,
        Market::of(0, vec![exchange(BULLET, vec![market("AAPL-USD", "99", "101")])]),
    );
    assert!(sim.start().unwrap_err().0.contains("no news signal"));
    let strategy = StockSwitch::from_settings(r#"{"markets": "NVDA-USD=XNAS"}"#).unwrap();
    let mut sim = SimHost::new(
        strategy,
        Market::of(0, vec![exchange(BULLET, vec![market("MU-USD", "99", "101")])]),
    );
    assert!(sim.start().unwrap_err().0.contains("give MU-USD its exchange"));
    assert!(StockSwitch::from_settings(r#"{"markets": "MU-USD=XNOPE"}"#).is_err());
}

#[test]
fn it_declares_its_signals_and_valid_settings() {
    let desc = StockSwitch::describe();
    let names: Vec<_> = desc.signals.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["nvda_ai", "mu_ai", "tsla_ai", "skhynix_ai", "sndk_ai", "stocks_macro"]);
    assert!(desc.check().is_ok(), "{:?}", desc.check());
    let sim = sim("{}", 0);
    assert!(sim.strategy.report().markets.is_empty());
    let _ = on_bullet(NVDA, MarketEvent::Book);
}
