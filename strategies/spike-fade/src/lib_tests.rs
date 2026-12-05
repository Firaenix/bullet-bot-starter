use bb_strategy_sdk::Order;
use bb_strategy_sdk::testing::{Market, SimHost, closed_candles, d, fill_of, on_bullet, placed};

use super::*;

const NOON: u64 = 1_794_398_400_000;
const SYM: &str = "ZEC-USD";

fn settings_json(cap: &str) -> String {
    format!(
        r#"{{"levels": 5, "anchor_bars": 4, "inner_bps": "70", "inner_k": "3",
            "spike_k_first": "8", "spike_k_step": "2", "spike_floor_bps": "40",
            "hold_min": 20, "vol_span": 240, "requote_bps": "5", "requote_frac": "0.05",
            "exit_cap_bps": "30", "order_usd": "10", "cap_usd": "{cap}"}}"#
    )
}

/// Started at noon with 40 past minutes alternating 100 and 100.1 (a 10 bps volatility), the
/// book 99.99 / 100.01.
fn sim_with(cap: &str) -> (SimHost<SpikeFade>, Vec<Intent>) {
    let strategy = SpikeFade::from_settings(&settings_json(cap)).unwrap();
    let mut sim = SimHost::new(strategy, Market::new(SYM, "99.99", "100.01", NOON));
    let closes: Vec<&str> = (0..40).map(|i| if i % 2 == 0 { "100" } else { "100.1" }).collect();
    sim.warm_up(Warmup::Loaded {
        candles: closed_candles(CandleInterval::M1, NOON, &closes),
        source: "test".into(),
        now_ms: NOON,
    });
    let sent = sim.start().unwrap();
    (sim, sent)
}

fn at(sim: &mut SimHost<SpikeFade>, ms: u64) -> Vec<Intent> {
    sim.market.now_ms = ms;
    sim.send(&on_bullet(SYM, MarketEvent::Book))
}

#[test]
fn its_name_is_its_folders() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).file_name().unwrap();
    assert_eq!(folder.to_str(), Some(<SpikeFade as Describe>::NAME));
}

#[test]
fn it_sets_a_ladder_under_the_recent_low_and_over_the_recent_high() {
    let (_, sent) = sim_with("100");
    let orders = placed(&sent);
    assert_eq!(orders.len(), 10);
    let bids: Vec<_> = orders.iter().filter(|o| o.side == Side::Buy).collect();
    let asks: Vec<_> = orders.iter().filter(|o| o.side == Side::Sell).collect();
    assert_eq!((bids.len(), asks.len()), (5, 5));
    // Inner levels 70 bps under the low (100) and over the high (100.1).
    assert_eq!(bids[0].price, d("99.3"));
    assert_eq!(asks[0].price, d("100.1") * d("1.007"));
    // Outer levels grow with the volatility (about 10 bps: 8x, 10x, ...).
    assert!(bids[1].price < d("99.25") && bids[4].price < bids[3].price);
    assert!(orders.iter().all(|o| o.order_type == OrderType::PostOnly && !o.reduce_only));
    // Ten dollars an order at a mid of 100.
    assert!(orders.iter().all(|o| o.quantity == d("0.1")));
}

#[test]
fn the_ladder_stops_at_the_dollar_cap() {
    let (_, sent) = sim_with("30");
    let orders = placed(&sent);
    assert_eq!(orders.iter().filter(|o| o.side == Side::Buy).count(), 3);
    assert_eq!(orders.iter().filter(|o| o.side == Side::Sell).count(), 3);
}

#[test]
fn a_filled_level_comes_back_only_at_the_next_minute() {
    let (mut sim, sent) = sim_with("100");
    let bid = placed(&sent).into_iter().find(|o| o.side == Side::Buy).unwrap().clone();
    sim.market.now_ms = NOON + 10_000;
    sim.send(&fill_of(&bid));
    let same_minute = at(&mut sim, NOON + 20_000);
    assert!(placed(&same_minute).is_empty());
    let next = at(&mut sim, NOON + 60_000);
    assert!(placed(&next).iter().any(|o| o.side == Side::Buy && o.price == bid.price));
}

