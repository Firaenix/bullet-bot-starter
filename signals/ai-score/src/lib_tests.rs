use std::error::Error;

use bb_strategy_sdk::signal::{
    Answer, DescribeSignal, HttpRequest, HttpResponse, Method, Need, Reading, SecretHeader, testing,
};
use bb_strategy_sdk::{Decimal, FromSettings};
use rstest::rstest;
use serde_json::{Value, json};

use super::AiScore;

const NOW_MS: u64 = 123_456;
const ANTHROPIC_END: &str = include_str!("fixtures/anthropic-end.json");
const ANTHROPIC_PAUSE: &str = include_str!("fixtures/anthropic-pause.json");
const ANTHROPIC_REFUSAL: &str = include_str!("fixtures/anthropic-refusal.json");
const ANTHROPIC_MAX_TOKENS: &str = include_str!("fixtures/anthropic-max-tokens.json");
const OPENAI_STOP: &str = include_str!("fixtures/openai-stop.json");
const OPENAI_UNAUTHORIZED: &str = include_str!("fixtures/openai-unauthorized.json");
const OPENAI_SETTINGS: &str = r#"{
    "api":"openai","prompt":"Score the news","model":"test-model",
    "base_url":"https://openrouter.ai/api","effort":"medium"
}"#;
const SYSTEM: &str =
    "Answer the user's question. End your reply with one line holding only a number from -1 to 1.";

