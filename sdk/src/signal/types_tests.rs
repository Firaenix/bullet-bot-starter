use rstest::rstest;

use super::{
    Answer, DescribeSignal, HttpRequest, HttpResponse, Method, Need, Poll, Reading,
    SignalDescription, SignalSource, testing,
};
use crate::{Decimal, FromSettings, StrategyError};

enum FakeSource {
    ReadOnce,
    AlwaysNeed,
    Nothing,
}

impl FromSettings for FakeSource {
    fn from_settings(_: &str) -> Result<Self, StrategyError> {
        Ok(Self::ReadOnce)
    }
}

impl DescribeSignal for FakeSource {
    const NAME: &'static str = "fake";
    const VERSION: &'static str = "0.1.0";

    fn describe() -> SignalDescription {
        SignalDescription {
            summary: String::new(),
            settings: vec![],
            allowed_hosts: vec!["example.com".into()],
            host_settings: vec![],
            secrets: vec![],
            default_interval_secs: 60,
        }
    }
}

impl SignalSource for FakeSource {
    fn poll(&mut self, now_ms: u64, answers: &[Answer]) -> Result<Poll, String> {
        match (&*self, answers) {
            (Self::Nothing, _) => Ok(Poll::Nothing),
            (Self::ReadOnce, [Answer::Http(Ok(response))]) => {
                let value = response
                    .body
                    .parse()
                    .map_err(|error: rust_decimal::Error| error.to_string())?;
                Ok(Poll::Reading(Reading { value, event_at_ms: now_ms }))
            }
            (Self::AlwaysNeed, _) | (Self::ReadOnce, []) => {
                Ok(Poll::Need(vec![Need::Http(HttpRequest {
                    method: Method::Get,
                    url: "https://example.com/value".into(),
                    headers: vec![],
                    body: None,
                    auth: vec![],
                })]))
            }
            (Self::ReadOnce, _) => Err("expected one HTTP response".into()),
        }
    }
}

#[rstest]
#[case::reading(FakeSource::ReadOnce, 1, Ok(Some(Reading { value: Decimal::from(42), event_at_ms: 123 })))]
#[case::round_limit(FakeSource::AlwaysNeed, 3, Err("more than 3 rounds".into()))]
#[case::nothing(FakeSource::Nothing, 0, Ok(None))]
fn rounds(
    #[case] mut source: FakeSource,
    #[case] requests: usize,
    #[case] expected: Result<Option<Reading>, String>,
) {
    let mut seen = Vec::new();
    let result = testing::run(&mut source, 123, |need| {
        seen.push(need.clone());
        Answer::Http(Ok(HttpResponse { status: 200, body: "42".into() }))
    });
    assert_eq!(result, expected);
    assert_eq!(seen.len(), requests);
    assert!(seen.iter().all(|need| matches!(
        need, Need::Http(request) if request.method == Method::Get && request.url == "https://example.com/value"
    )));
}
