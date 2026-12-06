//! `news-llm`: today's headlines, scored by a model you choose.
//!
//! Each tick: 1. fetch the newest headlines matching `query` from Google News RSS (title, outlet,
//! time; no key), 2. send them with `prompt` to the hosted OpenAI-compatible model (`base_url` on the one
//! model host this build may call; `model`; the `api_key` secret, plus the Cloudflare Access
//! service token when `cloudflare_access`), 3. read the last line of its reply as a number from
//! `min` to `max`. If the hosted model fails, the same question goes to Anthropic's
//! `fallback_model` with the `anthropic_key` secret. With no matching article the reading is 0
//! and no model is called. A tick whose sources all fail gives no reading and the next tick tries
//! again.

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

const NEWS_HOST: &str = "news.google.com";
/// The model host this build may call; `base_url` must be on it.
const MODEL_HOST: &str = "ollama.firaenix.me";
const DEFAULT_BASE_URL: &str = "https://ollama.firaenix.me/v1";
const DEFAULT_MODEL: &str = "qwen3.8-flash-next";
const INTERVAL_SECS: u64 = 3600;
const ANTHROPIC_HOST: &str = "api.anthropic.com";
const ANTHROPIC_KEY: &str = "anthropic_key";
const DEFAULT_FALLBACK_MODEL: &str = "claude-haiku-5-5";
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
    /// Waiting for the hosted model; the question, kept for the fallback.
    Model {
        question: String,
    },
    Fallback,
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
    fallback_model: Option<String>,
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
    #[serde(default = "default_fallback_model")]
    fallback_model: String,
}

fn default_fallback_model() -> String {
    DEFAULT_FALLBACK_MODEL.into()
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
            fallback_model: Some(s.fallback_model.trim().to_owned()).filter(|m| !m.is_empty()),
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
                "Recent Google News headlines scored by an OpenAI-compatible model, from -1 to 1 by \
                      default"
                    .into(),
            settings: vec![
                text("query", "nvidia", "Google News search for the headlines").required(),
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
                text(
                    "fallback_model",
                    DEFAULT_FALLBACK_MODEL,
                    "Anthropic model asked when the hosted model fails (secret anthropic_key); \
                     empty for none",
                ),
            ],
            allowed_hosts: vec![NEWS_HOST.into(), MODEL_HOST.into(), ANTHROPIC_HOST.into()],
            host_settings: vec![],
            secrets: vec![API_KEY.into(), CF_ID.into(), CF_SECRET.into(), ANTHROPIC_KEY.into()],
            default_interval_secs: INTERVAL_SECS,
        }
    }
}

impl SignalSource for NewsLlm {
    /// A failed source (the news feed refused, a model down, a key not entered yet) skips this tick
    /// instead of failing: the bot stops a plugin signal that fails, and the next tick may work.
    fn poll(&mut self, now_ms: u64, answers: &[Answer]) -> Result<Poll, String> {
        let reading = |value| Ok(Poll::Reading(Reading { value, event_at_ms: now_ms }));
        let stage = std::mem::replace(&mut self.stage, Stage::Headlines);
        match (answers, stage) {
            ([], _) => Ok(self.headlines_request()),
            ([Answer::Http(result)], Stage::Headlines) => {
                let Some(lines) =
                    ok_body(result).and_then(|body| headlines(body, self.articles as usize).ok())
                else {
                    return Ok(Poll::Nothing);
                };
                if lines.is_empty() {
                    return reading(Decimal::ZERO);
                }
                let question = self.question(&lines);
                let request = self.model_request(&question);
                self.stage = Stage::Model { question };
                Ok(request)
            }
            ([Answer::Http(result)], Stage::Model { question }) => {
                if let Some(value) = ok_body(result)
                    .and_then(|body| openai_text(body).ok())
                    .and_then(|t| self.score(&t).ok())
                {
                    return reading(value);
                }
                match self.fallback_request(&question) {
                    Some(request) => {
                        self.stage = Stage::Fallback;
                        Ok(request)
                    }
                    None => Ok(Poll::Nothing),
                }
            }
            ([Answer::Http(result)], Stage::Fallback) => {
                match ok_body(result)
                    .and_then(|body| anthropic_text(body).ok())
                    .and_then(|t| self.score(&t).ok())
                {
                    Some(value) => reading(value),
                    None => Ok(Poll::Nothing),
                }
            }
            _ => Err("expected one HTTP answer".into()),
        }
    }
}

/// The body of a 200 answer.
fn ok_body(result: &Result<bb_strategy_sdk::signal::HttpResponse, String>) -> Option<&str> {
    result.as_ref().ok().filter(|r| r.status == 200).map(|r| r.body.as_str())
}

