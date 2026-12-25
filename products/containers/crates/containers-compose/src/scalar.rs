pub(crate) fn rewritten(text: &str) -> bool {
    if matches!(text, "True" | "TRUE" | "False" | "FALSE") {
        return true;
    }
    let plain = text.replace('_', "");
    let unsigned = plain.strip_prefix(['+', '-']).unwrap_or(&plain);
    if matches!(
        unsigned,
        ".inf" | ".Inf" | ".INF" | ".nan" | ".NaN" | ".NAN"
    ) {
        return true;
    }
    let based = |prefixes: [&str; 2], radix| {
        prefixes.iter().any(|prefix| {
            unsigned.strip_prefix(prefix).is_some_and(|digits| {
                !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix))
            })
        })
    };
    if based(["0x", "0X"], 16) || based(["0o", "0O"], 8) || based(["0b", "0B"], 2) {
        return true;
    }
    if !is_decimal(unsigned) {
        return false;
    }
    if text == "0" {
        return false;
    }
    if unsigned.bytes().all(|b| b.is_ascii_digit()) {
        let kept = text.strip_prefix('-').unwrap_or(text);
        let fits = text.parse::<i64>().is_ok() || text.parse::<u64>().is_ok();
        return kept.starts_with('0') || !fits || text.starts_with('+') || text.contains('_');
    }
    plain.parse::<f64>().map_or(true, |number| {
        number.abs() < 1e-4 || number.to_string() != text
    })
}

fn is_decimal(text: &str) -> bool {
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (text, None),
    };
    let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    let exponent_fits = exponent.is_none_or(|exponent| {
        let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        !exponent.is_empty() && digits(exponent)
    });
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    exponent_fits && digits(whole) && digits(fraction) && !(whole.is_empty() && fraction.is_empty())
}

fn thousandths(text: &str) -> Option<u128> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || !digits(fraction) || whole.len() > 20 {
        return None;
    }
    let fraction = fraction.trim_end_matches('0');
    if fraction.len() > 3 {
        return None;
    }
    let fraction: u128 = format!("{fraction:0<3}").parse().ok()?;
    Some(whole.parse::<u128>().ok()? * 1000 + fraction)
}

pub(crate) fn size(text: &str) -> Option<u64> {
    let text = text.to_ascii_lowercase();
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(end);
    let power = match unit.strip_prefix(' ').unwrap_or(unit) {
        "" | "b" => 0,
        "k" | "kb" | "kib" => 1,
        "m" | "mb" | "mib" => 2,
        "g" | "gb" | "gib" => 3,
        "t" | "tb" | "tib" => 4,
        _ => return None,
    };
    let bytes = thousandths(number)?.checked_mul(1 << (10 * power))? / 1000;
    i64::try_from(bytes)
        .ok()
        .and_then(|bytes| u64::try_from(bytes).ok())
        .filter(|bytes| *bytes > 0)
}

pub(crate) fn cpu_millis(text: &str) -> Option<u32> {
    u32::try_from(thousandths(text)?)
        .ok()
        .filter(|millis| *millis > 0)
}

pub(crate) fn seconds(text: &str) -> Option<u32> {
    let mut rest = text;
    let mut total = 0u64;
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let end = rest.find(|c: char| !c.is_ascii_digit())?;
        let number: u64 = rest[..end].parse().ok()?;
        rest = &rest[end..];
        let (unit, factor) = [("ms", 1), ("s", 1000), ("m", 60_000), ("h", 3_600_000)]
            .into_iter()
            .find(|(unit, _)| rest.starts_with(unit))?;
        rest = &rest[unit.len()..];
        total = total.checked_add(number.checked_mul(factor)?)?;
    }
    let whole = total.is_multiple_of(1000);
    whole.then(|| u32::try_from(total / 1000).ok()).flatten()
}

pub(crate) fn engine_name(text: &str, capitals: bool) -> bool {
    let first = |c: char| {
        c.is_ascii_digit() || c.is_ascii_lowercase() || (capitals && c.is_ascii_uppercase())
    };
    text.len() <= 63
        && text.starts_with(first)
        && text
            .chars()
            .all(|c| first(c) || matches!(c, '_' | '.' | '-'))
        && !text.contains("..")
}

pub(crate) fn key(text: &str) -> bool {
    text.len() <= 63
        && text.starts_with(|c: char| c.is_ascii_alphanumeric())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

#[must_use]
pub fn is_file_name(text: &str) -> bool {
    !matches!(text, "" | "." | "..")
        && text.len() <= 63
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(crate) fn variable_name(text: &str) -> bool {
    text.len() <= 128
        && text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

pub(crate) fn absolute_path(text: &str) -> Option<String> {
    let path = if text.len() > 1 {
        text.strip_suffix('/').unwrap_or(text)
    } else {
        text
    };
    let clean = path == "/"
        || path
            .strip_prefix('/')
            .is_some_and(|rest| rest.split('/').all(|part| !matches!(part, "" | "." | "..")));
    (clean && path.len() <= 1024 && !path.chars().any(char::is_control)).then(|| path.to_owned())
}

pub(crate) fn container_path(text: &str) -> Option<String> {
    absolute_path(text).filter(|path| {
        path != "/"
            && !["/proc", "/sys", "/dev"].iter().any(|root| {
                path.strip_prefix(root)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_value_that_yaml_would_rewrite_is_noticed() {
        for text in [
            "1.10",
            "1.0",
            "0777",
            "08",
            "0x10",
            "1_000",
            "1e3",
            ".5",
            "+1",
            "-0",
            "True",
            ".inf",
            "0.00001",
            "99999999999999999999",
        ] {
            assert!(rewritten(text), "{text}");
        }
        for text in [
            "0",
            "10",
            "-1",
            "1.5",
            "true",
            "yes",
            "1.2.3",
            "10.0.0.1",
            "12:30",
            ".env",
            "",
            "-",
            ".",
            "e",
            "0x",
            "2026-12-25",
            "latest",
            "18446744073709551615",
        ] {
            assert!(!rewritten(text), "{text}");
        }
    }

    #[test]
    fn sizes_times_and_shares() {
        assert_eq!(size("512m"), Some(512 << 20));
        assert_eq!(size("1.5GiB"), Some(1536 << 20));
        assert_eq!(size("1073741824"), Some(1 << 30));
        for text in [
            "",
            "0",
            "-1",
            "1x",
            "m",
            "1.2.3g",
            "9999999999999999999999t",
            "1.0001g",
        ] {
            assert_eq!(size(text), None, "{text}");
        }
        assert_eq!(seconds("1m30s"), Some(90));
        assert_eq!(seconds("1h5m2000ms"), Some(3902));
        for text in [
            "",
            "10",
            "500ms",
            "s",
            "-1s",
            "1.5s",
            "1d",
            "99999999999999999999h",
            "é",
        ] {
            assert_eq!(seconds(text), None, "{text}");
        }
        assert_eq!(cpu_millis("0.5"), Some(500));
        assert_eq!(cpu_millis("2.000"), Some(2000));
        for text in ["0", "-1", "0.0001", "all", "1."] {
            assert_eq!(cpu_millis(text), None, "{text}");
        }
    }

    #[test]
    fn paths_inside_a_container() {
        assert_eq!(container_path("/data/").as_deref(), Some("/data"));
        assert_eq!(container_path("/devices").as_deref(), Some("/devices"));
        for text in [
            "", "/", "data", "/a/../b", "/a//b", "/a/./b", "/proc", "/sys/fs", "/dev/shm", "/a\nb",
        ] {
            assert_eq!(container_path(text), None, "{text}");
        }
    }
}
