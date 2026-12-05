//! news-regime: gold, Nvidia, Micron and Zcash on Bullet, each traded by a decision tree. One
//! instance trades every market it is given (`exchanges.bullet.markets`); each market keeps its own
//! mode, quotes, trend, stop and news score, from its own signals and its home market's hours.
//!
//! On each market:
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
//! Sizes are in dollars (`order_usd`, `max_usd`, the same on every market) or, on one market only, in
//! coins (`order_size`, `max_position`). Two switches stop quoting without touching the momentum
//! branches: `quote: false` or a market listed in `momentum_only` (momentum only there), and `vol_pull_bps` (the mid swung that far within `vol_window_secs`: no quotes for
//! `vol_cooldown_secs`). A momentum entry is skipped when it would join a crowded trade: the Fear
//! & Greed index at or past `greed_max` (crypto only), or funding past `funding_max_bps` per 8 h.

pub mod hours;
pub mod tree;

use bb_strategy_sdk::{
    BULLET, CancelOrder, Decimal, Describe, Descriptor, Event, ExchangeIntent, ExchangeNeed,
    FromSettings, Intent, Loosening, MarketEvent, MarketView, NewOrder, OrderBook, OrderStatus,
    OrderType, Range, ReportField, RoundingStrategy, SettingKind, SettingSpec, Side, SignalNeed,
    StrategyAdapter, StrategyError, StrategyReport, Tier, View,
};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fmt::Write as _;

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

    /// The asset a Bullet market is, by its symbol.
    #[must_use]
    pub fn of_symbol(symbol: &str) -> Option<Self> {
        match symbol {
            "GOLD-USD" => Some(Self::Gold),
            "NVDA-USD" => Some(Self::Nvda),
            "MU-USD" => Some(Self::Mu),
            "ZEC-USD" => Some(Self::Zec),
            _ => None,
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
    /// Only for a market whose symbol names no asset (one market): which asset it is. Each of
    /// `GOLD-USD`, `NVDA-USD`, `MU-USD` and `ZEC-USD` is known by its symbol.
    #[serde(default)]
    pub asset: Option<Asset>,
    /// Size of each maker order, in coins (one market only; `order_usd` replaces it).
    #[serde(default = "coin_order")]
    pub order_size: Decimal,
    /// The largest position, long or short, in coins; the momentum target (one market only;
    /// `max_usd` replaces it).
    #[serde(default = "coin_max")]
    pub max_position: Decimal,
    /// Size of each maker order in dollars, on every market; 0: `order_size` in coins.
    #[serde(default)]
    pub order_usd: Decimal,
    /// The largest position in dollars, on every market (the momentum target); 0: `max_position`.
    #[serde(default)]
    pub max_usd: Decimal,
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
    /// Loss from entry, as a fraction, that closes a position.
    pub stop_loss_pct: Decimal,
    /// After a stop, how long no momentum entry is made on that market (seconds).
    pub cooldown_secs: u64,
    /// Make a market when no momentum mode applies (false: momentum only, on every market).
    #[serde(default = "yes")]
    pub quote: bool,
    /// Markets that never quote, momentum only, comma-separated (e.g. `MU-USD,ZEC-USD`).
    #[serde(default)]
    pub momentum_only: String,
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

fn coin_order() -> Decimal {
    Decimal::new(1, 2)
}
fn coin_max() -> Decimal {
    Decimal::new(5, 2)
}

impl Settings {
    /// Whether `symbol` is listed in `momentum_only`.
    fn momentum_only(&self, symbol: &str) -> bool {
        self.momentum_only.split(',').map(str::trim).any(|s| s.eq_ignore_ascii_case(symbol))
    }

    fn in_dollars(&self) -> bool {
        self.order_usd > Decimal::ZERO
    }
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

/// One market's state.
#[derive(Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is one independent piece of strategy state"
)]
struct Book {
    symbol: String,
    asset: Asset,
    /// This market quotes when no momentum mode applies.
    quote: bool,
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
    fills: u64,
    stops: u64,
}

impl Book {
    fn new(symbol: &str, asset: Asset, settings: &Settings) -> Self {
        Self {
            symbol: symbol.into(),
            asset,
            quote: settings.quote && !settings.momentum_only(symbol),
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
            fills: 0,
            stops: 0,
        }
    }

    fn slot_of(&self, client_id: Option<&str>) -> Option<usize> {
        let id = client_id?;
        self.quotes.iter().position(|q| q.as_ref().is_some_and(|q| q.client_id == id))
    }

    fn is_taker(&self, client_id: Option<&str>) -> bool {
        client_id.is_some_and(|id| self.taker.as_ref().is_some_and(|t| t.client_id == id))
    }

    fn owns(&self, client_id: Option<&str>) -> bool {
        self.is_taker(client_id) || self.slot_of(client_id).is_some()
    }

    fn free(&mut self, client_id: Option<&str>) {
        if self.is_taker(client_id) {
            self.taker = None;
        } else if let Some(at) = self.slot_of(client_id) {
            self.quotes[at] = None;
        }
    }

    /// Record the mid (at most once a second) and, when its high-to-low swing over
    /// `vol_window_secs` reaches `vol_pull_bps`, pull the quotes for `vol_cooldown_secs`.
    fn update_swing(&mut self, s: &Settings, mid: Decimal, now_ms: u64) {
        if s.vol_pull_bps <= Decimal::ZERO {
            return;
        }
        if self.mids.back().is_none_or(|(at, _)| now_ms >= at.saturating_add(1_000)) {
            self.mids.push_back((now_ms, mid));
        }
        let window = s.vol_window_secs.saturating_mul(1_000);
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
        if swing.is_some_and(|sw| sw >= s.vol_pull_bps) {
            self.volatile_until_ms =
                now_ms.saturating_add(s.vol_cooldown_secs.saturating_mul(1_000));
        }
    }

    /// Whether a long, and a short, would join a crowded trade now.
    fn crowding(&self, s: &Settings, view: &View<'_>, market: &MarketView) -> (bool, bool) {
        let mut long = false;
        let mut short = false;
        if self.asset.is_crypto()
            && s.greed_max < Decimal::ONE_HUNDRED
            && let Some(fng) = view.signal(FNG).filter(|v| !v.stale)
        {
            let fear_min = Decimal::ONE_HUNDRED.saturating_sub(s.greed_max);
            long |= fng.value >= s.greed_max;
            short |= fng.value <= fear_min;
        }
        if s.funding_max_bps > Decimal::ZERO
            && let Some(rate) = market.funding_rate
            && let Some(rate_bps) = rate.checked_mul(Decimal::from(10_000))
        {
            let neg = Decimal::ZERO.saturating_sub(s.funding_max_bps);
            long |= rate_bps >= s.funding_max_bps;
            short |= rate_bps <= neg;
        }
        (long, short)
    }

    fn spread_bps(&self, s: &Settings) -> Decimal {
        if self.regime == Regime::WideMaker { s.closed_spread_bps } else { s.open_spread_bps }
    }

    /// The exponential average of the mid, with time constant `trend_secs`.
    fn update_trend(&mut self, s: &Settings, mid: Decimal, now_ms: u64) {
        let Some(prev) = self.trend else {
            self.trend = Some(mid);
            self.trend_ms = now_ms;
            return;
        };
        let dt = now_ms.saturating_sub(self.trend_ms);
        let tau = s.trend_secs.saturating_mul(1_000).max(1);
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
    fn stopped(s: &Settings, market: &MarketView, mid: Decimal) -> bool {
        let Some(entry) = market.avg_entry.filter(|e| *e > Decimal::ZERO) else { return false };
        let Some(room) = entry.checked_mul(s.stop_loss_pct) else { return false };
        // Every position, in every mode: one held through a market close, or built up by quoting,
        // is protected the same as a momentum entry.
        match market.position.cmp(&Decimal::ZERO) {
            std::cmp::Ordering::Greater => entry.checked_sub(room).is_some_and(|x| mid <= x),
            std::cmp::Ordering::Less => entry.checked_add(room).is_some_and(|x| mid >= x),
            std::cmp::Ordering::Equal => false,
        }
    }

    /// Cancel every resting quote (by client id); each side frees when the venue confirms.
    fn cancel_quotes(&mut self, now_ms: u64) -> Vec<Intent> {
        let mut out = Vec::new();
        for q in self.quotes.iter_mut().flatten() {
            if q.cancelling {
                continue;
            }
            q.cancelling = true;
            q.sent_ms = now_ms;
            out.push(cancel(&self.symbol, &q.client_id));
        }
        out
    }
}

fn cancel(symbol: &str, client_id: &str) -> Intent {
    // By client id: the order id stays empty.
    Intent::on(
        BULLET,
        ExchangeIntent::Cancel(CancelOrder {
            symbol: symbol.into(),
            order_id: String::new(),
            client_id: Some(client_id.into()),
        }),
    )
}

/// The order size and the largest position on a market at `mid`, in its coins.
#[derive(Debug, Clone, Copy)]
struct Sizes {
    order: Decimal,
    max: Decimal,
}

#[derive(Debug)]
pub struct NewsRegime {
    settings: Settings,
    books: Vec<Book>,
    started_ms: u64,
    next_id: u64,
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

    /// The first market's mode (the only one's, on one market).
    #[must_use]
    pub fn regime(&self) -> Regime {
        self.books.first().map_or(Regime::Idle, |b| b.regime)
    }

    /// `symbol`'s mode, if it trades it.
    #[must_use]
    pub fn regime_of(&self, symbol: &str) -> Option<Regime> {
        self.books.iter().find(|b| b.symbol == symbol).map(|b| b.regime)
    }

    /// The order size and largest position on `market` at `mid`: dollars over the mid on its step,
    /// or the coin settings.
    fn sizes(&self, market: &MarketView, mid: Decimal) -> Option<Sizes> {
        let s = &self.settings;
        if !s.in_dollars() {
            return Some(Sizes { order: s.order_size, max: s.max_position });
        }
        let step = market.facts.step_size;
        let order = on_step(s.order_usd.checked_div(mid)?, step)?;
        let max = on_step(s.max_usd.checked_div(mid)?, step)?;
        Some(Sizes { order, max: max.max(order) })
    }

    /// One taker order toward `target` position, if none is in flight and the gap is a step or more.
    fn take(
        &mut self,
        b: usize,
        market: &MarketView,
        target: Decimal,
        max: Decimal,
        now_ms: u64,
    ) -> Vec<Intent> {
        if self.books[b].taker.is_some() {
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
        // A close takes the whole position; an entry at most the largest position.
        let cap = if target == Decimal::ZERO { gap.abs() } else { gap.abs().min(max) };
        let Some(qty) = on_step(cap, market.facts.step_size) else {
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
        self.books[b].taker = Some(Taker {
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

    /// The maker quotes at the regime's spread. At the largest position only the side that shrinks
    /// it is quoted.
    fn quote(
        &mut self,
        b: usize,
        market: &MarketView,
        mid: Decimal,
        sizes: Sizes,
        now_ms: u64,
    ) -> Vec<Intent> {
        if sizes.order <= Decimal::ZERO {
            return Vec::new();
        }
        let spread = self.books[b].spread_bps(&self.settings);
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
                Side::Buy => market.position.checked_add(sizes.order),
                Side::Sell => market.position.checked_sub(sizes.order),
            };
            let room =
                after.is_some_and(|p| p.abs() <= sizes.max || p.abs() < market.position.abs());
            let resting = self.books[b].quotes[slot(side)].clone();
            match resting {
                Some(q)
                    if !q.cancelling
                        && q.price.checked_sub(target).is_some_and(|gap| gap.abs() >= half) =>
                {
                    if let Some(r) = self.books[b].quotes[slot(side)].as_mut() {
                        r.cancelling = true;
                        r.sent_ms = now_ms;
                    }
                    out.push(cancel(&market.symbol, &q.client_id));
                }
                None if room => {
                    let client_id = self.next_client_id();
                    let quantity = sizes.order;
                    self.books[b].quotes[slot(side)] = Some(Quote {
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

    /// Walk market `b`'s tree and act on the mode it lands on.
    fn step(&mut self, b: usize, view: &View<'_>) -> Vec<Intent> {
        let Some(bullet) = view.exchange(BULLET) else { return Vec::new() };
        let Some(market) = bullet.market(&self.books[b].symbol) else { return Vec::new() };
        let now = view.now_ms;
        let mid = market.book().and_then(OrderBook::midpoint);
        let Some(mid) = mid.filter(|_| bullet.venue_halt.is_none() && bullet.path_stop.is_none())
        else {
            let book = &mut self.books[b];
            if book.regime == Regime::Idle {
                return Vec::new();
            }
            book.before_idle = book.regime;
            book.regime = Regime::Idle;
            return book.cancel_quotes(now);
        };
        let Some(sizes) = self.sizes(market, mid) else { return Vec::new() };
        let s = &self.settings;
        let book = &mut self.books[b];
        book.update_trend(s, mid, now);
        book.update_swing(s, mid, now);
        let (ai, news) = book.asset.signals();
        book.last_score = tree::score(view.signal(ai), view.signal(news), s.ai_weight);
        book.open = hours::is_open(book.asset, now);
        book.crowded = book.crowding(s, view, market);
        book.volatile = now < book.volatile_until_ms;

        let mut stop_fired = false;
        if !book.stop_unwind && Book::stopped(s, market, mid) {
            book.stops = book.stops.saturating_add(1);
            book.cooling_until_ms = now.saturating_add(s.cooldown_secs.saturating_mul(1_000));
            book.regime = Regime::Maker;
            book.unwinding = true;
            book.stop_unwind = true;
            stop_fired = true;
        }
        // Back from idle, it carries on in the mode it was in (a momentum long stays held).
        if book.regime == Regime::Idle {
            book.regime = book.before_idle;
        }
        let current = book.regime;
        let next = tree::decide(
            s,
            &Inputs {
                open: book.open,
                score: book.last_score,
                mid,
                trend: book.trend,
                current,
                cooling: now < book.cooling_until_ms,
                volatile: book.volatile,
                crowded_long: book.crowded.0,
                crowded_short: book.crowded.1,
                quote: book.quote,
            },
        );

        let mut out = Vec::new();
        if stop_fired {
            out.extend(book.cancel_quotes(now));
        }
        if next != book.regime {
            if matches!(book.regime, Regime::Long | Regime::Short) && next.is_maker() {
                book.unwinding = true;
            }
            if matches!(next, Regime::Long | Regime::Short) {
                book.unwinding = false;
            }
            out.extend(book.cancel_quotes(now));
            book.regime = next;
        }

        match book.regime {
            Regime::Long => out.extend(self.take(b, market, sizes.max, sizes.max, now)),
            Regime::Short => {
                let target = Decimal::ZERO.checked_sub(sizes.max).unwrap_or(Decimal::ZERO);
                out.extend(self.take(b, market, target, sizes.max, now));
            }
            Regime::Maker | Regime::WideMaker | Regime::Standby => {
                if book.unwinding && market.position == Decimal::ZERO {
                    book.unwinding = false;
                    book.stop_unwind = false;
                }
                // A stop closes the position at once, even while the home market is closed.
                let close = book.unwinding && (book.open || book.stop_unwind);
                let quoting = book.regime != Regime::Standby;
                if close {
                    out.extend(self.take(b, market, Decimal::ZERO, sizes.max, now));
                } else if quoting {
                    out.extend(self.quote(b, market, mid, sizes, now));
                }
            }
            Regime::Idle => {}
        }
        out
    }

    /// Every market's step, at most 64 intents in all.
    fn step_all(&mut self, view: &View<'_>) -> Vec<Intent> {
        let mut out = Vec::new();
        for b in 0..self.books.len() {
            out.extend(self.step(b, view));
        }
        out.truncate(MAX_INTENTS);
        out
    }

    fn book_of_symbol(&self, symbol: &str) -> Option<usize> {
        self.books.iter().position(|b| b.symbol == symbol)
    }

    fn book_of_order(&self, client_id: Option<&str>) -> Option<usize> {
        self.books.iter().position(|b| b.owns(client_id))
    }

    /// A fresh venue read settles orders sent long enough before it: listed ones rest, missing
    /// ones are gone. A taker order never rests, so a read without it frees it.
    fn reconcile(&mut self, view: &View<'_>) {
        let Some(bullet) = view.exchange(BULLET) else { return };
        let (Some(open), Some(read_ms)) = (&bullet.open_orders, bullet.read_started_ms) else {
            return;
        };
        let listed = |id: &str| open.iter().any(|o| o.client_id.as_deref() == Some(id));
        for book in &mut self.books {
            for q in &mut book.quotes {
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
            if let Some(t) = &book.taker
                && read_ms >= t.sent_ms.saturating_add(LIST_LAG_MS)
                && !listed(&t.client_id)
            {
                book.taker = None;
            }
        }
    }

    fn on_market(&mut self, symbol: &str, event: &MarketEvent, view: &View<'_>) -> Vec<Intent> {
        match event {
            MarketEvent::Book => match self.book_of_symbol(symbol) {
                Some(b) => self.step(b, view),
                None => Vec::new(),
            },
            MarketEvent::Fill(trade) => {
                let id = trade.client_id.as_deref();
                let Some(b) = self.book_of_symbol(symbol).or_else(|| self.book_of_order(id)) else {
                    return Vec::new();
                };
                let book = &mut self.books[b];
                book.fills = book.fills.saturating_add(1);
                if book.is_taker(id) {
                    if let Some(t) = book.taker.as_mut() {
                        t.filled = t.filled.saturating_add(trade.quantity);
                        if t.filled >= t.quantity {
                            book.taker = None;
                        }
                    }
                } else if let Some(at) = book.slot_of(id)
                    && let Some(q) = book.quotes[at].as_mut()
                {
                    q.filled = q.filled.saturating_add(trade.quantity);
                    if q.filled >= q.quantity {
                        book.quotes[at] = None;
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
                let id = order.client_id.as_deref();
                let Some(b) = self.book_of_order(id) else { return Vec::new() };
                self.books[b].free(id);
                self.step(b, view)
            }
            MarketEvent::Order(_) | MarketEvent::Mark(_) => Vec::new(),
        }
    }
}

/// The most intents one call may return.
const MAX_INTENTS: usize = 64;

impl StrategyAdapter for NewsRegime {
    type Report = Report;

    fn start(&mut self, view: &View<'_>) -> Result<Vec<Intent>, StrategyError> {
        self.started_ms = view.now_ms;
        let Some(bullet) = view.exchange(BULLET) else {
            return Err(StrategyError("news-regime: no Bullet market".into()));
        };
        let symbols: Vec<String> = bullet.markets.iter().map(|m| m.symbol.clone()).collect();
        if symbols.is_empty() {
            return Err(StrategyError("news-regime: give it a market to trade".into()));
        }
        if symbols.len() > 1 && !self.settings.in_dollars() {
            return Err(StrategyError(
                "news-regime: on several markets, size in dollars: set order_usd and max_usd"
                    .into(),
            ));
        }
        let mut books = Vec::new();
        for symbol in &symbols {
            let asset = Asset::of_symbol(symbol).or(if symbols.len() == 1 {
                self.settings.asset
            } else {
                None
            });
            let Some(asset) = asset else {
                return Err(StrategyError(format!(
                    "news-regime: {symbol} is not one it knows; it trades GOLD-USD, NVDA-USD, \
                     MU-USD and ZEC-USD"
                )));
            };
            books.push(Book::new(symbol, asset, &self.settings));
        }
        self.books = books;
        Ok(self.step_all(view))
    }

    fn on_event(&mut self, event: &Event, view: &View<'_>) -> Vec<Intent> {
        match event {
            Event::Market { exchange, symbol, event } if exchange == BULLET => {
                self.on_market(symbol, event, view)
            }
            Event::Tick => {
                self.reconcile(view);
                self.step_all(view)
            }
            Event::Signal(_) => self.step_all(view),
            Event::Outcome {
                intent: Intent::On { intent: ExchangeIntent::Place(order), .. },
                result,
            } if !result.success => {
                let id = order.client_id.as_deref();
                if let Some(b) = self.book_of_order(id) {
                    self.books[b].free(id);
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn stop(&mut self, _view: &View<'_>) -> Vec<Intent> {
        for book in &mut self.books {
            book.quotes = [None, None];
            book.taker = None;
        }
        vec![Intent::on(BULLET, ExchangeIntent::CancelAll(None))]
    }

    fn report(&self) -> Report {
        Report {
            markets: self
                .books
                .iter()
                .map(|b| MarketReport {
                    symbol: b.symbol.clone(),
                    regime: b.regime.name(),
                    open: b.open,
                    score: b.last_score,
                    trend: b.trend,
                    fills: b.fills,
                    stops: b.stops,
                    volatile: b.volatile,
                    crowded_long: b.crowded.0,
                    crowded_short: b.crowded.1,
                })
                .collect(),
        }
    }
}

/// One market on the owner's page.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "each flag is one field on the owner's page")]
pub struct MarketReport {
    pub symbol: String,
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

/// What the owner's page shows: every market.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub markets: Vec<MarketReport>,
}

impl Report {
    /// The first market's (the only one's, on one market).
    #[must_use]
    pub fn first(&self) -> Option<&MarketReport> {
        self.markets.first()
    }

    /// `symbol`'s.
    #[must_use]
    pub fn of(&self, symbol: &str) -> Option<&MarketReport> {
        self.markets.iter().find(|m| m.symbol == symbol)
    }
}

impl StrategyReport for Report {
    fn headline(&self) -> String {
        let mut line = String::new();
        for (i, m) in self.markets.iter().enumerate() {
            if i > 0 {
                line.push_str("; ");
            }
            let score =
                m.score.map_or_else(|| "no news".to_owned(), |s| format!("news {}", s.round_dp(2)));
            let _ = write!(line, "{} {}, {score}, {} fills", m.symbol, m.regime, m.fills);
        }
        line
    }

    fn fields(&self) -> Vec<ReportField> {
        let mut out = Vec::new();
        for m in &self.markets {
            let key = m.symbol.split('-').next().unwrap_or(&m.symbol).to_ascii_lowercase();
            out.push(ReportField::text(format!("{key}_regime"), m.regime));
            out.push(ReportField::flag(format!("{key}_market_open"), m.open));
            out.push(ReportField::number(format!("{key}_fills"), Decimal::from(m.fills)));
            out.push(ReportField::number(format!("{key}_stops"), Decimal::from(m.stops)));
            out.push(ReportField::flag(format!("{key}_volatile"), m.volatile));
            out.push(ReportField::flag(format!("{key}_crowded_long"), m.crowded_long));
            out.push(ReportField::flag(format!("{key}_crowded_short"), m.crowded_short));
            if let Some(s) = m.score {
                out.push(ReportField::number(format!("{key}_news_score"), s.round_dp(3)));
            }
            if let Some(t) = m.trend {
                out.push(ReportField::number(format!("{key}_trend"), t.round_dp(4)));
            }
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
        if s.in_dollars() {
            if s.max_usd < s.order_usd {
                return err("max_usd must be at least order_usd");
            }
        } else {
            if s.order_usd < Decimal::ZERO {
                return err("order_usd must be 0 (coins) or above");
            }
            if s.order_size <= Decimal::ZERO {
                return err("order_size must be above 0");
            }
            if s.max_position < s.order_size {
                return err("max_position must be at least order_size");
            }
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
        for name in s.momentum_only.split(',').map(str::trim).filter(|n| !n.is_empty()) {
            if Asset::of_symbol(&name.to_ascii_uppercase()).is_none() {
                return err(&format!(
                    "momentum_only: {name} is not GOLD-USD, NVDA-USD, MU-USD or ZEC-USD"
                ));
            }
        }
        Ok(Self { settings: s, books: Vec::new(), started_ms: 0, next_id: 0 })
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
            summary: "Gold, Nvidia, Micron and Zcash in one instance, each by a decision tree: \
                      wide market making while its home market is closed, momentum on strong news \
                      with the trend, a tighter maker otherwise; quotes pulled on sharp swings, \
                      crowded trades skipped."
                .into(),
            settings: vec![
                SettingSpec::decimal(
                    "order_usd",
                    Decimal::ZERO,
                    Range::new(Decimal::ZERO, Decimal::from(100_000)),
                    "Each maker order in dollars, on every market; 0: order_size in coins.",
                )
                .tier(Tier::Limit)
                .loosening(Loosening::Up),
                SettingSpec::decimal(
                    "max_usd",
                    Decimal::ZERO,
                    Range::new(Decimal::ZERO, Decimal::from(1_000_000)),
                    "Largest position in dollars on each market (the momentum target); 0: \
                     max_position in coins.",
                )
                .tier(Tier::Limit)
                .loosening(Loosening::Up),
                SettingSpec::decimal(
                    "order_size",
                    Decimal::new(1, 2),
                    Range::default(),
                    "Each maker order in coins (one market, when order_usd is 0).",
                )
                .tier(Tier::Limit)
                .loosening(Loosening::Up),
                SettingSpec::decimal(
                    "max_position",
                    Decimal::new(5, 2),
                    Range::default(),
                    "Largest position in coins (one market, when max_usd is 0).",
                )
                .tier(Tier::Limit)
                .loosening(Loosening::Up),
                SettingSpec {
                    kind: SettingKind::Text(String::new()),
                    ..SettingSpec::decimal(
                        "momentum_only",
                        Decimal::ZERO,
                        Range::default(),
                        "Markets that never quote, comma-separated, e.g. MU-USD,ZEC-USD.",
                    )
                },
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
                SettingSpec::flag(
                    "quote",
                    true,
                    "Make a market when no momentum mode applies (every market).",
                ),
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
