//! Alone in its own process because it changes `TZ`.
// Uses the Unix `TZ` variable.
#![cfg(unix)]

use std::time::{Duration, UNIX_EPOCH};

#[test]
fn daylight_saving_follows_each_date() {
    // A POSIX rule, so no time zone database is needed.
    // SAFETY: this binary has one test, so no other thread reads the environment.
    unsafe { std::env::set_var("TZ", "CET-1CEST,M3.5.0,M10.5.0/3") };
    nfar_ui::init_local_offset();
    let at = |secs| nfar_ui::format_time(UNIX_EPOCH + Duration::from_secs(secs));
    assert_eq!(at(1_768_478_400), "15/01/26 13:00");
    assert_eq!(at(1_784_116_800), "15/07/26 14:00");
}