impl NewsLlm {
    fn headlines_request(&self) -> Poll {
        let search = format!("{} when:{}h", self.query, self.hours);
        let query = utf8_percent_encode(&search, NON_ALPHANUMERIC);
        let url = format!("https://{NEWS_HOST}/rss/search?q={query}&hl=en-US&gl=US&ceid=US:en");
        Poll::Need(vec![Need::Http(HttpRequest {
            method: Method::Get,
            url,
            headers: vec![("user-agent".into(), "Mozilla/5.0 (compatible; bullet-bot)".into())],
            body: None,
            auth: vec![],
        })])
    }

    fn system(&self) -> String {
        format!(
            "You score news for a trading bot. Read the headlines and answer the question. End your \
             reply with one line holding only a number from {} to {}.",
            self.min, self.max
        )
    }

    fn question(&self, lines: &[String]) -> String {
        let mut user = format!("{}\n\nRecent headlines:\n", self.prompt);
        for line in lines {
            let _ = writeln!(user, "- {line}");
        }
        user
    }

    fn model_request(&self, question: &str) -> Poll {
        let body = json!({
            "model": self.model,
            "messages": [
                {"role": "system", "content": self.system()},
                {"role": "user", "content": question},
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

    fn fallback_request(&self, question: &str) -> Option<Poll> {
        let model = self.fallback_model.as_ref()?;
        let body = json!({
            "model": model,
            "max_tokens": 1024,
            "system": self.system(),
            "messages": [{"role": "user", "content": question}],
        });
        Some(Poll::Need(vec![Need::Http(HttpRequest {
            method: Method::Post,
            url: format!("https://{ANTHROPIC_HOST}/v1/messages"),
            headers: vec![
                ("content-type".into(), "application/json".into()),
                ("anthropic-version".into(), "2023-06-01".into()),
            ],
            body: Some(body.to_string()),
            auth: vec![SecretHeader {
                secret: ANTHROPIC_KEY.into(),
                header: "x-api-key".into(),
                prefix: String::new(),
            }],
        })]))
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

    fn score(&self, text: &str) -> Result<Decimal, String> {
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

/// The reply text of a finished OpenAI-compatible chat completion.
fn openai_text(body: &str) -> Result<String, String> {
    let body: Value =
        serde_json::from_str(body).map_err(|error| format!("invalid model response: {error}"))?;
    let choice = &body["choices"][0];
    match choice["finish_reason"].as_str() {
        Some("stop") => {}
        Some(reason) => return Err(format!("model stopped with {reason}")),
        None => return Err("model response is missing finish_reason".into()),
    }
    choice["message"]["content"].as_str().map(str::to_owned).ok_or_else(|| "no text".into())
}

/// The reply text of a finished Anthropic message.
fn anthropic_text(body: &str) -> Result<String, String> {
    let body: Value =
        serde_json::from_str(body).map_err(|error| format!("invalid model response: {error}"))?;
    match body["stop_reason"].as_str() {
        Some("end_turn" | "stop_sequence") => {}
        other => return Err(format!("model stopped with {other:?}")),
    }
    let text: String = body["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == "text")
        .filter_map(|block| block["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if text.is_empty() { Err("no text".into()) } else { Ok(text) }
}

/// The newest `limit` items of a Google News RSS answer as one line each: time, title, outlet.
fn headlines(body: &str, limit: usize) -> Result<Vec<String>, String> {
    if !body.contains("<rss") {
        let excerpt: String = body.trim().chars().take(80).collect();
        return Err(format!("the news feed did not answer with RSS: {excerpt:?}"));
    }
    Ok(body
        .split("<item>")
        .skip(1)
        .filter_map(|item| {
            let title: String =
                unescape(tag(item, "title")?).trim().chars().take(MAX_TITLE_CHARS).collect();
            if title.is_empty() {
                return None;
            }
            let when = tag(item, "pubDate").map(|d| format!("{} ", d.trim())).unwrap_or_default();
            let source = tag(item, "source")
                .map(|s| format!(" ({})", unescape(s).trim()))
                .unwrap_or_default();
            Some(format!("{when}{title}{source}"))
        })
        .take(limit)
        .collect())
}

/// The text inside the first `<name ...>...</name>` of `xml`, CDATA unwrapped.
fn tag<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let open = xml.find(&format!("<{name}"))?;
    let after = xml.get(open..)?;
    let start = after.find('>')?.checked_add(1)?;
    let rest = after.get(start..)?;
    let text = rest.get(..rest.find(&format!("</{name}>"))?)?;
    Some(text.strip_prefix("<![CDATA[").and_then(|t| t.strip_suffix("]]>")).unwrap_or(text))
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
}

bb_strategy_sdk::export_signal!(
    NewsLlm,
    hosts: &[NEWS_HOST, MODEL_HOST, ANTHROPIC_HOST],
    secrets: &[API_KEY, CF_ID, CF_SECRET, ANTHROPIC_KEY],
    interval: INTERVAL_SECS,
);

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
