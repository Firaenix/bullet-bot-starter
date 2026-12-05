//! When each stock's home exchange trades: its time zone (with that zone's daylight saving rule),
//! its session, its holidays and its early closes. Pure: no clock of its own.
//!
//! A market's hours come from the `markets` setting, one entry per market, `;`-separated:
//!
//! - `NVDA-USD=XNAS`: an exchange this file knows (see [`Exchange::preset`]).
//! - `FOO-USD=Europe/London 08:00-16:30`: a time zone and the local session, Monday to Friday.
//!
//! Holidays and early closes are built in for the exchanges listed in [`builtin_closures`] and can
//! be added with the `extra_holidays` setting (`XKRX=2027-05-13 2027-09-14; XNAS=2027-12-23`).
//! Lunch breaks (Tokyo, Hong Kong) are not modelled: the session counts as open across them.

#![expect(
    clippy::arithmetic_side_effects,
    reason = "calendar arithmetic on minutes and days since 1970, far inside i64"
)]

use std::collections::BTreeMap;

pub const MS_PER_MIN: i64 = 60_000;
pub const MIN_PER_DAY: i64 = 1_440;

/// The civil date (year, month 1-12, day 1-31) of `days` since 1970-01-01 (`civil_from_days`).
#[must_use]
pub fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// Days since 1970-01-01 of a civil date (`days_from_civil`).
#[must_use]
pub fn days_of(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Weekday of `days` since 1970-01-01: 0 Sunday .. 6 Saturday.
#[must_use]
pub fn weekday(days: i64) -> i64 {
    (days + 4).rem_euclid(7)
}

/// The `n`th Sunday (1-based) of `month` in `year`, as days since 1970-01-01.
fn nth_sunday(year: i64, month: i64, n: i64) -> i64 {
    let first = days_of(year, month, 1);
    first + (7 - weekday(first)).rem_euclid(7) + (n - 1) * 7
}

/// The last Sunday of `month` in `year`.
fn last_sunday(year: i64, month: i64) -> i64 {
    let next = if month == 12 { days_of(year + 1, 1, 1) } else { days_of(year, month + 1, 1) };
    let last = next - 1;
    last - weekday(last)
}

/// A time zone: its standard offset and its daylight saving rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    /// The United States: +1 h from the second Sunday of March to the first Sunday of November,
    /// at 02:00 local.
    Us { std_min: i64 },
    /// The European Union and the UK: +1 h from the last Sunday of March to the last Sunday of
    /// October, at 01:00 UTC.
    Eu { std_min: i64 },
    /// South-east Australia: +1 h from the first Sunday of October to the first Sunday of April,
    /// at 02:00 standard time.
    Au { std_min: i64 },
    /// No daylight saving.
    Fixed { min: i64 },
}

