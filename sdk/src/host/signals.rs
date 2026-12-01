//! Signals: outside data (a release, a filing, a score) a strategy declares
//! ([`Descriptor::signals`](crate::Descriptor)) and reads as numbers ([`View::signals`](crate::View)),
//! with [`Event::Signal`](crate::Event) when one has a new value. The owner maps each name to a
//! source in the bot's config; a strategy never fetches.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// The most signals a strategy declares.
pub const MAX_SIGNALS: usize = 32;
/// The longest signal name, in characters.
pub const MAX_SIGNAL_NAME: usize = 64;

/// A signal a strategy reads: its name (1 to [`MAX_SIGNAL_NAME`] characters of `a-z`, `0-9` and
/// `_`) and how long a value stays fresh.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalNeed {
    pub name: String,
    /// With nothing new for this long, the value shows as [`SignalValue::stale`].
    pub max_age_secs: u64,
}

impl SignalNeed {
    #[must_use]
    pub fn new(name: &str, max_age_secs: u64) -> Self {
        Self { name: name.into(), max_age_secs }
    }
}

/// The latest value of a declared signal, as the host shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalValue {
    pub name: String,
    pub value: Decimal,
    /// When it happened at the source (unix ms).
    pub event_at_ms: u64,
    /// When the bot received it (the bot's clock, ms).
    pub observed_at_ms: u64,
    /// Nothing new came within the declared [`SignalNeed::max_age_secs`].
    pub stale: bool,
}

/// Whether the host takes these declarations: at most [`MAX_SIGNALS`], each name valid and listed
/// once.
pub(crate) fn check(needs: &[SignalNeed]) -> Result<(), String> {
    if needs.len() > MAX_SIGNALS {
        return Err(format!("{} signals declared: at most {MAX_SIGNALS}", needs.len()));
    }
    for (i, need) in needs.iter().enumerate() {
        let name = need.name.as_str();
        let valid = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        if name.is_empty() || name.len() > MAX_SIGNAL_NAME || !name.chars().all(valid) {
            return Err(format!(
                "the signal name {name:?} must be 1 to {MAX_SIGNAL_NAME} characters of a-z, 0-9 and _"
            ));
        }
        if needs.iter().take(i).any(|n| n.name == name) {
            return Err(format!("the signal {name} is declared twice"));
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "signals_tests.rs"]
mod tests;
