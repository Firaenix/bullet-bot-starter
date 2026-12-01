use super::*;

fn refs(names: &[String]) -> Vec<&str> {
    names.iter().map(String::as_str).collect()
}

fn named(names: &[&str]) -> Vec<SignalNeed> {
    names.iter().map(|n| SignalNeed::new(n, 60)).collect()
}

/// The host takes at most 32 signals, each named once in `a-z`, `0-9` and `_`, 1 to 64 long.
#[test]
fn a_declaration_names_each_signal_once_within_the_name_rules_and_the_cap() {
    let long = "a".repeat(MAX_SIGNAL_NAME);
    let too_long = "a".repeat(MAX_SIGNAL_NAME + 1);
    let cap: Vec<String> = (0..MAX_SIGNALS).map(|i| format!("s{i}")).collect();
    let over: Vec<String> = (0..=MAX_SIGNALS).map(|i| format!("s{i}")).collect();
    let cases: Vec<(Vec<&str>, Option<&str>)> = vec![
        (vec![], None),
        (vec!["cpi"], None),
        (vec!["fomc_rate", "hormuz_tankers_7d", "x"], None),
        (vec![long.as_str()], None),
        (refs(&cap), None),
        (vec![""], Some("must be 1 to 64")),
        (vec![too_long.as_str()], Some("must be 1 to 64")),
        (vec!["CPI"], Some("must be 1 to 64")),
        (vec!["cpi-us"], Some("must be 1 to 64")),
        (vec!["cpi us"], Some("must be 1 to 64")),
        (vec!["café"], Some("must be 1 to 64")),
        (vec!["cpi", "fomc", "cpi"], Some("cpi is declared twice")),
        (refs(&over), Some("33 signals declared: at most 32")),
    ];
    for (names, refused) in cases {
        match (check(&named(&names)), refused) {
            (Ok(()), None) => {}
            (Err(why), Some(want)) => assert!(why.contains(want), "{names:?}: {why}"),
            (got, want) => panic!("{names:?}: {got:?}, wanted refusal {want:?}"),
        }
    }
}
