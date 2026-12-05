//! The pure part: one-minute bars from the mid, the volatility of their moves, and the ladder's
//! target prices anchored to the recent low (bids) and high (asks).
#![expect(
    clippy::arithmetic_side_effects,
    reason = "prices, sizes and basis points are far from Decimal's range; divisions are guarded"
)]

use std::collections::VecDeque;

use bb_strategy_sdk::{CandleInterval, Decimal};

/// Moves averaged before the volatility starts: a single first move does not set it.
pub const SEED_MOVES: u32 = 20;

const BPS: Decimal = Decimal::from_parts(10_000, 0, 0, false, 0);

/// The ladder's shape, in basis points and multiples of the volatility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shape {
    pub levels: usize,
    pub inner_bps: Decimal,
    pub inner_k: Decimal,
    pub spike_k_first: Decimal,
    pub spike_k_step: Decimal,
    pub spike_floor_bps: Decimal,
}

impl Shape {
    /// The distance of level `l` (0 is the inner one) from its anchor, in basis points.
    #[must_use]
    pub fn distance(&self, level: usize, sigma: Decimal) -> Decimal {
        if level == 0 {
            return self.inner_bps.max(self.inner_k * sigma);
        }
        let steps = Decimal::from(u64::try_from(level.saturating_sub(1)).unwrap_or(u64::MAX));
        let k = self.spike_k_first + self.spike_k_step * steps;
        self.spike_floor_bps.max(k * sigma)
    }
}

/// One-minute closes of the mid and the EWMA of their absolute moves.
#[derive(Debug, Clone)]
pub struct Bars {
    window: usize,
    alpha: Decimal,
    /// The last `window` closes, oldest first.
    closes: VecDeque<Decimal>,
    prev: Option<Decimal>,
    moves: u32,
    seed_sum: Decimal,
    sigma: Option<Decimal>,
    /// The bar being built: when it opened, and the last mid in it.
    live: Option<(u64, Decimal)>,
}

impl Bars {
    #[must_use]
    pub fn new(anchor_bars: usize, vol_span: u32) -> Self {
        let alpha = Decimal::TWO / Decimal::from(vol_span.saturating_add(1));
        Self {
            window: anchor_bars.max(1),
            alpha,
            closes: VecDeque::new(),
            prev: None,
            moves: 0,
            seed_sum: Decimal::ZERO,
            sigma: None,
            live: None,
        }
    }

    /// A closed bar's close.
    pub fn push_close(&mut self, close: Decimal) {
        if close <= Decimal::ZERO {
            return;
        }
        if let Some(prev) = self.prev {
            let r = ((close / prev) - Decimal::ONE).abs() * BPS;
            self.moves = self.moves.saturating_add(1);
            if let Some(s) = self.sigma {
                self.sigma = Some(s + self.alpha * (r - s));
            } else {
                self.seed_sum += r;
                if self.moves >= SEED_MOVES {
                    self.sigma = Some(self.seed_sum / Decimal::from(self.moves));
                }
            }
        }
        self.prev = Some(close);
        self.closes.push_back(close);
        while self.closes.len() > self.window {
            self.closes.pop_front();
        }
    }

    /// The mid at `now_ms`; true when it closed the bar before (a new minute began).
    pub fn see(&mut self, now_ms: u64, mid: Decimal) -> bool {
        let open = CandleInterval::M1.open_of(now_ms);
        let closed = match self.live {
            Some((at, close)) if open > at => {
                self.push_close(close);
                true
            }
            // The clock never goes back; an older view changes nothing.
            Some((at, _)) if open < at => return false,
            _ => false,
        };
        self.live = Some((open, mid));
        closed
    }

    /// The last closed bar's close.
    #[must_use]
    pub fn last_close(&self) -> Option<Decimal> {
        self.prev
    }

    /// The volatility: the EWMA of one-minute absolute moves, in basis points.
    #[must_use]
    pub fn sigma(&self) -> Option<Decimal> {
        self.sigma
    }

    /// The lowest and highest of the last closes.
    #[must_use]
    pub fn anchors(&self) -> Option<(Decimal, Decimal)> {
        let lo = self.closes.iter().copied().reduce(Decimal::min)?;
        let hi = self.closes.iter().copied().reduce(Decimal::max)?;
        Some((lo, hi))
    }

    /// The target price of each level, bids then asks, before tick rounding.
    #[must_use]
    pub fn targets(&self, shape: &Shape) -> Option<(Vec<Decimal>, Vec<Decimal>)> {
        let sigma = self.sigma?;
        let (lo, hi) = self.anchors()?;
        let mut bids = Vec::with_capacity(shape.levels);
        let mut asks = Vec::with_capacity(shape.levels);
        for level in 0..shape.levels {
            let d = shape.distance(level, sigma) / BPS;
            bids.push(lo * (Decimal::ONE - d));
            asks.push(hi * (Decimal::ONE + d));
        }
        Some((bids, asks))
    }
}

/// `x` rounded down to a multiple of `step` (unchanged without a step).
#[must_use]
pub fn floor_to(x: Decimal, step: Option<Decimal>) -> Decimal {
    match step.filter(|s| *s > Decimal::ZERO) {
        Some(s) => (x / s).floor() * s,
        None => x,
    }
}

/// `x` rounded up to a multiple of `step` (unchanged without a step).
#[must_use]
pub fn ceil_to(x: Decimal, step: Option<Decimal>) -> Decimal {
    match step.filter(|s| *s > Decimal::ZERO) {
        Some(s) => (x / s).ceil() * s,
        None => x,
    }
}

/// How far `new` is from `old`, in basis points of `old`.
#[must_use]
pub fn moved_bps(old: Decimal, new: Decimal) -> Decimal {
    if old <= Decimal::ZERO {
        return BPS;
    }
    ((new / old) - Decimal::ONE).abs() * BPS
}

#[cfg(test)]
#[path = "signal_tests.rs"]
mod tests;
