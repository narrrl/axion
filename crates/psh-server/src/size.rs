//! Byte sizes like `"50 GiB"` or `"500MB"`.

pub fn parse(input: &str) -> Result<i64, String> {
    let input = input.trim();
    let split = input
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(input.len());
    let (number, unit) = input.split_at(split);
    let number: f64 = number
        .parse()
        .map_err(|_| format!("invalid size {input:?}"))?;
    let multiplier: f64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "b" => 1.0,
        "kb" => 1e3,
        "mb" => 1e6,
        "gb" => 1e9,
        "tb" => 1e12,
        "kib" => 1024.0,
        "mib" => 1024f64.powi(2),
        "gib" => 1024f64.powi(3),
        "tib" => 1024f64.powi(4),
        other => return Err(format!("unknown size unit {other:?}")),
    };
    let bytes = number * multiplier;
    if !(0.0..=9.0e18).contains(&bytes) {
        return Err(format!("size {input:?} out of range"));
    }
    Ok(bytes as i64)
}

pub fn format(bytes: i64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_units() {
        assert_eq!(super::parse("50 GiB"), Ok(50 * 1024 * 1024 * 1024));
        assert_eq!(super::parse("500MB"), Ok(500_000_000));
        assert_eq!(super::parse("1024"), Ok(1024));
        assert!(super::parse("5 parsecs").is_err());
        assert_eq!(super::format(1536), "1.5 KiB");
    }
}
