//! What a clock on the user's wall showed at a moment, by the rules that their time zone had then.
//!
//! - Windows: `SystemTimeToTzSpecificLocalTimeEx` (kernel32).
//! - macOS and other Unix: `localtime_r`, after `tzset`, so that a change of the system's time zone
//!   is noticed where the C library looks for one.

/// A date of the Gregorian calendar and a time of the day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LocalTime {
    /// The year, from 1 CE.
    pub year: i32,
    /// From 1 to 12.
    pub month: u8,
    /// From 1.
    pub day: u8,
    /// From 0 to 23.
    pub hour: u8,
    /// From 0 to 59.
    pub minute: u8,
}

/// The local time so many milliseconds after the beginning of 1970 in UTC. `None` if the system
/// cannot tell, or the year has more than four digits, which no clock that is right shows.
pub fn local_time(unix_ms: u64) -> Option<LocalTime> {
    platform::local_time(unix_ms / 1000).filter(|time| time.year <= 9999)
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;

    use super::LocalTime;

    /// `SYSTEMTIME`.
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SystemTimeToTzSpecificLocalTimeEx(
            zone: *const c_void,
            utc: *const SystemTime,
            local: *mut SystemTime,
        ) -> i32;
    }

    pub(super) fn local_time(unix_seconds: u64) -> Option<LocalTime> {
        let utc = utc(unix_seconds)?;
        let mut local = SystemTime::default();
        // SAFETY: no zone means the one that is set, and the other two point to live values of the
        // type that the function wants.
        let ok = unsafe {
            SystemTimeToTzSpecificLocalTimeEx(std::ptr::null(), &raw const utc, &raw mut local)
        };
        (ok != 0).then_some(LocalTime {
            year: local.year.into(),
            month: u8::try_from(local.month).ok()?,
            day: u8::try_from(local.day).ok()?,
            hour: u8::try_from(local.hour).ok()?,
            minute: u8::try_from(local.minute).ok()?,
        })
    }

    /// The day of the week is left out, as the function does not look at it.
    fn utc(unix_seconds: u64) -> Option<SystemTime> {
        // Counted from March of the year 0, a leap day is the last of its year. 400 years have
        // 146,097 days, and 719,468 days are before 1970.
        let days = unix_seconds / 86_400 + 719_468;
        let of_era = days % 146_097;
        let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
        let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let from_march = (5 * of_year + 2) / 153;
        let day = of_year - (153 * from_march + 2) / 5 + 1;
        let month = if from_march < 10 {
            from_march + 3
        } else {
            from_march - 9
        };
        let year = days / 146_097 * 400 + year_of_era + u64::from(month <= 2);
        let seconds = unix_seconds % 86_400;
        let small = |n: u64| u16::try_from(n).ok();
        Some(SystemTime {
            year: small(year)?,
            month: small(month)?,
            day_of_week: 0,
            day: small(day)?,
            hour: small(seconds / 3600)?,
            minute: small(seconds / 60 % 60)?,
            second: small(seconds % 60)?,
            milliseconds: 0,
        })
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn days_become_dates() {
            for (seconds, expected) in [
                (0, (1970, 1, 1, 0, 0)),
                (951_782_399, (2000, 2, 28, 23, 59)),
                (951_782_400, (2000, 2, 29, 0, 0)),
                (951_868_800, (2000, 3, 1, 0, 0)),
                (1_735_689_599, (2024, 12, 31, 23, 59)),
                (4_107_542_400, (2100, 3, 1, 0, 0)),
            ] {
                let t = super::utc(seconds).expect("a date");
                assert_eq!((t.year, t.month, t.day, t.hour, t.minute), expected);
            }
            assert!(super::utc(u64::MAX).is_none());
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::ffi::{c_char, c_int, c_long};

    use super::LocalTime;

    /// `struct tm`, which glibc, musl and Apple lay out alike.
    #[repr(C)]
    struct Tm {
        sec: c_int,
        min: c_int,
        hour: c_int,
        mday: c_int,
        mon: c_int,
        year: c_int,
        wday: c_int,
        yday: c_int,
        isdst: c_int,
        gmtoff: c_long,
        zone: *const c_char,
    }

    unsafe extern "C" {
        fn tzset();
        fn localtime_r(time: *const c_long, out: *mut Tm) -> *mut Tm;
    }

    pub(super) fn local_time(unix_seconds: u64) -> Option<LocalTime> {
        let time = c_long::try_from(unix_seconds).ok()?;
        let mut tm = Tm {
            sec: 0,
            min: 0,
            hour: 0,
            mday: 0,
            mon: 0,
            year: 0,
            wday: 0,
            yday: 0,
            isdst: 0,
            gmtoff: 0,
            zone: std::ptr::null(),
        };
        // SAFETY: it reads the environment, which nothing in this program changes while threads
        // run, and takes the C library's own lock for the rest.
        unsafe { tzset() };
        // SAFETY: both point to live values of the types that the function wants.
        let ok = unsafe { localtime_r(&raw const time, &raw mut tm) };
        if ok.is_null() {
            return None;
        }
        Some(LocalTime {
            year: tm.year.checked_add(1900)?,
            month: u8::try_from(tm.mon + 1).ok()?,
            day: u8::try_from(tm.mday).ok()?,
            hour: u8::try_from(tm.hour).ok()?,
            minute: u8::try_from(tm.min).ok()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    /// Midwinter and midsummer of some years, among them 2015, before Turkey stopped changing its
    /// clocks, and changes in the United States and in Europe: the minute before each and that of it.
    const TIMES: [u64; 14] = [
        1_421_000_000,
        1_436_000_000,
        1_700_000_000,
        1_720_000_000,
        1_772_953_140,
        1_772_953_200,
        1_774_745_940,
        1_774_746_000,
        1_792_889_940,
        1_792_890_000,
        1_793_512_740,
        1_793_512_800,
        1_798_200_000,
        1_814_400_059,
    ];

    fn written(time: u64) -> String {
        let t = local_time(time * 1000 + 999).expect("a time");
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}",
            t.year, t.month, t.day, t.hour, t.minute
        )
    }

    fn told_by(command: &mut Command) -> Vec<String> {
        let output = command.output().expect("it runs");
        assert!(output.status.success(), "{output:?}");
        let text = String::from_utf8(output.stdout).expect("text");
        text.lines().map(str::to_owned).collect()
    }

    #[cfg(windows)]
    #[test]
    fn the_system_tells_the_same_time() {
        let times = TIMES.map(|time| time.to_string()).join(",");
        let script = format!(
            "{times} | % {{ [DateTimeOffset]::FromUnixTimeSeconds($_).LocalDateTime.ToString(\
             'yyyy-MM-dd HH:mm', [cultureinfo]::InvariantCulture) }}"
        );
        let told = told_by(Command::new("powershell").args(["-NoProfile", "-Command", &script]));
        assert_eq!(told, TIMES.map(written));
    }

    #[cfg(unix)]
    #[test]
    fn the_system_tells_the_same_time() {
        let from = if cfg!(target_vendor = "apple") {
            "-r "
        } else {
            "-d @"
        };
        let commands = TIMES.map(|time| format!("date {from}{time} '+%Y-%m-%d %H:%M'"));
        let told = told_by(Command::new("sh").args(["-c", &commands.join("; ")]));
        assert_eq!(told, TIMES.map(written));
    }

    /// The same test again, by a process that is elsewhere.
    #[cfg(unix)]
    #[test]
    fn it_is_the_time_of_the_zone() {
        const ZONE: &str = "DUYDAS_TEST_ZONE";
        let name = "clock::tests::it_is_the_time_of_the_zone";
        if let Some(expected) = std::env::var_os(ZONE) {
            assert_eq!(*written(1_772_953_200), *expected);
            the_system_tells_the_same_time();
            return;
        }
        for (zone, expected) in [
            ("UTC0", "2026-03-08 07:00"),
            ("America/New_York", "2026-03-08 03:00"),
            ("Europe/Istanbul", "2026-03-08 10:00"),
            ("Asia/Kolkata", "2026-03-08 12:30"),
        ] {
            let test = std::env::current_exe().expect("this program");
            told_by(
                Command::new(test)
                    .args(["--exact", name])
                    .env("TZ", zone)
                    .env(ZONE, expected),
            );
        }
    }

    #[test]
    fn a_year_out_of_reach_is_no_time() {
        for time in [u64::MAX, 253_402_400_000_000] {
            assert_eq!(local_time(time), None);
        }
        let last = local_time(253_402_200_000_000).expect("a time");
        assert_eq!((last.year, last.month), (9999, 12));
    }
}
