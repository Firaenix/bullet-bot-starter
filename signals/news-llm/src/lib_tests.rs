use bb_strategy_sdk::signal::{Answer, HttpResponse, Method, Need, Reading, testing};
use bb_strategy_sdk::{Decimal, FromSettings};
use rstest::rstest;
use serde_json::{Value, json};

use super::NewsLlm;

const SETTINGS: &str = r#"{"query":"nvidia","prompt":"Score Nvidia over the next hours.",
    "base_url":"https://ollama.firaenix.me","model":"qwen-3.8-flash","articles":5,"cloudflare_access":false}"#;

const ARTICLES: &str = r#"<?xml version="1.0" encoding="UTF-8"?><rss version="2.0"><channel>
<title>"nvidia when:24h" - Google News</title>
<item><title>Nvidia beats estimates - Reuters</title><link>https://news.google.com/x</link>
<pubDate>Sat, 05 Dec 2026 10:15:00 GMT</pubDate><source url="https://www.reuters.com">Reuters</source></item>
<item><title>  Chip export rules tighten &amp; Nvidia&#39;s China sales slip </title>
<pubDate>Sat, 05 Dec 2026 09:10:00 GMT</pubDate><source url="https://b.example">B &amp; Co</source></item>
<item><title></title></item>
</channel></rss>"#;

const NO_ITEMS: &str =
    r#"<?xml version="1.0"?><rss version="2.0"><channel><title>x</title></channel></rss>"#;

fn reply(content: &str, finish: &str) -> String {
    json!({"choices":[{"message":{"role":"assistant","content":content},"finish_reason":finish}]})
        .to_string()
}

fn http(status: u16, body: &str) -> Answer {
    Answer::Http(Ok(HttpResponse { status, body: body.into() }))
}

/// One tick: the news feed answers `gdelt`, the model `model`. The requests it sent.
fn tick(gdelt: &Answer, model: &Answer) -> (Result<Option<Reading>, String>, Vec<Need>) {
    let mut source = NewsLlm::from_settings(SETTINGS).unwrap();
    let mut sent = Vec::new();
    let result = testing::run(&mut source, 7, |need| {
        sent.push(need.clone());
        if sent.len() == 1 { gdelt.clone() } else { model.clone() }
    });
    (result, sent)
}

fn anthropic(text: &str, stop: &str) -> Answer {
    http(200, &json!({"content":[{"type":"text","text":text}],"stop_reason":stop}).to_string())
}

/// One tick that answers its requests in order. The requests it sent.
fn run(settings: &str, answers: &[Answer]) -> (Result<Option<Reading>, String>, Vec<Need>) {
    let mut source = NewsLlm::from_settings(settings).unwrap();
    let mut sent = Vec::new();
    let result = testing::run(&mut source, 7, |need| {
        let answer = answers[sent.len()].clone();
        sent.push(need.clone());
        answer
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
    assert_eq!(
        gdelt.url,
        "https://news.google.com/rss/search?q=nvidia%20when%3A24h&hl=en-US&gl=US&ceid=US:en"
    );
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
    assert!(
        user.contains("- Sat, 05 Dec 2026 10:15:00 GMT Nvidia beats estimates - Reuters (Reuters)"),
        "{user}"
    );
    assert!(
        user.contains("Chip export rules tighten & Nvidia's China sales slip (B & Co)"),
        "{user}"
    );
    assert_eq!(user.matches("\n- ").count(), 2, "{user}");
}

#[rstest]
#[case::no_articles(http(200, NO_ITEMS), Ok(Some(Decimal::ZERO)))]
#[case::throttled(http(429, ""), Ok(None))]
#[case::not_rss(http(200, "<html>Our systems have detected unusual traffic</html>"), Ok(None))]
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
#[case::out_of_range(http(200, &reply("2", "stop")))]
#[case::words(http(200, &reply("bullish", "stop")))]
#[case::cut_off(http(200, &reply("0.2", "length")))]
#[case::provider_error(http(401, r#"{"error":{"message":"bad key"}}"#))]
#[case::key_not_entered(Answer::Http(Err("waiting for its API key".into())))]
fn a_failed_hosted_model_asks_the_fallback(#[case] model: Answer) {
    let fallback = anthropic("Cautious.\n-0.25", "end_turn");
    let (result, sent) = run(SETTINGS, &[http(200, ARTICLES), model, fallback]);
    assert_eq!(result.map(|r| r.map(|r| r.value)), Ok(Some(Decimal::new(-25, 2))));
    let Need::Http(request) = &sent[2] else { panic!("{sent:?}") };
    assert_eq!(request.url, "https://api.anthropic.com/v1/messages");
    assert!(request.headers.contains(&("anthropic-version".into(), "2023-06-01".into())));
    let auth: Vec<_> = request
        .auth
        .iter()
        .map(|a| (a.secret.as_str(), a.header.as_str(), a.prefix.as_str()))
        .collect();
    assert_eq!(auth, [("anthropic_key", "x-api-key", "")]);
    let body: Value = serde_json::from_str(request.body.as_deref().unwrap()).unwrap();
    assert_eq!(body["model"], "claude-haiku-5-5");
    assert!(body["messages"][0]["content"].as_str().unwrap().contains("Nvidia beats estimates"));
}

#[rstest]
#[case::fallback_fails(http(529, r#"{"type":"error"}"#))]
#[case::fallback_cut_off(anthropic("0.1", "max_tokens"))]
#[case::fallback_key_missing(Answer::Http(Err("waiting for its API key".into())))]
fn both_models_failing_skips_the_tick(#[case] fallback: Answer) {
    let (result, sent) = run(SETTINGS, &[http(200, ARTICLES), http(502, ""), fallback]);
    assert_eq!(result, Ok(None));
    assert_eq!(sent.len(), 3);
}

#[test]
fn without_a_fallback_a_failed_model_skips_the_tick() {
    let settings = SETTINGS.replace("\"articles\":5", "\"articles\":5,\"fallback_model\":\"\"");
    let (result, sent) = run(&settings, &[http(200, ARTICLES), http(502, "")]);
    assert_eq!(result, Ok(None));
    assert_eq!(sent.len(), 2);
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
