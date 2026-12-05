//! `news_llm`: today's headlines, scored by a model you choose.
//!
//! Each tick: 1. fetch the newest articles matching `query` from GDELT (title, outlet, time; no key),
//! 2. send them with `prompt` to an OpenAI-compatible chat endpoint (`base_url` on the one model
//! host this build may call, with or without its `/v1`; `model`; the `api_key` secret as `Authorization: Bearer` or `x-api-key`), 3. read
//! the last line of its reply as a number from `min` to `max`. With no matching article in the
//! window the reading is 0 (no news) and the model is not called. An endpoint behind Cloudflare
//! Access (`cloudflare_access`) also gets the service token's two headers, from the
//! `cf_access_client_id` and `cf_access_client_secret` secrets.

use std::fmt::Write as _;

use bb_strategy_sdk::param_spec::ParamSpec;
use bb_strategy_sdk::signal::{
    Answer, DescribeSignal, HttpRequest, Method, Need, Poll, Reading, SecretHeader,
    SignalDescription, SignalSource,
};
use bb_strategy_sdk::{Decimal, FromSettings, Range, Setting, SettingSpec, StrategyError};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

const GDELT: &str = "api.gdeltproject.org";
/// The model host this build may call; `base_url` must be on it.
const MODEL_HOST: &str = "ollama.firaenix.me";
const DEFAULT_BASE_URL: &str = "https://ollama.firaenix.me/v1";
const DEFAULT_MODEL: &str = "qwen3.8-flash-next";
const INTERVAL_SECS: u64 = 3600;
const API_KEY: &str = "api_key";
const CF_ID: &str = "cf_access_client_id";
const CF_SECRET: &str = "cf_access_client_secret";
const DEFAULT_HOURS: u32 = 24;
const MAX_HOURS: u32 = 72;
const DEFAULT_ARTICLES: u32 = 30;
const MAX_ARTICLES: u32 = 75;
const MAX_QUERY_CHARS: usize = 200;
const MAX_TITLE_CHARS: usize = 200;

/// Where a tick is.
enum Stage {
    Headlines,
    Model,
}

pub struct NewsLlm {
    query: String,
    hours: u32,
    articles: u32,
    prompt: String,
    endpoint: Url,
    model: String,
    min: Decimal,
    max: Decimal,
    key_header: KeyHeader,
    cloudflare_access: bool,
    stage: Stage,
}

/// How the endpoint takes its key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum KeyHeader {
    #[default]
    Authorization,
    XApiKey,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    query: String,
    prompt: String,
    #[serde(default = "default_base_url")]
    base_url: String,
    #[serde(default = "default_model")]
    model: String,
    #[serde(default = "default_hours")]
    hours: u32,
    #[serde(default = "default_articles")]
    articles: u32,
    min: Option<Decimal>,
    max: Option<Decimal>,
    #[serde(default)]
    key_header: KeyHeader,
    #[serde(default = "yes")]
    cloudflare_access: bool,
}

fn default_base_url() -> String {
    DEFAULT_BASE_URL.into()
}
fn default_model() -> String {
    DEFAULT_MODEL.into()
}
const fn yes() -> bool {
    true
}

const fn default_hours() -> u32 {
    DEFAULT_HOURS
}
const fn default_articles() -> u32 {
    DEFAULT_ARTICLES
}

impl FromSettings for NewsLlm {
    fn from_settings(settings: &str) -> Result<Self, StrategyError> {
        let s: Settings =
            serde_json::from_str(settings).map_err(|error| StrategyError(error.to_string()))?;
        let err = |m: String| Err(StrategyError(m));
        if !(1..=MAX_QUERY_CHARS).contains(&s.query.chars().count()) {
            return err(format!("query must be 1 to {MAX_QUERY_CHARS} characters"));
        }
        if !(1..=4000).contains(&s.prompt.chars().count()) {
            return err("prompt must be 1 to 4000 characters".into());
        }
        if !(1..=MAX_HOURS).contains(&s.hours) {
            return err(format!("hours must be 1 to {MAX_HOURS}"));
        }
        if !(1..=MAX_ARTICLES).contains(&s.articles) {
            return err(format!("articles must be 1 to {MAX_ARTICLES}"));
        }
        if s.model.trim().is_empty() {
            return err("model is required".into());
        }
        let min = s.min.unwrap_or(Decimal::NEGATIVE_ONE);
        let max = s.max.unwrap_or(Decimal::ONE);
        if min >= max {
            return err("min must be less than max".into());
        }
        let mut endpoint = Url::parse(&s.base_url)
            .map_err(|_| StrategyError("base_url must be an absolute HTTPS URL".into()))?;
        if endpoint.scheme() != "https" || !endpoint.has_host() {
            return err("base_url must be an absolute HTTPS URL".into());
        }
        if !endpoint.username().is_empty() || endpoint.password().is_some() {
            return err("base_url must not contain credentials".into());
        }
        if endpoint.host_str() != Some(MODEL_HOST) || endpoint.port().is_some() {
            return err(format!("base_url must be on {MODEL_HOST}, the host this build may call"));
        }
        let has_v1 =
            endpoint.path_segments().and_then(|mut p| p.rfind(|s| !s.is_empty())) == Some("v1");
        let tail: &[&str] =
            if has_v1 { &["chat", "completions"] } else { &["v1", "chat", "completions"] };
        endpoint
            .path_segments_mut()
            .map_err(|()| StrategyError("base_url has no endpoint path".into()))?
            .pop_if_empty()
            .extend(tail);
        Ok(Self {
            query: s.query,
            hours: s.hours,
            articles: s.articles,
            prompt: s.prompt,
            endpoint,
            model: s.model,
            min,
            max,
            key_header: s.key_header,
            cloudflare_access: s.cloudflare_access,
            stage: Stage::Headlines,
        })
    }
}

