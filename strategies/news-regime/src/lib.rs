//! news-regime: one Bullet market (gold, Nvidia, Micron or Zcash) traded by a decision tree.
//!
//! 1. No book, or the venue or the bot refuses orders: idle, nothing rests.
//! 2. The home market (COMEX gold, or Nasdaq for Nvidia and Micron) is closed: make a wide
//!    market, one post-only buy and sell `closed_spread_bps` from the mid. Zcash never closes.
//! 3. Open, and the news score (the agent's answer blended with the news tone) is at or above
//!    `bull_above` with the price above its trend: buy up to `max_position` (momentum long), held
//!    while the score stays at or above `exit_band` and the stop loss holds.
//! 4. Open, score at or below `bear_below`, price under its trend and `allow_short`: the short twin.
//! 5. Otherwise open: make a tighter market, `open_spread_bps`.
//!
//! Leaving a momentum mode while the market is open closes the position with reduce-only orders;
//! when the market closes on a position, the wide maker only quotes the side that shrinks it once
//! it is at `max_position`. A stop loss pauses new momentum entries for `cooldown_secs`.
//!
//! Two switches stop quoting without touching the momentum branches: `quote: false` (momentum
//! only), and `vol_pull_bps` (the mid swung that far within `vol_window_secs`: no quotes for
//! `vol_cooldown_secs`). A momentum entry is skipped when it would join a crowded trade: the Fear
//! & Greed index at or past `greed_max` (crypto only), or funding past `funding_max_bps` per 8 h.

pub mod hours;
pub mod tree;

use bb_strategy_sdk::{
    BULLET, CancelOrder, Decimal, Describe, Descriptor, Event, ExchangeIntent, ExchangeNeed,
    FromSettings, Intent, Loosening, MarketEvent, MarketView, NewOrder, OrderBook, OrderStatus,
    OrderType, Range, ReportField, RoundingStrategy, SettingSpec, Side, SignalNeed,
    StrategyAdapter, StrategyError, StrategyReport, Tier, View,
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

use tree::{Inputs, Regime};

/// How long a venue read may still miss an order just sent or cancelled (ms).
pub const LIST_LAG_MS: u64 = 30_000;
/// The farthest a taker order's limit may sit from the mid, in basis points.
const MAX_TAKER_BPS: u32 = 100;
/// The signals it reads: news tone refreshes every 15 minutes, the agent answers hourly.
const NEWS_MAX_AGE_SECS: u64 = 3_600;
const AI_MAX_AGE_SECS: u64 = 7_200;
/// The Fear & Greed index updates hourly.
const FNG_MAX_AGE_SECS: u64 = 7_200;
/// The Fear & Greed signal's name.
pub const FNG: &str = "fng";

/// The market it trades, which sets the hours and the signals it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Asset {
    /// GOLD-USD: COMEX hours; reads `gold_ai` and `gold_news`.
    Gold,
    /// NVDA-USD: Nasdaq hours; reads `nvda_ai` and `nvda_news`.
    Nvda,
    /// MU-USD: Nasdaq hours; reads `mu_ai` and `mu_news`.
    Mu,
    /// ZEC-USD: trades around the clock; reads `zec_ai`, `zec_news` and `fng`.
    Zec,
}

impl Asset {
    /// The agent signal and the news-tone signal it reads.
    #[must_use]
    pub fn signals(self) -> (&'static str, &'static str) {
        match self {
            Self::Gold => ("gold_ai", "gold_news"),
            Self::Nvda => ("nvda_ai", "nvda_news"),
            Self::Mu => ("mu_ai", "mu_news"),
            Self::Zec => ("zec_ai", "zec_news"),
        }
    }

    /// A crypto market: never closes, and the Fear & Greed index applies to it.
    #[must_use]
    pub fn is_crypto(self) -> bool {
        matches!(self, Self::Zec)
    }
}

const fn yes() -> bool {
    true
}
const fn vol_window() -> u64 {
    300
}
const fn vol_cooldown() -> u64 {
    600
}
fn greed_off() -> Decimal {
    Decimal::ONE_HUNDRED
}

