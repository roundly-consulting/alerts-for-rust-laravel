//! The few PHP string conversions the wire formats and identities depend on.

/// `mb_strwidth`'s width of one character: 2 for East Asian wide and full-width ranges.
fn width(character: char) -> usize {
    let code = u32::from(character);
    let wide = matches!(
        code,
        0x1100..=0x115F
            | 0x2329..=0x232A
            | 0x2E80..=0x303E
            | 0x3040..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1F64F
            | 0x1F900..=0x1F9FF
            | 0x20000..=0x2FFFD
            | 0x30000..=0x3FFFD
    );
    if wide { 2 } else { 1 }
}

/// `Str::limit($value, $limit)`: the value when it fits `limit` columns, otherwise the
/// characters that fit, right-trimmed, followed by `...`.
pub(crate) fn limit(value: &str, limit: usize) -> String {
    if value.chars().map(width).sum::<usize>() <= limit {
        return value.to_owned();
    }
    let mut used = 0;
    let mut cut = String::new();
    for character in value.chars() {
        used += width(character);
        if used > limit {
            break;
        }
        cut.push(character);
    }
    let trimmed = cut.trim_end_matches([' ', '\t', '\n', '\r', '\0', '\x0B']);
    format!("{trimmed}...")
}

/// `(string) $float` (PHP's `precision` of 14 significant digits).
pub(crate) fn float_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NAN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "INF" } else { "-INF" }.to_owned();
    }
    if value == 0.0 {
        return if value.is_sign_negative() { "-0" } else { "0" }.to_owned();
    }
    let scientific = format!("{value:.13e}");
    let Some((mantissa, exponent)) = scientific.split_once('e') else {
        return scientific;
    };
    let exponent: i32 = exponent.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    let sign = if negative { "-" } else { "" };
    if !(-4..14).contains(&exponent) {
        let (head, tail) = digits.split_at(1);
        let tail = if tail.is_empty() { "0" } else { tail };
        let exponent_sign = if exponent < 0 { '-' } else { '+' };
        return format!("{sign}{head}.{tail}E{exponent_sign}{}", exponent.abs());
    }
    if exponent < 0 {
        let zeros = "0".repeat(usize::try_from(-exponent - 1).unwrap_or(0));
        return format!("{sign}0.{zeros}{digits}");
    }
    let point = usize::try_from(exponent + 1).unwrap_or(0);
    if digits.len() <= point {
        format!("{sign}{digits}{}", "0".repeat(point - digits.len()))
    } else {
        let (whole, fraction) = digits.split_at(point);
        format!("{sign}{whole}.{fraction}")
    }
}

/// `json_encode($value, JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE)`: serde's compact JSON,
/// with the line terminators PHP still escapes.
pub(crate) fn json(value: &serde_json::Value) -> String {
    serde_json::to_string(value)
        .unwrap_or_default()
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// `(int) $value` of a decoded JSON value.
pub(crate) fn int(value: &serde_json::Value) -> i64 {
    use serde_json::Value;
    match value {
        Value::Null => 0,
        Value::Bool(flag) => i64::from(*flag),
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_u64().map(|int| i64::try_from(int).unwrap_or(i64::MAX)))
            // `as` saturates, which is PHP 8's cast of an out-of-range float on 64-bit.
            .unwrap_or_else(|| {
                #[allow(clippy::cast_possible_truncation)]
                let int = number.as_f64().unwrap_or_default() as i64;
                int
            }),
        Value::String(text) => leading_int(text),
        Value::Array(items) => i64::from(!items.is_empty()),
        Value::Object(map) => i64::from(!map.is_empty()),
    }
}

/// The integer a numeric string starts with (`"3 days"` is 3, `"abc"` is 0).
pub(crate) fn leading_int(text: &str) -> i64 {
    let text = text.trim_start_matches([' ', '\t', '\n', '\r', '\x0B', '\x0C']);
    let (negative, digits) = match text.as_bytes().first() {
        Some(b'-') => (true, &text[1..]),
        Some(b'+') => (false, &text[1..]),
        _ => (false, text),
    };
    let end = digits
        .bytes()
        .position(|byte| !byte.is_ascii_digit())
        .unwrap_or(digits.len());
    let digits = &digits[..end];
    if digits.is_empty() {
        return 0;
    }
    let value = digits.parse::<i64>().unwrap_or(i64::MAX);
    if negative { -value } else { value }
}

/// `strval($value)` of a decoded JSON scalar (arrays and objects read `Array`, as PHP warns).
pub(crate) fn strval(value: &serde_json::Value) -> String {
    use serde_json::Value;
    match value {
        Value::Null => String::new(),
        Value::Bool(flag) => if *flag { "1" } else { "" }.to_owned(),
        Value::Number(number) => match (number.as_i64(), number.as_u64()) {
            (Some(int), _) => int.to_string(),
            (None, Some(int)) => int.to_string(),
            (None, None) => float_to_string(number.as_f64().unwrap_or_default()),
        },
        Value::String(text) => text.clone(),
        Value::Array(_) | Value::Object(_) => "Array".to_owned(),
    }
}

/// The values of a JSON list or object, in order (PHP's `array_values`).
pub(crate) fn values(value: &serde_json::Value) -> Option<Vec<&serde_json::Value>> {
    match value {
        serde_json::Value::Array(items) => Some(items.iter().collect()),
        serde_json::Value::Object(map) => Some(map.values().collect()),
        _ => None,
    }
}

/// The entries of a JSON list (keyed by index) or object (keyed by key).
pub(crate) fn entries(value: &serde_json::Value) -> Option<Vec<(String, &serde_json::Value)>> {
    match value {
        serde_json::Value::Array(items) => Some(
            items
                .iter()
                .enumerate()
                .map(|(index, item)| (index.to_string(), item))
                .collect(),
        ),
        serde_json::Value::Object(map) => Some(map.iter().map(|(key, item)| (key.clone(), item)).collect()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_read_as_php_strings() {
        assert_eq!(float_to_string(1.5), "1.5");
        assert_eq!(float_to_string(7.0), "7");
        assert_eq!(float_to_string(-0.25), "-0.25");
        assert_eq!(float_to_string(0.1 + 0.2), "0.3");
        assert_eq!(float_to_string(1e14), "1.0E+14");
        assert_eq!(float_to_string(12_345_678_901_234.0), "12345678901234");
        assert_eq!(float_to_string(0.0001), "0.0001");
        assert_eq!(float_to_string(0.000_01), "1.0E-5");
        assert_eq!(float_to_string(1.5e-7), "1.5E-7");
        assert_eq!(float_to_string(0.0), "0");
        assert_eq!(float_to_string(-0.0), "-0");
        assert_eq!(float_to_string(f64::NAN), "NAN");
        assert_eq!(float_to_string(f64::INFINITY), "INF");
        assert_eq!(float_to_string(f64::NEG_INFINITY), "-INF");
    }

    #[test]
    fn limit_counts_columns_and_trims() {
        assert_eq!(limit("short", 10), "short");
        assert_eq!(limit("abc   def", 5), "abc...");
        assert_eq!(limit("日本語テキスト", 6), "日本語...");
    }

    #[test]
    fn json_escapes_line_terminators() {
        assert_eq!(json(&serde_json::json!(["a\u{2028}b/č"])), "[\"a\\u2028b/č\"]");
    }
}