impl DescribeSignal for NewsLlm {
    const NAME: &'static str = "news-llm";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    fn describe() -> SignalDescription {
        let text = |name, default, help| {
            SettingSpec::from(&Setting::of(ParamSpec::text(name, default, help)))
        };
        SignalDescription {
            summary:
                "Recent GDELT headlines scored by an OpenAI-compatible model, from -1 to 1 by \
                      default"
                    .into(),
            settings: vec![
                text("query", "nvidia", "GDELT search for the headlines").required(),
                text("prompt", "", "What to score from the headlines, up to 4000 characters")
                    .required(),
                text(
                    "base_url",
                    DEFAULT_BASE_URL,
                    "HTTPS base URL of the OpenAI-compatible endpoint",
                ),
                text("model", DEFAULT_MODEL, "Model ID"),
                SettingSpec::int(
                    "hours",
                    DEFAULT_HOURS,
                    Range::whole(1, MAX_HOURS),
                    "Lookback in hours",
                ),
                SettingSpec::int(
                    "articles",
                    DEFAULT_ARTICLES,
                    Range::whole(1, MAX_ARTICLES),
                    "Newest headlines sent to the model",
                ),
                SettingSpec::decimal("min", Decimal::NEGATIVE_ONE, Range::RUNTIME, "Lowest score"),
                SettingSpec::decimal("max", Decimal::ONE, Range::RUNTIME, "Highest score"),
                SettingSpec::choice(
                    "key_header",
                    &["authorization", "x-api-key"],
                    0,
                    "How the endpoint takes api_key: Authorization: Bearer, or x-api-key",
                ),
                SettingSpec::flag(
                    "cloudflare_access",
                    true,
                    "The endpoint is behind Cloudflare Access: also send the service token \
                     (secrets cf_access_client_id and cf_access_client_secret)",
                ),
            ],
            allowed_hosts: vec![GDELT.into(), MODEL_HOST.into()],
            host_settings: vec![],
            secrets: vec![API_KEY.into(), CF_ID.into(), CF_SECRET.into()],
            default_interval_secs: INTERVAL_SECS,
        }
    }
}

impl SignalSource for NewsLlm {
    fn poll(&mut self, now_ms: u64, answers: &[Answer]) -> Result<Poll, String> {
        match (answers, &self.stage) {
            ([], _) => {
                self.stage = Stage::Headlines;
                Ok(self.headlines_request())
            }
            ([Answer::Http(result)], Stage::Headlines) => {
                let response = result.as_ref().map_err(Clone::clone)?;
                if response.status != 200 {
                    return Err(format!("GDELT returned HTTP {}", response.status));
                }
                let lines = headlines(&response.body)?;
                if lines.is_empty() {
                    return Ok(Poll::Reading(Reading {
                        value: Decimal::ZERO,
                        event_at_ms: now_ms,
                    }));
                }
                self.stage = Stage::Model;
                Ok(self.model_request(&lines))
            }
            ([Answer::Http(result)], Stage::Model) => {
                let response = result.as_ref().map_err(Clone::clone)?;
                if response.status != 200 {
                    let error: Value = serde_json::from_str(&response.body).unwrap_or(Value::Null);
                    let detail =
                        error["error"]["message"].as_str().unwrap_or("no provider error message");
                    return Err(format!("model returned HTTP {}: {detail}", response.status));
                }
                let value = self.score(&response.body)?;
                Ok(Poll::Reading(Reading { value, event_at_ms: now_ms }))
            }
            _ => Err("expected one HTTP answer".into()),
        }
    }
}