/// The settings, as JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub asset: Asset,
    /// Size of each maker order.
    pub order_size: Decimal,
    /// The largest position, long or short; the momentum target.
    pub max_position: Decimal,
    /// Maker distance from the mid while the home market is closed (bps).
    pub closed_spread_bps: Decimal,
    /// Maker distance from the mid while it is open and the news is neutral (bps).
    pub open_spread_bps: Decimal,
    /// News score at or above which it goes long (with the trend).
    pub bull_above: Decimal,
    /// News score at or below which it goes short (with the trend, if `allow_short`).
    pub bear_below: Decimal,
    /// A momentum position is held while the score stays past this (its sign follows the side).
    pub exit_band: Decimal,
    /// Weight of the agent's answer against the news tone, 0 to 1.
    pub ai_weight: Decimal,
    pub allow_short: bool,
    /// The trend's time constant (seconds): an exponential average of the mid.
    pub trend_secs: u64,
    /// How far past the touch a taker order may fill (bps).
    pub slippage_bps: Decimal,
    /// Loss from entry, as a fraction, that closes a momentum position.
    pub stop_loss_pct: Decimal,
    /// After a stop, how long no momentum entry is made (seconds).
    pub cooldown_secs: u64,
    /// Make a market when no momentum mode applies (false: momentum only).
    #[serde(default = "yes")]
    pub quote: bool,
    /// The window over which the mid's swing is measured (seconds).
    #[serde(default = "vol_window")]
    pub vol_window_secs: u64,
    /// A swing of the mid this large (high to low, bps) within the window pulls the quotes; 0: off.
    #[serde(default)]
    pub vol_pull_bps: Decimal,
    /// How long quotes stay pulled after a swing (seconds).
    #[serde(default = "vol_cooldown")]
    pub vol_cooldown_secs: u64,
    /// Fear & Greed at or above this blocks a momentum long, at or below 100 minus it a short
    /// (crypto only); 100: off.
    #[serde(default = "greed_off")]
    pub greed_max: Decimal,
    /// Funding per 8 h (bps) at or above which a long is crowded (at or below minus it, a short);
    /// 0: off.
    #[serde(default)]
    pub funding_max_bps: Decimal,
}

/// A resting maker order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Quote {
    client_id: String,
    price: Decimal,
    quantity: Decimal,
    filled: Decimal,
    sent_ms: u64,
    cancelling: bool,
}

/// A taker order in flight (momentum entry or unwind).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Taker {
    client_id: String,
    quantity: Decimal,
    filled: Decimal,
    sent_ms: u64,
}

#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one independent piece of strategy state"
)]
pub struct NewsRegime {
    settings: Settings,
    quotes: [Option<Quote>; 2],
    taker: Option<Taker>,
    regime: Regime,
    /// The mode it was in when it went idle: a halt or a stale book pauses it, it doesn't end it.
    before_idle: Regime,
    /// Close the position (market open) after leaving a momentum mode or a stop.
    unwinding: bool,
    /// The close under way was started by the stop loss.
    stop_unwind: bool,
    trend: Option<Decimal>,
    trend_ms: u64,
    cooling_until_ms: u64,
    last_score: Option<Decimal>,
    open: bool,
    /// Recent mids (bot clock ms, mid), at most one a second, over `vol_window_secs`.
    mids: VecDeque<(u64, Decimal)>,
    volatile_until_ms: u64,
    volatile: bool,
    crowded: (bool, bool),
    started_ms: u64,
    next_id: u64,
    fills: u64,
    stops: u64,
}

fn slot(side: Side) -> usize {
    match side {
        Side::Buy => 0,
        Side::Sell => 1,
    }
}

fn bps(value: Decimal, bps: Decimal) -> Option<Decimal> {
    value.checked_mul(bps)?.checked_div(Decimal::from(10_000))
}

/// `qty` rounded down to the market's step.
fn on_step(qty: Decimal, step: Option<Decimal>) -> Option<Decimal> {
    match step.filter(|s| *s > Decimal::ZERO) {
        Some(s) => qty.checked_div(s)?.floor().checked_mul(s),
        None => Some(qty.round_dp_with_strategy(8, RoundingStrategy::ToZero)),
    }
}

impl NewsRegime {
    fn next_client_id(&mut self) -> String {
        self.next_id = self.next_id.saturating_add(1);
        format!("{}-{}", self.started_ms, self.next_id)
    }

    #[must_use]
    pub fn regime(&self) -> Regime {
        self.regime
    }

