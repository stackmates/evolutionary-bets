//! Input limits set for S1. Reject oversize text and non-https public URIs.

use crate::error::Error;

/// Maximum source or evidence URL length, in bytes.
pub const MAX_URL_LEN: usize = 2048;
/// Maximum exact-quote length, in bytes.
pub const MAX_QUOTE_LEN: usize = 8192;
/// Maximum length for long text fields (question, resolution rule, basis, notices).
pub const MAX_TEXT_LEN: usize = 16_384;
/// Maximum length for ids and short names.
pub const MAX_ID_LEN: usize = 256;
/// Maximum claim-file body size, in bytes, enforced by the store.
pub const MAX_FILE_BYTES: usize = 65_536;

pub fn check_len(field: &'static str, value: &str, max: usize) -> Result<(), Error> {
    let got = value.len();
    if got > max {
        Err(Error::InputTooLong { field, max, got })
    } else {
        Ok(())
    }
}

/// Public source and evidence URIs must be https and within [`MAX_URL_LEN`].
pub fn check_https_uri(field: &'static str, uri: &str) -> Result<(), Error> {
    check_len(field, uri, MAX_URL_LEN)?;
    let lower = uri.to_ascii_lowercase();
    if !lower.starts_with("https://")
        || uri[8..].is_empty()
        || uri[8..].contains(char::is_whitespace)
    {
        return Err(Error::NonHttpsEvidenceUri {
            uri: uri.to_string(),
        });
    }
    Ok(())
}

pub fn check_finite(field: &'static str, value: f64) -> Result<(), Error> {
    if value.is_finite() {
        Ok(())
    } else {
        Err(Error::InvalidNumeric {
            field,
            reason: "must be a finite number".into(),
        })
    }
}

pub fn check_probability(value: f64) -> Result<(), Error> {
    check_finite("probability", value)?;
    if (0.0..=1.0).contains(&value) {
        Ok(())
    } else {
        Err(Error::InvalidProbability {
            reason: format!("probability must be in [0, 1], got {value}"),
        })
    }
}

/// The calendar date, as written, of an ISO 8601 date or timestamp. The result
/// is the `YYYY-MM-DD` prefix, so two results compare in date order.
pub fn iso_date<'a>(field: &'static str, value: &'a str) -> Result<&'a str, Error> {
    let invalid = || Error::InvalidDate {
        field,
        value: value.to_string(),
    };
    let date = value.get(..10).ok_or_else(invalid)?;
    let rest = &value[10..];
    let shape_ok = date.bytes().enumerate().all(|(i, b)| match i {
        4 | 7 => b == b'-',
        _ => b.is_ascii_digit(),
    });
    let in_range = |range: std::ops::Range<usize>, max: u32| {
        date[range]
            .parse::<u32>()
            .is_ok_and(|n| (1..=max).contains(&n))
    };
    if shape_ok
        && in_range(5..7, 12)
        && in_range(8..10, 31)
        && (rest.is_empty() || rest.starts_with('T'))
    {
        Ok(date)
    } else {
        Err(invalid())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_date_takes_the_date_and_refuses_anything_else() {
        assert_eq!(iso_date("d", "2024-01-03").unwrap(), "2024-01-03");
        assert_eq!(
            iso_date("d", "2026-11-14T08:22:00+13:00").unwrap(),
            "2026-11-14"
        );
        for bad in [
            "",
            "soon",
            "2024-13-01",
            "2024-01-00",
            "2024-1-03",
            "2024-01-031",
            "2024/01/03",
        ] {
            assert_eq!(
                iso_date("d", bad).unwrap_err().code(),
                "InvalidDate",
                "{bad}"
            );
        }
    }
}
