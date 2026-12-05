//! spike-fade: on each of its markets, a ladder of post-only buys under the recent low and sells
//! over the recent high (the lowest and highest of the last `anchor_bars` one-minute closes). The
//! inner level sits `inner_bps` away (or `inner_k` times the volatility, if more); the outer levels
//! sit further, in multiples of the volatility (the EWMA of one-minute absolute moves), so they only
//! fill on a spike. Prices that spike that far tend to come back within minutes: once `hold_min`
//! minutes have passed since a market's position last grew, it closes that whole position with a
//! reduce-only IOC. Orders are sized in dollars (`order_usd` each); each market's ladder never
//! builds past `cap_usd` either way. Each ladder is set again at each of its one-minute closes; a
//! filled level comes back at the next.
//!
//! One instance trades every Bullet market it is given, except `BTC-USD` ([`REFERENCE`]), which it
//! only watches: with `btc_pause_pct` above 0, a move of that size in BTC over `btc_window_min`
//! minutes stops new positions on every market for `btc_pause_min` minutes (closing ones go on).
//! Off by default; it needs `BTC-USD` among the instance's markets.
//!
//! Each market also pauses itself: a move of `crash_pct` percent over `crash_window_min` closes stops
//! its new positions for `crash_pause_min` minutes, so it does not buy into a crash and then sell into
//! the rebound. The cap counts a held position at its cost when that is above today's value, so a
//! fall never makes room to buy more.
//!
//! The bot runs it behind its own safety layer: every order passes the owner's limits, paper
//! trading is the default, and the daily loss stop applies. A strategy only returns intents.
#![expect(
    clippy::arithmetic_side_effects,
    reason = "prices, sizes and dollars are far from Decimal's range; divisions are guarded"
)]

mod signal;

use std::collections::VecDeque;

use bb_strategy_sdk::{
    BULLET, CancelOrder, CandleInterval, Decimal, Describe, Descriptor, Event, ExchangeIntent,
    ExchangeNeed, FromSettings, HistoryNeed, Intent, Loosening, MarketEvent, MarketView, NewOrder,
    OrderBook, OrderStatus, OrderType, Range, ReportField, RoundingStrategy, SettingSpec, Side,
    StrategyAdapter, StrategyError, StrategyReport, Tier, View, Warmup,
};
use serde::{Deserialize, Serialize};
pub use signal::{Bars, Shape, ceil_to, floor_to, moved_bps};

/// How long a venue read may still miss an order just sent or cancelled (ms).
pub const LIST_LAG_MS: u64 = 30_000;
/// How long an exit IOC is given before another may be sent (ms).
pub const EXIT_RETRY_MS: u64 = 30_000;
/// A position worth less than this (USD) is dust: no exit is sent for it.
pub const DUST_USD: Decimal = Decimal::from_parts(5, 0, 0, false, 1);
/// Past one-minute bars asked for at start (they warm the first market).
pub const HISTORY_BARS: u32 = 300;
/// The market it watches for the BTC pause and never trades.
pub const REFERENCE: &str = "BTC-USD";
const MINUTE_MS: u64 = 60_000;
const BPS: Decimal = Decimal::from_parts(10_000, 0, 0, false, 0);

/// The settings, as JSON. Every market uses the same ones.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Levels on each side.
    pub levels: u32,
    /// One-minute closes the low and high are taken over.
    pub anchor_bars: u32,
    /// The inner level's distance from the anchor, in basis points (its floor).
    pub inner_bps: Decimal,
    /// The inner level's distance in multiples of the volatility, when that is more.
    pub inner_k: Decimal,
    /// The second level's distance in multiples of the volatility.
    pub spike_k_first: Decimal,
    /// How much further each next level sits, in multiples of the volatility.
    pub spike_k_step: Decimal,
    /// The outer levels' smallest distance, in basis points.
    pub spike_floor_bps: Decimal,
    /// Minutes after a market's position last grew before it is closed.
    pub hold_min: u32,
    /// The volatility's EWMA span, in one-minute bars.
    pub vol_span: u32,
    /// Smallest move of a level's target, in basis points, that re-places it.
    pub requote_bps: Decimal,
    /// Smallest move of a level's target as a share of its distance that re-places it.
    pub requote_frac: Decimal,
    /// The exit IOC's worst price, in basis points past the touch.
    pub exit_cap_bps: Decimal,
    /// Dollars per order.
    pub order_usd: Decimal,
    /// The largest position it builds on each market, long or short, in dollars.
    pub cap_usd: Decimal,
    /// BTC's move over `btc_window_min` minutes, in percent, that pauses new positions; 0 is off.
    #[serde(default)]
    pub btc_pause_pct: Decimal,
    /// The minutes BTC's move is measured over.
    #[serde(default = "default_btc_window")]
    pub btc_window_min: u32,
    /// The minutes new positions stay paused.
    #[serde(default = "default_btc_pause")]
    pub btc_pause_min: u32,
    /// A market's own move, in percent over `crash_window_min` closes, that pauses its new
    /// positions; 0 is off.
    #[serde(default = "default_crash_pct")]
    pub crash_pct: Decimal,
    /// The one-minute closes a market's crash move is measured over.
    #[serde(default = "default_crash_window")]
    pub crash_window_min: u32,
    /// The minutes a market's new positions stay paused after a crash move.
    #[serde(default = "default_btc_pause")]
    pub crash_pause_min: u32,
}

