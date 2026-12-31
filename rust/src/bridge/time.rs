use std::time::{SystemTime, UNIX_EPOCH};

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_secs() as i64)
}

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64)
}

/// RFC 3339 in the machine's time zone.
pub fn local(seconds: i64) -> String {
    let mut parts: libc::tm = unsafe { std::mem::zeroed() };
    let time: libc::time_t = seconds;
    if unsafe { libc::localtime_r(&time, &mut parts) }.is_null() {
        return String::new();
    }
    let offset = parts.tm_gmtoff / 60;
    let zone = if offset == 0 {
        "Z".to_owned()
    } else {
        format!("{}{:02}:{:02}", if offset < 0 { '-' } else { '+' }, offset.abs() / 60, offset.abs() % 60)
    };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}{zone}",
        i64::from(parts.tm_year) + 1900,
        parts.tm_mon + 1,
        parts.tm_mday,
        parts.tm_hour,
        parts.tm_min,
        parts.tm_sec
    )
}

/// Seconds east of UTC that a zone of the system's database has now.
pub fn zone_offset(name: &str, at: i64) -> Option<i64> {
    if name.is_empty() || name.split('/').any(|part| part.is_empty() || part.starts_with('.')) {
        return None;
    }
    let data = std::fs::read(format!("/usr/share/zoneinfo/{name}")).ok()?;
    let number = |from: usize| Some(u32::from_be_bytes(data.get(from..from + 4)?.try_into().ok()?) as usize);
    let counts = |from: usize| {
        Some([
            number(from + 20)?,
            number(from + 24)?,
            number(from + 28)?,
            number(from + 32)?,
            number(from + 36)?,
            number(from + 40)?,
        ])
    };
    if data.get(..4)? != b"TZif" {
        return None;
    }
    let [utc, standard, leaps, times, types, letters] = counts(0)?;
    let (start, wide) = if *data.get(4)? >= b'2' {
        (44 + times * 5 + types * 6 + letters + leaps * 8 + standard + utc, 8)
    } else {
        (0, 4)
    };
    let [_, _, _, times, types, _] = counts(start)?;
    let first = start + 44;
    let moment = |index: usize| {
        let bytes = data.get(first + index * wide..first + (index + 1) * wide)?;
        Some(if wide == 8 {
            i64::from_be_bytes(bytes.try_into().ok()?)
        } else {
            i32::from_be_bytes(bytes.try_into().ok()?).into()
        })
    };
    let mut kind = 0;
    for index in 0..times {
        if moment(index)? > at {
            break;
        }
        kind = usize::from(*data.get(first + times * wide + index)?);
    }
    if kind >= types {
        return None;
    }
    let kind = first + times * (wide + 1) + kind * 6;
    Some(i32::from_be_bytes(data.get(kind..kind + 4)?.try_into().ok()?).into())
}
