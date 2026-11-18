//! Phone numbers typed or imported by people: "98765 43210",
//! "+91-98765-43210", "09876543210", "919876543210" all become
//! `+919876543210`.

use super::util::is_e164;

/// Country code added to 10-digit numbers.
pub const DEFAULT_COUNTRY: &str = "+91";

/// The number in E.164, or why it is not a phone number.
pub fn normalize(raw: &str) -> Result<String, &'static str> {
    let mut s: String = raw
        .trim()
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '(' | ')' | '.' | '/' | '\u{a0}' | '\t'))
        .collect();
    // Spreadsheets turn 9876543210 into "9876543210.0".
    if let Some(stripped) = raw.trim().strip_suffix(".0") {
        if stripped.chars().all(|c| c.is_ascii_digit()) {
            s = stripped.to_owned();
        }
    }
    if s.is_empty() {
        return Err("phone is empty");
    }
    if let Some(rest) = s.strip_prefix("00") {
        s = format!("+{rest}");
    }
    let number = if let Some(rest) = s.strip_prefix('+') {
        if !rest.chars().all(|c| c.is_ascii_digit()) {
            return Err("phone may only contain digits after +");
        }
        s.clone()
    } else {
        if !s.chars().all(|c| c.is_ascii_digit()) {
            return Err("phone may only contain digits, spaces, dashes and a leading +");
        }
        match s.len() {
            10 => format!("{DEFAULT_COUNTRY}{s}"),
            11 if s.starts_with('0') => format!("{DEFAULT_COUNTRY}{}", &s[1..]),
            12 if s.starts_with("91") => format!("+{s}"),
            _ => return Err("add the country code, e.g. +91 98765 43210"),
        }
    };
    if let Some(local) = number.strip_prefix("+91") {
        if local.len() != 10 {
            return Err("Indian numbers have 10 digits after +91");
        }
        if !local.starts_with(['6', '7', '8', '9']) {
            return Err("Indian mobile numbers start with 6, 7, 8 or 9");
        }
    }
    if !is_e164(&number) {
        return Err("not a valid phone number");
    }
    Ok(number)
}

#[cfg(test)]
mod tests {
    use super::normalize;

    #[test]
    fn common_ways_of_writing_a_number() {
        for raw in [
            "9876543210",
            "98765 43210",
            "+91 98765 43210",
            "+91-98765-43210",
            "(+91) 98765.43210",
            "09876543210",
            "919876543210",
            "00919876543210",
            "9876543210.0",
            " 9876543210\t",
        ] {
            assert_eq!(normalize(raw).as_deref(), Ok("+919876543210"), "{raw}");
        }
        assert_eq!(normalize("+1 415 555 0100").as_deref(), Ok("+14155550100"));
    }

    #[test]
    fn not_phone_numbers() {
        for raw in [
            "",
            "abc",
            "12345",
            "+91 12345 67890",
            "+91 98765 4321",
            "98765-4321x",
            "+44 abc",
            "5876543210",
        ] {
            assert!(normalize(raw).is_err(), "{raw}");
        }
    }
}