fn default_crash_pct() -> Decimal {
    Decimal::from(5)
}

fn default_crash_window() -> u32 {
    5
}

fn default_btc_window() -> u32 {
    60
}

fn default_btc_pause() -> u32 {
    60
}

/// One level's order: what was sent and how much of it has filled.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Quote {
    client_id: String,
    price: Decimal,
    quantity: Decimal,
    filled: Decimal,
    sent_ms: u64,
    cancelling: bool,
}

/// The exit IOC in flight.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Exit {
    client_id: String,
    sent_ms: u64,
}

/// One traded market's state.
#[derive(Debug)]
struct Book {
    symbol: String,
    bars: Bars,
    /// Bids then asks, `levels` each.
    quotes: Vec<Option<Quote>>,
    /// A level filled in full stays empty until this minute opens.
    blocked_until: Vec<u64>,
    exit: Option<Exit>,
    /// When the position last grew.
    last_add_ms: Option<u64>,
    fills: u64,
    exits: u64,
    /// Its last closes, for the crash pause.
    recent: VecDeque<Decimal>,
    /// Its new positions wait until then (the crash pause).
    paused_until_ms: u64,
    crash_pauses: u64,
}

/// BTC's one-minute closes, for the pause.
#[derive(Debug, Default)]
struct Reference {
    live: Option<(u64, Decimal)>,
    closes: VecDeque<Decimal>,
}

impl Reference {
    /// The mid at `now_ms`; the move over `window` closes, in percent, when a bar just closed.
    fn see(&mut self, now_ms: u64, mid: Decimal, window: usize) -> Option<Decimal> {
        let open = CandleInterval::M1.open_of(now_ms);
        let mut moved = None;
        match self.live {
            Some((at, close)) if open > at => {
                self.closes.push_back(close);
                while self.closes.len() > window.saturating_add(1) {
                    self.closes.pop_front();
                }
                if self.closes.len() > window
                    && let Some(first) = self.closes.front().copied().filter(|f| *f > Decimal::ZERO)
                {
                    moved = Some(((close / first) - Decimal::ONE).abs() * Decimal::ONE_HUNDRED);
                }
            }
            Some((at, _)) if open < at => return None,
            _ => {}
        }
        self.live = Some((open, mid));
        moved
    }
}

/// The strategy's state.
#[derive(Debug)]
pub struct SpikeFade {
    settings: Settings,
    shape: Shape,
    books: Vec<Book>,
    reference: Reference,
    /// New positions wait until then (the BTC pause).
    paused_until_ms: u64,
    pauses: u64,
    /// Past closes for the first market, kept until `start` knows the markets.
    warm: Vec<Decimal>,
    started_ms: u64,
    next_id: u64,
    warmed: String,
}

impl Book {
    fn new(symbol: &str, shape: &Shape, settings: &Settings) -> Self {
        let slots = shape.levels.saturating_mul(2);
        Self {
            symbol: symbol.into(),
            bars: Bars::new(usize::try_from(settings.anchor_bars).unwrap_or(1), settings.vol_span),
            quotes: vec![None; slots],
            blocked_until: vec![0; slots],
            exit: None,
            last_add_ms: None,
            fills: 0,
            exits: 0,
            recent: VecDeque::new(),
            paused_until_ms: 0,
            crash_pauses: 0,
        }
    }

    /// A closed bar's close: a move of `pct` percent over `window` closes pauses it until
    /// `now_ms + pause_ms`.
    fn crash_check(
        &mut self,
        close: Decimal,
        window: usize,
        pct: Decimal,
        now_ms: u64,
        pause_ms: u64,
    ) {
        self.recent.push_back(close);
        while self.recent.len() > window.saturating_add(1) {
            self.recent.pop_front();
        }
        if pct <= Decimal::ZERO || self.recent.len() <= window {
            return;
        }
        let Some(first) = self.recent.front().copied().filter(|f| *f > Decimal::ZERO) else {
            return;
        };
        let moved = ((close / first) - Decimal::ONE).abs() * Decimal::ONE_HUNDRED;
        if moved >= pct {
            if now_ms >= self.paused_until_ms {
                self.crash_pauses = self.crash_pauses.saturating_add(1);
            }
            self.paused_until_ms = now_ms.saturating_add(pause_ms);
        }
    }