#[test]
fn it_closes_the_position_after_the_hold() {
    let (mut sim, sent) = sim_with("100");
    let bid = placed(&sent).into_iter().find(|o| o.side == Side::Buy).unwrap().clone();
    sim.market.now_ms = NOON + 10_000;
    sim.send(&fill_of(&bid));
    // 19 minutes on: still held.
    let early = at(&mut sim, NOON + 19 * 60_000);
    assert!(!placed(&early).iter().any(|o| o.order_type == OrderType::Market));
    // 20 minutes after the fill: a reduce-only IOC sells it all, at most 30 bps under the bid.
    let due = at(&mut sim, NOON + 21 * 60_000);
    let exit: Vec<_> =
        placed(&due).into_iter().filter(|o| o.order_type == OrderType::Market).collect();
    assert_eq!(exit.len(), 1);
    assert_eq!((exit[0].side, exit[0].quantity, exit[0].reduce_only), (Side::Sell, d("0.1"), true));
    assert_eq!(exit[0].price, d("99.99") * d("0.997"));
    // Not sent again while it is in flight; sent again if the position is still there after.
    sim.market.now_ms = NOON + 21 * 60_000 + 10_000;
    assert!(!placed(&sim.send(&Event::Tick)).iter().any(|o| o.order_type == OrderType::Market));
    sim.market.now_ms = NOON + 21 * 60_000 + 40_000;
    assert!(placed(&sim.send(&Event::Tick)).iter().any(|o| o.order_type == OrderType::Market));
}

#[test]
fn a_level_whose_target_moved_is_cancelled_then_placed_again_when_gone() {
    let (mut sim, sent) = sim_with("100");
    let bid = placed(&sent).into_iter().find(|o| o.side == Side::Buy).unwrap().clone();
    // The price falls 1%: the anchors drop over the next closes.
    sim.market.set_book(Some(bb_strategy_sdk::testing::book("98.99", "99.01", "10")));
    let mut cancelled = Vec::new();
    for m in 1..=5 {
        let out = at(&mut sim, NOON + m * 60_000);
        cancelled.extend(out.iter().filter_map(|i| match i {
            Intent::On { intent: ExchangeIntent::Cancel(c), .. } => c.client_id.clone(),
            _ => None,
        }));
    }
    assert!(cancelled.contains(bid.client_id.as_ref().unwrap()));
    let gone = Order {
        id: "v1".into(),
        client_id: bid.client_id.clone(),
        symbol: SYM.into(),
        side: Side::Buy,
        order_type: OrderType::PostOnly,
        price: bid.price,
        quantity: bid.quantity,
        filled_quantity: Decimal::ZERO,
        status: OrderStatus::Cancelled,
    };
    let back = sim.send(&on_bullet(SYM, MarketEvent::Order(gone)));
    assert!(placed(&back).iter().any(|o| o.side == Side::Buy && o.price < bid.price));
}

#[test]
fn it_waits_while_the_bot_stops_orders() {
    let strategy = SpikeFade::from_settings(&settings_json("100")).unwrap();
    let mut market = Market::new(SYM, "99.99", "100.01", NOON);
    market.bullet_mut().unwrap().path_stop = Some("daily loss stop".into());
    let mut sim = SimHost::new(strategy, market);
    let closes: Vec<&str> = (0..40).map(|i| if i % 2 == 0 { "100" } else { "100.1" }).collect();
    sim.warm_up(Warmup::Loaded {
        candles: closed_candles(CandleInterval::M1, NOON, &closes),
        source: "test".into(),
        now_ms: NOON,
    });
    assert!(placed(&sim.start().unwrap()).is_empty());
}

#[test]
fn it_refuses_settings_it_cannot_run() {
    let bad = settings_json("5"); // cap under one order
    assert!(SpikeFade::from_settings(&bad).is_err());
    assert!(
        SpikeFade::from_settings(&settings_json("100").replace("\"levels\": 5", "\"levels\": 0"))
            .is_err()
    );
}

#[test]
fn its_descriptor_checks() {
    SpikeFade::describe().check().unwrap();
}

mod markets {
    use std::sync::Arc;

    use bb_strategy_sdk::testing::{book, exchange, market};

    use super::*;

