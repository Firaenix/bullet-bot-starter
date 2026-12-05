//! stock-switch: Bullet's stock perps traded on news, each in its home exchange's session.
//!
//! Every market the instance is given (`exchanges.bullet.markets`) has its exchange in the
//! `markets` setting: a code such as `XNAS` or `XKRX` (zone, session, holidays, early closes built
//! in) or `Zone/Name HH:MM-HH:MM`. On each market, each event:
//!
//! 1. Its exchange is closed (night, weekend, holiday): flat. A position left over is closed.
//! 2. Open: the opening gap is the mid against the mid at the last close. Within
//!    `entry_window_min` of the open, a news score (`<stock>_ai`) of `bull_above` or more with a
//!    gap of `min_gap_pct` or more buys `order_usd` (the short twin: `bear_below`, a gap down,
//!    `allow_short`). The market-wide `stocks_macro` score at or below `-macro_block` blocks longs,
//!    at or above it shorts. One entry per market per session.
//! 3. A position closes when the score falls back inside `exit_band`, on a `stop_loss_pct` loss
//!    from entry, or `exit_before_close_min` before the close (early closes included).
//!
//! Earnings: the `<stock>_ai` prompt answers 0 on a reporting session, so the stock stands aside.
//! The backtest behind it (NVDA, MU, TSLA): trading with the opening gap made money, against it and
//! grids lost; see `research/stock-switch/` on its branch.

pub mod calendar;

use bb_strategy_sdk::{
    BULLET, Decimal, Describe, Descriptor, Event, ExchangeIntent, ExchangeNeed, FromSettings,
    Intent, Loosening, MarketEvent, MarketView, NewOrder, OrderBook, OrderStatus, OrderType, Range,
    ReportField, RoundingStrategy, SettingKind, SettingSpec, Side, SignalNeed, StrategyAdapter,
    StrategyError, StrategyReport, Tier, View,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;

use calendar::Exchange;

/// How long a venue read may still miss an order just sent (ms).
pub const LIST_LAG_MS: u64 = 30_000;
/// The farthest a taker order's limit may sit from the mid (bps).
const MAX_TAKER_BPS: u32 = 100;
/// The most intents one call may return.
const MAX_INTENTS: usize = 64;
/// The agent scores count for this long.
const AI_MAX_AGE_SECS: u64 = 7_200;
/// The market-wide score's name.
pub const MACRO: &str = "stocks_macro";
/// The stocks it has a news signal for: `<key>_ai`, the key being the symbol before `-USD`.
pub const STOCKS: &[&str] = &["nvda", "mu", "tsla", "skhynix", "sndk"];
/// The `markets` setting's default.
pub const DEFAULT_MARKETS: &str =
    "NVDA-USD=XNAS; MU-USD=XNAS; TSLA-USD=XNAS; SNDK-USD=XNAS; SKHYNIX-USD=XKRX";

fn default_markets() -> String {
    DEFAULT_MARKETS.into()
}
fn d(units: i64, scale: u32) -> Decimal {
    Decimal::new(units, scale)
}
fn order_usd() -> Decimal {
    d(40, 0)
}
fn bull() -> Decimal {
    d(4, 1)
}
fn bear() -> Decimal {
    d(-4, 1)
}
fn band() -> Decimal {
    d(1, 1)
}
fn min_gap() -> Decimal {
    d(5, 1)
}
fn macro_block() -> Decimal {
    d(5, 1)
}
fn stop() -> Decimal {
    d(2, 2)
}
fn slippage() -> Decimal {
    d(15, 0)
}
const fn yes() -> bool {
    true
}
const fn window() -> u32 {
    60
}
const fn before_close() -> u32 {
    5
}

/// The settings, as JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Each market's exchange: `SYMBOL=XNAS; SYMBOL=Asia/Seoul 09:00-15:30; ...`.
    #[serde(default = "default_markets")]
    pub markets: String,
    /// More closed days: `XKRX=2027-05-13 2027-09-14; SYMBOL=2027-01-02`.
    #[serde(default)]
    pub extra_holidays: String,
    /// Each position in dollars.
    #[serde(default = "order_usd")]
    pub order_usd: Decimal,
    /// News score at or above which it buys (with a gap up).
    #[serde(default = "bull")]
    pub bull_above: Decimal,
    /// News score at or below which it sells short (with a gap down, if `allow_short`).
    #[serde(default = "bear")]
    pub bear_below: Decimal,
    /// A position is held while the score stays past this (its sign follows the side).
    #[serde(default = "band")]
    pub exit_band: Decimal,
    /// The opening gap, in percent, the news must agree with to enter.
    #[serde(default = "min_gap")]
    pub min_gap_pct: Decimal,
    /// `stocks_macro` at or below minus this blocks longs, at or above it shorts.
    #[serde(default = "macro_block")]
    pub macro_block: Decimal,
    #[serde(default = "yes")]
    pub allow_short: bool,
    /// Minutes after the open an entry may still be made.
    #[serde(default = "window")]
    pub entry_window_min: u32,
    /// Minutes before the close every position is closed.
    #[serde(default = "before_close")]
    pub exit_before_close_min: u32,
    /// Loss from entry, as a fraction, that closes a position.
    #[serde(default = "stop")]
    pub stop_loss_pct: Decimal,
    /// How far past the touch a taker order may fill (bps).
    #[serde(default = "slippage")]
    pub slippage_bps: Decimal,
}

