mod anthropic;
mod openai;

use bb_strategy_sdk::param_spec::ParamSpec;
use bb_strategy_sdk::signal::{
    Answer, DescribeSignal, HttpRequest, Method, Need, Poll, Reading, SecretHeader,
    SignalDescription, SignalSource,
};
use bb_strategy_sdk::{Decimal, FromSettings, Range, Setting, SettingSpec, StrategyError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

const ANTHROPIC_URL: &str = "https://api.anthropic.com";
const ANTHROPIC_MODEL: &str = "claude-opus-5-5";
const API_KEY: &str = "api_key";

pub struct AiScore {
    provider: Provider,
    endpoint: Url,
    model: String,
    prompt: String,
    effort: Option<Effort>,
    min: Decimal,
    max: Decimal,
}

enum Provider {
    Anthropic { web_search: bool, conversation: Vec<Value> },
    OpenAi,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Api {
    #[default]
    Anthropic,
    OpenAi,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    prompt: String,
    #[serde(default)]
    api: Api,
    base_url: Option<String>,
    model: Option<String>,
    effort: Option<Effort>,
    web_search: Option<bool>,
    min: Option<Decimal>,
    max: Option<Decimal>,
}

impl FromSettings for AiScore {
    fn from_settings(settings: &str) -> Result<Self, StrategyError> {
        let settings: Settings =
            serde_json::from_str(settings).map_err(|error| StrategyError(error.to_string()))?;
        if !(1..=4000).contains(&settings.prompt.chars().count()) {
            return Err(StrategyError("prompt must be 1 to 4000 characters".into()));
        }
        let min = settings.min.unwrap_or(Decimal::NEGATIVE_ONE);
        let max = settings.max.unwrap_or(Decimal::ONE);
        if min >= max {
            return Err(StrategyError("min must be less than max".into()));
        }

        let (provider, default_url, default_model, path) = match settings.api {
            Api::Anthropic => (
                Provider::Anthropic {
                    web_search: settings.web_search.unwrap_or(true),
                    conversation: Vec::new(),
                },
                Some(ANTHROPIC_URL),
                Some(ANTHROPIC_MODEL),
                anthropic::PATH,
            ),
            Api::OpenAi => {
                if settings.web_search.is_some() {
                    return Err(StrategyError(
                        "web_search is only available with anthropic".into(),
                    ));
                }
                if matches!(settings.effort, Some(Effort::Xhigh | Effort::Max)) {
                    return Err(StrategyError("openai effort must be low, medium, or high".into()));
                }
                (Provider::OpenAi, None, None, openai::PATH)
            }
        };
        let base_url = settings
            .base_url
            .as_deref()
            .or(default_url)
            .ok_or_else(|| StrategyError("base_url is required with openai".into()))?;
        let mut endpoint = Url::parse(base_url)
            .map_err(|_| StrategyError("base_url must be an absolute HTTPS URL".into()))?;
        if endpoint.scheme() != "https" || !endpoint.has_host() {
            return Err(StrategyError("base_url must be an absolute HTTPS URL".into()));
        }
        if !endpoint.username().is_empty() || endpoint.password().is_some() {
            return Err(StrategyError("base_url must not contain credentials".into()));
        }
        endpoint
            .path_segments_mut()
            .map_err(|()| StrategyError("base_url has no endpoint path".into()))?
            .pop_if_empty()
            .extend(path);

        let model = settings
            .model
            .as_deref()
            .or(default_model)
            .filter(|model| !model.trim().is_empty())
            .ok_or_else(|| StrategyError("model is required".into()))?;
        Ok(Self {
            provider,
            endpoint,
            model: model.into(),
            prompt: settings.prompt,
            effort: settings.effort,
            min,
            max,
        })
    }
}

impl DescribeSignal for AiScore {
    const NAME: &'static str = "ai_score";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    fn describe() -> SignalDescription {
        let text = |name, default, help| {
            SettingSpec::from(&Setting::of(ParamSpec::text(name, default, help)))
        };
        SignalDescription {
            summary: "A model's answer to your prompt as a score, from -1 to 1 by default".into(),
            settings: vec![
                text("prompt", "", "Question for the model, up to 4000 characters").required(),
                SettingSpec::choice("api", &["anthropic", "openai"], 0, "Inference API"),
                text(
                    "base_url",
                    ANTHROPIC_URL,
                    "HTTPS base URL; required for OpenAI-compatible endpoints",
                ),
                text(
                    "model",
                    ANTHROPIC_MODEL,
                    "Model ID; required for OpenAI-compatible endpoints",
                ),
                text("effort", "", "Low, medium, high; Anthropic also supports xhigh and max"),
                SettingSpec::flag("web_search", true, "Allow web search with Anthropic"),
                SettingSpec::decimal("min", Decimal::NEGATIVE_ONE, Range::RUNTIME, "Lowest score"),
                SettingSpec::decimal("max", Decimal::ONE, Range::RUNTIME, "Highest score"),
            ],
            allowed_hosts: vec![],
            host_settings: vec!["base_url".into()],
            secrets: vec![API_KEY.into()],
            default_interval_secs: 3600,
        }
    }
}

impl SignalSource for AiScore {
    fn poll(&mut self, now_ms: u64, answers: &[Answer]) -> Result<Poll, String> {
        let response = match answers {
            [] => {
                if let Provider::Anthropic { conversation, .. } = &mut self.provider {
                    conversation.clear();
                }
                return Ok(self.request());
            }
            [Answer::Http(result)] => result.as_ref().map_err(Clone::clone)?,
            _ => return Err("expected one AI score HTTP answer".into()),
        };
        if response.status != 200 {
            let error: Value = serde_json::from_str(&response.body).unwrap_or(Value::Null);
            let detail = error["error"]["message"].as_str().unwrap_or("no provider error message");
            return Err(format!("HTTP {}: {detail}", response.status));
        }
        let body: Value = serde_json::from_str(&response.body)
            .map_err(|error| format!("invalid AI score response: {error}"))?;
        let text = match &mut self.provider {
            Provider::Anthropic { conversation, .. } => match anthropic::read(&body, conversation)?
            {
                anthropic::Reply::Text(text) => text,
                anthropic::Reply::Continue => return Ok(self.request()),
            },
            Provider::OpenAi => openai::read(&body)?,
        };
        let line = text
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .ok_or("AI score response has no numeric line")?;
        let value = Decimal::from_str_exact(line)
            .ok()
            .filter(|value| (self.min..=self.max).contains(value))
            .ok_or_else(|| {
                let excerpt: String = line.chars().take(80).collect();
                format!("AI score must be a number in {}: {excerpt:?}", self.bounds())
            })?;
        Ok(Poll::Reading(Reading { value, event_at_ms: now_ms }))
    }
}

impl AiScore {
    fn request(&self) -> Poll {
        let mut headers = vec![("content-type".into(), "application/json".into())];
        let (body, header, prefix) = match &self.provider {
            Provider::Anthropic { web_search, conversation } => {
                headers.push(("anthropic-version".into(), "2026-10-21".into()));
                (anthropic::request(self, *web_search, conversation), "x-api-key", "")
            }
            Provider::OpenAi => (openai::request(self), "authorization", "Bearer "),
        };
        Poll::Need(vec![Need::Http(HttpRequest {
            method: Method::Post,
            url: self.endpoint.to_string(),
            headers,
            body: Some(body.to_string()),
            auth: Some(SecretHeader {
                secret: API_KEY.into(),
                header: header.into(),
                prefix: prefix.into(),
            }),
        })])
    }

    fn system(&self) -> String {
        format!(
            "Answer the user's question. End your reply with one line holding only a number from {}.",
            self.bounds()
        )
    }

    fn bounds(&self) -> String {
        format!("{} to {}", self.min, self.max)
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
