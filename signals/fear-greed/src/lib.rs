use bb_strategy_sdk::signal::{
    Answer, DescribeSignal, HttpRequest, Method, Need, Poll, Reading, SignalDescription,
    SignalSource,
};
use bb_strategy_sdk::{Decimal, FromSettings, StrategyError};
use serde::Deserialize;

const HOST: &str = "api.alternative.me";

pub struct FearGreed;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {}

impl FromSettings for FearGreed {
    fn from_settings(settings: &str) -> Result<Self, StrategyError> {
        serde_json::from_str::<Settings>(settings)
            .map_err(|error| StrategyError(error.to_string()))?;
        Ok(Self)
    }
}

impl DescribeSignal for FearGreed {
    const NAME: &'static str = "fear_greed";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    fn describe() -> SignalDescription {
        SignalDescription {
            summary: "Crypto Fear & Greed index, from 0 to 100".into(),
            settings: vec![],
            allowed_hosts: vec![HOST.into()],
            host_settings: vec![],
            secrets: vec![],
            default_interval_secs: 3600,
        }
    }
}

impl SignalSource for FearGreed {
    fn poll(&mut self, _: u64, answers: &[Answer]) -> Result<Poll, String> {
        let response = match answers {
            [] => {
                return Ok(Poll::Need(vec![Need::Http(HttpRequest {
                    method: Method::Get,
                    url: format!("https://{HOST}/fng/?limit=1"),
                    headers: vec![],
                    body: None,
                    auth: vec![],
                })]));
            }
            [Answer::Http(result)] => result.as_ref().map_err(Clone::clone)?,
            _ => return Err("expected one Fear & Greed HTTP answer".into()),
        };
        if response.status != 200 {
            return Err(format!("Fear & Greed returned HTTP {}", response.status));
        }

        let payload: Payload = serde_json::from_str(&response.body)
            .map_err(|error| format!("invalid Fear & Greed response: {error}"))?;
        let latest = payload.data.first().ok_or("Fear & Greed data is empty")?;
        let value = latest
            .value
            .parse::<u8>()
            .ok()
            .filter(|value| *value <= 100)
            .ok_or("Fear & Greed value must be an integer in 0..=100")?;
        let event_at_ms = latest
            .timestamp
            .parse::<u64>()
            .ok()
            .and_then(|seconds| seconds.checked_mul(1000))
            .ok_or("Fear & Greed timestamp must be Unix seconds representable in milliseconds")?;
        Ok(Poll::Reading(Reading { value: Decimal::from(value), event_at_ms }))
    }
}

#[derive(Deserialize)]
struct Payload {
    data: Vec<IndexEntry>,
}

#[derive(Deserialize)]
struct IndexEntry {
    value: String,
    timestamp: String,
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