impl Zone {
    /// The zone an IANA name stands for, among those this file knows.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "America/New_York" | "America/Toronto" => Self::Us { std_min: -300 },
            "America/Chicago" => Self::Us { std_min: -360 },
            "America/Los_Angeles" => Self::Us { std_min: -480 },
            "Europe/London" | "Europe/Dublin" | "Europe/Lisbon" => Self::Eu { std_min: 0 },
            "Europe/Amsterdam" | "Europe/Berlin" | "Europe/Paris" | "Europe/Zurich"
            | "Europe/Madrid" | "Europe/Milan" | "Europe/Stockholm" | "Europe/Brussels" => {
                Self::Eu { std_min: 60 }
            }
            "Europe/Helsinki" | "Europe/Athens" => Self::Eu { std_min: 120 },
            "Australia/Sydney" | "Australia/Melbourne" => Self::Au { std_min: 600 },
            "Asia/Seoul" | "Asia/Tokyo" => Self::Fixed { min: 540 },
            "Asia/Hong_Kong" | "Asia/Shanghai" | "Asia/Taipei" | "Asia/Singapore" => {
                Self::Fixed { min: 480 }
            }
            "Asia/Kolkata" => Self::Fixed { min: 330 },
            "Asia/Dubai" => Self::Fixed { min: 240 },
            "UTC" => Self::Fixed { min: 0 },
            _ => return None,
        })
    }

    /// The offset from UTC in minutes at `utc_min` (minutes since the epoch).
    #[must_use]
    pub fn offset_min(self, utc_min: i64) -> i64 {
        let (year, _, _) = civil(utc_min.div_euclid(MIN_PER_DAY));
        match self {
            Self::Fixed { min } => min,
            Self::Us { std_min } => {
                // 02:00 local standard time, as UTC.
                let start = nth_sunday(year, 3, 2) * MIN_PER_DAY + 120 - std_min;
                let end = nth_sunday(year, 11, 1) * MIN_PER_DAY + 120 - (std_min + 60);
                if utc_min >= start && utc_min < end { std_min + 60 } else { std_min }
            }
            Self::Eu { std_min } => {
                let start = last_sunday(year, 3) * MIN_PER_DAY + 60;
                let end = last_sunday(year, 10) * MIN_PER_DAY + 60;
                if utc_min >= start && utc_min < end { std_min + 60 } else { std_min }
            }
            Self::Au { std_min } => {
                // Southern summer: on from October, off from April.
                let on = nth_sunday(year, 10, 1) * MIN_PER_DAY + 120 - std_min;
                let off = nth_sunday(year, 4, 1) * MIN_PER_DAY + 180 - (std_min + 60);
                if utc_min >= on || utc_min < off { std_min + 60 } else { std_min }
            }
        }
    }
}

/// One exchange's session, Monday to Friday, in its own local time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exchange {
    /// Its code (a MIC such as `XNAS`), or `custom` for an entry given as a zone and hours.
    pub code: String,
    pub zone: Zone,
    /// Local minutes of the day: the session's open and close.
    pub open_min: i64,
    pub close_min: i64,
    /// Local dates (days since 1970) it is closed.
    pub holidays: Vec<i64>,
    /// Local dates it closes early, and the local minute it closes.
    pub early: BTreeMap<i64, i64>,
}

/// Where a market stands at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Session {
    pub open: bool,
    /// The exchange's local date now (days since 1970): one trading day.
    pub day: i64,
    /// Minutes since today's open (when open).
    pub since_open: i64,
    /// Minutes until today's close (when open), early closes included.
    pub to_close: i64,
    /// Today is a weekday holiday.
    pub holiday: bool,
}

const fn hm(h: i64, m: i64) -> i64 {
    h * 60 + m
}

impl Exchange {
    /// The exchanges this file knows by code: their zone and regular session.
    #[must_use]
    pub fn preset(code: &str) -> Option<Self> {
        let (zone, open, close) = match code {
            "XNAS" | "XNYS" => ("America/New_York", hm(9, 30), hm(16, 0)),
            "XKRX" => ("Asia/Seoul", hm(9, 0), hm(15, 30)),
            "XTKS" => ("Asia/Tokyo", hm(9, 0), hm(15, 30)),
            "XHKG" => ("Asia/Hong_Kong", hm(9, 30), hm(16, 0)),
            "XSHG" | "XSHE" => ("Asia/Shanghai", hm(9, 30), hm(15, 0)),
            "XTAI" => ("Asia/Taipei", hm(9, 0), hm(13, 30)),
            "XNSE" | "XBOM" => ("Asia/Kolkata", hm(9, 15), hm(15, 30)),
            "XLON" => ("Europe/London", hm(8, 0), hm(16, 30)),
            "XETR" => ("Europe/Berlin", hm(9, 0), hm(17, 30)),
            "XPAR" => ("Europe/Paris", hm(9, 0), hm(17, 30)),
            "XAMS" => ("Europe/Amsterdam", hm(9, 0), hm(17, 30)),
            "XSWX" => ("Europe/Zurich", hm(9, 0), hm(17, 30)),
            "XASX" => ("Australia/Sydney", hm(10, 0), hm(16, 0)),
            "XTSE" => ("America/Toronto", hm(9, 30), hm(16, 0)),
            _ => return None,
        };
        let (holidays, early) = builtin_closures(code);
        Some(Self {
            code: code.into(),
            zone: Zone::named(zone)?,
            open_min: open,
            close_min: close,
            holidays,
            early,
        })
    }

