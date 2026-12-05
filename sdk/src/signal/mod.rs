#[doc(hidden)]
pub mod component;
pub mod testing;
mod types;
#[doc(hidden)]
pub mod wire_v010;

pub use types::{
    Answer, HttpRequest, HttpResponse, Method, Need, Poll, Reading, SecretHeader, SignalDescription,
};

use crate::FromSettings;

/// What the bot can read about a signal source before it has settings.
pub trait DescribeSignal {
    const NAME: &'static str;
    const VERSION: &'static str;

    fn describe() -> SignalDescription;
}

pub trait SignalSource: FromSettings + DescribeSignal {
    /// The first call of each tick gets no answers. Later calls get answers to the previous needs in order.
    fn poll(&mut self, now_ms: u64, answers: &[Answer]) -> Result<Poll, String>;
}

#[cfg(test)]
mod types_tests;
