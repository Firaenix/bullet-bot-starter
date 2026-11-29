//! vol-updown: short "Up or Down" windows on a perp, priced by a HAR volatility forecast.
//!
//! A take on the Polymarket bots that bet on 5-minute crypto Up/Down markets, for a venue with no
//! binary markets. The clock is cut into windows of `window_mins` (5 by default, aligned to the
//! hour like the markets are). The window's open price is its strike. From 1-minute bars of the
//! mid it forecasts the next minute's volatility with HAR (`model`), and from that, the price now,
//! the time left and the recent drift, the chance the window closes above its strike. When that
//! chance passes `entry_prob` it buys `trade_usd` of the perp, when it falls under
//! `1 - entry_prob` it sells, at most once a window. It closes when the window ends, when the
//! chance turns against it (under `exit_prob` for a long), or at a stop `stop_bps` from its entry.
//!
//! A perp pays the move, not a fixed amount for being right: it wins what the price keeps
//! moving its way and loses what it moves back. Run it on paper and read the paper report.
//!
//! The market is the instance's: run one instance per market (ETH-USD, BTC-USD, ...), each with
//! its own settings. It keeps no state across markets.

mod model;

use bb_strategy_sdk::{
    CandleInterval, Decimal, Describe, Descriptor, Event, FromSettings, HistoryNeed, Intent,
    Loosening, NewOrder, OrderType, Protection, Range, ReportField, SettingSpec, Side,
    StrategyAdapter, StrategyError, StrategyReport, Tier, View, Warmup,
};
use bb_strategy_support::ioc::{MAX_IOC_BPS_FROM_MID, capped_ioc_price, two_sided_mid};
use bb_strategy_support::{ClientIdIssuer, MAX_REPORT_TEXT, clip, floor_to_step, touch};
use rust_decimal::prelude::ToPrimitive;
use serde::Deserialize;

pub use model::{HAR_LAGS, HAR_WEIGHTS, Returns, norm_cdf, p_up};

/// The bars the model is built on.
pub const BAR: CandleInterval = CandleInterval::M1;
/// A window's strike is the first price seen this soon after it opens; a window joined later is
/// watched, not traded.
pub const STRIKE_GRACE_MS: u64 = 60_000;
/// An entry not filled or answered in this long is given up on (its fill may still come).
pub const ENTRY_SETTLE_MS: u64 = 10_000;
/// A close still open this long after it was sent is sent again, crossing wider.
pub const CLOSE_RETRY_MS: u64 = 5_000;
/// The widest a close crosses: this many times `slippage_bps` (and never past the IOC cap).
pub const CLOSE_MAX_MULT: u32 = 3;

const BPS: Decimal = Decimal::from_parts(10_000, 0, 0, false, 0);

/// The settings, as JSON.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct Settings {
    /// Each window's length, in minutes.
    pub window_mins: u32,
    /// Enter when the chance of the window's side passes this (0.5 to 1).
    pub entry_prob: Decimal,
    /// Close a long when the chance of up falls under this (a short: when it passes 1 minus it).
    pub exit_prob: Decimal,
    /// No entry with less than this many seconds of the window left.
    pub entry_min_left_secs: u32,
    /// The 1-minute bars the drift is averaged over (0: no drift).
    pub drift_bars: u32,
    /// No entry when the forecast volatility per minute is above this, in basis points.
    pub max_sigma_bps: Decimal,
    /// Each entry's size, in USD.
    pub trade_usd: Decimal,
    /// The largest position it holds, in USD.
    pub cap_usd: Decimal,
    /// The stop, in basis points from the entry.
    pub stop_bps: Decimal,
    /// How far an order crosses the touch, in basis points.
    pub slippage_bps: Decimal,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            window_mins: 5,
            entry_prob: Decimal::new(65, 2),
            exit_prob: Decimal::new(45, 2),
            entry_min_left_secs: 60,
            drift_bars: 10,
            max_sigma_bps: Decimal::from(50),
            trade_usd: Decimal::from(50),
            cap_usd: Decimal::from(100),
            stop_bps: Decimal::from(40),
            slippage_bps: Decimal::from(10),
        }
    }
}