    /// Record the mid (at most once a second) and, when its high-to-low swing over
    /// `vol_window_secs` reaches `vol_pull_bps`, pull the quotes for `vol_cooldown_secs`.
    fn update_swing(&mut self, mid: Decimal, now_ms: u64) {
        if self.settings.vol_pull_bps <= Decimal::ZERO {
            return;
        }
        if self.mids.back().is_none_or(|(at, _)| now_ms >= at.saturating_add(1_000)) {
            self.mids.push_back((now_ms, mid));
        }
        let window = self.settings.vol_window_secs.saturating_mul(1_000);
        while self.mids.front().is_some_and(|(at, _)| now_ms.saturating_sub(*at) > window) {
            self.mids.pop_front();
        }
        let hi = self.mids.iter().map(|(_, m)| *m).max();
        let lo = self.mids.iter().map(|(_, m)| *m).min();
        let swing = hi
            .zip(lo)
            .and_then(|(h, l)| h.checked_sub(l))
            .and_then(|gap| gap.checked_mul(Decimal::from(10_000)))
            .and_then(|g| g.checked_div(mid));
        if swing.is_some_and(|s| s >= self.settings.vol_pull_bps) {
            self.volatile_until_ms =
                now_ms.saturating_add(self.settings.vol_cooldown_secs.saturating_mul(1_000));
        }
    }

    /// Whether a long, and a short, would join a crowded trade now.
    fn crowding(&self, view: &View<'_>, market: &MarketView) -> (bool, bool) {
        let mut long = false;
        let mut short = false;
        if self.settings.asset.is_crypto()
            && self.settings.greed_max < Decimal::ONE_HUNDRED
            && let Some(fng) = view.signal(FNG).filter(|v| !v.stale)
        {
            let fear_min = Decimal::ONE_HUNDRED.saturating_sub(self.settings.greed_max);
            long |= fng.value >= self.settings.greed_max;
            short |= fng.value <= fear_min;
        }
        if self.settings.funding_max_bps > Decimal::ZERO
            && let Some(rate) = market.funding_rate
            && let Some(rate_bps) = rate.checked_mul(Decimal::from(10_000))
        {
            let neg = Decimal::ZERO.saturating_sub(self.settings.funding_max_bps);
            long |= rate_bps >= self.settings.funding_max_bps;
            short |= rate_bps <= neg;
        }
        (long, short)
    }

    fn spread_bps(&self) -> Decimal {
        if self.regime == Regime::WideMaker {
            self.settings.closed_spread_bps
        } else {
            self.settings.open_spread_bps
        }
    }

    /// The exponential average of the mid, with time constant `trend_secs`.
    fn update_trend(&mut self, mid: Decimal, now_ms: u64) {
        let Some(prev) = self.trend else {
            self.trend = Some(mid);
            self.trend_ms = now_ms;
            return;
        };
        let dt = now_ms.saturating_sub(self.trend_ms);
        let tau = self.settings.trend_secs.saturating_mul(1_000).max(1);
        let alpha = Decimal::from(dt)
            .checked_div(Decimal::from(tau))
            .unwrap_or(Decimal::ONE)
            .min(Decimal::ONE);
        let next = mid
            .checked_sub(prev)
            .and_then(|gap| gap.checked_mul(alpha))
            .and_then(|m| prev.checked_add(m));
        if let Some(next) = next {
            self.trend = Some(next);
            self.trend_ms = now_ms;
        }
    }

    /// Whether the position's loss from entry has passed `stop_loss_pct`, whatever mode it is in.
    fn stopped(&self, market: &MarketView, mid: Decimal) -> bool {
        let Some(entry) = market.avg_entry.filter(|e| *e > Decimal::ZERO) else { return false };
        let Some(room) = entry.checked_mul(self.settings.stop_loss_pct) else { return false };
        // Every position, in every mode: one held through a market close, or built up by quoting,
        // is protected the same as a momentum entry.
        match market.position.cmp(&Decimal::ZERO) {
            std::cmp::Ordering::Greater => entry.checked_sub(room).is_some_and(|s| mid <= s),
            std::cmp::Ordering::Less => entry.checked_add(room).is_some_and(|s| mid >= s),
            std::cmp::Ordering::Equal => false,
        }
    }

    /// Cancel every resting quote (by client id); each side frees when the venue confirms.
    fn cancel_quotes(&mut self, symbol: &str, now_ms: u64) -> Vec<Intent> {
        let mut out = Vec::new();
        for q in self.quotes.iter_mut().flatten() {
            if q.cancelling {
                continue;
            }
            q.cancelling = true;
            q.sent_ms = now_ms;
            out.push(Intent::on(
                BULLET,
                ExchangeIntent::Cancel(CancelOrder {
                    symbol: symbol.into(),
                    order_id: String::new(),
                    client_id: Some(q.client_id.clone()),
                }),
            ));
        }
        out
    }