    fn slot_of(&self, client_id: Option<&str>) -> Option<usize> {
        let id = client_id?;
        self.quotes.iter().position(|q| q.as_ref().is_some_and(|q| q.client_id == id))
    }

    fn is_exit(&self, client_id: Option<&str>) -> bool {
        client_id.is_some_and(|id| self.exit.as_ref().is_some_and(|e| e.client_id == id))
    }
}

impl SpikeFade {
    fn levels(&self) -> usize {
        self.shape.levels
    }

    fn next_client_id(&mut self) -> String {
        self.next_id = self.next_id.saturating_add(1);
        format!("{}-{}", self.started_ms, self.next_id)
    }

    fn book_index(&self, symbol: &str) -> Option<usize> {
        self.books.iter().position(|b| b.symbol == symbol)
    }

    fn paused(&self, now_ms: u64) -> bool {
        now_ms < self.paused_until_ms
    }

    /// Size of one order at `mid`, on the venue's step.
    fn order_qty(&self, market: &MarketView, mid: Decimal) -> Decimal {
        if mid <= Decimal::ZERO {
            return Decimal::ZERO;
        }
        let raw = self.settings.order_usd / mid;
        match market.facts.step_size.filter(|s| *s > Decimal::ZERO) {
            Some(_) => floor_to(raw, market.facts.step_size),
            None => raw.round_dp_with_strategy(6, RoundingStrategy::ToZero),
        }
    }

    /// The price each level of book `b` wants now (`None`: no order there), bids then asks.
    fn wanted(
        &self,
        b: usize,
        market: &MarketView,
        mid: Decimal,
        qty: Decimal,
        now_ms: u64,
    ) -> Vec<Option<Decimal>> {
        let levels = self.levels();
        let mut out = vec![None; levels.saturating_mul(2)];
        let Some((bids, asks)) = self.books[b].bars.targets(&self.shape) else { return out };
        if qty <= Decimal::ZERO {
            return out;
        }
        let tick = market.facts.tick_size;
        let best_bid = market.book().and_then(OrderBook::best_bid).map(|l| l.price);
        let best_ask = market.book().and_then(OrderBook::best_ask).map(|l| l.price);
        let cap = self.settings.cap_usd;
        let position = market.position;
        let paused = self.paused(now_ms) || now_ms < self.books[b].paused_until_ms;
        // A held position counts at its cost when that is above its value now: a fall makes no room.
        let held_px = market.avg_entry.map_or(mid, |e| e.max(mid));
        let long_value = |coins: Decimal| {
            if position > Decimal::ZERO {
                position * held_px + (coins - position) * mid
            } else {
                coins * mid
            }
        };
        let short_value = |coins: Decimal| {
            if position < Decimal::ZERO {
                -position * held_px + (position - coins) * mid
            } else {
                -coins * mid
            }
        };
        // Paused: only the side that shrinks the position rests.
        if !(paused && position >= Decimal::ZERO) {
            let mut run = position;
            for (level, raw) in bids.iter().enumerate() {
                let after = run + qty;
                if long_value(after) > cap {
                    break;
                }
                run = after;
                let price = floor_to(*raw, tick);
                // A bid at or over the best ask would take: post-only refuses it.
                if price > Decimal::ZERO && best_ask.is_none_or(|a| price < a) {
                    out[level] = Some(price);
                }
            }
        }
        if !(paused && position <= Decimal::ZERO) {
            let mut run = position;
            for (level, raw) in asks.iter().enumerate() {
                let after = run - qty;
                if short_value(after) > cap {
                    break;
                }
                run = after;
                let price = ceil_to(*raw, tick);
                if best_bid.is_none_or(|p| price > p) {
                    out[levels.saturating_add(level)] = Some(price);
                }
            }
        }
        out
    }

    /// The smallest move of `level`'s target on book `b` that re-places it, in basis points.
    fn requote_at(&self, b: usize, level: usize) -> Decimal {
        let sigma = self.books[b].bars.sigma().unwrap_or(Decimal::ZERO);
        let frac = self.settings.requote_frac * self.shape.distance(level, sigma);
        self.settings.requote_bps.max(frac)
    }

