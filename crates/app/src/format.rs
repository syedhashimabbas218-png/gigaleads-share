//! Formatting helpers. Pure functions (no clock or locale) so the server and browser
//! render identical HTML during hydration.

/// 185_000 ms -> "3:05"; 3_725_000 -> "1:02:05"
pub fn duration(ms: Option<i64>) -> String {
    let Some(ms) = ms.filter(|m| *m > 0) else { return String::new() };
    let t = ms / 1000;
    let (h, m, s) = (t / 3600, (t % 3600) / 60, t % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// Unix ms -> "30 Nov 2026" (UTC).
pub fn date(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    format!("{d} {} {y}", MONTHS[(m - 1) as usize])
}

/// "just now", "5 min ago", "3 hours ago", "yesterday", "4 days ago", then a date.
/// `now_ms` comes from the server with the data, so server and browser render the same text.
pub fn relative(ms: i64, now_ms: i64) -> String {
    let secs = ((now_ms - ms) / 1000).max(0);
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86_399 => match secs / 3600 {
            1 => "1 hour ago".into(),
            h => format!("{h} hours ago"),
        },
        86_400..=172_799 => "yesterday".into(),
        172_800..=604_799 => format!("{} days ago", secs / 86_400),
        _ => date(ms),
    }
}

/// 1_234_567 -> "1.2 MB"
pub fn size(bytes: Option<i64>) -> String {
    let Some(b) = bytes.filter(|b| *b > 0) else { return "—".into() };
    let b = b as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else {
        format!("{:.0} KB", (b / 1e3).max(1.0))
    }
}

/// "Jane Doe" -> "JD", "sam" -> "S"
pub fn initials(name: &str) -> String {
    name.split_whitespace().filter_map(|w| w.chars().find(|c| c.is_alphanumeric())).take(2).flat_map(char::to_uppercase).collect()
}

/// Stable 0..n bucket for a string (avatar colors).
pub fn hash_bucket(s: &str, n: u32) -> u32 {
    s.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619)) % n
}

// Howard Hinnant's days-from-civil inverse.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(duration(Some(185_000)), "3:05");
        assert_eq!(duration(Some(3_725_000)), "1:02:05");
        assert_eq!(duration(None), "");
        assert_eq!(date(0), "1 Jan 1970");
        assert_eq!(date(1_795_996_800_000), "30 Nov 2026");
        assert_eq!(date(951_782_400_000), "29 Feb 2000");
        let now = 1_795_996_800_000;
        assert_eq!(relative(now - 5_000, now), "just now");
        assert_eq!(relative(now - 5 * 60_000, now), "5 min ago");
        assert_eq!(relative(now - 3_600_000, now), "1 hour ago");
        assert_eq!(relative(now - 30 * 3_600_000, now), "yesterday");
        assert_eq!(relative(now - 4 * 86_400_000, now), "4 days ago");
        assert_eq!(relative(now - 40 * 86_400_000, now), "21 Oct 2026");
        assert_eq!(size(Some(1_234_567)), "1.2 MB");
        assert_eq!(initials("Jane Doe"), "JD");
        assert_eq!(initials("dev"), "D");
        assert_eq!(initials("Jan (client)"), "JC");
    }
}
