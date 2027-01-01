//! Clocks and time stamps. The kernel never reads the clock itself: every
//! time-dependent decision is handed a stamp, so tests can drive time exactly
//! and production reads one clock.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A time source. `wall_ns` is Unix time in nanoseconds; `mono_ms` is
/// milliseconds since the kernel started, and only ever increases.
pub trait Clock: Send + Sync {
    /// Unix time in nanoseconds.
    fn wall_ns(&self) -> u128;
    /// Monotonic milliseconds since the kernel started.
    fn mono_ms(&self) -> u64;
}

/// The real clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock {
    /// Unix time (ns) at which this clock's monotonic origin was taken.
    pub origin_ns: u128,
}

impl SystemClock {
    /// A clock whose monotonic origin is now.
    pub fn start() -> Self {
        SystemClock {
            origin_ns: wall_ns_now(),
        }
    }
}

fn wall_ns_now() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn origin() -> &'static Instant {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    ORIGIN.get_or_init(Instant::now)
}

impl Clock for SystemClock {
    fn wall_ns(&self) -> u128 {
        wall_ns_now()
    }

    fn mono_ms(&self) -> u64 {
        origin().elapsed().as_millis() as u64
    }
}

/// A clock that only moves when a test moves it. Starts at
/// 2027-01-01T00:00:00Z.
#[derive(Debug)]
pub struct ManualClock {
    st: Mutex<(u128, u64)>,
}

impl Default for ManualClock {
    fn default() -> Self {
        ManualClock {
            st: Mutex::new((1_798_761_600 * 1_000_000_000, 0)),
        }
    }
}

impl ManualClock {
    /// Advance monotonic time by `ms`, and wall time to match.
    pub fn advance_ms(&self, ms: u64) {
        let mut st = self.st.lock().unwrap_or_else(|e| e.into_inner());
        st.0 += (ms as u128) * 1_000_000;
        st.1 += ms;
    }
}

impl Clock for ManualClock {
    fn wall_ns(&self) -> u128 {
        self.st.lock().unwrap_or_else(|e| e.into_inner()).0
    }

    fn mono_ms(&self) -> u64 {
        self.st.lock().unwrap_or_else(|e| e.into_inner()).1
    }
}

/// A stamp on an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    /// Unix time in nanoseconds.
    pub wall_ns: u128,
    /// Monotonic milliseconds since the kernel started.
    pub mono_ms: u64,
}

impl Stamp {
    /// Read a stamp from a clock.
    pub fn now(clock: &dyn Clock) -> Stamp {
        Stamp {
            wall_ns: clock.wall_ns(),
            mono_ms: clock.mono_ms(),
        }
    }

    /// The wall time as `YYYY-MM-DDThh:mm:ss.mmmZ`.
    pub fn iso8601(&self) -> String {
        iso8601_utc(self.wall_ns)
    }
}

/// Unix nanoseconds as `YYYY-MM-DDthh:mm:ss.mmmZ` (days-from-civil inverse,
/// Howard Hinnant's algorithm).
pub fn iso8601_utc(ns: u128) -> String {
    let secs = (ns / 1_000_000_000) as i64;
    let millis = ((ns % 1_000_000_000) / 1_000_000) as u32;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

/// Milliseconds of sleep, capped so a bad argument cannot hang a thread.
pub fn sleep_ms(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms.min(60_000)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso8601_is_exact() {
        assert_eq!(iso8601_utc(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(
            iso8601_utc(1_798_761_600 * 1_000_000_000),
            "2027-01-01T00:00:00.000Z"
        );
        assert_eq!(
            iso8601_utc(951_827_696 * 1_000_000_000 + 789_000_000),
            "2000-02-29T12:34:56.789Z"
        );
        assert_eq!(
            iso8601_utc(1_709_164_800 * 1_000_000_000),
            "2024-02-29T00:00:00.000Z"
        );
        assert_eq!(
            iso8601_utc(1_735_689_599 * 1_000_000_000 + 999_999_999),
            "2024-12-31T23:59:59.999Z"
        );
    }

    #[test]
    fn manual_clock_moves_only_when_asked() {
        let c = ManualClock::default();
        assert_eq!(Clock::mono_ms(&c), 0);
        let a = Stamp::now(&c);
        assert_eq!(a.iso8601(), "2027-01-01T00:00:00.000Z");
        c.advance_ms(1500);
        assert_eq!(Clock::mono_ms(&c), 1500);
        assert_eq!(Stamp::now(&c).iso8601(), "2027-01-01T00:00:01.500Z");
        assert_eq!(ManualClock::default().wall_ns(), a.wall_ns);
    }

    #[test]
    fn system_clock_is_monotonic() {
        let c = SystemClock::start();
        let a = c.mono_ms();
        sleep_ms(5);
        assert!(c.mono_ms() >= a + 4);
        assert!(c.wall_ns() > 1_700_000_000 * 1_000_000_000);
    }
}