    /// One taker order toward `target` position, if none is in flight and the gap is a step or more.
    fn take(&mut self, market: &MarketView, target: Decimal, now_ms: u64) -> Vec<Intent> {
        if self.taker.is_some() {
            return Vec::new();
        }
        let Some(book) = market.book() else { return Vec::new() };
        let (Some(bid), Some(ask), Some(mid)) =
            (book.best_bid().map(|l| l.price), book.best_ask().map(|l| l.price), book.midpoint())
        else {
            return Vec::new();
        };
        let Some(gap) = target.checked_sub(market.position) else { return Vec::new() };
        let side = if gap > Decimal::ZERO { Side::Buy } else { Side::Sell };
        let Some(qty) = on_step(gap.abs().min(self.settings.max_position), market.facts.step_size)
        else {
            return Vec::new();
        };
        if qty <= Decimal::ZERO {
            return Vec::new();
        }
        let (Some(slip), Some(cap)) = (
            bps(Decimal::ONE, self.settings.slippage_bps),
            bps(Decimal::ONE, Decimal::from(MAX_TAKER_BPS)),
        ) else {
            return Vec::new();
        };
        let price = match side {
            Side::Buy => Decimal::ONE
                .checked_add(slip)
                .and_then(|f| ask.checked_mul(f))
                .zip(Decimal::ONE.checked_add(cap).and_then(|f| mid.checked_mul(f)))
                .map(|(p, c)| p.min(c)),
            Side::Sell => Decimal::ONE
                .checked_sub(slip)
                .and_then(|f| bid.checked_mul(f))
                .zip(Decimal::ONE.checked_sub(cap).and_then(|f| mid.checked_mul(f)))
                .map(|(p, c)| p.max(c)),
        };
        let Some(price) = price.filter(|p| *p > Decimal::ZERO) else { return Vec::new() };
        let price = match market.facts.tick_size.filter(|t| *t > Decimal::ZERO) {
            Some(t) => {
                let steps = price
                    .checked_div(t)
                    .map(|s| if side == Side::Buy { s.floor() } else { s.ceil() });
                match steps.and_then(|s| s.checked_mul(t)) {
                    Some(p) => p,
                    None => return Vec::new(),
                }
            }
            None => price,
        };
        // A move to flat is a close: it may never open the other way.
        let reduce_only = target == Decimal::ZERO;
        let client_id = self.next_client_id();
        self.taker = Some(Taker {
            client_id: client_id.clone(),
            quantity: qty,
            filled: Decimal::ZERO,
            sent_ms: now_ms,
        });
        vec![Intent::on(
            BULLET,
            ExchangeIntent::Place(NewOrder {
                symbol: market.symbol.clone(),
                side,
                order_type: OrderType::Market,
                price,
                quantity: qty,
                client_id: Some(client_id),
                reduce_only,
                protect: None,
            }),
        )]
    }

    /// The maker quotes at the regime's spread. At `max_position` only the side that shrinks the
    /// position is quoted.
    fn quote(&mut self, market: &MarketView, mid: Decimal, now_ms: u64) -> Vec<Intent> {
        let spread = self.spread_bps();
        let Some(spacing) = bps(mid, spread) else { return Vec::new() };
        let Some(half) = spacing.checked_div(Decimal::TWO) else { return Vec::new() };
        let mut out = Vec::new();
        for side in [Side::Buy, Side::Sell] {
            let raw = match side {
                Side::Buy => mid.checked_sub(spacing),
                Side::Sell => mid.checked_add(spacing),
            };
            let target = match (raw, market.facts.tick_size.filter(|t| *t > Decimal::ZERO)) {
                (Some(p), Some(t)) => p
                    .checked_div(t)
                    .map(|s| if side == Side::Buy { s.floor() } else { s.ceil() })
                    .and_then(|s| s.checked_mul(t)),
                (p, None) => p,
                (None, _) => None,
            };
            let Some(target) = target.filter(|p| *p > Decimal::ZERO) else { continue };
            let after = match side {
                Side::Buy => market.position.checked_add(self.settings.order_size),
                Side::Sell => market.position.checked_sub(self.settings.order_size),
            };
            let room = after.is_some_and(|p| {
                p.abs() <= self.settings.max_position || p.abs() < market.position.abs()
            });
            match &mut self.quotes[slot(side)] {
                Some(q)
                    if !q.cancelling
                        && q.price.checked_sub(target).is_some_and(|gap| gap.abs() >= half) =>
                {
                    q.cancelling = true;
                    q.sent_ms = now_ms;
                    out.push(Intent::on(
                        BULLET,
                        ExchangeIntent::Cancel(CancelOrder {
                            symbol: market.symbol.clone(),
                            order_id: String::new(),
                            client_id: Some(q.client_id.clone()),
                        }),
                    ));
                }
                None if room => {
                    let client_id = self.next_client_id();
                    let quantity = self.settings.order_size;
                    self.quotes[slot(side)] = Some(Quote {
                        client_id: client_id.clone(),
                        price: target,
                        quantity,
                        filled: Decimal::ZERO,
                        sent_ms: now_ms,
                        cancelling: false,
                    });
                    out.push(Intent::on(
                        BULLET,
                        ExchangeIntent::Place(NewOrder {
                            symbol: market.symbol.clone(),
                            side,
                            order_type: OrderType::PostOnly,
                            price: target,
                            quantity,
                            client_id: Some(client_id),
                            reduce_only: false,
                            protect: None,
                        }),
                    ));
                }
                _ => {}
            }
        }
        out
    }