impl Settings {
    fn check(&self) -> Result<(), String> {
        let half = Decimal::new(5, 1);
        if !(1..=60).contains(&self.window_mins) {
            return Err(format!("window_mins must be 1 to 60, got {}", self.window_mins));
        }
        if self.entry_prob <= half || self.entry_prob >= Decimal::ONE {
            return Err(format!(
                "entry_prob must be above 0.5 and below 1, got {}",
                self.entry_prob
            ));
        }
        if self.exit_prob < Decimal::ZERO || self.exit_prob >= self.entry_prob {
            return Err(format!(
                "exit_prob must be 0 or more and below entry_prob, got {}",
                self.exit_prob
            ));
        }
        if u64::from(self.entry_min_left_secs) >= u64::from(self.window_mins).saturating_mul(60) {
            return Err("entry_min_left_secs must be shorter than the window".into());
        }
        if self.max_sigma_bps <= Decimal::ZERO {
            return Err("max_sigma_bps must be above 0".into());
        }
        if self.trade_usd <= Decimal::ZERO {
            return Err("trade_usd must be above 0".into());
        }
        if self.cap_usd < self.trade_usd {
            return Err("cap_usd must be at least trade_usd".into());
        }
        if self.stop_bps <= Decimal::ZERO || self.stop_bps > Decimal::from(2_000) {
            return Err(format!(
                "stop_bps must be above 0 and at most 2000, got {}",
                self.stop_bps
            ));
        }
        if self.slippage_bps < Decimal::ZERO || self.slippage_bps > MAX_IOC_BPS_FROM_MID {
            return Err(format!(
                "slippage_bps must be 0 to {MAX_IOC_BPS_FROM_MID}, got {}",
                self.slippage_bps
            ));
        }
        Ok(())
    }

    fn window_ms(&self) -> u64 {
        u64::from(self.window_mins).saturating_mul(60_000)
    }
}

/// The window being watched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Window {
    open_ms: u64,
    /// Its open price; `None` when it was joined too late to know it.
    strike: Option<Decimal>,
}

/// A close under way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Closing {
    sent_ms: Option<u64>,
    attempts: u32,
}

/// The strategy's state, for the one market of its instance.
#[derive(Debug)]
pub struct VolUpDown {
    s: Settings,
    ids: ClientIdIssuer,
    returns: Returns,
    /// The live 1-minute bar: when it opened and its last price.
    bar: Option<(u64, Decimal)>,
    /// The last closed bar's close.
    prev_close: Option<Decimal>,
    /// The last mark, used when the book has no two-sided mid.
    mark: Option<Decimal>,
    window: Option<Window>,
    /// The window the held position was entered in.
    entered: Option<u64>,
    /// When the entry in flight was sent.
    entry_sent_ms: Option<u64>,
    closing: Option<Closing>,
    last_p: Option<f64>,
    entries: u64,
    exits: u64,
    last: String,
    warmed: String,
}

fn to_f64(d: Decimal) -> Option<f64> {
    d.to_f64().filter(|f| f.is_finite())
}

fn from_bps(price: Decimal, bps: Decimal) -> Option<Decimal> {
    price.checked_mul(bps)?.checked_div(BPS)
}

impl VolUpDown {
    /// # Errors
    /// Settings it cannot run with.
    pub fn new(s: Settings) -> Result<Self, StrategyError> {
        s.check().map_err(|e| StrategyError(format!("vol-updown: {e}")))?;
        Ok(Self {
            s,
            ids: ClientIdIssuer::own(0),
            returns: Returns::default(),
            bar: None,
            prev_close: None,
            mark: None,
            window: None,
            entered: None,
            entry_sent_ms: None,
            closing: None,
            last_p: None,
            entries: 0,
            exits: 0,
            last: "waiting".into(),
            warmed: "not yet".into(),
        })
    }

