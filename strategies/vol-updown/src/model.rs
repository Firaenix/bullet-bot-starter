//! The model, pure: a HAR forecast of the next bar's variance from 1-minute log returns, a drift
//! from the recent ones, and the chance the price ends a window above where it opened.
//!
//! HAR (heterogeneous autoregressive realized volatility, Corsi 2009) forecasts the next bar's
//! variance as a weighted sum of the realized variance over a short, a medium and a long lookback:
//! here the last bar, the last 5 and the last 30, weighted 0.4, 0.35 and 0.25 (the usual shape of a
//! fitted HAR, fixed so the plugin has no fitting step and no state beyond its returns).
//!
//! The chance of "up" is the one a binary Up/Down market prices: with the price `s` now, the
//! window's open `k`, `tau` bars left, a drift `mu` and a volatility `sigma` per bar, the log price
//! at the end is normal around `ln(s / k) + mu * tau` with spread `sigma * sqrt(tau)`, so
//! `P(up) = N((ln(s / k) + mu * tau) / (sigma * sqrt(tau)))`. Floats are fine here: this only
//! decides, sizes and prices are `Decimal`.

use std::collections::VecDeque;

/// The bars in each of HAR's lookbacks: short, medium, long.
pub const HAR_LAGS: [usize; 3] = [1, 5, 30];
/// Each lookback's weight, in the order of [`HAR_LAGS`].
pub const HAR_WEIGHTS: [f64; 3] = [0.4, 0.35, 0.25];
/// The returns kept: the long lookback.
pub const KEEP: usize = HAR_LAGS[2];

/// 1-minute log returns, oldest first, at most [`KEEP`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Returns {
    returns: VecDeque<f64>,
}

impl Returns {
    /// Adds the return from `prev` to `close`; a price that is not above 0 adds nothing.
    pub fn push(&mut self, prev: f64, close: f64) {
        if !(prev > 0.0 && close > 0.0) {
            return;
        }
        let r = (close / prev).ln();
        if !r.is_finite() {
            return;
        }
        self.returns.push_back(r);
        while self.returns.len() > KEEP {
            self.returns.pop_front();
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.returns.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.returns.is_empty()
    }

    /// Whether it has the long lookback in full, so a forecast uses every term.
    #[must_use]
    pub fn ready(&self) -> bool {
        self.returns.len() >= KEEP
    }

    /// The mean of the squared returns over the last `n` (all of them if fewer).
    fn realized(&self, n: usize) -> Option<f64> {
        let take = n.min(self.returns.len());
        if take == 0 {
            return None;
        }
        let sum: f64 = self.returns.iter().rev().take(take).map(|r| r * r).sum();
        Some(sum / count(take))
    }

    /// HAR's forecast of the next bar's variance; `None` until [`Self::ready`].
    #[must_use]
    pub fn har_variance(&self) -> Option<f64> {
        if !self.ready() {
            return None;
        }
        let mut v = 0.0;
        for (lag, w) in HAR_LAGS.iter().zip(HAR_WEIGHTS) {
            v += w * self.realized(*lag)?;
        }
        v.is_finite().then_some(v)
    }

    /// HAR's forecast of the next bar's volatility (a standard deviation of the log return).
    #[must_use]
    pub fn sigma(&self) -> Option<f64> {
        self.har_variance().map(f64::sqrt).filter(|s| s.is_finite() && *s > 0.0)
    }

    /// The mean return per bar over the last `n` (all of them if fewer); 0 with none.
    #[must_use]
    pub fn drift(&self, n: usize) -> f64 {
        let take = n.min(self.returns.len());
        if take == 0 {
            return 0.0;
        }
        let sum: f64 = self.returns.iter().rev().take(take).sum();
        sum / count(take)
    }
}

fn count(n: usize) -> f64 {
    f64::from(u32::try_from(n).unwrap_or(u32::MAX))
}

/// The chance the price ends the window above its open `k`, from the price `s` now, `tau` bars
/// left, drift `mu` and volatility `sigma` per bar. `None` for a price not above 0 or a volatility
/// not above 0. With no time left it is 1 above the open, 0 below, a half on it.
#[must_use]
pub fn p_up(s: f64, k: f64, tau: f64, mu: f64, sigma: f64) -> Option<f64> {
    if !(s > 0.0 && k > 0.0 && sigma > 0.0) {
        return None;
    }
    let moved = (s / k).ln();
    if tau <= 0.0 {
        return Some(match moved.partial_cmp(&0.0)? {
            std::cmp::Ordering::Greater => 1.0,
            std::cmp::Ordering::Less => 0.0,
            std::cmp::Ordering::Equal => 0.5,
        });
    }
    let z = (moved + mu * tau) / (sigma * tau.sqrt());
    let p = norm_cdf(z);
    p.is_finite().then_some(p)
}

/// The standard normal CDF, through erf (Abramowitz and Stegun 7.1.26, error under 1.5e-7).
#[must_use]
pub fn norm_cdf(x: f64) -> f64 {
    f64::midpoint(1.0, erf(x / std::f64::consts::SQRT_2))
}

fn erf(x: f64) -> f64 {
    const A: [f64; 5] =
        [0.254_829_592, -0.284_496_736, 1.421_413_741, -1.453_152_027, 1.061_405_429];
    const P: f64 = 0.327_591_1;
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let x = x.abs();
    let t = 1.0 / (1.0 + P * x);
    let poly = ((((A[4] * t + A[3]) * t + A[2]) * t + A[1]) * t + A[0]) * t;
    sign * (1.0 - poly * (-x * x).exp())
}

#[cfg(test)]
#[path = "model_tests.rs"]
mod tests;