    /// Walk the tree and act on the mode it lands on.
    fn step(&mut self, view: &View<'_>) -> Vec<Intent> {
        let (Some(bullet), Some(market)) = (view.exchange(BULLET), view.sole_market(BULLET)) else {
            return Vec::new();
        };
        let now = view.now_ms;
        let mid = market.book().and_then(OrderBook::midpoint);
        let Some(mid) = mid.filter(|_| bullet.venue_halt.is_none() && bullet.path_stop.is_none())
        else {
            if self.regime == Regime::Idle {
                return Vec::new();
            }
            self.before_idle = self.regime;
            self.regime = Regime::Idle;
            return self.cancel_quotes(&market.symbol, now);
        };
        self.update_trend(mid, now);
        self.update_swing(mid, now);
        let (ai, news) = self.settings.asset.signals();
        self.last_score = tree::score(view.signal(ai), view.signal(news), self.settings.ai_weight);
        self.open = hours::is_open(self.settings.asset, now);
        self.crowded = self.crowding(view, market);
        self.volatile = now < self.volatile_until_ms;

        let mut stop_fired = false;
        if !self.stop_unwind && self.stopped(market, mid) {
            self.stops = self.stops.saturating_add(1);
            self.cooling_until_ms =
                now.saturating_add(self.settings.cooldown_secs.saturating_mul(1_000));
            self.regime = Regime::Maker;
            self.unwinding = true;
            self.stop_unwind = true;
            stop_fired = true;
        }
        // Back from idle, it carries on in the mode it was in (a momentum long stays held).
        if self.regime == Regime::Idle {
            self.regime = self.before_idle;
        }
        let current = self.regime;
        let next = tree::decide(
            &self.settings,
            &Inputs {
                open: self.open,
                score: self.last_score,
                mid,
                trend: self.trend,
                current,
                cooling: now < self.cooling_until_ms,
                volatile: self.volatile,
                crowded_long: self.crowded.0,
                crowded_short: self.crowded.1,
            },
        );

        let mut out = Vec::new();
        if stop_fired {
            out.extend(self.cancel_quotes(&market.symbol, now));
        }
        if next != self.regime {
            if matches!(self.regime, Regime::Long | Regime::Short) && next.is_maker() {
                self.unwinding = true;
            }
            if matches!(next, Regime::Long | Regime::Short) {
                self.unwinding = false;
            }
            out.extend(self.cancel_quotes(&market.symbol, now));
            self.regime = next;
        }

        match self.regime {
            Regime::Long => out.extend(self.take(market, self.settings.max_position, now)),
            Regime::Short => {
                let target =
                    Decimal::ZERO.checked_sub(self.settings.max_position).unwrap_or(Decimal::ZERO);
                out.extend(self.take(market, target, now));
            }
            Regime::Maker | Regime::WideMaker | Regime::Standby => {
                if self.unwinding && market.position == Decimal::ZERO {
                    self.unwinding = false;
                    self.stop_unwind = false;
                }
                // A stop closes the position at once, even while the home market is closed.
                if self.unwinding && (self.open || self.stop_unwind) {
                    out.extend(self.take(market, Decimal::ZERO, now));
                } else if self.regime != Regime::Standby {
                    out.extend(self.quote(market, mid, now));
                }
            }
            Regime::Idle => {}
        }
        out
    }

    fn slot_of(&self, client_id: Option<&str>) -> Option<usize> {
        let id = client_id?;
        self.quotes.iter().position(|q| q.as_ref().is_some_and(|q| q.client_id == id))
    }

    fn is_taker(&self, client_id: Option<&str>) -> bool {
        client_id.is_some_and(|id| self.taker.as_ref().is_some_and(|t| t.client_id == id))
    }

