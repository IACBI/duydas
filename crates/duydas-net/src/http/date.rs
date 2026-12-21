//! The date of a response (RFC 9110 §5.6.7).

use std::time::{SystemTime, UNIX_EPOCH};

const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Writes a time as HTTP does, such as `Sun, 06 Nov 1994 08:49:37 GMT`. One before 1970 or after
/// 9999, which a broken clock may give, becomes the nearest that can be written.
pub(super) fn write(out: &mut Vec<u8>, time: SystemTime) {
    const LAST: u64 = 253_402_300_799;
    let seconds = time
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs().min(LAST));
    let (days, second) = (seconds / 86_400, seconds % 86_400);

    // Years that begin in March, so that the leap day is their last, counted from the year 0 in
    // periods of 400 years, which all have as many days.
    let day = days + 719_468;
    let (era, day) = (day / 146_097, day % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 {
        (month + 2, 0)
    } else {
        (month - 10, 1)
    };
    let year = 400 * era + year + next;

    let (hour, minute, second) = (second / 3600, second / 60 % 60, second % 60);
    let text = format!(
        "{}, {day:02} {} {year:04} {hour:02}:{minute:02}:{second:02} GMT",
        DAYS[(days % 7) as usize],
        MONTHS[month as usize],
    );
    out.extend_from_slice(text.as_bytes());
}
