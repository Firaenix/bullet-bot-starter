use bb_strategy_sdk::testing::{Market, SimHost, book, d, fill_of, on_bullet, placed};
use bb_strategy_sdk::{Order, Trade};

use super::*;

const NOON: u64 = 1_794_398_400_000;
/// The one market `Market::new` puts on Bullet in these tests.
const SYM: &str = "BTC-USD";

fn book_event() -> Event {
    on_bullet(SYM, MarketEvent::Book)
}

fn strategy() -> ZecSkewMm {
    ZecSkewMm::from_settings(
        r#"{"spacing_bps": "20", "skew_bps": "0", "requote_bps": "20", "order_size": "0.01", "max_position": "0.02"}"#,
    )
    .unwrap()
}

/// 100 bps out, up to 40 bps of skew, re-priced at 10 bps: round numbers on a mid of 100.
fn skewed(position: &str) -> SimHost<ZecSkewMm> {
    let strategy = ZecSkewMm::from_settings(
        r#"{"spacing_bps": "100", "skew_bps": "40", "requote_bps": "10", "order_size": "0.1", "max_position": "1"}"#,
    )
    .unwrap();
    let mut market = Market::new("BTC-USD", "99", "101", NOON);
    market.main_mut().unwrap().position = d(position);
    SimHost::new(strategy, market)
}

fn sim() -> SimHost<ZecSkewMm> {
    SimHost::new(strategy(), Market::new("BTC-USD", "99", "101", NOON))
}

/// The venue's update that `order` ended with `status`.
fn ended(order: &NewOrder, status: OrderStatus) -> Event {
    on_bullet(SYM, MarketEvent::Order(listed(order, status)))
}

fn listed(order: &NewOrder, status: OrderStatus) -> Order {
    Order {
        id: "venue-1".into(),
        client_id: order.client_id.clone(),
        symbol: order.symbol.clone(),
        side: order.side,
        order_type: order.order_type,
        price: order.price,
        quantity: order.quantity,
        filled_quantity: Decimal::ZERO,
        status,
    }
}

fn cancels(intents: &[Intent]) -> Vec<&CancelOrder> {
    intents
        .iter()
        .filter_map(|i| match i {
            Intent::On { intent: ExchangeIntent::Cancel(c), .. } => Some(c),
            _ => None,
        })
        .collect()
}

#[test]
fn its_name_is_its_folders() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).file_name().unwrap();
    assert_eq!(folder.to_str(), Some(<ZecSkewMm as Describe>::NAME));
}

#[test]
fn it_quotes_both_sides_around_the_mid() {
    let mut sim = sim();
    let sent = sim.start().unwrap();
    let orders = placed(&sent);
    assert_eq!(orders.len(), 2);
    assert_eq!((orders[0].side, orders[0].price), (Side::Buy, d("99.8")));
    assert_eq!((orders[1].side, orders[1].price), (Side::Sell, d("100.2")));
}

#[test]
fn client_ids_begin_with_the_start_time_so_a_later_run_never_reuses_one() {
    let mut first = sim();
    let ids: Vec<_> =
        placed(&first.start().unwrap()).iter().map(|o| o.client_id.clone().unwrap()).collect();
    assert_eq!(ids, [format!("{NOON}-1"), format!("{NOON}-2")]);

    let later = NOON + 60_000;
    let mut second = SimHost::new(strategy(), Market::new("BTC-USD", "99", "101", later));
    let again = second.start().unwrap();
    assert_eq!(placed(&again)[0].client_id.as_deref(), Some(format!("{later}-1").as_str()));
}

#[test]
fn a_filled_side_is_placed_again_on_the_next_book() {
    let mut sim = sim();
    let sent = sim.start().unwrap();
    let buy = placed(&sent)[0].clone();
    sim.send(&fill_of(&buy));
    let again = sim.send(&book_event());
    assert_eq!(placed(&again).len(), 1);
    assert_eq!(placed(&again)[0].side, Side::Buy);
}