    const HYPE: &str = "HYPE-USD";

    fn settings(extra: &str) -> String {
        settings_json("100").replacen('}', &format!("{extra}}}"), 1)
    }

    /// ZEC (warmed by the past bars), HYPE and BTC at noon.
    fn sim(extra: &str) -> (SimHost<SpikeFade>, Result<Vec<Intent>, StrategyError>) {
        let strategy = SpikeFade::from_settings(&settings(extra)).unwrap();
        let mut sim = SimHost::new(
            strategy,
            Market::of(
                NOON,
                vec![exchange(
                    BULLET,
                    vec![
                        market(SYM, "99.99", "100.01"),
                        market(HYPE, "49.99", "50.01"),
                        market(REFERENCE, "99999", "100001"),
                    ],
                )],
            ),
        );
        let closes: Vec<&str> = (0..40).map(|i| if i % 2 == 0 { "100" } else { "100.1" }).collect();
        sim.warm_up(Warmup::Loaded {
            candles: closed_candles(CandleInterval::M1, NOON, &closes),
            source: "test".into(),
            now_ms: NOON,
        });
        let started = sim.start();
        (sim, started)
    }

    fn set(sim: &mut SimHost<SpikeFade>, symbol: &str, bid: &str, ask: &str) {
        sim.market.market_mut(BULLET, symbol).unwrap().book = Some(Arc::new(book(bid, ask, "10")));
    }

    /// One minute on: HYPE's and BTC's books, then ZEC's, which closes its bar and quotes.
    fn minute(
        sim: &mut SimHost<SpikeFade>,
        m: u64,
        hype: (&str, &str),
        btc: (&str, &str),
    ) -> Vec<Intent> {
        sim.market.now_ms = NOON + m * 60_000;
        set(sim, HYPE, hype.0, hype.1);
        set(sim, REFERENCE, btc.0, btc.1);
        let mut out = sim.send(&on_bullet(REFERENCE, MarketEvent::Book));
        out.extend(sim.send(&on_bullet(HYPE, MarketEvent::Book)));
        out.extend(sim.send(&on_bullet(SYM, MarketEvent::Book)));
        out
    }

    #[test]
    fn one_instance_quotes_each_market_and_never_btc() {
        let (mut sim, started) = sim("");
        let orders = placed(started.as_ref().unwrap());
        // ZEC is warm at start; HYPE quotes once its own volatility has its seed moves.
        assert_eq!(orders.iter().filter(|o| o.symbol == SYM).count(), 10);
        assert!(orders.iter().all(|o| o.symbol != REFERENCE));
        let mut hype = Vec::new();
        for m in 1..=u64::from(signal::SEED_MOVES) + 2 {
            let (b, a) = if m % 2 == 0 { ("49.99", "50.01") } else { ("50.04", "50.06") };
            hype.extend(minute(&mut sim, m, (b, a), ("99999", "100001")));
        }
        let placed_hype: Vec<_> = placed(&hype).into_iter().filter(|o| o.symbol == HYPE).collect();
        assert_eq!(placed_hype.len(), 10);
        assert!(placed(&hype).iter().all(|o| o.symbol != REFERENCE));
        // $10 orders at HYPE's $50.
        assert!(placed_hype.iter().all(|o| o.quantity > d("0.199") && o.quantity <= d("0.2")));
        assert!(sim.strategy.report().headline().starts_with("2 markets"));
    }

