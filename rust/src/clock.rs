//! Times: UTC text for files, and the owner's clock for the screen.

use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since 1970.
pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

pub fn seconds() -> i64 {
    now() as i64
}

/// `2026-12-20T15:21:00Z`
pub fn iso(at: i64) -> String {
    let (y, m, d) = date(at.div_euclid(86_400));
    let s = at.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

pub fn iso_now() -> String {
    iso(seconds())
}

/// Reads `2026-12-20T15:21:00Z`, and the same without seconds, which the team notes have.
pub fn parse_iso(text: &str) -> Option<i64> {
    let (day, time) = text.strip_suffix('Z')?.split_once('T')?;
    let numbers = |t: &str, by: char, lengths: &[usize]| {
        let parts: Vec<&str> = t.split(by).collect();
        let fits = parts.len() <= lengths.len() && parts.iter().zip(lengths).all(|(p, l)| p.len() == *l);
        if !fits || !parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit())) {
            return None;
        }
        parts.iter().map(|p| p.parse::<i64>().ok()).collect::<Option<Vec<i64>>>()
    };
    let (day, time) = (numbers(day, '-', &[4, 2, 2])?, numbers(time, ':', &[2, 2, 2])?);
    let ([y, m, d], [h, min, rest @ ..]) = (&day[..], &time[..]) else { return None };
    let s = rest.first().copied().unwrap_or(0);
    if !(1..=12).contains(m) || !(1..=31).contains(d) || *h > 23 || *min > 59 || s > 60 {
        return None;
    }
    let days = days(*y, *m, *d);
    (date(days) == (*y, *m, *d)).then_some(days * 86_400 + h * 3600 + min * 60 + s)
}

/// Year, month and day of a number of days since 1970 (Howard Hinnant's civil_from_days).
fn date(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, doy - (153 * mp + 2) / 5 + 1)
}

fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// A time on the owner's clock.
pub struct Local {
    year: i32,
    month: i32,
    weekday: i32,
    day: i32,
    hour: i32,
    minute: i32,
    second: i32,
}

impl Local {
    pub fn at(seconds: i64) -> Self {
        // SAFETY: tm is numbers and a pointer, for which all zeros is a valid value, and localtime_r only fills it in.
        let tm = unsafe {
            let mut tm: libc::tm = std::mem::zeroed();
            libc::localtime_r(&raw const seconds, &raw mut tm);
            tm
        };
        Local {
            year: tm.tm_year + 1900,
            month: tm.tm_mon,
            weekday: tm.tm_wday,
            day: tm.tm_mday,
            hour: tm.tm_hour,
            minute: tm.tm_min,
            second: tm.tm_sec,
        }
    }

    fn month(&self) -> &'static str {
        let names = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        usize::try_from(self.month).ok().and_then(|i| names.get(i)).copied().unwrap_or("?")
    }

    fn twelve(&self) -> (i32, &'static str) {
        ((self.hour + 11) % 12 + 1, if self.hour < 12 { "AM" } else { "PM" })
    }

    /// `3:21 PM`
    pub fn clock(&self) -> String {
        let (hour, half) = self.twelve();
        format!("{hour}:{:02} {half}", self.minute)
    }

    /// `3:21:09 PM`
    pub fn clock_seconds(&self) -> String {
        let (hour, half) = self.twelve();
        format!("{hour}:{:02}:{:02} {half}", self.minute, self.second)
    }

    /// `Sun Dec 20`
    pub fn day(&self) -> String {
        let names = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
        let weekday = usize::try_from(self.weekday).ok().and_then(|i| names.get(i)).copied().unwrap_or("?");
        format!("{weekday} {} {}", self.month(), self.day)
    }

    /// `Dec 20`
    pub fn month_day(&self) -> String {
        format!("{} {}", self.month(), self.day)
    }

    /// `Dec 20, 3:21 PM`
    pub fn day_clock(&self) -> String {
        format!("{}, {}", self.month_day(), self.clock())
    }

    /// `2026-12-20`
    pub fn date(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month + 1, self.day)
    }

    /// `15:21:09`
    pub fn stamp(&self) -> String {
        format!("{:02}:{:02}:{:02}", self.hour, self.minute, self.second)
    }

    /// Seconds elapsed since local midnight on this clock.
    pub fn since_midnight(&self) -> i64 {
        i64::from(self.hour) * 3600 + i64::from(self.minute) * 60 + i64::from(self.second)
    }
}

/// `3:21 PM` for a time in a file, or the text itself if it isn't a time.
pub fn clock(text: &str) -> String {
    parse_iso(text).map_or_else(|| text.to_string(), |t| Local::at(t).clock())
}

/// How long ago, for a card.
pub fn ago(seconds: f64) -> String {
    let s = seconds.max(0.0) as i64;
    match s {
        0..60 => format!("{s}s ago"),
        60..3600 => format!("{}m ago", s / 60),
        3600..86_400 => format!("{}h {}m ago", s / 3600, s % 3600 / 60),
        _ => format!("{}d ago", s / 86_400),
    }
}

/// How long something takes, for the header.
pub fn span(seconds: f64) -> String {
    let s = seconds as i64;
    match s {
        ..60 => format!("{s}s"),
        60..3600 => format!("{}m", s / 60),
        _ => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
    }
}

/// `45 s` or `12 min`, for a status note.
pub fn minutes(seconds: u64) -> String {
    if seconds >= 60 { format!("{} min", seconds / 60) } else { format!("{seconds} s") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_survive_the_way_to_a_file_and_back() {
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(1_798_259_517), "2026-12-26T04:31:57Z");
        for t in [0, 951_782_399, 951_782_400, 1_709_164_800, 1_798_259_517, 4_102_444_800] {
            assert_eq!(parse_iso(&iso(t)), Some(t));
        }
        assert_eq!(parse_iso("2026-12-26T04:31Z"), Some(1_798_259_460), "team notes have no seconds");
        for bad in
            ["", "2026-12-26", "2026-02-30T00:00:00Z", "2026-13-01T00:00:00Z", "2026-1-1T00:00:00Z", "x-12-26T04:31:57Z", "2026-12-26T04Z"]
        {
            assert_eq!(parse_iso(bad), None, "{bad}");
        }
    }

    #[test]
    fn lengths_of_time_read_well() {
        assert_eq!([ago(5.9), ago(61.0), ago(3700.0), ago(200_000.0), ago(-3.0)], ["5s ago", "1m ago", "1h 1m ago", "2d ago", "0s ago"]);
        assert_eq!([span(59.0), span(600.0), span(3900.0)], ["59s", "10m", "1h 05m"]);
        assert_eq!([minutes(59), minutes(125)], ["59 s", "2 min"]);
    }
}