    /// An entry of the `markets` setting's right side: a code, or `Zone/Name HH:MM-HH:MM`.
    ///
    /// # Errors
    /// An unknown code or zone, or hours that don't parse.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let spec = spec.trim();
        if let Some(found) = Self::preset(&spec.to_ascii_uppercase()) {
            return Ok(found);
        }
        let mut parts = spec.split_whitespace();
        let (Some(zone), Some(hours), None) = (parts.next(), parts.next(), parts.next()) else {
            return Err(format!(
                "`{spec}` is neither an exchange code (e.g. XNAS) nor `Zone/Name HH:MM-HH:MM`"
            ));
        };
        let zone = Zone::named(zone).ok_or_else(|| format!("unknown time zone {zone}"))?;
        let (open, close) = hours.split_once('-').ok_or_else(|| format!("hours `{hours}`"))?;
        let (open, close) = (clock(open)?, clock(close)?);
        if close <= open {
            return Err(format!("`{hours}` closes before it opens"));
        }
        Ok(Self {
            code: "custom".into(),
            zone,
            open_min: open,
            close_min: close,
            holidays: Vec::new(),
            early: BTreeMap::new(),
        })
    }

    /// Where the market stands at `now_ms`.
    #[must_use]
    pub fn session(&self, now_ms: u64) -> Session {
        let utc_min = i64::try_from(now_ms).unwrap_or(i64::MAX).div_euclid(MS_PER_MIN);
        let local = utc_min + self.zone.offset_min(utc_min);
        let day = local.div_euclid(MIN_PER_DAY);
        let minute = local.rem_euclid(MIN_PER_DAY);
        let wd = weekday(day);
        let weekday_open = (1..=5).contains(&wd);
        let holiday = weekday_open && self.holidays.binary_search(&day).is_ok();
        let close = self.early.get(&day).copied().unwrap_or(self.close_min);
        let open = weekday_open && !holiday && minute >= self.open_min && minute < close;
        Session {
            open,
            day,
            since_open: if open { minute - self.open_min } else { 0 },
            to_close: if open { close - minute } else { 0 },
            holiday,
        }
    }
}

/// `HH:MM` as minutes of the day.
fn clock(text: &str) -> Result<i64, String> {
    let (h, m) = text.split_once(':').ok_or_else(|| format!("time `{text}`"))?;
    let h: i64 = h.trim().parse().map_err(|_| format!("time `{text}`"))?;
    let m: i64 = m.trim().parse().map_err(|_| format!("time `{text}`"))?;
    if !(0..24).contains(&h) || !(0..60).contains(&m) {
        return Err(format!("time `{text}`"));
    }
    Ok(h * 60 + m)
}

/// `YYYY-MM-DD` as days since 1970.
///
/// # Errors
/// Text that isn't a date.
pub fn date(text: &str) -> Result<i64, String> {
    let mut it = text.trim().split('-');
    let (Some(y), Some(m), Some(d), None) = (it.next(), it.next(), it.next(), it.next()) else {
        return Err(format!("date `{text}`"));
    };
    let parse = |s: &str| s.parse::<i64>().map_err(|_| format!("date `{text}`"));
    let (y, m, d) = (parse(y)?, parse(m)?, parse(d)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return Err(format!("date `{text}`"));
    }
    Ok(days_of(y, m, d))
}

