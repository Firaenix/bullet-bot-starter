use serde::{Deserialize, Serialize};

use super::{Bounded, MAX_ANSWER_BYTES, MAX_HEADERS, MAX_NEEDS, MAX_NEEDS_BYTES, MAX_SECRETS};
use crate::signal::{Answer, HttpRequest, HttpResponse, Method, Need, SecretHeader};
use crate::{Candle, CandleInterval, Decimal};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum WireMethod {
    Get,
    Post,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    method: WireMethod,
    url: String,
    headers: Bounded<(String, String), MAX_HEADERS>,
    body: Option<String>,
    auth: Bounded<Auth, MAX_SECRETS>,
}

#[derive(Deserialize, Serialize)]
#[serde(remote = "SecretHeader", deny_unknown_fields)]
struct SecretHeaderFields {
    secret: String,
    header: String,
    prefix: String,
}

#[derive(Deserialize, Serialize)]
#[serde(transparent)]
struct Auth(#[serde(with = "SecretHeaderFields")] SecretHeader);

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum WireNeed {
    Http(Request),
    Candles { symbol: String, interval: String, count: u32 },
}

impl From<Need> for WireNeed {
    fn from(need: Need) -> Self {
        match need {
            Need::Http(HttpRequest { method, url, headers, body, auth }) => Self::Http(Request {
                method: match method {
                    Method::Get => WireMethod::Get,
                    Method::Post => WireMethod::Post,
                },
                url,
                headers: Bounded(headers),
                body,
                auth: Bounded(auth.into_iter().map(Auth).collect()),
            }),
            Need::Candles { symbol, interval, count } => {
                Self::Candles { symbol, interval: interval.name().into(), count }
            }
        }
    }
}

impl TryFrom<WireNeed> for Need {
    type Error = String;

    fn try_from(need: WireNeed) -> Result<Self, String> {
        Ok(match need {
            WireNeed::Http(Request { method, url, headers, body, auth }) => {
                Self::Http(HttpRequest {
                    method: match method {
                        WireMethod::Get => Method::Get,
                        WireMethod::Post => Method::Post,
                    },
                    url,
                    headers: headers.0,
                    body,
                    auth: auth.0.into_iter().map(|Auth(auth)| auth).collect(),
                })
            }
            WireNeed::Candles { symbol, interval, count } => Self::Candles {
                symbol,
                interval: CandleInterval::parse(&interval).ok_or("invalid candle interval")?,
                count,
            },
        })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(remote = "HttpResponse", deny_unknown_fields)]
struct HttpResponseFields {
    status: u16,
    body: String,
}

#[derive(Deserialize, Serialize)]
#[serde(transparent)]
struct Response(#[serde(with = "HttpResponseFields")] HttpResponse);

#[derive(Deserialize, Serialize)]
#[serde(remote = "Candle", deny_unknown_fields)]
struct CandleFields {
    open_ms: u64,
    #[serde(with = "rust_decimal::serde::str")]
    open: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    high: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    low: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    close: Decimal,
    #[serde(with = "rust_decimal::serde::str")]
    volume: Decimal,
}

#[derive(Deserialize, Serialize)]
#[serde(transparent)]
struct WireCandle(#[serde(with = "CandleFields")] Candle);

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Outcome<T> {
    Ok(T),
    Error(String),
}

impl<T> Outcome<T> {
    fn from_result<U>(result: Result<U, String>, convert: impl FnOnce(U) -> T) -> Self {
        match result {
            Ok(value) => Self::Ok(convert(value)),
            Err(error) => Self::Error(error),
        }
    }

    fn into_result<U>(self, convert: impl FnOnce(T) -> U) -> Result<U, String> {
        match self {
            Self::Ok(value) => Ok(convert(value)),
            Self::Error(error) => Err(error),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum WireAnswer {
    Http(Outcome<Response>),
    Candles(Outcome<Bounded<WireCandle, 999>>),
}

impl From<Answer> for WireAnswer {
    fn from(answer: Answer) -> Self {
        match answer {
            Answer::Http(result) => Self::Http(Outcome::from_result(result, Response)),
            Answer::Candles(result) => Self::Candles(Outcome::from_result(result, |candles| {
                Bounded(candles.into_iter().map(WireCandle).collect())
            })),
        }
    }
}

impl From<WireAnswer> for Answer {
    fn from(answer: WireAnswer) -> Self {
        match answer {
            WireAnswer::Http(result) => {
                Self::Http(result.into_result(|Response(response)| response))
            }
            WireAnswer::Candles(result) => Self::Candles(result.into_result(|candles| {
                candles.0.into_iter().map(|WireCandle(candle)| candle).collect()
            })),
        }
    }
}

pub fn decode_needs(json: &str) -> Result<Vec<Need>, String> {
    let needs: Bounded<WireNeed, MAX_NEEDS> = super::decode(json, MAX_NEEDS_BYTES)?;
    needs.0.into_iter().map(Need::try_from).collect()
}

pub fn encode_needs(needs: Vec<Need>) -> Result<String, String> {
    let needs: Vec<_> = needs.into_iter().map(WireNeed::from).collect();
    super::encode(&needs, MAX_NEEDS_BYTES)
}

pub fn decode_answers(json: &str) -> Result<Vec<Answer>, String> {
    let answers: Bounded<WireAnswer, MAX_NEEDS> = super::decode(json, MAX_ANSWER_BYTES)?;
    Ok(answers.0.into_iter().map(Answer::from).collect())
}

pub fn encode_answers(answers: Vec<Answer>) -> Result<String, String> {
    let answers: Vec<_> = answers.into_iter().map(WireAnswer::from).collect();
    super::encode(&answers, MAX_ANSWER_BYTES)
}
