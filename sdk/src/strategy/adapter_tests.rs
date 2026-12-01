use super::*;

/// The snapshot's JSON keeps its shape: a cap on the notional shows only when there is one.
#[test]
fn the_limits_in_force_show_a_notional_cap_only_when_there_is_one() {
    let limits = LimitsInForce::new(Decimal::ONE, Decimal::TEN, Some(30));
    let json = serde_json::to_value(&limits).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"max_position": "1", "daily_loss_usd": "10", "stale_secs": 30})
    );
    let back: LimitsInForce = serde_json::from_value(json).unwrap();
    assert_eq!(back, limits);
    let capped = LimitsInForce { max_notional_usd: Some(Decimal::ONE_HUNDRED), ..limits };
    assert_eq!(serde_json::to_value(&capped).unwrap()["max_notional_usd"], "100");
}

/// A strategy on one market reads it only when the venue holds exactly one.
#[test]
fn the_sole_market_is_the_one_market_on_its_venue() {
    let view = |exchanges: &[ExchangeView]| -> Option<String> {
        let view = View { now_ms: 0, exchanges, signals: &[], limits: None, stop: None };
        view.sole_market("bullet").map(|m| m.symbol.clone())
    };
    let one = ExchangeView::new("bullet", vec![MarketView::new("BTC-USD")]);
    let two =
        ExchangeView::new("bullet", vec![MarketView::new("BTC-USD"), MarketView::new("ETH-USD")]);
    let none = ExchangeView::new("bullet", Vec::new());
    let elsewhere = ExchangeView::new("binance", vec![MarketView::new("BTCUSDT")]);
    assert_eq!(view(&[elsewhere.clone(), one]), Some("BTC-USD".into()));
    assert_eq!(view(&[two]), None);
    assert_eq!(view(&[none]), None);
    assert_eq!(view(&[elsewhere]), None);
}

/// A strategy reads a declared signal by name; one with no value yet is absent.
#[test]
fn a_signal_is_read_by_name_and_absent_until_it_has_a_value() {
    let value = |name: &str, stale| SignalValue {
        name: name.into(),
        value: Decimal::TEN,
        event_at_ms: 1,
        observed_at_ms: 2,
        stale,
    };
    let signals = [value("cpi", false), value("fomc_rate", true)];
    let view = View { now_ms: 0, exchanges: &[], signals: &signals, limits: None, stop: None };
    let cases = [("cpi", Some(false)), ("fomc_rate", Some(true)), ("payrolls", None), ("", None)];
    for (name, stale) in cases {
        assert_eq!(view.signal(name).map(|s| s.stale), stale, "{name}");
    }
    let none = View { signals: &[], ..view };
    assert_eq!(none.signal("cpi"), None);
}