impl NewsLlm {
    fn headlines_request(&self) -> Poll {
        let query = utf8_percent_encode(&self.query, NON_ALPHANUMERIC);
        let url = format!(
            "https://{GDELT}/api/v2/doc/doc?query={query}&mode=artlist&format=json&sort=datedesc&maxrecords={}&timespan={}h",
            self.articles, self.hours
        );
        Poll::Need(vec![Need::Http(HttpRequest {
            method: Method::Get,
            url,
            headers: vec![],
            body: None,
            auth: vec![],
        })])
    }

    fn model_request(&self, lines: &[String]) -> Poll {
        let system = format!(
            "You score news for a trading bot. Read the headlines and answer the question. End your \
             reply with one line holding only a number from {} to {}.",
            self.min, self.max
        );
        let mut user = format!("{}\n\nHeadlines, newest first:\n", self.prompt);
        for line in lines {
            let _ = writeln!(user, "- {line}");
        }
        let body = json!({
            "model": self.model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user},
            ],
        });
        Poll::Need(vec![Need::Http(HttpRequest {
            method: Method::Post,
            url: self.endpoint.to_string(),
            headers: vec![("content-type".into(), "application/json".into())],
            body: Some(body.to_string()),
            auth: self.secret_headers(),
        })])
    }

    fn secret_headers(&self) -> Vec<SecretHeader> {
        let header = |secret: &str, header: &str, prefix: &str| SecretHeader {
            secret: secret.into(),
            header: header.into(),
            prefix: prefix.into(),
        };
        let mut out = vec![match self.key_header {
            KeyHeader::Authorization => header(API_KEY, "authorization", "Bearer "),
            KeyHeader::XApiKey => header(API_KEY, "x-api-key", ""),
        }];
        if self.cloudflare_access {
            out.push(header(CF_ID, "cf-access-client-id", ""));
            out.push(header(CF_SECRET, "cf-access-client-secret", ""));
        }
        out
    }

    fn score(&self, body: &str) -> Result<Decimal, String> {
        let body: Value = serde_json::from_str(body)
            .map_err(|error| format!("invalid model response: {error}"))?;
        let choice = &body["choices"][0];
        match choice["finish_reason"].as_str() {
            Some("stop") => {}
            Some(reason) => return Err(format!("model stopped with {reason}")),
            None => return Err("model response is missing finish_reason".into()),
        }
        let text = choice["message"]["content"].as_str().ok_or("model response has no text")?;
        let line = text
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .ok_or("model response has no numeric line")?;
        Decimal::from_str_exact(line)
            .ok()
            .filter(|value| (self.min..=self.max).contains(value))
            .ok_or_else(|| {
                let excerpt: String = line.chars().take(80).collect();
                format!("score must be a number from {} to {}: {excerpt:?}", self.min, self.max)
            })
    }
}

/// The articles of a GDELT `artlist` answer as one line each: time, title, outlet.
fn headlines(body: &str) -> Result<Vec<String>, String> {
    let trimmed = body.trim();
    // GDELT answers an empty search with `{}` and a throttled one with plain text.
    if trimmed.is_empty() || trimmed == "{}" {
        return Ok(Vec::new());
    }
    let payload: ArtList = serde_json::from_str(trimmed).map_err(|_| {
        let excerpt: String = trimmed.chars().take(80).collect();
        format!("GDELT did not answer with articles: {excerpt:?}")
    })?;
    Ok(payload
        .articles
        .into_iter()
        .filter(|a| !a.title.trim().is_empty())
        .map(|a| {
            let title: String = a.title.trim().chars().take(MAX_TITLE_CHARS).collect();
            let part = |r: std::ops::Range<usize>| a.seendate.get(r);
            let when = match (part(0..4), part(4..6), part(6..8), part(9..11), part(11..13)) {
                (Some(y), Some(m), Some(d), Some(h), Some(mi)) => {
                    format!("{y}-{m}-{d} {h}:{mi} UTC ")
                }
                _ => String::new(),
            };
            format!("{when}{title} ({})", a.domain)
        })
        .collect())
}

#[derive(Deserialize)]
struct ArtList {
    #[serde(default)]
    articles: Vec<Article>,
}

#[derive(Deserialize)]
struct Article {
    #[serde(default)]
    title: String,
    #[serde(default)]
    domain: String,
    #[serde(default)]
    seendate: String,
}

bb_strategy_sdk::export_signal!(
    NewsLlm,
    hosts: &[GDELT, MODEL_HOST],
    secrets: &[API_KEY, CF_ID, CF_SECRET],
    interval: INTERVAL_SECS,
);

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