#[test]
fn a_partial_fill_keeps_the_side_until_the_rest_fills() {
    let mut sim = sim();
    let sent = sim.start().unwrap();
    let buy = placed(&sent)[0].clone();
    let Event::Market { event: MarketEvent::Fill(full), .. } = fill_of(&buy) else {
        unreachable!()
    };
    let half = Trade { quantity: d("0.005"), ..full };

    sim.send(&on_bullet(SYM, MarketEvent::Fill(half.clone())));
    assert_eq!(placed(&sim.send(&book_event())), Vec::<&NewOrder>::new(), "the rest still rests");

    sim.send(&on_bullet(SYM, MarketEvent::Fill(half)));
    assert_eq!(placed(&sim.send(&book_event())).len(), 1, "filled in full: placed again");
}

#[test]
fn an_order_the_mid_left_behind_is_cancelled_by_client_id_then_placed_again() {
    let mut sim = sim();
    let sent = sim.start().unwrap();
    let buy = placed(&sent)[0].clone();

    // The mid moves from 100 to 102, far more than a spacing.
    sim.market.set_book(Some(book("101", "103", "10")));
    let moved = sim.send(&book_event());
    let asked = cancels(&moved);
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0].order_id, "", "by client id");
    assert_eq!(asked[0].client_id, buy.client_id);
    assert_eq!(cancels(&sim.send(&book_event())), Vec::<&CancelOrder>::new(), "asked once");

    // The venue confirms the buy's cancel: a new buy at the new mid.
    let replaced = sim.send(&ended(&buy, OrderStatus::Cancelled));
    let orders = placed(&replaced);
    assert_eq!(orders.len(), 1);
    assert_eq!((orders[0].side, orders[0].price), (Side::Buy, d("101.796")));
}

#[test]
fn it_places_no_order_that_would_take_the_position_past_max_position() {
    let mut market = Market::new("BTC-USD", "99", "101", NOON);
    market.main_mut().unwrap().position = d("0.02");
    let mut sim = SimHost::new(strategy(), market);
    let sent = sim.start().unwrap();
    let orders = placed(&sent);
    assert_eq!(orders.len(), 1);
    assert_eq!(orders[0].side, Side::Sell, "only the side that brings it back");
}

#[test]
fn an_unknown_placement_holds_its_side_until_a_fresh_read_omits_it() {
    let mut sim = sim();
    let sent = sim.start().unwrap();
    let buy = placed(&sent)[0].clone();
    let intent = Intent::on(BULLET, ExchangeIntent::Place(buy.clone()));
    sim.send(&Event::Unknown { intent, error: "timeout".into() });
    assert_eq!(placed(&sim.send(&book_event())), Vec::<&NewOrder>::new(), "may rest: held");

    // A read that began too soon after the place decides nothing.
    let sell = placed(&sent)[1].clone();
    let bullet = sim.market.bullet_mut().unwrap();
    bullet.open_orders = Some(vec![listed(&sell, OrderStatus::Open)]);
    bullet.read_started_ms = Some(NOON + 1_000);
    assert_eq!(placed(&sim.send(&Event::Tick)), Vec::<&NewOrder>::new());

    // A later one omits the buy (it never landed) and lists the sell: only the buy is placed.
    sim.market.bullet_mut().unwrap().read_started_ms = Some(NOON + LIST_LAG_MS);
    let again = sim.send(&Event::Tick);
    assert_eq!(placed(&again).len(), 1);
    assert_eq!(placed(&again)[0].side, Side::Buy);
}

#[test]
fn it_waits_while_orders_are_stopped_and_cancels_all_at_stop() {
    let mut market = Market::new("BTC-USD", "99", "101", NOON);
    market.bullet_mut().unwrap().path_stop = Some("daily loss stop".into());
    let mut sim = SimHost::new(strategy(), market);
    assert_eq!(sim.start().unwrap(), Vec::new());
    assert_eq!(sim.stop(), vec![Intent::on(BULLET, ExchangeIntent::CancelAll(Some(SYM.into())))]);
}

