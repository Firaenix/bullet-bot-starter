use bb_strategy_sdk::signal::{
    Answer, HttpResponse, Method, Need, Poll, Reading, SignalSource, testing,
};
use bb_strategy_sdk::{Decimal, FromSettings, StrategyError};
use rstest::rstest;
use serde_json::{Value, json};

use super::NewsTone;

const TWO_POINTS: &str = r#"{"timeline":[{"series":"Average Tone","data":[
    {"date":"20261203T110000Z","value":-2.0},
    {"date":"20261203T120000Z","value":1.0}
]}]}"#;

#[rstest]
#[case::recorded(
    200, include_str!("fixtures/gdelt.json"),
    Ok(Some(Reading { value: Decimal::new(-87, 2), event_at_ms: 1_796_265_000_000 })),
)]
#[case::two_points(
    200, TWO_POINTS,
    Ok(Some(Reading { value: Decimal::new(-50, 2), event_at_ms: 1_796_299_200_000 })),
)]
#[case::empty(200, r#"{"timeline":[{"series":"Average Tone","data":[]}]}"#, Ok(None))]
#[case::rate_limited(429, "", Err("HTTP 429"))]
fn reads(
    #[case] status: u16,
    #[case] body: &str,
    #[case] expected: Result<Option<Reading>, &str>,
) -> Result<(), StrategyError> {
    let mut source = NewsTone::from_settings(r#"{"query":"bitcoin"}"#)?;
    let result = testing::run(&mut source, 0, |_| {
        Answer::Http(Ok(HttpResponse { status, body: body.into() }))
    });
    match expected {
        Ok(reading) => assert_eq!(result, Ok(reading)),
        Err(reason) => assert!(matches!(result, Err(error) if error.contains(reason))),
    }
    Ok(())
}

#[rstest]
#[case::missing_query(json!({}), "query")]
#[case::long_query(json!({"query": "x".repeat(201)}), "query")]
#[case::zero_hours(json!({"query": "bitcoin", "hours": 0}), "hours")]
fn rejects_invalid_settings(#[case] settings: Value, #[case] field: &str) {
    let result = NewsTone::from_settings(&settings.to_string());
    assert!(matches!(result, Err(error) if error.0.contains(field)));
}

#[test]
fn encodes_query_and_uses_configured_hours() -> Result<(), StrategyError> {
    let mut source = NewsTone::from_settings(r#"{"query":"solana etf","hours":12}"#)?;
    let result = source.poll(0, &[]);
    let url = concat!(
        "https://api.gdeltproject.org/api/v2/doc/doc?query=solana%20etf",
        "&mode=timelinetone&timespan=12h&format=json",
    );
    assert!(matches!(
        result, Ok(Poll::Need(needs))
            if matches!(needs.as_slice(), [Need::Http(request)]
                if request.method == Method::Get && request.url == url && request.auth.is_empty())
    ));
    Ok(())
}
