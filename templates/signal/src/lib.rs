use bb_strategy_sdk::param_spec::ParamSpec;
use bb_strategy_sdk::signal::{
    Answer, DescribeSignal, HttpRequest, Method, Need, Poll, Reading, SignalDescription,
    SignalSource,
};
use bb_strategy_sdk::{Decimal, FromSettings, Setting, SettingSpec, StrategyError};
use serde::Deserialize;
use url::Url;

const HOST: &str = "example.com";
const INTERVAL_SECS: u64 = 3600;
const EXAMPLE_URL: &str = "https://example.com/number.json";

pub struct __TYPE__ {
    url: Url,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    url: String,
}

impl FromSettings for __TYPE__ {
    fn from_settings(settings: &str) -> Result<Self, StrategyError> {
        let settings: Settings =
            serde_json::from_str(settings).map_err(|error| StrategyError(error.to_string()))?;
        let url =
            Url::parse(&settings.url).map_err(|_| StrategyError("url must be absolute".into()))?;
        if url.scheme() != "https" || url.host_str() != Some(HOST) {
            return Err(StrategyError(format!("url must use HTTPS on {HOST}")));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(StrategyError("url must not contain credentials".into()));
        }
        Ok(Self { url })
    }
}

impl DescribeSignal for __TYPE__ {
    const NAME: &'static str = "__NAME__";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    fn describe() -> SignalDescription {
        let url = Setting::of(ParamSpec::text("url", EXAMPLE_URL, "HTTPS URL of the JSON reading"))
            .required();
        SignalDescription {
            summary: "Read a number from a JSON response".into(),
            settings: vec![SettingSpec::from(&url)],
            allowed_hosts: vec![HOST.into()],
            host_settings: vec![],
            secrets: vec![],
            default_interval_secs: INTERVAL_SECS,
        }
    }
}

impl SignalSource for __TYPE__ {
    fn poll(&mut self, now_ms: u64, answers: &[Answer]) -> Result<Poll, String> {
        let response = match answers {
            [] => {
                return Ok(Poll::Need(vec![Need::Http(HttpRequest {
                    method: Method::Get,
                    url: self.url.to_string(),
                    headers: vec![],
                    body: None,
                    auth: vec![],
                })]));
            }
            [Answer::Http(result)] => result.as_ref().map_err(Clone::clone)?,
            _ => return Err("expected one HTTP answer".into()),
        };
        if response.status != 200 {
            return Err(format!("endpoint returned HTTP {}", response.status));
        }

        let payload: Payload = serde_json::from_str(&response.body)
            .map_err(|error| format!("invalid JSON reading: {error}"))?;
        Ok(Poll::Reading(Reading { value: payload.value, event_at_ms: now_ms }))
    }
}

bb_strategy_sdk::export_signal!(__TYPE__, hosts: &[HOST], secrets: &[], interval: INTERVAL_SECS);

#[derive(Deserialize)]
struct Payload {
    value: Decimal,
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