#[test]
fn bad_settings_are_refused() {
    let bad = [
        r#"{"spacing_bps": "0", "skew_bps": "0", "requote_bps": "1", "order_size": "1", "max_position": "1"}"#,
        r#"{"spacing_bps": "20", "skew_bps": "0", "requote_bps": "10", "order_size": "1"}"#,
        r#"{"spacing_bps": "20", "skew_bps": "0", "requote_bps": "10", "order_size": "1", "max_position": "0.5"}"#,
        // A skew that reaches the spacing would put an order on, or across, the mid.
        r#"{"spacing_bps": "20", "skew_bps": "20", "requote_bps": "10", "order_size": "1", "max_position": "1"}"#,
        r#"{"spacing_bps": "20", "skew_bps": "-1", "requote_bps": "10", "order_size": "1", "max_position": "1"}"#,
        r#"{"spacing_bps": "20", "skew_bps": "0", "requote_bps": "0", "order_size": "1", "max_position": "1"}"#,
        r#"{"spacing_bps": "20", "skew_bps": "0", "requote_bps": "21", "order_size": "1", "max_position": "1"}"#,
    ];
    for settings in bad {
        assert!(ZecSkewMm::from_settings(settings).is_err(), "{settings}");
    }
}

#[test]
fn flat_it_quotes_the_plain_spacing_on_both_sides() {
    let orders = placed(&skewed("0").start().unwrap()).into_iter().cloned().collect::<Vec<_>>();
    assert_eq!((orders[0].side, orders[0].price), (Side::Buy, d("99")));
    assert_eq!((orders[1].side, orders[1].price), (Side::Sell, d("101")));
}

#[test]
fn long_the_buy_backs_away_and_the_sell_comes_closer() {
    // Half of max_position long: 20 of the 40 bps of skew. Buy 120 bps out, sell 80 bps out.
    let sent = skewed("0.5").start().unwrap();
    let orders = placed(&sent);
    assert_eq!((orders[0].side, orders[0].price), (Side::Buy, d("98.8")));
    assert_eq!((orders[1].side, orders[1].price), (Side::Sell, d("100.8")));
}

#[test]
fn short_the_sell_backs_away_and_the_buy_comes_closer() {
    let sent = skewed("-0.5").start().unwrap();
    let orders = placed(&sent);
    assert_eq!((orders[0].side, orders[0].price), (Side::Buy, d("99.2")));
    assert_eq!((orders[1].side, orders[1].price), (Side::Sell, d("101.2")));
}

#[test]
fn the_skew_stops_at_max_position() {
    // Three times max_position long (not a position it builds, but one it may inherit): the
    // skew is the full 40 bps, not 120.
    let sent = skewed("3").start().unwrap();
    let orders = placed(&sent);
    assert_eq!(orders.len(), 1, "no buy past max_position");
    assert_eq!((orders[0].side, orders[0].price), (Side::Sell, d("100.6")));
}

#[test]
fn an_order_is_kept_until_its_target_moves_requote_bps() {
    let mut sim = skewed("0");
    let sent = sim.start().unwrap();
    let buy = placed(&sent)[0].clone();

    // The mid drifts 5 bps (100 to 100.05): under the 10 bps threshold, nothing is cancelled.
    sim.market.set_book(Some(book("99.05", "101.05", "10")));
    assert_eq!(cancels(&sim.send(&book_event())), Vec::<&CancelOrder>::new());

    // 20 bps (100 to 100.2): the buy and the sell are both cancelled, by client id.
    sim.market.set_book(Some(book("99.2", "101.2", "10")));
    let moved = sim.send(&book_event());
    let asked = cancels(&moved);
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0].client_id, buy.client_id);
}

#[test]
fn a_fill_moves_the_skew_into_the_next_orders() {
    let mut sim = skewed("0");
    let sent = sim.start().unwrap();
    let buy = placed(&sent)[0].clone();
    sim.send(&fill_of(&buy));
    // A tenth long: 4 bps of skew, so the buy goes out to 104 bps (98.96) and rests there.
    let again = sim.send(&book_event());
    assert_eq!(placed(&again)[0].price, d("98.96"));
}
