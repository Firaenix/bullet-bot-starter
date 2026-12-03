use bb_strategy_sdk::signal::{Answer, HttpResponse, Method, Need, Reading, testing};
use bb_strategy_sdk::{Decimal, FromSettings, StrategyError};

use super::__TYPE__;

#[test]
fn reads_a_number_from_the_declared_host() -> Result<(), StrategyError> {
    let mut source = __TYPE__::from_settings(r#"{"url":"https://example.com/number.json"}"#)?;
    let result = testing::run(&mut source, 123, |need| {
        assert!(matches!(
            need, Need::Http(request)
                if request.url == "https://example.com/number.json"
                    && request.method == Method::Get
                    && request.auth.is_none()
        ));
        Answer::Http(Ok(HttpResponse { status: 200, body: r#"{"value":42}"#.into() }))
    });
    assert_eq!(result, Ok(Some(Reading { value: Decimal::from(42), event_at_ms: 123 })));
    Ok(())
}

#[test]
fn rejects_an_undeclared_host() {
    let result = __TYPE__::from_settings(r#"{"url":"https://other.example/number.json"}"#);
    assert!(matches!(result, Err(error) if error.0.contains("example.com")));
}

#[test]
fn build_skill_covers_the_signal_workflow() {
    let guide = include_str!("../../../skills/bullet-build-signal/SKILL.md");
    for topic in ["just new-signal", "allowed_hosts", "testing::run", "docs/MAKE-A-SIGNAL.md"] {
        assert!(guide.contains(topic), "signal-building skill is missing {topic}");
    }
}
