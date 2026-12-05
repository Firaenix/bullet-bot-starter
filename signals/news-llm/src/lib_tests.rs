use bb_strategy_sdk::signal::{Answer, HttpResponse, Method, Need, Reading, testing};
use bb_strategy_sdk::{Decimal, FromSettings};
use rstest::rstest;
use serde_json::{Value, json};

use super::NewsLlm;

const SETTINGS: &str = r#"{"query":"nvidia","prompt":"Score Nvidia over the next hours.",
    "base_url":"https://ollama.firaenix.me","model":"qwen-3.8-flash","articles":5,"cloudflare_access":false}"#;

const ARTICLES: &str = r#"{"articles":[
    {"url":"https://a.example/1","title":"Nvidia beats estimates","seendate":"20261205T101500Z",
     "domain":"a.example","language":"English","sourcecountry":"US"},
    {"url":"https://b.example/2","title":"  Chip export rules tighten ","seendate":"20261205T091000Z",
     "domain":"b.example"}
]}"#;

fn reply(content: &str, finish: &str) -> String {
    json!({"choices":[{"message":{"role":"assistant","content":content},"finish_reason":finish}]})
        .to_string()
}

fn http(status: u16, body: &str) -> Answer {
    Answer::Http(Ok(HttpResponse { status, body: body.into() }))
}

/// One tick: GDELT answers `gdelt`, the model `model`. The requests it sent.
fn tick(gdelt: &Answer, model: &Answer) -> (Result<Option<Reading>, String>, Vec<Need>) {
    let mut source = NewsLlm::from_settings(SETTINGS).unwrap();
    let mut sent = Vec::new();
    let result = testing::run(&mut source, 7, |need| {
        sent.push(need.clone());
        if sent.len() == 1 { gdelt.clone() } else { model.clone() }
    });
    (result, sent)
}

#[test]
fn headlines_go_to_the_model_and_its_last_line_is_the_score() {
    let (result, sent) =
        tick(&http(200, ARTICLES), &http(200, &reply("Mixed but upbeat.\n0.35", "stop")));
    assert_eq!(result, Ok(Some(Reading { value: Decimal::new(35, 2), event_at_ms: 7 })));
    let [Need::Http(gdelt), Need::Http(model)] = sent.as_slice() else { panic!("{sent:?}") };
    assert_eq!(gdelt.method, Method::Get);
    assert!(gdelt.url.starts_with("https://api.gdeltproject.org/api/v2/doc/doc?query=nvidia"));
    assert!(gdelt.url.contains("mode=artlist") && gdelt.url.contains("maxrecords=5"));
    assert_eq!(model.url, "https://ollama.firaenix.me/v1/chat/completions");
    let auth: Vec<_> = model
        .auth
        .iter()
        .map(|a| (a.secret.as_str(), a.header.as_str(), a.prefix.as_str()))
        .collect();
    assert_eq!(auth, [("api_key", "authorization", "Bearer ")]);
    let body: Value = serde_json::from_str(model.body.as_deref().unwrap()).unwrap();
    assert_eq!(body["model"], "qwen-3.8-flash");
    let user = body["messages"][1]["content"].as_str().unwrap();
    assert!(user.contains("- 2026-12-05 10:15 UTC Nvidia beats estimates (a.example)"), "{user}");
    assert!(user.contains("Chip export rules tighten (b.example)"), "{user}");
}

#[rstest]
#[case::no_articles(http(200, "{}"), Ok(Some(Decimal::ZERO)))]
#[case::throttled(http(429, ""), Err("HTTP 429"))]
#[case::throttled_as_text(
    http(200, "Please limit requests to one every 5 seconds"),
    Err("did not answer")
)]
fn gdelt_answers(#[case] gdelt: Answer, #[case] expected: Result<Option<Decimal>, &str>) {
    let (result, sent) = tick(&gdelt, &http(200, &reply("0.9", "stop")));
    match expected {
        Ok(value) => {
            assert_eq!(result.map(|r| r.map(|r| r.value)), Ok(value));
            assert_eq!(sent.len(), 1, "no model call without headlines");
        }
        Err(reason) => assert!(matches!(&result, Err(e) if e.contains(reason)), "{result:?}"),
    }
}

