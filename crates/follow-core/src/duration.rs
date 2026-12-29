//! Parsing for durations in config and on the command line: "90s", "2h", "1h30m", "250ms".

use anyhow::{bail, Result};

/// A file is parsed again at each repeat, so a huge duration would take for ever.
const MAX_LEN: usize = 64;

pub fn parse_us(text: &str) -> Result<u64> {
    if text.len() > MAX_LEN {
        bail!("that duration has too many characters; write it like \"1h30m\"");
    }
    let s = text.trim();
    if s.is_empty() {
        bail!("empty duration");
    }
    let mut total: u64 = 0;
    let mut rest = s;
    while !rest.is_empty() {
        let digits = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        if digits == 0 {
            bail!("invalid duration {text:?}");
        }
        let value: u64 = rest[..digits].parse()?;
        rest = &rest[digits..];
        let unit_len = rest
            .find(|c: char| c.is_ascii_digit())
            .unwrap_or(rest.len());
        let scale: u64 = match &rest[..unit_len] {
            "ms" => 1_000,
            "s" => 1_000_000,
            "m" => 60_000_000,
            "h" => 3_600_000_000,
            _ => bail!("invalid duration {text:?}: use ms, s, m or h, e.g. \"1h30m\""),
        };
        rest = &rest[unit_len..];
        let part = value.checked_mul(scale);
        total = part
            .and_then(|p| total.checked_add(p))
            .ok_or_else(|| anyhow::anyhow!("duration {text:?} is too long"))?;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::parse_us;

    #[test]
    fn parses_units_and_combinations() {
        assert_eq!(parse_us("250ms").unwrap(), 250_000);
        assert_eq!(parse_us("90s").unwrap(), 90_000_000);
        assert_eq!(parse_us("1h30m").unwrap(), 5_400_000_000);
    }

    #[test]
    fn rejects_bad_input() {
        for bad in ["", "5", "h", "5x", "-1s", "99999999999999999h"] {
            assert!(parse_us(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn padding_cant_make_one_slow_to_read() {
        let padded = format!("{}1ms", " ".repeat(300_000));
        assert!(parse_us(&padded).is_err());
    }
}
