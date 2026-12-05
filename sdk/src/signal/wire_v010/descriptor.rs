use serde::{Deserialize, Serialize};

use super::{Bounded, MAX_DESCRIPTOR_BYTES, MAX_MANIFEST_BYTES, MAX_SECRETS};
use crate::param_spec::{Loosening, Range, Tier};
use crate::signal::{DescribeSignal, SignalDescription};
use crate::{Decimal, SettingKind, SettingSpec};

const MAX_HOSTS: usize = 16;
const MAX_SETTINGS: usize = 64;
const MAX_WORDS: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    allowed_hosts: Bounded<String, MAX_HOSTS>,
    secrets: Bounded<String, MAX_SECRETS>,
    pub default_interval_secs: u64,
}

impl Manifest {
    pub fn decode(json: &str) -> Result<Self, String> {
        super::decode(json, MAX_MANIFEST_BYTES)
    }

    pub fn allowed_hosts(&self) -> &[String] {
        &self.allowed_hosts.0
    }

    pub fn secrets(&self) -> &[String] {
        &self.secrets.0
    }
}

pub struct Descriptor {
    pub manifest: Manifest,
    pub description: SignalDescription,
}

impl Descriptor {
    pub fn of<S: DescribeSignal>() -> Self {
        let description = S::describe();
        let manifest = Manifest {
            name: S::NAME.into(),
            version: S::VERSION.into(),
            allowed_hosts: Bounded(description.allowed_hosts.clone()),
            secrets: Bounded(description.secrets.clone()),
            default_interval_secs: description.default_interval_secs,
        };
        Self { manifest, description }
    }

    pub fn decode(json: &str) -> Result<Self, String> {
        let wire: WireDescriptor = super::decode(json, MAX_DESCRIPTOR_BYTES)?;
        let manifest = Manifest {
            name: wire.name,
            version: wire.version,
            allowed_hosts: wire.allowed_hosts,
            secrets: wire.secrets,
            default_interval_secs: wire.default_interval_secs,
        };
        Ok(Self {
            description: SignalDescription {
                summary: wire.summary,
                settings: wire
                    .settings
                    .0
                    .into_iter()
                    .map(|SettingFields(setting)| setting)
                    .collect(),
                allowed_hosts: manifest.allowed_hosts.0.clone(),
                host_settings: Vec::new(),
                secrets: manifest.secrets.0.clone(),
                default_interval_secs: manifest.default_interval_secs,
            },
            manifest,
        })
    }

    pub fn encode(self) -> Result<String, String> {
        let SignalDescription { summary, settings, host_settings, .. } = self.description;
        if !host_settings.is_empty() {
            return Err("a signal component must declare its hosts directly".into());
        }
        let wire = WireDescriptor {
            name: self.manifest.name,
            version: self.manifest.version,
            allowed_hosts: self.manifest.allowed_hosts,
            secrets: self.manifest.secrets,
            default_interval_secs: self.manifest.default_interval_secs,
            summary,
            settings: Bounded(settings.into_iter().map(SettingFields).collect()),
        };
        super::encode(&wire, MAX_DESCRIPTOR_BYTES)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WireDescriptor {
    name: String,
    version: String,
    allowed_hosts: Bounded<String, MAX_HOSTS>,
    secrets: Bounded<String, MAX_SECRETS>,
    default_interval_secs: u64,
    summary: String,
    settings: Bounded<SettingFields, MAX_SETTINGS>,
}

#[derive(Deserialize, Serialize)]
#[serde(remote = "SettingSpec", deny_unknown_fields)]
struct SettingSpecFields {
    path: String,
    #[serde(with = "setting_kind_fields")]
    kind: SettingKind,
    #[serde(with = "rust_decimal::serde::str")]
    default: Decimal,
    #[serde(with = "RangeFields")]
    guarded: Range,
    #[serde(with = "RangeFields")]
    hard: Range,
    help: String,
    tier: Tier,
    loosening: Loosening,
    required: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(transparent)]
struct SettingFields(#[serde(with = "SettingSpecFields")] SettingSpec);

#[derive(Deserialize, Serialize)]
#[serde(remote = "Range", deny_unknown_fields)]
struct RangeFields {
    #[serde(with = "rust_decimal::serde::str_option")]
    min: Option<Decimal>,
    #[serde(with = "rust_decimal::serde::str_option")]
    max: Option<Decimal>,
}

mod setting_kind_fields {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::{Bounded, MAX_WORDS, SettingKind};

    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Input {
        Decimal,
        Int,
        Flag,
        Choice(Bounded<String, MAX_WORDS>),
        Text(String),
        Words(Bounded<String, MAX_WORDS>),
    }

    #[derive(Serialize)]
    #[serde(rename_all = "snake_case")]
    enum Output<'a> {
        Decimal,
        Int,
        Flag,
        Choice(&'a [String]),
        Text(&'a str),
        Words(&'a [String]),
    }

    pub fn serialize<S: Serializer>(kind: &SettingKind, serializer: S) -> Result<S::Ok, S::Error> {
        match kind {
            SettingKind::Decimal => Output::Decimal,
            SettingKind::Int => Output::Int,
            SettingKind::Flag => Output::Flag,
            SettingKind::Choice(choices) => Output::Choice(choices),
            SettingKind::Text(text) => Output::Text(text),
            SettingKind::Words(words) => Output::Words(words),
        }
        .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<SettingKind, D::Error> {
        Ok(match Input::deserialize(deserializer)? {
            Input::Decimal => SettingKind::Decimal,
            Input::Int => SettingKind::Int,
            Input::Flag => SettingKind::Flag,
            Input::Choice(choices) => SettingKind::Choice(choices.0),
            Input::Text(text) => SettingKind::Text(text),
            Input::Words(words) => SettingKind::Words(words.0),
        })
    }
}