    /// Set book `b`'s ladder: place empty levels, cancel those that moved or are no longer wanted.
    fn quote(&mut self, b: usize, view: &View<'_>) -> Vec<Intent> {
        let Some(bullet) = view.exchange(BULLET) else { return Vec::new() };
        let Some(market) = bullet.market(&self.books[b].symbol) else { return Vec::new() };
        // The venue or the bot refuses new orders for now: wait.
        if bullet.venue_halt.is_some() || bullet.path_stop.is_some() {
            return Vec::new();
        }
        let Some(mid) = market.book().and_then(OrderBook::midpoint) else { return Vec::new() };
        let qty = self.order_qty(market, mid);
        let wanted = self.wanted(b, market, mid, qty, view.now_ms);
        let symbol = market.symbol.clone();
        let levels = self.levels();
        let mut out = Vec::new();
        for (at, want) in wanted.into_iter().enumerate() {
            let level = at.checked_rem(levels).unwrap_or(0);
            let side = if at < levels { Side::Buy } else { Side::Sell };
            let threshold = self.requote_at(b, level);
            let blocked = view.now_ms < self.books[b].blocked_until[at];
            let fresh = if self.books[b].quotes[at].is_none() && want.is_some() && !blocked {
                Some(self.next_client_id())
            } else {
                None
            };
            let book = &mut self.books[b];
            match (&mut book.quotes[at], want) {
                (Some(q), _) if q.cancelling => {}
                (Some(q), None) => {
                    q.cancelling = true;
                    q.sent_ms = view.now_ms;
                    out.push(cancel(&symbol, &q.client_id));
                }
                (Some(q), Some(price)) => {
                    if moved_bps(q.price, price) >= threshold {
                        q.cancelling = true;
                        q.sent_ms = view.now_ms;
                        out.push(cancel(&symbol, &q.client_id));
                    }
                }
                (None, Some(price)) => {
                    if let Some(client_id) = fresh {
                        book.quotes[at] = Some(Quote {
                            client_id: client_id.clone(),
                            price,
                            quantity: qty,
                            filled: Decimal::ZERO,
                            sent_ms: view.now_ms,
                            cancelling: false,
                        });
                        out.push(Intent::on(
                            BULLET,
                            ExchangeIntent::Place(NewOrder {
                                symbol: symbol.clone(),
                                side,
                                order_type: OrderType::PostOnly,
                                price,
                                quantity: qty,
                                client_id: Some(client_id),
                                reduce_only: false,
                                protect: None,
                            }),
                        ));
                    }
                }
                (None, None) => {}
            }
        }
        out
    }

    /// Close book `b`'s whole position with a reduce-only IOC once `hold_min` minutes have passed
    /// since it last grew.
    fn exit_due(&mut self, b: usize, view: &View<'_>) -> Vec<Intent> {
        let Some(bullet) = view.exchange(BULLET) else { return Vec::new() };
        let Some(market) = bullet.market(&self.books[b].symbol) else { return Vec::new() };
        if bullet.venue_halt.is_some() {
            return Vec::new();
        }
        let book = &self.books[b];
        if book.exit.as_ref().is_some_and(|e| view.now_ms < e.sent_ms.saturating_add(EXIT_RETRY_MS))
        {
            return Vec::new();
        }
        let hold_ms = u64::from(self.settings.hold_min).saturating_mul(MINUTE_MS);
        let Some(added) = book.last_add_ms else { return Vec::new() };
        if view.now_ms < added.saturating_add(hold_ms) {
            return Vec::new();
        }
        let position = market.position;
        let Some(ob) = market.book() else { return Vec::new() };
        let Some(mid) = ob.midpoint() else { return Vec::new() };
        let qty = floor_to(position.abs(), market.facts.step_size);
        if qty <= Decimal::ZERO || qty * mid < DUST_USD {
            return Vec::new();
        }
        let cap = self.settings.exit_cap_bps / BPS;
        let tick = market.facts.tick_size;
        let (side, price) = if position > Decimal::ZERO {
            let touch = ob.best_bid().map_or(mid, |l| l.price);
            (Side::Sell, floor_to(touch * (Decimal::ONE - cap), tick))
        } else {
            let touch = ob.best_ask().map_or(mid, |l| l.price);
            (Side::Buy, ceil_to(touch * (Decimal::ONE + cap), tick))
        };
        if price <= Decimal::ZERO {
            return Vec::new();
        }
        let symbol = market.symbol.clone();
        let client_id = format!("x{}", self.next_client_id());
        self.books[b].exit = Some(Exit { client_id: client_id.clone(), sent_ms: view.now_ms });
        vec![Intent::on(
            BULLET,
            ExchangeIntent::Place(NewOrder {
                symbol,
                side,
                order_type: OrderType::Market,
                price,
                quantity: qty,
                client_id: Some(client_id),
                reduce_only: true,
                protect: None,
            }),
        )]
    }

    /// BTC's mid moves its bars; a big enough move starts the pause.
    fn on_reference(&mut self, view: &View<'_>) {
        if self.settings.btc_pause_pct <= Decimal::ZERO {
            return;
        }
        let Some(mid) = view
            .exchange(BULLET)
            .and_then(|e| e.market(REFERENCE))
            .and_then(MarketView::book)
            .and_then(OrderBook::midpoint)
        else {
            return;
        };
        let window = usize::try_from(self.settings.btc_window_min).unwrap_or(60);
        if let Some(moved) = self.reference.see(view.now_ms, mid, window)
            && moved >= self.settings.btc_pause_pct
        {
            let pause_ms = u64::from(self.settings.btc_pause_min).saturating_mul(MINUTE_MS);
            if !self.paused(view.now_ms) {
                self.pauses = self.pauses.saturating_add(1);
            }
            self.paused_until_ms = view.now_ms.saturating_add(pause_ms);
        }
    }

