use bb_strategy_sdk::testing::d;

use super::*;

fn shape() -> Shape {
    Shape {
        levels: 5,
        inner_bps: d("70"),
        inner_k: d("3"),
        spike_k_first: d("8"),
        spike_k_step: d("2"),
        spike_floor_bps: d("40"),
    }
}

/// Bars seeded with `SEED_MOVES` moves of 10 bps, alternating up and down around 100.
fn seeded() -> Bars {
    let mut bars = Bars::new(4, 240);
    bars.push_close(d("100"));
    for i in 0..SEED_MOVES {
        bars.push_close(if i % 2 == 0 { d("100.1") } else { d("100") });
    }
    bars
}

#[test]
fn the_volatility_waits_for_its_seed_moves_then_averages_them() {
    let mut bars = Bars::new(4, 240);
    bars.push_close(d("100"));
    for _ in 0..SEED_MOVES - 1 {
        bars.push_close(d("100"));
        assert_eq!(bars.sigma(), None);
    }
    bars.push_close(d("100"));
    assert_eq!(bars.sigma(), Some(Decimal::ZERO));
}

#[test]
fn the_volatility_follows_the_moves_after_its_seed() {
    let bars = seeded();
    let s = bars.sigma().unwrap();
    // Ten moves of 10 bps and ten of about 9.99 bps.
    assert!(s > d("9.9") && s <= d("10"), "{s}");
    let mut after = bars.clone();
    after.push_close(d("101")); // a 1% move
    assert!(after.sigma().unwrap() > s);
}

#[test]
fn anchors_are_the_low_and_high_of_the_last_closes() {
    let mut bars = Bars::new(3, 240);
    for c in ["105", "100", "102", "101"] {
        bars.push_close(d(c));
    }
    assert_eq!(bars.anchors(), Some((d("100"), d("102"))));
}

#[test]
fn the_inner_level_keeps_its_floor_and_outer_levels_grow_with_volatility() {
    let s = shape();
    assert_eq!(s.distance(0, d("10")), d("70"));
    assert_eq!(s.distance(0, d("30")), d("90"));
    assert_eq!(s.distance(1, d("2")), d("40"));
    assert_eq!(s.distance(1, d("10")), d("80"));
    assert_eq!(s.distance(4, d("10")), d("140"));
}

#[test]
fn targets_sit_under_the_low_and_over_the_high() {
    let mut bars = seeded();
    bars.push_close(d("100"));
    let (bids, asks) = bars.targets(&shape()).unwrap();
    assert_eq!(bids.len(), 5);
    assert_eq!(asks.len(), 5);
    let (lo, hi) = bars.anchors().unwrap();
    assert_eq!(bids[0], lo * (Decimal::ONE - d("0.007")));
    assert_eq!(asks[0], hi * (Decimal::ONE + d("0.007")));
    assert!(bids.windows(2).all(|w| w[1] < w[0]));
    assert!(asks.windows(2).all(|w| w[1] > w[0]));
}

#[test]
fn a_bar_closes_when_the_clock_enters_the_next_minute() {
    let mut bars = Bars::new(4, 240);
    let noon = 1_794_398_400_000;
    assert!(!bars.see(noon, d("100")));
    assert!(!bars.see(noon + 30_000, d("101")));
    assert_eq!(bars.anchors(), None);
    assert!(bars.see(noon + 60_000, d("102")));
    assert_eq!(bars.anchors(), Some((d("101"), d("101"))));
    // An older view changes nothing.
    assert!(!bars.see(noon, d("90")));
}

#[test]
fn rounding_goes_the_safe_way() {
    assert_eq!(floor_to(d("100.37"), Some(d("0.1"))), d("100.3"));
    assert_eq!(ceil_to(d("100.31"), Some(d("0.1"))), d("100.4"));
    assert_eq!(floor_to(d("1.23"), None), d("1.23"));
    assert_eq!(moved_bps(d("100"), d("100.05")), d("5"));
}
