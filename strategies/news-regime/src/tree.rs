//! The decision tree: which mode the strategy trades in, from the market's hours, the news score
//! and the trend. Pure: no orders here.

use bb_strategy_sdk::{Decimal, SignalValue};

use crate::Settings;

/// What the strategy is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Regime {
    /// No book, or the venue or the bot refuses orders: nothing rests.
    Idle,
    /// The home market is closed: a wide two-sided quote (`closed_spread_bps`).
    WideMaker,
    /// The home market is open, news neutral or unknown: a tighter quote (`open_spread_bps`).
    Maker,
    /// Open, good news and the price above its trend: hold a long of `max_position`.
    Long,
    /// Open, bad news and the price under its trend (with `allow_short`): hold a short.
    Short,
    /// It would make a market, but quoting is off (`quote: false`) or the price is swinging
    /// too hard (`vol_pull_bps`): nothing rests.
    Standby,
}

impl Regime {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::WideMaker => "closed: wide maker",
            Self::Maker => "open: maker",
            Self::Long => "open: momentum long",
            Self::Short => "open: momentum short",
            Self::Standby => "standby: no quotes",
        }
    }

    #[must_use]
    pub fn is_maker(self) -> bool {
        matches!(self, Self::WideMaker | Self::Maker | Self::Standby)
    }
}

/// What one decision reads.
#[derive(Debug, Clone, Copy)]
#[expect(clippy::struct_excessive_bools, reason = "each flag is one independent input to the tree")]
pub struct Inputs {
    pub open: bool,
    pub score: Option<Decimal>,
    pub mid: Decimal,
    pub trend: Option<Decimal>,
    /// The mode it is in now.
    pub current: Regime,
    /// A stop loss fired recently: no new momentum entry yet.
    pub cooling: bool,
    /// The price swung more than `vol_pull_bps` within `vol_window_secs`: no quotes.
    pub volatile: bool,
    /// A long would join a crowded trade (extreme greed, or longs paying high funding).
    pub crowded_long: bool,
    /// A short would join a crowded trade (extreme fear, or shorts paying high funding).
    pub crowded_short: bool,
    /// This market makes a market when no momentum mode applies (`quote`, and not listed in
    /// `momentum_only`).
    pub quote: bool,
}

/// The `news_tone` source's typical range is -10 to 10: divided by this it is -1 to 1.
pub const NEWS_TONE_SCALE: u32 = 10;

/// One news score in -1..1 from the fresh signals: the agent's answer (-1..1) and the news tone
/// (-10..10, scaled to -1..1), weighted by `ai_weight` when both are fresh, either alone otherwise,
/// none when both are stale or missing.
#[must_use]
pub fn score(
    ai: Option<&SignalValue>,
    news: Option<&SignalValue>,
    ai_weight: Decimal,
) -> Option<Decimal> {
    let clamp = |v: Decimal| v.clamp(Decimal::NEGATIVE_ONE, Decimal::ONE);
    let fresh_ai = ai.filter(|v| !v.stale).map(|v| clamp(v.value));
    let fresh_news = news
        .filter(|v| !v.stale)
        .and_then(|v| v.value.checked_div(Decimal::from(NEWS_TONE_SCALE)))
        .map(clamp);
    match (fresh_ai, fresh_news) {
        (Some(a), Some(n)) => {
            let rest = Decimal::ONE.checked_sub(ai_weight)?;
            a.checked_mul(ai_weight)?.checked_add(n.checked_mul(rest)?)
        }
        (Some(a), None) => Some(a),
        (None, Some(n)) => Some(n),
        (None, None) => None,
    }
}

/// The mode to trade in. A momentum mode is held while the score stays past `exit_band`; it is
/// entered only with the trend agreeing and no stop cooling down.
#[must_use]
pub fn decide(settings: &Settings, inputs: &Inputs) -> Regime {
    let mode = decide_mode(settings, inputs);
    if mode.is_maker() && (!inputs.quote || inputs.volatile) { Regime::Standby } else { mode }
}

/// The tree before the quoting switches: which mode the market and the news call for.
fn decide_mode(settings: &Settings, inputs: &Inputs) -> Regime {
    if !inputs.open {
        return Regime::WideMaker;
    }
    let band = settings.exit_band;
    let neg_band = Decimal::ZERO.checked_sub(band).unwrap_or(Decimal::ZERO);
    match inputs.current {
        Regime::Long if inputs.score.is_some_and(|s| s >= band) => return Regime::Long,
        Regime::Short if settings.allow_short && inputs.score.is_some_and(|s| s <= neg_band) => {
            return Regime::Short;
        }
        Regime::Long | Regime::Short => return Regime::Maker,
        _ => {}
    }
    if inputs.cooling {
        return Regime::Maker;
    }
    let (Some(score), Some(trend)) = (inputs.score, inputs.trend) else { return Regime::Maker };
    if score >= settings.bull_above && inputs.mid >= trend && !inputs.crowded_long {
        Regime::Long
    } else if settings.allow_short
        && score <= settings.bear_below
        && inputs.mid <= trend
        && !inputs.crowded_short
    {
        Regime::Short
    } else {
        Regime::Maker
    }
}