#[rstest]
#[case::out_of_range(http(200, &reply("2", "stop")), "number from -1 to 1")]
#[case::words(http(200, &reply("bullish", "stop")), "number from -1 to 1")]
#[case::cut_off(http(200, &reply("0.2", "length")), "stopped with length")]
#[case::provider_error(http(401, r#"{"error":{"message":"bad key"}}"#), "HTTP 401: bad key")]
fn model_answers(#[case] model: Answer, #[case] reason: &str) {
    let (result, _) = tick(&http(200, ARTICLES), &model);
    assert!(matches!(&result, Err(e) if e.contains(reason)), "{result:?}");
}

#[rstest]
#[case(r#"{"query":"q","prompt":"p","base_url":"https://other.example/v1"}"#)]
#[case(r#"{"query":"q","prompt":"p","base_url":"https://ollama.firaenix.me:8443/v1"}"#)]
#[case(r#"{"query":"","prompt":"p","base_url":"https://ollama.firaenix.me","model":"m"}"#)]
#[case(r#"{"query":"q","prompt":"p","base_url":"http://ollama.firaenix.me","model":"m"}"#)]
#[case(r#"{"query":"q","prompt":"p","base_url":"https://u:p@ollama.firaenix.me","model":"m"}"#)]
#[case(r#"{"query":"q","prompt":"p","base_url":"https://ollama.firaenix.me","model":" "}"#)]
#[case(
    r#"{"query":"q","prompt":"p","base_url":"https://ollama.firaenix.me","model":"m","hours":0}"#
)]
#[case(r#"{"query":"q","prompt":"p","base_url":"https://ollama.firaenix.me","model":"m","articles":76}"#)]
#[case(r#"{"query":"q","prompt":"p","base_url":"https://ollama.firaenix.me","model":"m","min":1,"max":1}"#)]
fn bad_settings_are_refused(#[case] settings: &str) {
    assert!(NewsLlm::from_settings(settings).is_err());
}

#[test]
fn cloudflare_access_and_x_api_key_send_three_secret_headers_to_a_v1_base() {
    let settings = r#"{"query":"nvidia","prompt":"p","base_url":"https://ollama.firaenix.me/v1",
        "model":"qwen3.8-flash-next","key_header":"x-api-key","cloudflare_access":true}"#;
    let mut source = NewsLlm::from_settings(settings).unwrap();
    let mut sent = Vec::new();
    let result = testing::run(&mut source, 7, |need| {
        sent.push(need.clone());
        if sent.len() == 1 { http(200, ARTICLES) } else { http(200, &reply("-0.2", "stop")) }
    });
    assert_eq!(result.map(|r| r.map(|r| r.value)), Ok(Some(Decimal::new(-2, 1))));
    let Need::Http(model) = &sent[1] else { panic!("{sent:?}") };
    assert_eq!(model.url, "https://ollama.firaenix.me/v1/chat/completions");
    let auth: Vec<_> = model
        .auth
        .iter()
        .map(|a| (a.secret.as_str(), a.header.as_str(), a.prefix.as_str()))
        .collect();
    assert_eq!(
        auth,
        [
            ("api_key", "x-api-key", ""),
            ("cf_access_client_id", "cf-access-client-id", ""),
            ("cf_access_client_secret", "cf-access-client-secret", ""),
        ]
    );
}

#[test]
fn defaults_reach_the_hosted_model_with_the_cloudflare_headers() {
    let mut source = NewsLlm::from_settings(r#"{"query":"nvidia","prompt":"p"}"#).unwrap();
    let mut sent = Vec::new();
    let result = testing::run(&mut source, 7, |need| {
        sent.push(need.clone());
        if sent.len() == 1 { http(200, ARTICLES) } else { http(200, &reply("0.3", "stop")) }
    });
    assert_eq!(result.map(|r| r.map(|r| r.value)), Ok(Some(Decimal::new(3, 1))));
    let Need::Http(model) = &sent[1] else { panic!("{sent:?}") };
    assert_eq!(model.url, "https://ollama.firaenix.me/v1/chat/completions");
    assert!(model.body.as_deref().unwrap_or_default().contains("qwen3.8-flash-next"));
    assert_eq!(model.auth.len(), 3);
}