/// The holidays and early closes built in for `code`. US: the NYSE's 2026-2028 calendar (Nasdaq
/// keeps the same days). Korea: KRX 2026 and 2027 as published or as the 2027 public holiday
/// calendar implies. Other exchanges: none (add them with `extra_holidays`).
#[must_use]
pub fn builtin_closures(code: &str) -> (Vec<i64>, BTreeMap<i64, i64>) {
    let (holidays, early): (&[&str], &[(&str, i64)]) = match code {
        "XNAS" | "XNYS" => (
            &[
                "2026-01-01",
                "2026-01-19",
                "2026-02-16",
                "2026-04-03",
                "2026-05-25",
                "2026-06-19",
                "2026-07-03",
                "2026-09-07",
                "2026-11-26",
                "2026-12-25",
                "2027-01-01",
                "2027-01-18",
                "2027-02-15",
                "2027-03-26",
                "2027-05-31",
                "2027-06-18",
                "2027-07-05",
                "2027-09-06",
                "2027-11-25",
                "2027-12-24",
                "2028-01-17",
                "2028-02-21",
                "2028-04-14",
                "2028-05-29",
                "2028-06-19",
                "2028-07-04",
                "2028-09-04",
                "2028-11-23",
                "2028-12-25",
            ],
            &[
                ("2026-11-27", hm(13, 0)),
                ("2026-12-24", hm(13, 0)),
                ("2027-11-26", hm(13, 0)),
                ("2028-07-03", hm(13, 0)),
                ("2028-11-24", hm(13, 0)),
            ],
        ),
        "XKRX" => (
            &[
                "2026-01-01",
                "2026-02-16",
                "2026-02-17",
                "2026-02-18",
                "2026-03-02",
                "2026-05-01",
                "2026-05-05",
                "2026-05-25",
                "2026-06-03",
                "2026-07-17",
                "2026-08-17",
                "2026-09-24",
                "2026-09-25",
                "2026-10-05",
                "2026-10-09",
                "2026-12-25",
                "2026-12-31",
                "2027-01-01",
                "2027-02-08",
                "2027-02-09",
                "2027-03-01",
                "2027-05-03",
                "2027-05-05",
                "2027-05-13",
                "2027-07-19",
                "2027-08-16",
                "2027-09-14",
                "2027-09-15",
                "2027-09-16",
                "2027-10-04",
                "2027-10-11",
                "2027-12-27",
                "2027-12-31",
            ],
            &[],
        ),
        _ => (&[], &[]),
    };
    let mut days: Vec<i64> = holidays.iter().filter_map(|d| date(d).ok()).collect();
    days.sort_unstable();
    let early = early.iter().filter_map(|(d, m)| date(d).ok().map(|day| (day, *m))).collect();
    (days, early)
}

/// The `markets` setting: each market's exchange.
///
/// # Errors
/// An entry that doesn't parse, named in the message.
pub fn parse_markets(text: &str) -> Result<BTreeMap<String, Exchange>, String> {
    let mut out = BTreeMap::new();
    for entry in text.split(';').map(str::trim).filter(|e| !e.is_empty()) {
        let (symbol, spec) =
            entry.split_once('=').ok_or_else(|| format!("`{entry}`: expected SYMBOL=EXCHANGE"))?;
        let symbol = symbol.trim().to_ascii_uppercase();
        let exchange = Exchange::parse(spec).map_err(|e| format!("{symbol}: {e}"))?;
        out.insert(symbol, exchange);
    }
    Ok(out)
}

/// The `extra_holidays` setting, added to the exchanges in `markets`: `CODE=date date; ...`, or
/// `SYMBOL=date ...` for a market given by zone and hours.
///
/// # Errors
/// A date that doesn't parse.
pub fn add_holidays(markets: &mut BTreeMap<String, Exchange>, text: &str) -> Result<(), String> {
    for entry in text.split(';').map(str::trim).filter(|e| !e.is_empty()) {
        let (key, dates) = entry
            .split_once('=')
            .ok_or_else(|| format!("`{entry}`: expected CODE=YYYY-MM-DD ..."))?;
        let key = key.trim().to_ascii_uppercase();
        let days: Vec<i64> = dates.split_whitespace().map(date).collect::<Result<_, _>>()?;
        for (symbol, exchange) in markets.iter_mut() {
            if exchange.code == key || *symbol == key {
                exchange.holidays.extend(&days);
                exchange.holidays.sort_unstable();
                exchange.holidays.dedup();
            }
        }
    }
    Ok(())
}
