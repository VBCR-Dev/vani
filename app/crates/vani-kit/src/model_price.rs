//! Port of `macos/Sources/VaniApplyKit/ModelPrice.swift`.
//!
//! Prices as a person reads them, US dollars per million tokens, and as vani keeps them,
//! nano-USD per token ($1 per million tokens is 1000).

/// vani's config.MaxNanoUSDPerToken.
pub(crate) const MAX_NANO_USD: i64 = 1_000_000;

/// "4", "0.25" or "$4.00" as nano-USD per token. `None` for text that is not a price vani can
/// hold; rounded up, so a price is never understated.
pub fn nano_usd(dollars_per_million: &str) -> Option<i64> {
    let t = dollars_per_million.trim();
    let t = t.strip_prefix('$').unwrap_or(t);
    let (whole, fraction) = t.split_once('.').unwrap_or((t, ""));
    // A second point is left in `fraction`, and refused here: "1.2.3" is not 1.2.
    if !whole
        .bytes()
        .chain(fraction.bytes())
        .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let (thousandths, rest) = fraction.split_at(fraction.len().min(3));
    let digits = format!("{whole}{thousandths:0<3}");
    // Too many digits for an i64 is far past the cap, and no digit at all reads as 0.
    let nano = digits
        .parse::<i64>()
        .ok()?
        .checked_add(i64::from(rest.bytes().any(|b| b != b'0')))?;
    (1..=MAX_NANO_USD).contains(&nano).then_some(nano)
}

/// 4000 as "4"; empty when no price is known.
pub fn dollars_per_million(nano_usd: i64) -> String {
    if nano_usd <= 0 {
        return String::new();
    }
    let text = format!("{}.{:03}", nano_usd / 1000, nano_usd % 1000);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// "$4 in, $20 out per 1M tokens", or `None` when either price is unknown.
pub fn summary(input: i64, output: i64) -> Option<String> {
    if input <= 0 || output <= 0 {
        return None;
    }
    Some(format!(
        "${} in, ${} out per 1M tokens",
        dollars_per_million(input),
        dollars_per_million(output)
    ))
}

#[cfg(test)]
mod tests;
