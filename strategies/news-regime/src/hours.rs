//! When the underlying market trades, on New York time (US daylight saving included). Holidays are
//! not known: a holiday counts as open.

use crate::Asset;

const MS_PER_MIN: i64 = 60_000;
const MIN_PER_DAY: i64 = 1_440;

/// The civil date (year, month 1-12, day 1-31) of `days` since 1970-01-01 (Howard Hinnant's
/// `civil_from_days`).
fn civil(days: i64) -> Option<(i64, i64, i64)> {
    let z = days.checked_add(719_468)?;
    let era = z.div_euclid(146_097);
    let doe = z.checked_sub(era.checked_mul(146_097)?)?;
    let yoe = doe
        .checked_sub(doe.checked_div(1_460)?)?
        .checked_add(doe.checked_div(36_524)?)?
        .checked_sub(doe.checked_div(146_096)?)?
        .checked_div(365)?;
    let doy = doe.checked_sub(
        yoe.checked_mul(365)?
            .checked_add(yoe.checked_div(4)?)?
            .checked_sub(yoe.checked_div(100)?)?,
    )?;
    let mp = doy.checked_mul(5)?.checked_add(2)?.checked_div(153)?;
    let day =
        doy.checked_sub(mp.checked_mul(153)?.checked_add(2)?.checked_div(5)?)?.checked_add(1)?;
    let month = if mp < 10 { mp.checked_add(3)? } else { mp.checked_sub(9)? };
    let year = yoe.checked_add(era.checked_mul(400)?)?.checked_add(i64::from(month <= 2))?;
    Some((year, month, day))
}

/// Days since 1970-01-01 of a civil date (`days_from_civil`).
fn days_of(year: i64, month: i64, day: i64) -> Option<i64> {
    let y = if month <= 2 { year.checked_sub(1)? } else { year };
    let era = y.div_euclid(400);
    let yoe = y.checked_sub(era.checked_mul(400)?)?;
    let m = if month > 2 { month.checked_sub(3)? } else { month.checked_add(9)? };
    let doy =
        m.checked_mul(153)?.checked_add(2)?.checked_div(5)?.checked_add(day)?.checked_sub(1)?;
    let doe = yoe
        .checked_mul(365)?
        .checked_add(yoe.checked_div(4)?)?
        .checked_sub(yoe.checked_div(100)?)?
        .checked_add(doy)?;
    era.checked_mul(146_097)?.checked_add(doe)?.checked_sub(719_468)
}

/// Weekday of `days` since 1970-01-01: 0 Sunday .. 6 Saturday.
fn weekday(days: i64) -> Option<i64> {
    Some(days.checked_add(4)?.rem_euclid(7))
}

/// The `n`th Sunday (1-based) of `month` in `year`, as days since 1970-01-01.
fn nth_sunday(year: i64, month: i64, n: i64) -> Option<i64> {
    let first = days_of(year, month, 1)?;
    let to_sunday = 7_i64.checked_sub(weekday(first)?)?.rem_euclid(7);
    first.checked_add(to_sunday)?.checked_add(n.checked_sub(1)?.checked_mul(7)?)
}

/// New York's offset from UTC in minutes at `utc_min` (minutes since the epoch): -240 in daylight
/// time (second Sunday of March 07:00 UTC to first Sunday of November 06:00 UTC), else -300.
fn ny_offset_min(utc_min: i64) -> Option<i64> {
    let (year, _, _) = civil(utc_min.div_euclid(MIN_PER_DAY))?;
    let start = nth_sunday(year, 3, 2)?.checked_mul(MIN_PER_DAY)?.checked_add(7 * 60)?;
    let end = nth_sunday(year, 11, 1)?.checked_mul(MIN_PER_DAY)?.checked_add(6 * 60)?;
    Some(if utc_min >= start && utc_min < end { -240 } else { -300 })
}

/// New York's weekday (0 Sunday) and minute of the day at `now_ms`.
pub fn new_york(now_ms: u64) -> Option<(i64, i64)> {
    let utc_min = i64::try_from(now_ms).ok()?.div_euclid(MS_PER_MIN);
    let local = utc_min.checked_add(ny_offset_min(utc_min)?)?;
    let days = local.div_euclid(MIN_PER_DAY);
    Some((weekday(days)?, local.rem_euclid(MIN_PER_DAY)))
}

/// Whether `asset`'s home market trades at `now_ms`. Nvidia and Micron: Monday to Friday 09:30 to
/// 16:00 New York time. Zcash: always. Gold (COMEX on Globex): Sunday 18:00 to Friday 17:00, with a break from 17:00 to 18:00
/// on the days between.
#[must_use]
pub fn is_open(asset: Asset, now_ms: u64) -> bool {
    if asset.is_crypto() {
        return true;
    }
    let Some((day, minute)) = new_york(now_ms) else { return false };
    let at = |h: i64, m: i64| h.saturating_mul(60).saturating_add(m);
    match asset {
        Asset::Nvda | Asset::Mu => {
            (1..=5).contains(&day) && minute >= at(9, 30) && minute < at(16, 0)
        }
        Asset::Zec => true,
        Asset::Gold => match day {
            0 => minute >= at(18, 0),
            1..=4 => minute < at(17, 0) || minute >= at(18, 0),
            5 => minute < at(17, 0),
            _ => false,
        },
    }
}
