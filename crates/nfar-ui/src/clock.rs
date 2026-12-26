//! Local time for the corner clock and panel dates.

use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use time::{OffsetDateTime, UtcOffset};

static OFFSET: OnceLock<UtcOffset> = OnceLock::new();

/// Read the local UTC offset. Call before starting threads: it cannot be read
/// reliably afterwards, and times then fall back to UTC.
pub fn init_local_offset() {
    offset();
}

/// Pin the offset, for repeatable tests. Has no effect once the offset is known.
#[doc(hidden)]
pub fn set_utc_offset(seconds: i32) {
    let _ = OFFSET.set(UtcOffset::from_whole_seconds(seconds).unwrap_or(UtcOffset::UTC));
}

fn offset() -> UtcOffset {
    *OFFSET.get_or_init(|| UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC))
}

/// Local time now, `hh:mm`.
pub fn clock() -> String {
    date_time(SystemTime::now()).map_or_else(String::new, |(_, time)| time)
}

/// Local `dd/mm/yy hh:mm`, or an empty string for unrepresentable times.
pub fn format_time(t: SystemTime) -> String {
    date_time(t).map_or_else(String::new, |(date, time)| format!("{date} {time}"))
}

pub(crate) fn date_time(t: SystemTime) -> Option<(String, String)> {
    let secs = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).ok()?,
        Err(e) => -i64::try_from(e.duration().as_secs()).ok()?,
    };
    let d = OffsetDateTime::from_unix_timestamp(secs).ok()?.checked_to_offset(offset())?;
    Some((
        format!("{:02}/{:02}/{:02}", d.day(), u8::from(d.month()), d.year().rem_euclid(100)),
        format!("{:02}:{:02}", d.hour(), d.minute()),
    ))
}
