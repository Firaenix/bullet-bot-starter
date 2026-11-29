use super::*;

/// `a` and `b` agree to `eps`.
fn close(a: f64, b: f64, eps: f64) -> bool {
    (a - b).abs() < eps
}

fn returns_of(closes: &[f64]) -> Returns {
    let mut r = Returns::default();
    for w in closes.windows(2) {
        r.push(w[0], w[1]);
    }
    r
}

#[test]
fn the_normal_cdf_matches_known_values() {
    for (x, want) in [(0.0, 0.5), (1.0, 0.841_344_7), (-1.0, 0.158_655_3), (1.96, 0.975_002_1)] {
        assert!(close(norm_cdf(x), want, 1e-6), "N({x}) = {}", norm_cdf(x));
    }
}

#[test]
fn har_waits_for_the_long_lookback() {
    let closes: Vec<f64> =
        (0..KEEP).map(|i| 100.0 + f64::from(u32::try_from(i).unwrap())).collect();
    let r = returns_of(&closes);
    assert_eq!(r.len(), KEEP - 1);
    assert_eq!(r.har_variance(), None);
    let r = returns_of(&[closes, vec![200.0]].concat());
    assert!(r.ready());
    assert!(r.har_variance().is_some());
}

#[test]
fn har_weights_the_latest_bar_most() {
    // 30 returns of +-0.1%, then one 1% move: the short term lifts the forecast past the average.
    let mut closes = vec![100.0];
    for i in 0..KEEP {
        let last = *closes.last().unwrap();
        closes.push(if i % 2 == 0 { last * 1.001 } else { last / 1.001 });
    }
    let calm = returns_of(&closes).har_variance().unwrap();
    assert!(close(calm, 0.001_f64.ln_1p().powi(2), 1e-9), "{calm}");
    let last = *closes.last().unwrap();
    closes.push(last * 1.01);
    let shocked = returns_of(&closes);
    let v = shocked.har_variance().unwrap();
    let r = 0.01_f64.ln_1p();
    let small = 0.001_f64.ln_1p().powi(2);
    let want =
        0.4 * r * r + 0.35 * (r * r + 4.0 * small) / 5.0 + 0.25 * (r * r + 29.0 * small) / 30.0;
    assert!(close(v, want, 1e-12), "{v} vs {want}");
}

#[test]
fn up_is_a_half_at_the_open_with_no_drift() {
    assert!(close(p_up(100.0, 100.0, 4.0, 0.0, 0.001).unwrap(), 0.5, 1e-9));
}

#[test]
fn up_grows_as_the_price_rises_and_as_time_runs_out() {
    let early = p_up(100.1, 100.0, 4.0, 0.0, 0.001).unwrap();
    let late = p_up(100.1, 100.0, 1.0, 0.0, 0.001).unwrap();
    assert!(early > 0.5 && late > early, "{early} {late}");
    assert_eq!(p_up(100.1, 100.0, 0.0, 0.0, 0.001), Some(1.0));
    assert_eq!(p_up(99.9, 100.0, 0.0, 0.0, 0.001), Some(0.0));
}

#[test]
fn a_drift_moves_the_chance_its_way() {
    let flat = p_up(100.0, 100.0, 4.0, 0.0, 0.001).unwrap();
    let rising = p_up(100.0, 100.0, 4.0, 0.0005, 0.001).unwrap();
    assert!(rising > flat);
}

#[test]
fn no_chance_without_a_price_or_a_volatility() {
    assert_eq!(p_up(0.0, 100.0, 1.0, 0.0, 0.001), None);
    assert_eq!(p_up(100.0, 100.0, 1.0, 0.0, 0.0), None);
}

#[test]
fn the_drift_is_the_mean_of_the_last_returns() {
    let r = returns_of(&[100.0, 101.0, 102.0, 101.0]);
    let want = (101.0_f64 / 102.0).ln();
    assert!(close(r.drift(1), want, 1e-12));
    assert!(close(r.drift(10), (101.0_f64 / 100.0).ln() / 3.0, 1e-12));
    assert!(close(Returns::default().drift(5), 0.0, 1e-12));
}
