//! Durations, token counts, costs and sizes as text.

/// Converts civil date (YYYY-MM-DD) to days since Unix epoch (1970-01-01) using Howard Hinnant's algorithm.
pub(super) fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = m as u64;
    let d = d as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

pub(super) fn parse_rfc3339_utc_secs(iso: &str) -> Option<i64> {
    let s = iso.trim();
    if s.len() < 19 || !s.is_ascii() {
        return None;
    }
    let b = s.as_bytes();
    if b[4] != b'-'
        || b[7] != b'-'
        || (b[10] != b'T' && b[10] != b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let year: u32 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: u32 = s[11..13].parse().ok()?;
    let min: u32 = s[14..16].parse().ok()?;
    let sec: u32 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let end = after_dot
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after_dot.len());
        rest = &after_dot[end..];
    }
    let tz_offset_secs: i64 = if rest.is_empty() || rest == "Z" || rest == "z" {
        0
    } else if (rest.starts_with('+') || rest.starts_with('-'))
        && rest.len() == 6
        && rest.as_bytes()[3] == b':'
    {
        let sign: i64 = if rest.starts_with('+') { 1 } else { -1 };
        let th: u32 = rest[1..3].parse().ok()?;
        let tm: u32 = rest[4..6].parse().ok()?;
        if th > 23 || tm > 59 {
            return None;
        }
        sign * (th as i64 * 3600 + tm as i64 * 60)
    } else {
        return None;
    };
    let days = days_from_civil(year as i64, month, day);
    Some(days * 86_400 + hour as i64 * 3600 + min as i64 * 60 + sec as i64 - tz_offset_secs)
}

pub fn format_reset_countdown(iso_utc: &str, now_secs: i64) -> Option<String> {
    let target = parse_rfc3339_utc_secs(iso_utc)?;
    let diff = target - now_secs;
    if diff <= 60 {
        return Some("resetting soon".into());
    }
    let days = diff / 86_400;
    let hours = (diff % 86_400) / 3600;
    let mins = (diff % 3600) / 60;
    if days > 0 {
        Some(format!("resets in {days}d {hours}h"))
    } else if hours > 0 {
        Some(format!("resets in {hours}h {mins}m"))
    } else {
        Some(format!("resets in {mins}m"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheWarmth {
    Warm,
    ExpiringSoon,
    Expired,
}

pub fn format_cache_expiry_status(iso_utc: &str, now_secs: i64) -> Option<(String, CacheWarmth)> {
    let target = parse_rfc3339_utc_secs(iso_utc)?;
    let diff = target - now_secs;
    if diff <= 0 {
        let ago = -diff;
        let label = if ago < 60 {
            "Expired just now".to_string()
        } else if ago < 3600 {
            format!("Expired {}m ago", ago / 60)
        } else if ago < 86_400 {
            format!("Expired {}h {}m ago", ago / 3600, (ago % 3600) / 60)
        } else {
            format!("Expired {}d ago", ago / 86_400)
        };
        return Some((label, CacheWarmth::Expired));
    }
    let mins = diff / 60;
    let secs = diff % 60;
    if diff < 180 {
        let label = if mins > 0 {
            format!("Expiring in {mins}m {secs:02}s")
        } else {
            format!("Expiring in {secs}s")
        };
        return Some((label, CacheWarmth::ExpiringSoon));
    }
    let label = if mins >= 60 {
        format!("Warm · expires in {}h {}m", mins / 60, mins % 60)
    } else {
        format!("Warm · expires in {mins}m {secs:02}s")
    };
    Some((label, CacheWarmth::Warm))
}

/// `18.8k`, `475k` or `1.05M`.
pub fn format_tok_short(tokens: u64) -> String {
    let rounded = |unit: f64, steps: f64| (tokens as f64 / unit * steps).round() / steps;
    match tokens {
        0..1_000 => tokens.to_string(),
        // From here on a rounded number would be `1000k`.
        1_000..999_950 => format!("{}k", rounded(1_000.0, 10.0)),
        _ => format!("{}M", rounded(1_000_000.0, 100.0)),
    }
}

pub fn format_usd(amount: f64) -> String {
    if amount >= 1.0 {
        format!("${amount:.2}")
    } else if amount >= 0.01 {
        format!("${amount:.3}")
    } else if amount > 0.0 {
        format!("${amount:.4}")
    } else {
        "$0.00".to_string()
    }
}

pub(super) fn format_uptime_ms(ms: u64) -> String {
    let secs = ms / 1000;
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    let rem = secs % 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else if mins > 0 {
        format!("{mins}m {rem}s")
    } else {
        format!("{rem}s")
    }
}

pub(super) fn format_compact_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}