    /// The price it reads: the book's two-sided mid, else the last mark.
    fn price(&self, view: &View<'_>) -> Option<Decimal> {
        view.book.and_then(two_sided_mid).or(self.mark).filter(|p| *p > Decimal::ZERO)
    }

    fn close_bar(&mut self, close: Decimal) {
        if let (Some(prev), Some(now)) = (self.prev_close.and_then(to_f64), to_f64(close)) {
            self.returns.push(prev, now);
        }
        self.prev_close = Some(close);
    }

    /// The live bar and the window move to `price` at the view's time.
    fn see(&mut self, now_ms: u64, price: Decimal) {
        let open = BAR.open_of(now_ms);
        match self.bar {
            Some((at, close)) if open > at => self.close_bar(close),
            // The clock never goes back: a view from before the live bar changes nothing.
            Some((at, _)) if open < at => return,
            _ => {}
        }
        self.bar = Some((open, price));

        let window_ms = self.s.window_ms();
        let w_open = now_ms.saturating_sub(now_ms.checked_rem(window_ms).unwrap_or(0));
        if self.window.is_none_or(|w| w_open > w.open_ms) {
            let fresh = now_ms.saturating_sub(w_open) < STRIKE_GRACE_MS;
            self.window = Some(Window { open_ms: w_open, strike: fresh.then_some(price) });
        }
    }

    /// The chance the window closes above its strike, and the volatility per bar.
    fn chance(&self, now_ms: u64, price: Decimal) -> Option<(f64, f64)> {
        let w = self.window?;
        let strike = to_f64(w.strike?)?;
        let sigma = self.returns.sigma()?;
        let end = w.open_ms.saturating_add(self.s.window_ms());
        let left_ms = end.saturating_sub(now_ms);
        let tau =
            f64::from(u32::try_from(left_ms).ok()?) / f64::from(u32::try_from(BAR.ms()).ok()?);
        let mu = self.returns.drift(usize::try_from(self.s.drift_bars).ok()?);
        let p = p_up(to_f64(price)?, strike, tau, mu, sigma)?;
        Some((p, sigma))
    }

    fn decide(&mut self, view: &View<'_>) -> Vec<Intent> {
        let Some(price) = self.price(view) else { return Vec::new() };
        self.see(view.now_ms, price);
        let chance = self.chance(view.now_ms, price);
        self.last_p = chance.map(|(p, _)| p);
        let held = view.position;
        if held.is_zero() {
            if self.closing.take().is_some() {
                self.exits = self.exits.saturating_add(1);
                self.entered = None;
            }
            return self.enter(view, price, chance);
        }
        if self.closing.is_none()
            && let Some(why) = self.exit_reason(view, price, held)
        {
            self.last = format!("closing: {why}");
            self.closing = Some(Closing { sent_ms: None, attempts: 0 });
        }
        self.close_attempt(view, price)
    }