#[rstest]
#[case::number(ANTHROPIC_END, Ok(Decimal::new(35, 2)))]
#[case::prose(
    r#"{"stop_reason":"end_turn","content":[{"type":"text","text":"very bullish"}]}"#,
    Err("very bullish")
)]
#[case::out_of_range(
    r#"{"stop_reason":"end_turn","content":[{"type":"text","text":"1.7"}]}"#,
    Err("1.7")
)]
#[case::refusal(ANTHROPIC_REFUSAL, Err("cyber"))]
#[case::truncated(ANTHROPIC_MAX_TOKENS, Err("max_tokens"))]
fn anthropic_answers(
    #[case] response: &str,
    #[case] expected: Result<Decimal, &str>,
) -> Result<(), Box<dyn Error>> {
    let mut source = AiScore::from_settings(r#"{"prompt":"Score the news"}"#)?;
    let (result, requests) = tick(&mut source, &[(200, response)]);
    assert_score(&result, expected);
    let [request] = requests.as_slice() else {
        return Err("expected one Anthropic request".into());
    };
    assert_request(request, "https://api.anthropic.com/v1/messages", "x-api-key", "");
    assert_eq!(
        request.headers,
        [
            ("content-type".into(), "application/json".into()),
            ("anthropic-version".into(), "2026-10-21".into())
        ]
    );
    let body = body(request)?;
    assert_eq!(
        body,
        json!({
            "model":"claude-opus-5-5", "max_tokens":16000,
            "system": format!("Search the web if you need to. {SYSTEM}"),
            "messages":[{"role":"user","content":"Score the news"}],
            "tools":[{"type":"web_search_20260209","name":"web_search","max_uses":3}]
        })
    );
    Ok(())
}

#[test]
fn anthropic_replays_paused_content_then_starts_a_fresh_tick() -> Result<(), Box<dyn Error>> {
    let mut source = AiScore::from_settings(r#"{"prompt":"Score the news","effort":"high"}"#)?;
    let (result, requests) = tick(&mut source, &[(200, ANTHROPIC_PAUSE), (200, ANTHROPIC_END)]);
    assert_score(&result, Ok(Decimal::new(35, 2)));
    let [initial, resumed] = requests.as_slice() else {
        return Err("expected two Anthropic requests".into());
    };
    let initial = body(initial)?;
    assert_eq!(initial["output_config"], json!({"effort":"high"}));
    assert!(initial.get("tools").is_some());
    let pause: Value = serde_json::from_str(ANTHROPIC_PAUSE)?;
    let expected_messages = json!([
        {"role":"user","content":"Score the news"},
        {"role":"assistant","content":pause["content"]},
    ]);
    assert_eq!(body(resumed)?["messages"], expected_messages);

    let (result, requests) = tick(&mut source, &[(200, ANTHROPIC_END)]);
    assert_score(&result, Ok(Decimal::new(35, 2)));
    let [fresh] = requests.as_slice() else {
        return Err("expected one request in the fresh tick".into());
    };
    assert_eq!(body(fresh)?, initial);
    Ok(())
}

#[test]
fn anthropic_can_disable_web_search() -> Result<(), Box<dyn Error>> {
    let mut source = AiScore::from_settings(r#"{"prompt":"Score the news","web_search":false}"#)?;
    let (result, requests) = tick(&mut source, &[(200, ANTHROPIC_END)]);
    assert_score(&result, Ok(Decimal::new(35, 2)));
    let [request] = requests.as_slice() else {
        return Err("expected one Anthropic request".into());
    };
    let body = body(request)?;
    assert_eq!(body["system"], SYSTEM);
    assert!(body.get("tools").is_none());
    Ok(())
}

#[rstest]
#[case::number(200, OPENAI_STOP, Ok(Decimal::new(-2, 1)))]
#[case::unauthorized(401, OPENAI_UNAUTHORIZED, Err("HTTP 401: The credential was rejected"))]
#[case::truncated(
    200,
    r#"{"choices":[{"finish_reason":"length","message":{"content":"0.2"}}]}"#,
    Err("length")
)]
fn openai_answers(
    #[case] status: u16,
    #[case] response: &str,
    #[case] expected: Result<Decimal, &str>,
) -> Result<(), Box<dyn Error>> {
    let mut source = AiScore::from_settings(OPENAI_SETTINGS)?;
    let (result, requests) = tick(&mut source, &[(status, response)]);
    assert_score(&result, expected);
    let [request] = requests.as_slice() else {
        return Err("expected one OpenAI request".into());
    };
    assert_request(
        request,
        "https://openrouter.ai/api/v1/chat/completions",
        "authorization",
        "Bearer ",
    );
    assert_eq!(request.headers, [("content-type".into(), "application/json".into())]);
    assert_eq!(
        body(request)?,
        json!({
            "model":"test-model", "reasoning_effort":"medium",
            "messages":[{"role":"system","content":SYSTEM},{"role":"user","content":"Score the news"}]
        })
    );
    Ok(())
}

#[rstest]
#[case::openai_max(json!({"effort":"max"}), "effort")]
#[case::openai_search(json!({"web_search":true}), "web_search")]
#[case::openai_missing_model(json!({"model":null}), "model")]
#[case::openai_missing_base_url(json!({"base_url":null}), "base_url")]
#[case::openai_http(json!({"base_url":"http://example.com"}), "HTTPS")]
#[case::userinfo(json!({"base_url":"https://user@example.com"}), "credentials")]
#[case::anthropic_http(json!({"api":"anthropic","base_url":"http://example.com"}), "HTTPS")]
#[case::reversed_bounds(json!({"min":2,"max":1}), "min")]
fn rejects_invalid_settings(
    #[case] overrides: Value,
    #[case] reason: &str,
) -> Result<(), Box<dyn Error>> {
    let mut settings: serde_json::Map<String, Value> = serde_json::from_str(OPENAI_SETTINGS)?;
    if let Value::Object(overrides) = overrides {
        for (field, value) in overrides {
            if value.is_null() {
                settings.remove(&field);
            } else {
                settings.insert(field, value);
            }
        }
    }
    let result = AiScore::from_settings(&Value::Object(settings).to_string());
    assert!(matches!(result, Err(error) if error.0.contains(reason)));
    Ok(())
}

#[test]
fn descriptor_uses_an_owner_url_and_named_secret() {
    let description = AiScore::describe();
    assert!(description.allowed_hosts.is_empty());
    assert_eq!(description.host_settings, ["base_url"]);
    assert_eq!(description.secrets, ["api_key"]);
    assert_eq!(description.default_interval_secs, 3600);
}

fn tick(
    source: &mut AiScore,
    responses: &[(u16, &str)],
) -> (Result<Option<Reading>, String>, Vec<HttpRequest>) {
    let mut requests = Vec::new();
    let mut responses = responses.iter();
    let result = testing::run(source, NOW_MS, |need| {
        let Need::Http(request) = need else {
            return Answer::Http(Err("expected HTTP request".into()));
        };
        requests.push(request.clone());
        Answer::Http(
            responses
                .next()
                .map(|(status, body)| HttpResponse { status: *status, body: (*body).into() })
                .ok_or_else(|| "unexpected request".into()),
        )
    });
    (result, requests)
}

fn assert_score(result: &Result<Option<Reading>, String>, expected: Result<Decimal, &str>) {
    match expected {
        Ok(value) => assert_eq!(result, &Ok(Some(Reading { value, event_at_ms: NOW_MS }))),
        Err(reason) => {
            assert!(matches!(result, Err(error) if error.contains(reason)), "{result:?}");
        }
    }
}

fn assert_request(request: &HttpRequest, url: &str, header: &str, prefix: &str) {
    assert_eq!(request.method, Method::Post);
    assert_eq!(request.url, url);
    assert_eq!(
        request.auth,
        Some(SecretHeader {
            secret: "api_key".into(),
            header: header.into(),
            prefix: prefix.into(),
        })
    );
    assert!(!request.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case(header)));
}

fn body(request: &HttpRequest) -> serde_json::Result<Value> {
    serde_json::from_str(request.body.as_deref().unwrap_or_default())
}