    fn free(&mut self, client_id: Option<&str>) {
        if self.is_taker(client_id) {
            self.taker = None;
        } else if let Some(at) = self.slot_of(client_id) {
            self.quotes[at] = None;
        }
    }

    /// A fresh venue read settles orders sent long enough before it: listed ones rest, missing
    /// ones are gone. A taker order never rests, so a read without it frees it.
    fn reconcile(&mut self, view: &View<'_>) {
        let Some(bullet) = view.exchange(BULLET) else { return };
        let (Some(open), Some(read_ms)) = (&bullet.open_orders, bullet.read_started_ms) else {
            return;
        };
        let listed = |id: &str| open.iter().any(|o| o.client_id.as_deref() == Some(id));
        for q in &mut self.quotes {
            let Some(quote) = q.as_mut() else { continue };
            if read_ms < quote.sent_ms.saturating_add(LIST_LAG_MS) {
                continue;
            }
            if listed(&quote.client_id) {
                quote.cancelling = false;
            } else {
                *q = None;
            }
        }
        if let Some(t) = &self.taker
            && read_ms >= t.sent_ms.saturating_add(LIST_LAG_MS)
            && !listed(&t.client_id)
        {
            self.taker = None;
        }
    }

    fn on_market(&mut self, event: &MarketEvent, view: &View<'_>) -> Vec<Intent> {
        match event {
            MarketEvent::Book => self.step(view),
            MarketEvent::Fill(trade) => {
                self.fills = self.fills.saturating_add(1);
                let id = trade.client_id.as_deref();
                if self.is_taker(id) {
                    if let Some(t) = self.taker.as_mut() {
                        t.filled = t.filled.saturating_add(trade.quantity);
                        if t.filled >= t.quantity {
                            self.taker = None;
                        }
                    }
                } else if let Some(at) = self.slot_of(id)
                    && let Some(q) = self.quotes[at].as_mut()
                {
                    q.filled = q.filled.saturating_add(trade.quantity);
                    if q.filled >= q.quantity {
                        self.quotes[at] = None;
                    }
                }
                Vec::new()
            }
            MarketEvent::Order(order)
                if matches!(
                    order.status,
                    OrderStatus::Cancelled | OrderStatus::Rejected | OrderStatus::Filled
                ) =>
            {
                self.free(order.client_id.as_deref());
                self.step(view)
            }
            MarketEvent::Order(_) | MarketEvent::Mark(_) => Vec::new(),
        }
    }
}

impl StrategyAdapter for NewsRegime {
    type Report = Report;

    fn start(&mut self, view: &View<'_>) -> Result<Vec<Intent>, StrategyError> {
        self.started_ms = view.now_ms;
        Ok(self.step(view))
    }