    /// Why the held position should close now, if it should.
    fn exit_reason(&self, view: &View<'_>, price: Decimal, held: Decimal) -> Option<&'static str> {
        let open = self.window.map(|w| w.open_ms);
        if self.entered.is_none() || self.entered != open {
            return Some("the window ended");
        }
        let long = held > Decimal::ZERO;
        if let Some(entry) = view.avg_entry
            && let Some(stop) = from_bps(entry, self.s.stop_bps)
        {
            let hit = if long {
                price <= entry.saturating_sub(stop)
            } else {
                price >= entry.saturating_add(stop)
            };
            if hit {
                return Some("the stop");
            }
        }
        let exit = to_f64(self.s.exit_prob)?;
        let p = self.last_p?;
        let against = if long { p < exit } else { p > 1.0 - exit };
        against.then_some("the chance turned")
    }

    /// One reduce-only IOC for what is held, sent again every `CLOSE_RETRY_MS` until flat.
    fn close_attempt(&mut self, view: &View<'_>, price: Decimal) -> Vec<Intent> {
        let Some(mut closing) = self.closing else { return Vec::new() };
        if closing.sent_ms.is_some_and(|t| view.now_ms.saturating_sub(t) < CLOSE_RETRY_MS) {
            return Vec::new();
        }
        let held = view.position;
        let side = if held > Decimal::ZERO { Side::Sell } else { Side::Buy };
        closing.attempts = closing.attempts.saturating_add(1);
        closing.sent_ms = Some(view.now_ms);
        self.closing = Some(closing);
        let mult = Decimal::from(closing.attempts.min(CLOSE_MAX_MULT));
        let base = view.book.and_then(|b| touch(b, side)).unwrap_or(price);
        let Some(slip) = self.s.slippage_bps.checked_mul(mult) else { return Vec::new() };
        let Some(limit) = capped_ioc_price(side, base, price, slip, MAX_IOC_BPS_FROM_MID) else {
            return Vec::new();
        };
        vec![Intent::Place(NewOrder {
            symbol: view.symbol.to_owned(),
            side,
            order_type: OrderType::Market,
            price: limit,
            quantity: held.abs(),
            client_id: Some(self.ids.issue()),
            reduce_only: true,
            protect: None,
        })]
    }

    fn enter(
        &mut self,
        view: &View<'_>,
        price: Decimal,
        chance: Option<(f64, f64)>,
    ) -> Vec<Intent> {
        if view.venue_halt.is_some() || view.path_stop.is_some() {
            return Vec::new();
        }
        if self.entry_sent_ms.is_some_and(|t| view.now_ms.saturating_sub(t) < ENTRY_SETTLE_MS) {
            return Vec::new();
        }
        self.entry_sent_ms = None;
        let Some(w) = self.window else { return Vec::new() };
        if self.entered == Some(w.open_ms) || w.strike.is_none() {
            return Vec::new();
        }
        let end = w.open_ms.saturating_add(self.s.window_ms());
        let min_left = u64::from(self.s.entry_min_left_secs).saturating_mul(1_000);
        if end.saturating_sub(view.now_ms) < min_left {
            return Vec::new();
        }
        let Some((p, sigma)) = chance else { return Vec::new() };
        let (Some(entry), Some(max_sigma)) =
            (to_f64(self.s.entry_prob), self.s.max_sigma_bps.checked_div(BPS).and_then(to_f64))
        else {
            return Vec::new();
        };
        if sigma > max_sigma {
            self.last = "volatility above max_sigma_bps: no entry".into();
            return Vec::new();
        }
        let side = if p >= entry {
            Side::Buy
        } else if p <= 1.0 - entry {
            Side::Sell
        } else {
            return Vec::new();
        };
        let Some(step) = view.market.step_size.filter(|s| *s > Decimal::ZERO) else {
            self.last = "no size step from the venue yet".into();
            return Vec::new();
        };
        let usd = self.s.trade_usd.min(self.s.cap_usd);
        let Some(qty) = usd.checked_div(price).map(|q| floor_to_step(q, step)) else {
            return Vec::new();
        };
        if qty <= Decimal::ZERO {
            self.last = "trade_usd is under one size step".into();
            return Vec::new();
        }
        let base = view.book.and_then(|b| touch(b, side)).unwrap_or(price);
        let Some(limit) =
            capped_ioc_price(side, base, price, self.s.slippage_bps, MAX_IOC_BPS_FROM_MID)
        else {
            return Vec::new();
        };
        let stop_at = from_bps(price, self.s.stop_bps).and_then(|gap| match side {
            Side::Buy => price.checked_sub(gap),
            Side::Sell => price.checked_add(gap),
        });
        self.entered = Some(w.open_ms);
        self.entry_sent_ms = Some(view.now_ms);
        self.entries = self.entries.saturating_add(1);
        self.last = format!(
            "{} at a {:.0}% chance of {}",
            if side == Side::Buy { "bought" } else { "sold" },
            (if side == Side::Buy { p } else { 1.0 - p }) * 100.0,
            if side == Side::Buy { "up" } else { "down" },
        );
        vec![Intent::Place(NewOrder {
            symbol: view.symbol.to_owned(),
            side,
            order_type: OrderType::Market,
            price: limit,
            quantity: qty,
            client_id: Some(self.ids.issue()),
            reduce_only: false,
            protect: stop_at.filter(|s| *s > Decimal::ZERO).map(Protection::stop_at),
        })]
    }
}

impl StrategyAdapter for VolUpDown {
    type Report = Report;

