const SUFFIXES: [(&str, f64); 15] = [
    ("Ki", 1024.0),
    ("Mi", 1_048_576.0),
    ("Gi", 1_073_741_824.0),
    ("Ti", 1_099_511_627_776.0),
    ("Pi", 1_125_899_906_842_624.0),
    ("Ei", 1_152_921_504_606_846_976.0),
    ("n", 1e-9),
    ("u", 1e-6),
    ("m", 1e-3),
    ("k", 1e3),
    ("M", 1e6),
    ("G", 1e9),
    ("T", 1e12),
    ("P", 1e15),
    ("E", 1e18),
];

pub(crate) fn parse(text: &str) -> Option<f64> {
    let (number, scale) = SUFFIXES
        .iter()
        .find_map(|(suffix, scale)| text.strip_suffix(suffix).map(|number| (number, *scale)))
        .unwrap_or((text, 1.0));
    let numeric = number
        .bytes()
        .all(|byte| byte.is_ascii_digit() || matches!(byte, b'.' | b'e' | b'E' | b'+' | b'-'));
    if !numeric {
        return None;
    }
    let value = number.parse::<f64>().ok()? * scale;
    (value.is_finite() && value >= 0.0).then_some(value)
}

pub(crate) fn whole(text: &str) -> Option<i64> {
    parse(text).map(|value| value.round() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantities_read_every_suffix_and_refuse_the_rest() {
        for (text, expected) in [
            ("0", Some(0.0)),
            ("250m", Some(0.25)),
            ("1500000000n", Some(1.5)),
            ("2", Some(2.0)),
            ("1.5Gi", Some(1_610_612_736.0)),
            ("128Mi", Some(134_217_728.0)),
            ("3k", Some(3000.0)),
            ("1E3", Some(1000.0)),
            ("2E", Some(2e18)),
            ("", None),
            ("Mi", None),
            ("-1", None),
            ("1e999", None),
            ("inf", None),
            ("NaN", None),
            ("1 Gi", None),
        ] {
            assert_eq!(parse(text), expected, "{text:?}");
        }
        assert_eq!(whole("8Ei"), Some(i64::MAX));
    }
}