/// What a market is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Its exchange is closed (or the bot refuses orders): flat.
    Closed,
    /// Open, waiting for news and a gap that agree.
    Waiting,
    /// Open, no entry today: past the entry window, no last close yet, or already traded.
    Done,
    Long,
    Short,
}

impl State {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Closed => "closed: flat",
            Self::Waiting => "open: waiting for news",
            Self::Done => "open: done for today",
            Self::Long => "open: long",
            Self::Short => "open: short",
        }
    }
}

/// One market.
#[derive(Debug)]
struct Book {
    symbol: String,
    key: String,
    exchange: Exchange,
    state: State,
    /// The mid at the last close (before the session it is in), and the day it was taken.
    last_close: Option<Decimal>,
    /// The last mid seen while open, and its session day: becomes `last_close` at the close.
    last_open_mid: Option<(i64, Decimal)>,
    /// The session day an entry was made (one per session).
    entered_day: Option<i64>,
    gap: Option<Decimal>,
    score: Option<Decimal>,
    taker: Option<(String, u64)>,
    entries: u64,
    stops: u64,
}

#[derive(Debug)]
pub struct StockSwitch {
    settings: Settings,
    exchanges: BTreeMap<String, Exchange>,
    books: Vec<Book>,
    started_ms: u64,
    next_id: u64,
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

/// The signal key of a symbol: `NVDA-USD` is `nvda`.
#[must_use]
pub fn key_of(symbol: &str) -> String {
    symbol.split('-').next().unwrap_or(symbol).to_ascii_lowercase()
}

impl StockSwitch {
    fn next_client_id(&mut self) -> String {
        self.next_id = self.next_id.saturating_add(1);
        format!("{}-{}", self.started_ms, self.next_id)
    }

    /// `symbol`'s state, if it trades it.
    #[must_use]
    pub fn state_of(&self, symbol: &str) -> Option<State> {
        self.books.iter().find(|b| b.symbol == symbol).map(|b| b.state)
    }

    /// One taker order toward `target` coins, if none is in flight.
    fn take(&mut self, b: usize, market: &MarketView, target: Decimal, now: u64) -> Vec<Intent> {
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
        let Some(qty) = on_step(gap.abs(), market.facts.step_size) else { return Vec::new() };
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
        let client_id = self.next_client_id();
        self.books[b].taker = Some((client_id.clone(), now));
        vec![Intent::on(
            BULLET,
            ExchangeIntent::Place(NewOrder {
                symbol: market.symbol.clone(),
                side,
                order_type: OrderType::Market,
                price,
                quantity: qty,
                client_id: Some(client_id),
                // A move to flat is a close: it may never open the other way.
                reduce_only: target == Decimal::ZERO,
                protect: None,
            }),
        )]
    }

