use bb_strategy_sdk::signal::{Answer, HttpResponse, Method, Need, Reading, testing};
use bb_strategy_sdk::{Decimal, FromSettings};
use rstest::rstest;

use super::FearGreed;

#[rstest]
#[case::example(
    200, r#"{"data":[{"value":"25","timestamp":"1764720000"}]}"#,
    Ok(Reading { value: Decimal::from(25), event_at_ms: 1_764_720_000_000 }),
)]
#[case::recorded(
    200, include_str!("fixtures/fng.json"),
    Ok(Reading { value: Decimal::from(13), event_at_ms: 1_796_256_000_000 }),
)]
#[case::empty(200, r#"{"data":[]}"#, Err("data is empty"))]
#[case::out_of_range(200, r#"{"data":[{"value":"130","timestamp":"1764720000"}]}"#, Err("0..=100"))]
#[case::unavailable(503, "", Err("HTTP 503"))]
fn reads(#[case] status: u16, #[case] body: &str, #[case] expected: Result<Reading, &str>) {
    let result = testing::run(&mut FearGreed, 0, |need| {
        assert!(matches!(
            need, Need::Http(request)
                if request.method == Method::Get
                    && request.url == "https://api.alternative.me/fng/?limit=1"
                    && request.auth.is_empty()
        ));
        Answer::Http(Ok(HttpResponse { status, body: body.into() }))
    });
    match expected {
        Ok(reading) => assert_eq!(result, Ok(Some(reading))),
        Err(reason) => assert!(matches!(result, Err(error) if error.contains(reason))),
    }
}

#[test]
fn rejects_named_settings() {
    assert!(FearGreed::from_settings("{}").is_ok());
    let result = FearGreed::from_settings(r#"{"url":"https://example.com"}"#);
    assert!(matches!(result, Err(error) if error.0.contains("url")));
}
