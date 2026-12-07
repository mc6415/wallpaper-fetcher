//! The local time of day, as scenes see it (`engine.timeOfDay`,
//! `g_Daytime`): a fraction of the day, 0 at midnight and 0.5 at noon.
//!
//! There's no time-zone code in the renderer, but QuickJS's `Date` reads
//! the system's zone. The offset from UTC comes from there and is checked
//! again each minute (it changes with daylight saving); the time itself
//! is the system clock's.

use std::cell::Cell;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const RECHECK: Duration = Duration::from_secs(60);

thread_local! {
    /// The offset east of UTC in seconds, and when it was found.
    static OFFSET: Cell<Option<(i64, Instant)>> = const { Cell::new(None) };
}

/// Now, as a fraction of the local day.
pub fn now() -> f32 {
    let unix = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64();
    fraction(unix, offset())
}

/// A moment (seconds since 1970, UTC) as a fraction of the day, in a zone
/// `offset` seconds east of UTC.
pub fn fraction(unix: f64, offset: i64) -> f32 {
    ((unix + offset as f64).rem_euclid(86_400.0) / 86_400.0) as f32
}

fn offset() -> i64 {
    OFFSET.with(|cell| {
        if let Some((seconds, at)) = cell.get()
            && at.elapsed() < RECHECK
        {
            return seconds;
        }
        let seconds = utc_offset().unwrap_or(0);
        cell.set(Some((seconds, Instant::now())));
        seconds
    })
}

/// The system zone's offset now, east of UTC, in seconds.
fn utc_offset() -> Option<i64> {
    let runtime = rquickjs::Runtime::new().ok()?;
    let context = rquickjs::Context::base(&runtime).ok()?;
    // getTimezoneOffset is in minutes, west of UTC.
    context.with(|ctx| ctx.eval::<f64, _>("-new Date().getTimezoneOffset() * 60").ok()).map(|s| s as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractions_of_the_local_day() {
        // 2026-12-07 03:00 UTC.
        let t = 1_796_612_400.0;
        assert!((fraction(t, 0) - 0.125).abs() < 1e-6);
        // An hour east: 04:00. Five hours west: 22:00 the day before.
        assert!((fraction(t, 3600) - 4.0 / 24.0).abs() < 1e-6);
        assert!((fraction(t, -5 * 3600) - 22.0 / 24.0).abs() < 1e-6);
        let n = now();
        assert!((0.0..1.0).contains(&n));
    }
}