    /// Whether the position's loss from entry has passed `stop_loss_pct`.
    fn stopped(&self, market: &MarketView, mid: Decimal) -> bool {
        let Some(entry) = market.avg_entry.filter(|e| *e > Decimal::ZERO) else { return false };
        let Some(room) = entry.checked_mul(self.settings.stop_loss_pct) else { return false };
        match market.position.cmp(&Decimal::ZERO) {
            std::cmp::Ordering::Greater => entry.checked_sub(room).is_some_and(|x| mid <= x),
            std::cmp::Ordering::Less => entry.checked_add(room).is_some_and(|x| mid >= x),
            std::cmp::Ordering::Equal => false,
        }
    }

    /// Market `b`'s step.
    fn step(&mut self, b: usize, view: &View<'_>) -> Vec<Intent> {
        let Some(bullet) = view.exchange(BULLET) else { return Vec::new() };
        let Some(market) = bullet.market(&self.books[b].symbol) else { return Vec::new() };
        let now = view.now_ms;
        let s = &self.settings;
        let book = &mut self.books[b];
        let session = book.exchange.session(now);
        let mid = market.book().and_then(OrderBook::midpoint);
        let refused = bullet.venue_halt.is_some() || bullet.path_stop.is_some();

        // The close: the last mid seen while open becomes the gap's reference (also when the bot
        // was away over the close and finds a new session).
        if let Some((day, m)) = book.last_open_mid
            && (!session.open || day != session.day)
        {
            book.last_close = Some(m);
            book.last_open_mid = None;
        }
        // Started while closed: the first mid seen stands in for the close.
        if !session.open && book.last_close.is_none() {
            book.last_close = mid;
        }
        let ai = view.signal(&format!("{}_ai", book.key)).filter(|v| !v.stale).map(|v| v.value);
        book.score = ai;
        let held = market.position;

        // Closed, or no price: flat.
        let (true, Some(mid)) = (session.open && !refused, mid) else {
            book.state = State::Closed;
            book.gap = None;
            if held != Decimal::ZERO && !refused && mid.is_some() {
                return self.take(b, market, Decimal::ZERO, now);
            }
            return Vec::new();
        };
        book.last_open_mid = Some((session.day, mid));
        book.gap = book
            .last_close
            .filter(|c| *c > Decimal::ZERO)
            .and_then(|c| mid.checked_div(c))
            .and_then(|r| r.checked_sub(Decimal::ONE))
            .and_then(|r| r.checked_mul(Decimal::ONE_HUNDRED));

        // Holding: exit on the close, the stop or fading news.
        if held != Decimal::ZERO {
            let long = held > Decimal::ZERO;
            book.state = if long { State::Long } else { State::Short };
            let closing = session.to_close <= i64::from(s.exit_before_close_min);
            let neg_band = Decimal::ZERO.saturating_sub(s.exit_band);
            let faded = match ai {
                Some(v) if long => v < s.exit_band,
                Some(v) => v > neg_band,
                None => true,
            };
            let stop = self.stopped(market, mid);
            if closing || stop || faded {
                let out = self.take(b, market, Decimal::ZERO, now);
                if stop && !out.is_empty() {
                    self.books[b].stops = self.books[b].stops.saturating_add(1);
                }
                self.books[b].state = State::Done;
                return out;
            }
            return Vec::new();
        }

        let traded = book.entered_day == Some(session.day);
        let late = session.since_open > i64::from(s.entry_window_min)
            || session.to_close <= i64::from(s.exit_before_close_min);
        let (Some(gap), Some(score), false, false) = (book.gap, ai, traded, late) else {
            book.state = if traded || late || book.last_close.is_none() {
                State::Done
            } else {
                State::Waiting
            };
            return Vec::new();
        };
        book.state = State::Waiting;
        let macro_score = view.signal(MACRO).filter(|v| !v.stale).map(|v| v.value);
        let neg_block = Decimal::ZERO.saturating_sub(s.macro_block);
        let risk_off = macro_score.is_some_and(|m| m <= neg_block);
        let risk_on = macro_score.is_some_and(|m| m >= s.macro_block);
        let neg_gap = Decimal::ZERO.saturating_sub(s.min_gap_pct);
        let side = if score >= s.bull_above && gap >= s.min_gap_pct && !risk_off {
            Some(Side::Buy)
        } else if s.allow_short && score <= s.bear_below && gap <= neg_gap && !risk_on {
            Some(Side::Sell)
        } else {
            None
        };
        let Some(side) = side else { return Vec::new() };
        let Some(coins) =
            s.order_usd.checked_div(mid).and_then(|q| on_step(q, market.facts.step_size))
        else {
            return Vec::new();
        };
        if coins <= Decimal::ZERO {
            return Vec::new();
        }
        let target = if side == Side::Buy { coins } else { Decimal::ZERO.saturating_sub(coins) };
        let out = self.take(b, market, target, now);
        if !out.is_empty() {
            let book = &mut self.books[b];
            book.entered_day = Some(session.day);
            book.entries = book.entries.saturating_add(1);
            book.state = if side == Side::Buy { State::Long } else { State::Short };
        }
        out
    }

