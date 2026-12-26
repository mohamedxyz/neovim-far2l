//! Local time for the corner clock and panel dates.

use std::mem::MaybeUninit;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// Set by tests to make output independent of the machine's time zone.
static FIXED: OnceLock<i32> = OnceLock::new();

/// Load the time zone. Call before starting threads.
pub fn init_local_offset() {
    // SAFETY: `tzset` takes nothing and only touches libc's own time zone state.
    #[cfg(unix)]
    unsafe {
        libc::tzset()
    }
}

/// Use a fixed offset instead of the local time zone, for repeatable tests.
#[doc(hidden)]
pub fn set_utc_offset(seconds: i32) {
    let _ = FIXED.set(seconds);
}

/// Local time now, `hh:mm`.
pub fn clock() -> String {
    date_time(SystemTime::now()).map_or_else(String::new, |(_, time)| time)
}

/// Local `dd/mm/yy hh:mm`, or an empty string for unrepresentable times.
pub fn format_time(t: SystemTime) -> String {
    date_time(t).map_or_else(String::new, |(date, time)| format!("{date} {time}"))
}

/// Calendar fields under the time zone rules in force at that instant.
fn calendar(secs: i64) -> Option<libc::tm> {
    let fixed = FIXED.get();
    let secs = secs.checked_add(fixed.map_or(0, |&o| o.into()))?;
    let secs = libc::time_t::try_from(secs).ok()?;
    let mut tm = MaybeUninit::<libc::tm>::uninit();
    // SAFETY: both pointers are valid for the call, and `tm` is only read when
    // the call reports success.
    unsafe {
        #[cfg(unix)]
        let done = !match fixed {
            Some(_) => libc::gmtime_r(&secs, tm.as_mut_ptr()),
            None => libc::localtime_r(&secs, tm.as_mut_ptr()),
        }
        .is_null();
        // Same thing, other argument order; loads the time zone by itself.
        #[cfg(windows)]
        let done = match fixed {
            Some(_) => libc::gmtime_s(tm.as_mut_ptr(), &secs),
            None => libc::localtime_s(tm.as_mut_ptr(), &secs),
        } == 0;
        done.then(|| tm.assume_init())
    }
}

pub(crate) fn date_time(t: SystemTime) -> Option<(String, String)> {
    let secs = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).ok()?,
        Err(e) => -i64::try_from(e.duration().as_secs()).ok()?,
    };
    let tm = calendar(secs)?;
    Some((
        format!("{:02}/{:02}/{:02}", tm.tm_mday, tm.tm_mon + 1, tm.tm_year.rem_euclid(100)),
        format!("{:02}:{:02}", tm.tm_hour, tm.tm_min),
    ))
}
