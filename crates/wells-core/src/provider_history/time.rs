//! RFC 3339 timestamps as found in provider transcripts, to epoch milliseconds.

pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn number(raw: &str) -> Option<u32> {
    (!raw.is_empty() && raw.bytes().all(|b| b.is_ascii_digit()))
        .then(|| raw.parse().ok())
        .flatten()
}

fn offset_seconds(zone: &str) -> Option<i64> {
    if zone.eq_ignore_ascii_case("z") {
        return Some(0);
    }
    let sign = match zone.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let (hours, minutes) = zone[1..].split_once(':')?;
    Some(sign * (i64::from(number(hours)?) * 3600 + i64::from(number(minutes)?) * 60))
}

fn split_zone(time: &str) -> Option<(&str, &str)> {
    if let Some(stripped) = time.strip_suffix(['Z', 'z']) {
        return Some((stripped, "Z"));
    }
    let at = time.rfind(['+', '-'])?;
    Some((&time[..at], &time[at..]))
}

fn time_of_day_ms(clock: &str) -> Option<i64> {
    let (whole, fraction) = clock.split_once('.').unwrap_or((clock, ""));
    let mut parts = whole.split(':');
    let hour = number(parts.next()?)?;
    let minute = number(parts.next()?)?;
    let second = number(parts.next()?)?;
    if parts.next().is_some() || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let millis = if fraction.is_empty() {
        0
    } else {
        let digits: String = fraction.chars().take(3).collect();
        let padded = format!("{digits:0<3}");
        number(fraction)?;
        i64::from(number(&padded)?)
    };
    Some((i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)) * 1000 + millis)
}

#[must_use]
pub fn parse_rfc3339_ms(raw: &str) -> Option<u64> {
    let (date, time) = raw.trim().split_once(['T', 't', ' '])?;
    let mut fields = date.split('-');
    let year = i64::from(number(fields.next()?)?);
    let month = number(fields.next()?)?;
    let day = number(fields.next()?)?;
    if fields.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (clock, zone) = split_zone(time)?;
    let ms = days_from_civil(year, month, day) * 86_400_000 + time_of_day_ms(clock)?
        - offset_seconds(zone)? * 1000;
    u64::try_from(ms).ok()
}

pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[must_use]
pub fn format_utc_minutes(ms: u64) -> String {
    let secs = i64::try_from(ms / 1000).unwrap_or(i64::MAX);
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60
    )
}