    fn step_all(&mut self, view: &View<'_>) -> Vec<Intent> {
        let mut out = Vec::new();
        for b in 0..self.books.len() {
            out.extend(self.step(b, view));
        }
        out.truncate(MAX_INTENTS);
        out
    }

    fn book_of_order(&self, id: Option<&str>) -> Option<usize> {
        let id = id?;
        self.books.iter().position(|b| b.taker.as_ref().is_some_and(|(t, _)| t == id))
    }

    /// A venue read without a taker order sent long enough before it frees it.
    fn reconcile(&mut self, view: &View<'_>) {
        let Some(bullet) = view.exchange(BULLET) else { return };
        let (Some(open), Some(read_ms)) = (&bullet.open_orders, bullet.read_started_ms) else {
            return;
        };
        for book in &mut self.books {
            if let Some((id, sent)) = &book.taker
                && read_ms >= sent.saturating_add(LIST_LAG_MS)
                && !open.iter().any(|o| o.client_id.as_deref() == Some(id.as_str()))
            {
                book.taker = None;
            }
        }
    }
}

impl StrategyAdapter for StockSwitch {
    type Report = Report;

    fn start(&mut self, view: &View<'_>) -> Result<Vec<Intent>, StrategyError> {
        self.started_ms = view.now_ms;
        let Some(bullet) = view.exchange(BULLET) else {
            return Err(StrategyError("stock-switch: no Bullet market".into()));
        };
        if bullet.markets.is_empty() {
            return Err(StrategyError("stock-switch: give it a market to trade".into()));
        }
        let mut books = Vec::new();
        for m in &bullet.markets {
            let key = key_of(&m.symbol);
            if !STOCKS.contains(&key.as_str()) {
                return Err(StrategyError(format!(
                    "stock-switch: {} has no news signal; it trades {}",
                    m.symbol,
                    STOCKS
                        .iter()
                        .map(|k| format!("{}-USD", k.to_uppercase()))
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
            let Some(exchange) = self.exchanges.get(&m.symbol).cloned() else {
                return Err(StrategyError(format!(
                    "stock-switch: give {} its exchange in `markets` (e.g. {}=XNAS)",
                    m.symbol, m.symbol
                )));
            };
            books.push(Book {
                symbol: m.symbol.clone(),
                key,
                exchange,
                state: State::Closed,
                last_close: None,
                last_open_mid: None,
                entered_day: None,
                gap: None,
                score: None,
                taker: None,
                entries: 0,
                stops: 0,
            });
        }
        self.books = books;
        Ok(self.step_all(view))
    }

    fn on_event(&mut self, event: &Event, view: &View<'_>) -> Vec<Intent> {
        match event {
            Event::Market { exchange, symbol, event } if exchange == BULLET => {
                let Some(b) = self.books.iter().position(|x| &x.symbol == symbol) else {
                    return Vec::new();
                };
                match event {
                    MarketEvent::Book => self.step(b, view),
                    MarketEvent::Fill(trade) => {
                        let id = trade.client_id.as_deref();
                        if self.book_of_order(id) == Some(b) {
                            self.books[b].taker = None;
                        }
                        Vec::new()
                    }
                    MarketEvent::Order(o)
                        if matches!(
                            o.status,
                            OrderStatus::Cancelled | OrderStatus::Rejected | OrderStatus::Filled
                        ) =>
                    {
                        if let Some(at) = self.book_of_order(o.client_id.as_deref()) {
                            self.books[at].taker = None;
                        }
                        Vec::new()
                    }
                    MarketEvent::Order(_) | MarketEvent::Mark(_) => Vec::new(),
                }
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
                if let Some(at) = self.book_of_order(order.client_id.as_deref()) {
                    self.books[at].taker = None;
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn stop(&mut self, _view: &View<'_>) -> Vec<Intent> {
        vec![Intent::on(BULLET, ExchangeIntent::CancelAll(None))]
    }

    fn report(&self) -> Report {
        Report {
            markets: self
                .books
                .iter()
                .map(|b| MarketReport {
                    symbol: b.symbol.clone(),
                    exchange: b.exchange.code.clone(),
                    state: b.state.name(),
                    score: b.score,
                    gap_pct: b.gap,
                    entries: b.entries,
                    stops: b.stops,
                })
                .collect(),
        }
    }
}

/// One market on the owner's page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketReport {
    pub symbol: String,
    pub exchange: String,
    pub state: &'static str,
    pub score: Option<Decimal>,
    pub gap_pct: Option<Decimal>,
    pub entries: u64,
    pub stops: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub markets: Vec<MarketReport>,
}

impl Report {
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
            let _ = write!(line, "{} {}", m.symbol, m.state);
            if let Some(s) = m.score {
                let _ = write!(line, ", news {}", s.round_dp(2));
            }
        }
        line
    }

    fn fields(&self) -> Vec<ReportField> {
        let mut out = Vec::new();
        for m in &self.markets {
            let k = key_of(&m.symbol);
            out.push(ReportField::text(format!("{k}_state"), m.state));
            out.push(ReportField::text(format!("{k}_exchange"), m.exchange.clone()));
            out.push(ReportField::number(format!("{k}_entries"), Decimal::from(m.entries)));
            out.push(ReportField::number(format!("{k}_stops"), Decimal::from(m.stops)));
            if let Some(s) = m.score {
                out.push(ReportField::number(format!("{k}_news_score"), s.round_dp(3)));
            }
            if let Some(g) = m.gap_pct {
                out.push(ReportField::number(format!("{k}_gap_pct"), g.round_dp(2)));
            }
        }
        out
    }
}

impl FromSettings for StockSwitch {
    fn from_settings(settings: &str) -> Result<Self, StrategyError> {
        let s: Settings = serde_json::from_str(settings)
            .map_err(|e| StrategyError(format!("stock-switch settings: {e}")))?;
        let err = |m: &str| Err(StrategyError(format!("stock-switch: {m}")));
        if s.order_usd <= Decimal::ZERO {
            return err("order_usd must be above 0");
        }
        if s.bull_above <= s.exit_band || s.exit_band < Decimal::ZERO || s.bull_above > Decimal::ONE
        {
            return err("need 0 <= exit_band < bull_above <= 1");
        }
        if s.bear_below >= Decimal::ZERO || s.bear_below < Decimal::NEGATIVE_ONE {
            return err("bear_below must be from -1 to below 0");
        }
        if s.min_gap_pct < Decimal::ZERO || s.macro_block <= Decimal::ZERO {
            return err("min_gap_pct must be 0 or above, macro_block above 0");
        }
        if s.stop_loss_pct <= Decimal::ZERO || s.stop_loss_pct >= Decimal::ONE {
            return err("stop_loss_pct must be above 0 and below 1");
        }
        if s.slippage_bps < Decimal::ZERO || s.slippage_bps > Decimal::from(MAX_TAKER_BPS) {
            return err("slippage_bps must be from 0 to 100");
        }
        let mut exchanges = calendar::parse_markets(&s.markets)
            .map_err(|e| StrategyError(format!("stock-switch: markets: {e}")))?;
        calendar::add_holidays(&mut exchanges, &s.extra_holidays)
            .map_err(|e| StrategyError(format!("stock-switch: extra_holidays: {e}")))?;
        Ok(Self { settings: s, exchanges, books: Vec::new(), started_ms: 0, next_id: 0 })
    }
}

impl Describe for StockSwitch {
    const NAME: &'static str = "stock-switch";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    fn describe() -> Descriptor {
        let dec = |p: &str, v: Decimal, lo: Decimal, hi: Decimal, h: &str| {
            SettingSpec::decimal(p, v, Range::new(lo, hi), h)
        };
        let text = |p: &str, v: &str, h: &str| SettingSpec {
            kind: SettingKind::Text(v.into()),
            ..SettingSpec::decimal(p, Decimal::ZERO, Range::default(), h)
        };
        let one = Decimal::ONE;
        let mut signals: Vec<SignalNeed> =
            STOCKS.iter().map(|k| SignalNeed::new(&format!("{k}_ai"), AI_MAX_AGE_SECS)).collect();
        signals.push(SignalNeed::new(MACRO, AI_MAX_AGE_SECS));
        Descriptor {
            summary: "Stock perps on news, each in its home exchange's session (time zone, \
                      holidays, early closes): with the news and the opening gap, flat while \
                      closed."
                .into(),
            settings: vec![
                text(
                    "markets",
                    DEFAULT_MARKETS,
                    "Each market's exchange: SYMBOL=XNAS, or SYMBOL=Zone/Name HH:MM-HH:MM; \
                     separated by ;.",
                ),
                text(
                    "extra_holidays",
                    "",
                    "More closed days: XKRX=2027-05-13 2027-09-14; SYMBOL=YYYY-MM-DD.",
                ),
                dec(
                    "order_usd",
                    order_usd(),
                    one,
                    Decimal::from(100_000),
                    "Each position in dollars.",
                )
                .tier(Tier::Limit)
                .loosening(Loosening::Up),
                dec("bull_above", bull(), Decimal::ZERO, one, "News score to buy."),
                dec(
                    "bear_below",
                    bear(),
                    Decimal::NEGATIVE_ONE,
                    Decimal::ZERO,
                    "News score to short.",
                ),
                dec(
                    "exit_band",
                    band(),
                    Decimal::ZERO,
                    one,
                    "Hold while the score stays past this.",
                ),
                dec(
                    "min_gap_pct",
                    min_gap(),
                    Decimal::ZERO,
                    Decimal::from(20),
                    "Opening gap (%) the news must agree with.",
                ),
                dec(
                    "macro_block",
                    macro_block(),
                    d(1, 2),
                    one,
                    "stocks_macro past this blocks the opposite side.",
                ),
                SettingSpec::flag("allow_short", true, "Short on bad news with a gap down."),
                SettingSpec::int(
                    "entry_window_min",
                    window(),
                    Range::new(Decimal::ONE, Decimal::from(600)),
                    "Minutes after the open an entry may be made.",
                ),
                SettingSpec::int(
                    "exit_before_close_min",
                    before_close(),
                    Range::new(Decimal::ONE, Decimal::from(120)),
                    "Minutes before the close every position closes.",
                ),
                dec("stop_loss_pct", stop(), d(1, 3), d(5, 1), "Stop loss from entry."),
                dec(
                    "slippage_bps",
                    slippage(),
                    Decimal::ZERO,
                    Decimal::from(MAX_TAKER_BPS),
                    "Taker slippage (bps).",
                ),
            ],
            settings_schema: schemars::schema_for!(Settings),
            exchanges: vec![ExchangeNeed::new(BULLET)],
            signals,
        }
    }
}

bb_strategy_sdk::export_strategy!(StockSwitch);

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