    fn start(&mut self, view: &View<'_>) -> Result<Vec<Intent>, StrategyError> {
        self.ids = ClientIdIssuer::own(view.now_ms);
        Ok(self.decide(view))
    }

    fn on_event(&mut self, event: &Event, view: &View<'_>) -> Vec<Intent> {
        match event {
            Event::Mark(price) => {
                self.mark = Some(*price).filter(|p| *p > Decimal::ZERO);
                self.decide(view)
            }
            Event::Book | Event::Tick => self.decide(view),
            Event::Fill(trade) if !trade.quantity.is_zero() => {
                self.entry_sent_ms = None;
                Vec::new()
            }
            Event::Outcome { intent: Intent::Place(order), result }
                if !result.success && !order.reduce_only =>
            {
                self.entry_sent_ms = None;
                self.last = clip(
                    &format!("entry refused: {}", result.error.as_deref().unwrap_or("no reason")),
                    MAX_REPORT_TEXT,
                );
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn stop(&mut self, view: &View<'_>) -> Vec<Intent> {
        let mut out = vec![Intent::CancelAll];
        if !view.position.is_zero()
            && let Some(price) = self.price(view)
        {
            self.closing =
                Some(Closing { sent_ms: None, attempts: CLOSE_MAX_MULT.saturating_sub(1) });
            out.extend(self.close_attempt(view, price));
        }
        out
    }

    fn report(&self) -> Report {
        Report {
            window_mins: self.s.window_mins,
            strike: self.window.and_then(|w| w.strike),
            p_up: self.last_p.and_then(Decimal::from_f64_retain).map(|p| p.round_dp(3)),
            sigma_bps: self
                .returns
                .sigma()
                .and_then(|s| Decimal::from_f64_retain(s * 10_000.0))
                .map(|s| s.round_dp(2)),
            bars: self.returns.len(),
            entries: self.entries,
            exits: self.exits,
            last: self.last.clone(),
            warmed: self.warmed.clone(),
        }
    }

    /// The long lookback of 1-minute bars, plus one for its first return.
    fn history(&self) -> Option<HistoryNeed> {
        let need = u32::try_from(model::KEEP.saturating_add(1)).unwrap_or(u32::MAX);
        Some(HistoryNeed { interval: BAR, want: need, need })
    }

    fn warm_up(&mut self, warmup: Warmup) {
        self.warmed = match warmup {
            Warmup::Loaded { candles, source, .. } => {
                for c in &candles {
                    self.close_bar(c.close);
                }
                clip(&format!("{} past 1m bars from {source}", candles.len()), MAX_REPORT_TEXT)
            }
            Warmup::Unavailable(why) => {
                clip(&format!("live: no past bars ({why})"), MAX_REPORT_TEXT)
            }
        };
    }
}

/// What it shows on the owner's page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub window_mins: u32,
    pub strike: Option<Decimal>,
    pub p_up: Option<Decimal>,
    pub sigma_bps: Option<Decimal>,
    pub bars: usize,
    pub entries: u64,
    pub exits: u64,
    pub last: String,
    pub warmed: String,
}

impl StrategyReport for Report {
    fn headline(&self) -> String {
        let text = match self.p_up {
            Some(p) => format!(
                "{}m window, {}% chance of up. {}",
                self.window_mins,
                p.saturating_mul(Decimal::from(100)).round_dp(0),
                self.last
            ),
            None if self.bars < model::KEEP => {
                format!("Warming up: {} of {} 1m returns", self.bars, model::KEEP)
            }
            None => {
                format!("{}m windows: waiting for a window's open. {}", self.window_mins, self.last)
            }
        };
        clip(&text, MAX_REPORT_TEXT)
    }

    fn fields(&self) -> Vec<ReportField> {
        let mut fields = vec![
            ReportField::number("window_mins", Decimal::from(self.window_mins)),
            ReportField::number("bars", Decimal::from(u64::try_from(self.bars).unwrap_or(0))),
            ReportField::number("entries", Decimal::from(self.entries)),
            ReportField::number("exits", Decimal::from(self.exits)),
            ReportField::text("last", clip(&self.last, MAX_REPORT_TEXT)),
            ReportField::text("warmed_up", clip(&self.warmed, MAX_REPORT_TEXT)),
        ];
        fields.extend(self.strike.map(|s| ReportField::number("strike", s)));
        fields.extend(self.p_up.map(|p| ReportField::number("p_up", p)));
        fields.extend(self.sigma_bps.map(|s| ReportField::number("sigma_bps_per_min", s)));
        fields
    }
}

impl FromSettings for VolUpDown {
    fn from_settings(settings: &str) -> Result<Self, StrategyError> {
        let s: Settings = serde_json::from_str(settings)
            .map_err(|e| StrategyError(format!("vol-updown settings: {e}")))?;
        Self::new(s)
    }
}

impl Describe for VolUpDown {
    const NAME: &'static str = "vol-updown";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    fn describe() -> Descriptor {
        let d = Settings::default();
        let n = |v: i64| Decimal::from(v);
        Descriptor {
            summary: "Bets on short Up/Down windows with the perp: a HAR volatility forecast \
                      gives the chance the window closes above its open, and it buys or sells \
                      when that chance is high enough, closing at the window's end."
                .into(),
            settings: vec![
                SettingSpec::int(
                    "window_mins",
                    d.window_mins,
                    Range::new(n(1), n(60)),
                    "Each window's length, in minutes.",
                ),
                SettingSpec::decimal(
                    "entry_prob",
                    d.entry_prob,
                    Range::new(Decimal::new(51, 2), Decimal::new(99, 2)),
                    "Enter when the chance of up (or down) passes this.",
                ),
                SettingSpec::decimal(
                    "exit_prob",
                    d.exit_prob,
                    Range::new(Decimal::ZERO, Decimal::new(98, 2)),
                    "Close a long when the chance of up falls under this; a short, mirrored.",
                ),
                SettingSpec::int(
                    "entry_min_left_secs",
                    d.entry_min_left_secs,
                    Range::new(n(0), n(3_599)),
                    "No entry with less than this many seconds of the window left.",
                ),
                SettingSpec::int(
                    "drift_bars",
                    d.drift_bars,
                    Range::new(n(0), n(30)),
                    "1-minute bars the drift is averaged over (0: none).",
                ),
                SettingSpec::decimal(
                    "max_sigma_bps",
                    d.max_sigma_bps,
                    Range::new(n(1), n(1_000)),
                    "No entry when forecast volatility per minute is above this (bps).",
                ),
                SettingSpec::decimal(
                    "trade_usd",
                    d.trade_usd,
                    Range::new(n(1), n(100_000)),
                    "Each entry's size, in USD.",
                )
                .tier(Tier::Limit)
                .loosening(Loosening::Up),
                SettingSpec::decimal(
                    "cap_usd",
                    d.cap_usd,
                    Range::new(n(1), n(1_000_000)),
                    "The largest position it holds, in USD.",
                )
                .tier(Tier::Limit)
                .loosening(Loosening::Up),
                SettingSpec::decimal(
                    "stop_bps",
                    d.stop_bps,
                    Range::new(n(1), n(2_000)),
                    "The stop, in basis points from the entry.",
                )
                .tier(Tier::Limit)
                .loosening(Loosening::Up),
                SettingSpec::decimal(
                    "slippage_bps",
                    d.slippage_bps,
                    Range::new(n(0), n(200)),
                    "How far an order crosses the touch, in basis points.",
                ),
            ],
            settings_schema: schemars::schema_for!(Settings),
            legs: Vec::new(),
        }
    }
}

bb_strategy_sdk::export_strategy!(VolUpDown);

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