    /// Book `b`'s mid moves its bars; at each of its one-minute closes the exit is checked and the
    /// ladder set.
    fn on_book(&mut self, b: usize, view: &View<'_>) -> Vec<Intent> {
        let Some(mid) = view
            .exchange(BULLET)
            .and_then(|e| e.market(&self.books[b].symbol))
            .and_then(MarketView::book)
            .and_then(OrderBook::midpoint)
        else {
            return Vec::new();
        };
        if !self.books[b].bars.see(view.now_ms, mid) {
            return Vec::new();
        }
        if let Some(close) = self.books[b].bars.last_close() {
            let window = usize::try_from(self.settings.crash_window_min).unwrap_or(5);
            let pause_ms = u64::from(self.settings.crash_pause_min).saturating_mul(MINUTE_MS);
            let pct = self.settings.crash_pct;
            self.books[b].crash_check(close, window, pct, view.now_ms, pause_ms);
        }
        let mut out = self.exit_due(b, view);
        out.extend(self.quote(b, view));
        out
    }

    fn find(&self, client_id: Option<&str>) -> Option<(usize, Option<usize>)> {
        self.books.iter().enumerate().find_map(|(b, book)| {
            if book.is_exit(client_id) {
                Some((b, None))
            } else {
                book.slot_of(client_id).map(|s| (b, Some(s)))
            }
        })
    }

    fn on_fill(&mut self, b: usize, trade: &bb_strategy_sdk::Trade, view: &View<'_>) {
        let id = trade.client_id.as_deref();
        let position = view
            .exchange(BULLET)
            .and_then(|e| e.market(&self.books[b].symbol))
            .map_or(Decimal::ZERO, |m| m.position);
        let book = &mut self.books[b];
        if book.is_exit(id) {
            book.exits = book.exits.saturating_add(1);
            return;
        }
        let Some(at) = book.slot_of(id) else { return };
        book.fills = book.fills.saturating_add(1);
        let grew = match trade.side {
            Side::Buy => position > Decimal::ZERO,
            Side::Sell => position < Decimal::ZERO,
        };
        if grew {
            book.last_add_ms = Some(view.now_ms);
        }
        if let Some(q) = book.quotes[at].as_mut() {
            q.filled += trade.quantity;
            if q.filled >= q.quantity {
                book.quotes[at] = None;
                book.blocked_until[at] =
                    CandleInterval::M1.open_of(view.now_ms).saturating_add(MINUTE_MS);
            }
        }
    }

    /// A fresh venue read: an order it omits, sent long enough before the read began, is gone;
    /// one it lists still rests, so a cancel that did not take is sent again at the next close.
    fn reconcile(&mut self, view: &View<'_>) {
        let Some(bullet) = view.exchange(BULLET) else { return };
        let (Some(open), Some(read_ms)) = (&bullet.open_orders, bullet.read_started_ms) else {
            return;
        };
        for book in &mut self.books {
            for q in &mut book.quotes {
                let Some(quote) = q.as_mut() else { continue };
                if read_ms < quote.sent_ms.saturating_add(LIST_LAG_MS) {
                    continue;
                }
                if open.iter().any(|o| o.client_id.as_deref() == Some(quote.client_id.as_str())) {
                    quote.cancelling = false;
                } else {
                    *q = None;
                }
            }
            // Flat: nothing to hold.
            if bullet.market(&book.symbol).is_some_and(|m| m.position == Decimal::ZERO) {
                book.last_add_ms = None;
            }
        }
    }

