use serde::{Deserialize, Serialize};

use crate::{Candle, CandleInterval, Decimal, SettingSpec};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignalDescription {
    pub summary: String,
    pub settings: Vec<SettingSpec>,
    pub allowed_hosts: Vec<String>,
    /// Owner-controlled settings whose URL hosts the source may reach.
    pub host_settings: Vec<String>,
    /// Names of secrets the bot can attach to requests.
    pub secrets: Vec<String>,
    pub default_interval_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Poll {
    Need(Vec<Need>),
    Reading(Reading),
    Nothing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    pub value: Decimal,
    pub event_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Need {
    Http(HttpRequest),
    Candles { symbol: String, interval: CandleInterval, count: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpRequest {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    /// Secret headers the bot fills in from the owner's signal secrets, one per secret.
    pub auth: Vec<SecretHeader>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Method {
    Get,
    Post,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretHeader {
    pub secret: String,
    pub header: String,
    /// The bot prepends this to the secret when it writes the header.
    pub prefix: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    Http(Result<HttpResponse, String>),
    Candles(Result<Vec<Candle>, String>),
}
