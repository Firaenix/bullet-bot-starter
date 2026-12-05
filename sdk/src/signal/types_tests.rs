use rstest::rstest;

use super::{
    Answer, DescribeSignal, HttpRequest, HttpResponse, Method, Need, Poll, Reading,
    SignalDescription, SignalSource, testing,
};
use crate::{Decimal, FromSettings, StrategyError};

#[test]
fn a_request_round_trips_multiple_secret_headers() -> Result<(), serde_json::Error> {
    let encoded = r#"{"method":"Get","url":"https://example.com/value","headers":[],"body":null,"auth":[
        {"secret":"api_key","header":"Authorization","prefix":"Bearer "},
        {"secret":"access_id","header":"CF-Access-Client-Id","prefix":""},
        {"secret":"access_secret","header":"CF-Access-Client-Secret","prefix":""}
    ]}"#;
    let request: HttpRequest = serde_json::from_str(encoded)?;
    assert_eq!(serde_json::to_value(request)?, serde_json::from_str::<serde_json::Value>(encoded)?);
    Ok(())
}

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

#[test]
fn the_signal_wire_preserves_needs_answers_and_decimals() -> Result<(), Box<dyn std::error::Error>>
{
    use super::wire_v010;

    let needs = r#"[{"http":{
        "method":"post","url":"https://example.com/value","headers":[["accept","application/json"]],
        "body":null,"auth":[{"secret":"first","header":"X-First","prefix":""},
        {"secret":"second","header":"X-Second","prefix":"Bearer "}]}}]"#;
    let answers = r#"[{"candles":{"ok":[{"open_ms":60,"open":"0.0000000000000000000000000001",
        "high":"2","low":"0","close":"1","volume":"5"}]}}]"#;
    assert_eq!(wire_v010::decode_answers("[]")?, []);
    let json = |text: &str| serde_json::from_str::<serde_json::Value>(text);
    assert_eq!(json(&wire_v010::encode_needs(wire_v010::decode_needs(needs)?)?)?, json(needs)?);
    assert_eq!(
        json(&wire_v010::encode_answers(wire_v010::decode_answers(answers)?)?)?,
        json(answers)?
    );
    Ok(())
}

#[test]
fn the_manifest_and_description_preserve_the_same_capabilities()
-> Result<(), Box<dyn std::error::Error>> {
    use super::component::ManifestBytes;
    use super::wire_v010::{Descriptor, Manifest};

    const SOURCE: ManifestBytes = ManifestBytes::new("fake", "0.1.0", &["example.com"], &[], 60);
    let bytes = SOURCE.bytes::<{ SOURCE.byte_len() }>();
    let manifest = Manifest::decode(std::str::from_utf8(&bytes)?)?;
    let description = Descriptor::decode(&Descriptor::of::<FakeSource>().encode()?)?;
    assert_eq!(description.manifest, manifest);
    assert_eq!(description.description, FakeSource::describe());
    Ok(())
}