    #[test]
    fn a_btc_move_pauses_new_positions_on_every_market() {
        let (mut sim, started) =
            sim(r#", "btc_pause_pct": "1", "btc_window_min": 2, "btc_pause_min": 30"#);
        assert_eq!(
            placed(started.as_ref().unwrap()).iter().filter(|o| o.symbol == SYM).count(),
            10
        );
        // BTC rises 2% over two minutes; ZEC's next close then cancels its ladder and places none.
        minute(&mut sim, 1, ("49.99", "50.01"), ("100999", "101001"));
        let out = minute(&mut sim, 2, ("49.99", "50.01"), ("101999", "102001"));
        let out = [out, minute(&mut sim, 3, ("49.99", "50.01"), ("101999", "102001"))].concat();
        let cancels = out.iter().filter(|i| matches!(i, Intent::On { intent: ExchangeIntent::Cancel(c), .. } if c.symbol == SYM)).count();
        assert!(cancels > 0);
        assert!(placed(&out).iter().all(|o| o.symbol != SYM));
        assert_eq!(sim.strategy.report().pauses, 1);
        // The venue's read confirms the cancels; thirty minutes on, the pause is over and ZEC quotes again.
        sim.market.now_ms = NOON + 39 * 60_000;
        let bullet = sim.market.bullet_mut().unwrap();
        bullet.open_orders = Some(Vec::new());
        bullet.read_started_ms = Some(NOON + 39 * 60_000);
        let later = sim.send(&Event::Tick);
        assert!(placed(&later).iter().any(|o| o.symbol == SYM));
    }

    #[test]
    fn the_btc_pause_needs_btc_among_the_markets() {
        let strategy = SpikeFade::from_settings(&settings(r#", "btc_pause_pct": "1""#)).unwrap();
        let mut sim = SimHost::new(strategy, Market::new(SYM, "99.99", "100.01", NOON));
        assert!(sim.start().is_err());
    }

    #[test]
    fn only_btc_is_not_enough_to_trade() {
        let strategy = SpikeFade::from_settings(&settings_json("100")).unwrap();
        let mut sim = SimHost::new(strategy, Market::new(REFERENCE, "99999", "100001", NOON));
        assert!(sim.start().is_err());
    }
}

mod crashes {
    use bb_strategy_sdk::testing::book;

    use super::*;

    fn sim(cap: &str) -> SimHost<SpikeFade> {
        let strategy = SpikeFade::from_settings(&settings_json(cap)).unwrap();
        let mut sim = SimHost::new(strategy, Market::new(SYM, "99.99", "100.01", NOON));
        let closes: Vec<&str> = (0..40).map(|i| if i % 2 == 0 { "100" } else { "100.1" }).collect();
        sim.warm_up(Warmup::Loaded {
            candles: closed_candles(CandleInterval::M1, NOON, &closes),
            source: "test".into(),
            now_ms: NOON,
        });
        sim.start().unwrap();
        sim
    }

    fn at_price(sim: &mut SimHost<SpikeFade>, m: u64, bid: &str, ask: &str) -> Vec<Intent> {
        sim.market.set_book(Some(book(bid, ask, "10")));
        sim.market.now_ms = NOON + m * 60_000;
        sim.send(&on_bullet(SYM, MarketEvent::Book))
    }

    #[test]
    fn a_crash_pauses_new_positions_on_that_market() {
        let mut sim = sim("100");
        // 8% down over the next minutes: no new ladder goes out once the move is seen.
        at_price(&mut sim, 1, "97.99", "98.01");
        at_price(&mut sim, 2, "94.99", "95.01");
        let out = at_price(&mut sim, 3, "91.99", "92.01");
        assert!(placed(&out).is_empty(), "{:?}", placed(&out));
        assert_eq!(sim.strategy.report().markets[0].crash_pauses, 1);
    }

    #[test]
    fn a_long_bought_higher_counts_at_its_cost_against_the_cap() {
        // ZEC has halved: past bars around 50, a long of 0.3 bought at 100 ($30, the cap).
        let strategy = SpikeFade::from_settings(&settings_json("30")).unwrap();
        let mut sim = SimHost::new(strategy, Market::new(SYM, "49.99", "50.01", NOON));
        sim.market.main_mut().unwrap().position = d("0.3");
        sim.market.main_mut().unwrap().avg_entry = Some(d("100"));
        let closes: Vec<&str> = (0..40).map(|i| if i % 2 == 0 { "50" } else { "50.05" }).collect();
        sim.warm_up(Warmup::Loaded {
            candles: closed_candles(CandleInterval::M1, NOON, &closes),
            source: "test".into(),
            now_ms: NOON,
        });
        let out = sim.start().unwrap();
        // Valued at today's price it is $15, room for a buy; at its cost it is full: sells only.
        assert!(placed(&out).iter().any(|o| o.side == Side::Sell));
        assert!(placed(&out).iter().all(|o| o.side == Side::Sell), "{:?}", placed(&out));
    }
}
