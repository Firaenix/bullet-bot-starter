use bb_strategy_sdk::param_spec::ParamSpec;
use bb_strategy_sdk::signal::{
    Answer, DescribeSignal, HttpRequest, Method, Need, Poll, Reading, SignalDescription,
    SignalSource,
};
use bb_strategy_sdk::{Decimal, FromSettings, Range, Setting, SettingSpec, StrategyError};
use chrono::NaiveDateTime;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Deserialize;

const HOST: &str = "api.gdeltproject.org";
const DEFAULT_HOURS: u32 = 24;
const MAX_HOURS: u32 = 72;
const MAX_QUERY_CHARS: usize = 200;

pub struct NewsTone {
    query: String,
    hours: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    query: String,
    #[serde(default = "default_hours")]
    hours: u32,
}

const fn default_hours() -> u32 {
    DEFAULT_HOURS
}

impl FromSettings for NewsTone {
    fn from_settings(settings: &str) -> Result<Self, StrategyError> {
        let settings: Settings =
            serde_json::from_str(settings).map_err(|error| StrategyError(error.to_string()))?;
        if !(1..=MAX_QUERY_CHARS).contains(&settings.query.chars().count()) {
            return Err(StrategyError(format!("query must be 1 to {MAX_QUERY_CHARS} characters")));
        }
        if !(1..=MAX_HOURS).contains(&settings.hours) {
            return Err(StrategyError(format!("hours must be 1 to {MAX_HOURS}")));
        }
        Ok(Self { query: settings.query, hours: settings.hours })
    }
}

impl DescribeSignal for NewsTone {
    const NAME: &'static str = "news_tone";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    fn describe() -> SignalDescription {
        let query =
            Setting::of(ParamSpec::text("query", "bitcoin", "GDELT search query")).required();
        SignalDescription {
            summary: "Mean tone of recent news matching a query, typically from -10 to 10".into(),
            settings: vec![
                SettingSpec::from(&query),
                SettingSpec::int(
                    "hours",
                    DEFAULT_HOURS,
                    Range::whole(1, MAX_HOURS),
                    "Lookback in hours",
                ),
            ],
            allowed_hosts: vec![HOST.into()],
            host_settings: vec![],
            secrets: vec![],
            default_interval_secs: 900,
        }
    }
}

impl SignalSource for NewsTone {
    fn poll(&mut self, _: u64, answers: &[Answer]) -> Result<Poll, String> {
        match answers {
            [] => {
                let query = utf8_percent_encode(&self.query, NON_ALPHANUMERIC);
                let hours = self.hours;
                let url = format!(
                    "https://{HOST}/api/v2/doc/doc?query={query}&mode=timelinetone&timespan={hours}h&format=json",
                );
                Ok(Poll::Need(vec![Need::Http(HttpRequest {
                    method: Method::Get,
                    url,
                    headers: vec![],
                    body: None,
                    auth: vec![],
                })]))
            }
            [Answer::Http(result)] => {
                let response = result.as_ref().map_err(Clone::clone)?;
                if response.status != 200 {
                    return Err(format!("GDELT returned HTTP {}", response.status));
                }
                read_timeline(&response.body)
            }
            _ => Err("expected one GDELT HTTP answer".into()),
        }
    }
}

fn read_timeline(body: &str) -> Result<Poll, String> {
    let payload: Payload =
        serde_json::from_str(body).map_err(|error| format!("invalid GDELT response: {error}"))?;
    let Some(series) = payload.timeline.first() else {
        return Ok(Poll::Nothing);
    };
    let Some(last) = series.data.last() else {
        return Ok(Poll::Nothing);
    };
    let sum = series
        .data
        .iter()
        .try_fold(Decimal::ZERO, |sum, point| sum.checked_add(point.value))
        .ok_or("GDELT timeline sum is out of range")?;
    let value = sum
        .checked_div(Decimal::from(series.data.len()))
        .ok_or("GDELT timeline mean is out of range")?
        .round_dp(2);

    let last = NaiveDateTime::parse_from_str(&last.date, "%Y%m%dT%H%M%SZ")
        .map_err(|error| format!("invalid GDELT date: {error}"))?;
    let event_at_ms = u64::try_from(last.and_utc().timestamp_millis())
        .map_err(|_| "GDELT date precedes the Unix epoch")?;
    Ok(Poll::Reading(Reading { value, event_at_ms }))
}

#[derive(Deserialize)]
struct Payload {
    timeline: Vec<Series>,
}

#[derive(Deserialize)]
struct Series {
    data: Vec<Point>,
}

#[derive(Deserialize)]
struct Point {
    date: String,
    value: Decimal,
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