    fn on_market(&mut self, symbol: &str, event: &MarketEvent, view: &View<'_>) -> Vec<Intent> {
        if symbol == REFERENCE {
            if matches!(event, MarketEvent::Book | MarketEvent::Mark(_)) {
                self.on_reference(view);
            }
            return Vec::new();
        }
        let Some(b) = self.book_index(symbol) else { return Vec::new() };
        match event {
            MarketEvent::Book | MarketEvent::Mark(_) => self.on_book(b, view),
            MarketEvent::Fill(trade) => {
                self.on_fill(b, trade, view);
                Vec::new()
            }
            MarketEvent::Order(order) => {
                let id = order.client_id.as_deref();
                let ended = matches!(
                    order.status,
                    OrderStatus::Cancelled | OrderStatus::Rejected | OrderStatus::Filled
                );
                if !ended || self.books[b].is_exit(id) {
                    // An IOC's remainder is retried after `EXIT_RETRY_MS`.
                    return Vec::new();
                }
                let Some(at) = self.books[b].slot_of(id) else { return Vec::new() };
                if order.status == OrderStatus::Filled {
                    self.books[b].blocked_until[at] =
                        CandleInterval::M1.open_of(view.now_ms).saturating_add(MINUTE_MS);
                }
                self.books[b].quotes[at] = None;
                // A level cancelled to move it goes back at its new price at once.
                if order.status == OrderStatus::Cancelled {
                    self.quote(b, view)
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn new(settings: Settings) -> Self {
        let levels = usize::try_from(settings.levels).unwrap_or(1);
        let shape = Shape {
            levels,
            inner_bps: settings.inner_bps,
            inner_k: settings.inner_k,
            spike_k_first: settings.spike_k_first,
            spike_k_step: settings.spike_k_step,
            spike_floor_bps: settings.spike_floor_bps,
        };
        Self {
            shape,
            books: Vec::new(),
            reference: Reference::default(),
            paused_until_ms: 0,
            pauses: 0,
            warm: Vec::new(),
            started_ms: 0,
            next_id: 0,
            warmed: "not yet".into(),
            settings,
        }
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

impl StrategyAdapter for SpikeFade {
    type Report = Report;

    fn start(&mut self, view: &View<'_>) -> Result<Vec<Intent>, StrategyError> {
        self.started_ms = view.now_ms;
        let Some(bullet) = view.exchange(BULLET) else {
            return Err(StrategyError("spike-fade: no Bullet market".into()));
        };
        let symbols: Vec<String> =
            bullet.markets.iter().map(|m| m.symbol.clone()).filter(|s| s != REFERENCE).collect();
        if symbols.is_empty() {
            return Err(StrategyError(format!(
                "spike-fade: give it a market to trade besides {REFERENCE}"
            )));
        }
        if self.settings.btc_pause_pct > Decimal::ZERO && bullet.market(REFERENCE).is_none() {
            return Err(StrategyError(format!(
                "spike-fade: btc_pause_pct is on, so {REFERENCE} must be among the instance's markets"
            )));
        }
        self.books = symbols.iter().map(|s| Book::new(s, &self.shape, &self.settings)).collect();
        // The past bars are the first market's.
        let warm = std::mem::take(&mut self.warm);
        if let Some(first) = self.books.first_mut() {
            for close in warm {
                first.bars.push_close(close);
                first.recent.push_back(close);
                while first.recent.len() > 241 {
                    first.recent.pop_front();
                }
            }
        }
        let mut out = Vec::new();
        for b in 0..self.books.len() {
            let market = bullet.market(&self.books[b].symbol);
            // A position left from an earlier run is held from now, then closed.
            if market.is_some_and(|m| m.position != Decimal::ZERO) {
                self.books[b].last_add_ms = Some(view.now_ms);
            }
            if let Some(mid) = market.and_then(MarketView::book).and_then(OrderBook::midpoint) {
                self.books[b].bars.see(view.now_ms, mid);
            }
            out.extend(self.quote(b, view));
        }
        self.on_reference(view);
        Ok(out)
    }

    fn on_event(&mut self, event: &Event, view: &View<'_>) -> Vec<Intent> {
        match event {
            Event::Market { exchange, symbol, event } if exchange == BULLET => {
                self.on_market(symbol, event, view)
            }
            Event::Tick => {
                self.reconcile(view);
                self.on_reference(view);
                let mut out = Vec::new();
                for b in 0..self.books.len() {
                    let step = self.on_book(b, view);
                    if step.is_empty() {
                        out.extend(self.exit_due(b, view));
                    } else {
                        out.extend(step);
                    }
                }
                out
            }
            Event::Outcome {
                intent: Intent::On { intent: ExchangeIntent::Place(order), .. },
                result,
            } if !result.success => {
                match self.find(order.client_id.as_deref()) {
                    Some((b, None)) => self.books[b].exit = None,
                    Some((b, Some(at))) => self.books[b].quotes[at] = None,
                    None => {}
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn stop(&mut self, _view: &View<'_>) -> Vec<Intent> {
        for book in &mut self.books {
            book.quotes.iter_mut().for_each(|q| *q = None);
        }
        // Every market of the exchange.
        vec![Intent::on(BULLET, ExchangeIntent::CancelAll(None))]
    }

    fn report(&self) -> Report {
        Report {
            markets: self
                .books
                .iter()
                .map(|b| MarketReport {
                    symbol: b.symbol.clone(),
                    sigma_bps: b.bars.sigma(),
                    resting: b.quotes.iter().filter(|q| q.is_some()).count(),
                    slots: b.quotes.len(),
                    fills: b.fills,
                    exits: b.exits,
                    crash_pauses: b.crash_pauses,
                })
                .collect(),
            pauses: self.pauses,
            btc_pause_on: self.settings.btc_pause_pct > Decimal::ZERO,
            warmed: self.warmed.clone(),
        }
    }

    fn history(&self) -> Option<HistoryNeed> {
        Some(HistoryNeed { interval: CandleInterval::M1, want: HISTORY_BARS, need: 30 })
    }

    fn warm_up(&mut self, warmup: Warmup) {
        self.warmed = match warmup {
            Warmup::Loaded { candles, source, .. } => {
                self.warm = candles.iter().map(|c| c.close).collect();
                format!("{} past minutes from {source} for the first market", candles.len())
            }
            Warmup::Unavailable(why) => format!("live: no past bars ({why})"),
        };
    }
}

/// One market's part of the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarketReport {
    pub symbol: String,
    pub sigma_bps: Option<Decimal>,
    pub resting: usize,
    pub slots: usize,
    pub fills: u64,
    pub exits: u64,
    pub crash_pauses: u64,
}

/// What it shows on the owner's page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub markets: Vec<MarketReport>,
    pub pauses: u64,
    pub btc_pause_on: bool,
    pub warmed: String,
}

impl StrategyReport for Report {
    fn headline(&self) -> String {
        let resting: usize = self.markets.iter().map(|m| m.resting).sum();
        let slots: usize = self.markets.iter().map(|m| m.slots).sum();
        let fills: u64 = self.markets.iter().map(|m| m.fills).sum();
        let exits: u64 = self.markets.iter().map(|m| m.exits).sum();
        let warming = self.markets.iter().filter(|m| m.sigma_bps.is_none()).count();
        let mut line = format!(
            "{} markets, {resting} of {slots} orders resting, {fills} fills, {exits} exits",
            self.markets.len()
        );
        if warming > 0 {
            line = format!("{line}, {warming} warming up");
        }
        if self.btc_pause_on {
            line = format!("{line}, {} BTC pauses", self.pauses);
        }
        line
    }

    fn fields(&self) -> Vec<ReportField> {
        let count = |n: usize| Decimal::from(u64::try_from(n).unwrap_or(0));
        let mut fields = Vec::new();
        for m in &self.markets {
            let key: String = m
                .symbol
                .to_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            fields.push(ReportField::number(format!("{key}_resting"), count(m.resting)));
            fields.push(ReportField::number(format!("{key}_fills"), Decimal::from(m.fills)));
            fields.push(ReportField::number(format!("{key}_exits"), Decimal::from(m.exits)));
            fields.push(ReportField::number(
                format!("{key}_crash_pauses"),
                Decimal::from(m.crash_pauses),
            ));
            if let Some(s) = m.sigma_bps {
                fields.push(
                    ReportField::number(format!("{key}_volatility"), s.round_dp(2)).unit("bps"),
                );
            }
        }
        fields.push(ReportField::flag("btc_pause_on", self.btc_pause_on));
        fields.push(ReportField::number("btc_pauses", Decimal::from(self.pauses)));
        fields.push(ReportField::text(
            "warmed_up",
            self.warmed.chars().take(200).collect::<String>(),
        ));
        fields
    }
}

fn check(ok: bool, why: &str) -> Result<(), StrategyError> {
    if ok { Ok(()) } else { Err(StrategyError(format!("spike-fade: {why}"))) }
}

impl FromSettings for SpikeFade {
    fn from_settings(settings: &str) -> Result<Self, StrategyError> {
        let s: Settings = serde_json::from_str(settings)
            .map_err(|e| StrategyError(format!("spike-fade settings: {e}")))?;
        let pos = |d: Decimal| d > Decimal::ZERO;
        check((1..=10).contains(&s.levels), "levels must be 1 to 10")?;
        check((1..=60).contains(&s.anchor_bars), "anchor_bars must be 1 to 60")?;
        check((2..=2_000).contains(&s.vol_span), "vol_span must be 2 to 2000")?;
        check((1..=1_440).contains(&s.hold_min), "hold_min must be 1 to 1440")?;
        check(pos(s.inner_bps) && s.inner_bps < BPS, "inner_bps must be above 0 and below 10000")?;
        check(
            pos(s.spike_floor_bps) && s.spike_floor_bps < BPS,
            "spike_floor_bps must be above 0 and below 10000",
        )?;
        check(
            s.inner_k >= Decimal::ZERO
                && s.spike_k_first >= Decimal::ZERO
                && s.spike_k_step >= Decimal::ZERO,
            "the k settings must not be negative",
        )?;
        check(
            pos(s.requote_bps) && s.requote_frac >= Decimal::ZERO,
            "requote_bps must be above 0, requote_frac not negative",
        )?;
        check(
            pos(s.exit_cap_bps) && s.exit_cap_bps <= Decimal::from(500),
            "exit_cap_bps must be above 0 and at most 500",
        )?;
        check(pos(s.order_usd), "order_usd must be above 0")?;
        check(s.cap_usd >= s.order_usd, "cap_usd must be at least order_usd")?;
        check(
            s.btc_pause_pct >= Decimal::ZERO && s.btc_pause_pct <= Decimal::from(50),
            "btc_pause_pct must be 0 (off) to 50",
        )?;
        check((1..=1_440).contains(&s.btc_window_min), "btc_window_min must be 1 to 1440")?;
        check((1..=1_440).contains(&s.btc_pause_min), "btc_pause_min must be 1 to 1440")?;
        check(
            s.crash_pct >= Decimal::ZERO && s.crash_pct <= Decimal::from(90),
            "crash_pct must be 0 (off) to 90",
        )?;
        check((1..=240).contains(&s.crash_window_min), "crash_window_min must be 1 to 240")?;
        check((1..=1_440).contains(&s.crash_pause_min), "crash_pause_min must be 1 to 1440")?;
        Ok(Self::new(s))
    }
}

impl Describe for SpikeFade {
    const NAME: &'static str = "spike-fade";
    const VERSION: &'static str = env!("CARGO_PKG_VERSION");

    fn describe() -> Descriptor {
        let d = |n: i64, scale: u32| Decimal::new(n, scale);
        let r = |lo: i64, hi: i64| Range::new(Decimal::from(lo), Decimal::from(hi));
        Descriptor {
            summary: "On each of its markets, a ladder of post-only orders under the recent low and \
                      over the recent high that catches price spikes, then closes the position after \
                      a hold. Watches BTC-USD, never trades it."
                .into(),
            settings: vec![
                SettingSpec::int("levels", 5, r(1, 10), "Levels on each side.").required(),
                SettingSpec::int("anchor_bars", 4, r(1, 60), "One-minute closes the low and high are taken over.").required(),
                SettingSpec::decimal("inner_bps", d(70, 0), r(1, 9_999), "The inner level's distance from the low or high, in basis points.").required(),
                SettingSpec::decimal("inner_k", d(3, 0), r(0, 100), "The inner level's distance in multiples of the one-minute volatility, when that is more.").required(),
                SettingSpec::decimal("spike_k_first", d(8, 0), r(0, 100), "The second level's distance in multiples of the one-minute volatility.").required(),
                SettingSpec::decimal("spike_k_step", d(2, 0), r(0, 100), "How much further each next level sits, in multiples of the volatility.").required(),
                SettingSpec::decimal("spike_floor_bps", d(40, 0), r(1, 9_999), "The outer levels' smallest distance, in basis points.").required(),
                SettingSpec::int("hold_min", 20, r(1, 1_440), "Minutes after a market's position last grew before it is closed.").required(),
                SettingSpec::int("vol_span", 240, r(2, 2_000), "The volatility's averaging span, in one-minute bars.").required(),
                SettingSpec::decimal("requote_bps", d(5, 0), r(1, 9_999), "Smallest move of a level's price, in basis points, that re-places it.").required(),
                SettingSpec::decimal("requote_frac", d(5, 2), r(0, 1), "Smallest move of a level's price as a share of its distance that re-places it.").required(),
                SettingSpec::decimal("exit_cap_bps", d(30, 0), r(1, 500), "The closing order's worst price, in basis points past the best price.").required(),
                SettingSpec::decimal("order_usd", d(158, 1), Range::new(Decimal::ONE, Decimal::from(100_000)), "Dollars per order.")
                    .tier(Tier::Limit)
                    .loosening(Loosening::Up)
                    .required(),
                SettingSpec::decimal("cap_usd", d(79, 0), Range::new(Decimal::ONE, Decimal::from(1_000_000)), "The largest position it builds on each market, long or short, in dollars.")
                    .tier(Tier::Limit)
                    .loosening(Loosening::Up)
                    .required(),
                SettingSpec::decimal("btc_pause_pct", d(0, 0), r(0, 50), "BTC's move in percent over btc_window_min that pauses new positions on every market; 0 is off. Needs BTC-USD among the markets."),
                SettingSpec::int("btc_window_min", 60, r(1, 1_440), "The minutes BTC's move is measured over."),
                SettingSpec::int("btc_pause_min", 60, r(1, 1_440), "The minutes new positions stay paused after such a move."),
                SettingSpec::decimal("crash_pct", d(5, 0), r(0, 90), "A market's own move in percent over crash_window_min that pauses its new positions; 0 is off."),
                SettingSpec::int("crash_window_min", 5, r(1, 240), "The one-minute closes a market's crash move is measured over."),
                SettingSpec::int("crash_pause_min", 60, r(1, 1_440), "The minutes a market's new positions stay paused after a crash move."),
            ],
            settings_schema: schemars::schema_for!(Settings),
            exchanges: vec![ExchangeNeed::new(BULLET)],
            signals: Vec::new(),
        }
    }
}

bb_strategy_sdk::export_strategy!(SpikeFade);

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