    fn on_event(&mut self, event: &Event, view: &View<'_>) -> Vec<Intent> {
        match event {
            Event::Market { exchange, event, .. } if exchange == BULLET => {
                self.on_market(event, view)
            }
            Event::Tick => {
                self.reconcile(view);
                self.step(view)
            }
            Event::Signal(_) => self.step(view),
            Event::Outcome {
                intent: Intent::On { intent: ExchangeIntent::Place(order), .. },
                result,
            } if !result.success => {
                self.free(order.client_id.as_deref());
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn stop(&mut self, view: &View<'_>) -> Vec<Intent> {
        self.quotes = [None, None];
        self.taker = None;
        let symbol = view.sole_market(BULLET).map(|m| m.symbol.clone());
        vec![Intent::on(BULLET, ExchangeIntent::CancelAll(symbol))]
    }

    fn report(&self) -> Report {
        Report {
            regime: self.regime.name(),
            open: self.open,
            score: self.last_score,
            trend: self.trend,
            fills: self.fills,
            stops: self.stops,
            volatile: self.volatile,
            crowded_long: self.crowded.0,
            crowded_short: self.crowded.1,
        }
    }
}

/// What the owner's page shows.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "each flag is one field on the owner's page")]
pub struct Report {
    pub regime: &'static str,
    pub open: bool,
    pub score: Option<Decimal>,
    pub trend: Option<Decimal>,
    pub fills: u64,
    pub stops: u64,
    pub volatile: bool,
    pub crowded_long: bool,
    pub crowded_short: bool,
}

impl StrategyReport for Report {
    fn headline(&self) -> String {
        let score = self
            .score
            .map_or_else(|| "no fresh news".to_owned(), |s| format!("news {}", s.round_dp(2)));
        format!("{}, {score}, {} fills", self.regime, self.fills)
    }

    fn fields(&self) -> Vec<ReportField> {
        let mut out = vec![
            ReportField::text("regime", self.regime),
            ReportField::flag("market_open", self.open),
            ReportField::number("fills", Decimal::from(self.fills)),
            ReportField::number("stops", Decimal::from(self.stops)),
            ReportField::flag("volatile", self.volatile),
            ReportField::flag("crowded_long", self.crowded_long),
            ReportField::flag("crowded_short", self.crowded_short),
        ];
        if let Some(s) = self.score {
            out.push(ReportField::number("news_score", s.round_dp(3)));
        }
        if let Some(t) = self.trend {
            out.push(ReportField::number("trend", t.round_dp(4)));
        }
        out
    }
}

impl FromSettings for NewsRegime {
    fn from_settings(settings: &str) -> Result<Self, StrategyError> {
        let s: Settings = serde_json::from_str(settings)
            .map_err(|e| StrategyError(format!("news-regime settings: {e}")))?;
        let err = |m: &str| Err(StrategyError(format!("news-regime: {m}")));
        let max_bps = Decimal::from(5_000);
        if s.order_size <= Decimal::ZERO {
            return err("order_size must be above 0");
        }
        if s.max_position < s.order_size {
            return err("max_position must be at least order_size");
        }
        for (name, v) in
            [("closed_spread_bps", s.closed_spread_bps), ("open_spread_bps", s.open_spread_bps)]
        {
            if v <= Decimal::ZERO || v > max_bps {
                return err(&format!("{name} must be above 0 and at most 5000"));
            }
        }
        if s.bull_above <= s.exit_band || s.exit_band < Decimal::ZERO || s.bull_above > Decimal::ONE
        {
            return err("need 0 <= exit_band < bull_above <= 1");
        }
        if s.bear_below >= Decimal::ZERO || s.bear_below < Decimal::NEGATIVE_ONE {
            return err("bear_below must be from -1 to below 0");
        }
        if s.ai_weight < Decimal::ZERO || s.ai_weight > Decimal::ONE {
            return err("ai_weight must be from 0 to 1");
        }
        if s.slippage_bps < Decimal::ZERO || s.slippage_bps > Decimal::from(MAX_TAKER_BPS) {
            return err("slippage_bps must be from 0 to 100");
        }
        if s.stop_loss_pct <= Decimal::ZERO || s.stop_loss_pct >= Decimal::ONE {
            return err("stop_loss_pct must be above 0 and below 1");
        }
        if s.trend_secs == 0 || s.vol_window_secs == 0 {
            return err("trend_secs and vol_window_secs must be above 0");
        }
        if s.vol_pull_bps < Decimal::ZERO || s.vol_pull_bps > max_bps {
            return err("vol_pull_bps must be from 0 (off) to 5000");
        }
        if s.greed_max < Decimal::from(50) || s.greed_max > Decimal::ONE_HUNDRED {
            return err("greed_max must be from 50 to 100 (off)");
        }
        if s.funding_max_bps < Decimal::ZERO {
            return err("funding_max_bps must be 0 (off) or above");
        }
        Ok(Self {
            settings: s,
            quotes: [None, None],
            taker: None,
            regime: Regime::Idle,
            before_idle: Regime::Maker,
            unwinding: false,
            stop_unwind: false,
            trend: None,
            trend_ms: 0,
            cooling_until_ms: 0,
            last_score: None,
            open: false,
            mids: VecDeque::new(),
            volatile_until_ms: 0,
            volatile: false,
            crowded: (false, false),
            started_ms: 0,
            next_id: 0,
            fills: 0,
            stops: 0,
        })
    }
}

impl Describe for NewsRegime {
    const NAME: &'static str = "news-regime";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    #[expect(clippy::too_many_lines, reason = "one line per setting, read as a list")]
    fn describe() -> Descriptor {
        let dec = |p: &str, d: Decimal, lo: Decimal, hi: Decimal, h: &str| {
            SettingSpec::decimal(p, d, Range::new(lo, hi), h)
        };
        let one = Decimal::ONE;
        let neg = Decimal::NEGATIVE_ONE;
        Descriptor {
            summary: "Gold, Nvidia, Micron or Zcash by a decision tree: wide market making while \
                      the home market is closed, momentum on strong news with the trend, a tighter \
                      maker otherwise; quotes pulled on sharp swings, crowded trades skipped."
                .into(),
            settings: vec![
                SettingSpec::choice(
                    "asset",
                    &["gold", "nvda", "mu", "zec"],
                    0,
                    "Gold (COMEX hours), Nvidia or Micron (Nasdaq hours), or Zcash (24/7).",
                )
                .required(),
                SettingSpec::decimal(
                    "order_size",
                    Decimal::new(1, 2),
                    Range::default(),
                    "Size of each maker order.",
                )
                .tier(Tier::Limit)
                .loosening(Loosening::Up)
                .required(),
                SettingSpec::decimal(
                    "max_position",
                    Decimal::new(5, 2),
                    Range::default(),
                    "Largest position; the momentum target.",
                )
                .tier(Tier::Limit)
                .loosening(Loosening::Up)
                .required(),
                dec(
                    "closed_spread_bps",
                    Decimal::from(80),
                    one,
                    Decimal::from(5_000),
                    "Maker distance while closed (bps).",
                ),
                dec(
                    "open_spread_bps",
                    Decimal::from(25),
                    one,
                    Decimal::from(5_000),
                    "Maker distance while open (bps).",
                ),
                dec("bull_above", Decimal::new(4, 1), Decimal::ZERO, one, "News score to go long."),
                dec(
                    "bear_below",
                    Decimal::new(-4, 1),
                    neg,
                    Decimal::ZERO,
                    "News score to go short.",
                ),
                dec(
                    "exit_band",
                    Decimal::new(1, 1),
                    Decimal::ZERO,
                    one,
                    "Hold momentum while the score stays past this.",
                ),
                dec(
                    "ai_weight",
                    Decimal::new(6, 1),
                    Decimal::ZERO,
                    one,
                    "Agent answer's weight against news tone.",
                ),
                SettingSpec::flag("allow_short", false, "Short on bad news."),
                SettingSpec::int(
                    "trend_secs",
                    1_800,
                    Range::new(Decimal::from(60), Decimal::from(86_400)),
                    "Trend time constant (s).",
                ),
                dec(
                    "slippage_bps",
                    Decimal::from(15),
                    Decimal::ZERO,
                    Decimal::from(MAX_TAKER_BPS),
                    "Taker slippage (bps).",
                ),
                dec(
                    "stop_loss_pct",
                    Decimal::new(2, 2),
                    Decimal::new(1, 3),
                    Decimal::new(5, 1),
                    "Stop loss from entry.",
                ),
                SettingSpec::int(
                    "cooldown_secs",
                    3_600,
                    Range::new(Decimal::ZERO, Decimal::from(86_400)),
                    "No entry after a stop (s).",
                ),
                SettingSpec::flag("quote", true, "Make a market when no momentum mode applies."),
                SettingSpec::int(
                    "vol_window_secs",
                    300,
                    Range::new(Decimal::from(10), Decimal::from(3_600)),
                    "Swing window (s).",
                ),
                dec(
                    "vol_pull_bps",
                    Decimal::ZERO,
                    Decimal::ZERO,
                    Decimal::from(5_000),
                    "Swing (bps) that pulls quotes; 0 off.",
                ),
                SettingSpec::int(
                    "vol_cooldown_secs",
                    600,
                    Range::new(Decimal::ZERO, Decimal::from(86_400)),
                    "Quotes stay pulled (s).",
                ),
                dec(
                    "greed_max",
                    Decimal::ONE_HUNDRED,
                    Decimal::from(50),
                    Decimal::ONE_HUNDRED,
                    "Fear & Greed that blocks a long (crypto); 100 off.",
                ),
                dec(
                    "funding_max_bps",
                    Decimal::ZERO,
                    Decimal::ZERO,
                    Decimal::from(1_000),
                    "Funding per 8 h (bps) that blocks joining; 0 off.",
                ),
            ],
            settings_schema: schemars::schema_for!(Settings),
            exchanges: vec![ExchangeNeed::new(BULLET)],
            signals: vec![
                SignalNeed::new("gold_ai", AI_MAX_AGE_SECS),
                SignalNeed::new("gold_news", NEWS_MAX_AGE_SECS),
                SignalNeed::new("nvda_ai", AI_MAX_AGE_SECS),
                SignalNeed::new("nvda_news", NEWS_MAX_AGE_SECS),
                SignalNeed::new("mu_ai", AI_MAX_AGE_SECS),
                SignalNeed::new("mu_news", NEWS_MAX_AGE_SECS),
                SignalNeed::new("zec_ai", AI_MAX_AGE_SECS),
                SignalNeed::new("zec_news", NEWS_MAX_AGE_SECS),
                SignalNeed::new(FNG, FNG_MAX_AGE_SECS),
            ],
        }
    }
}

bb_strategy_sdk::export_strategy!(NewsRegime);

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
