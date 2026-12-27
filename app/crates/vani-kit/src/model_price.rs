//! Port of `macos/Sources/VaniApplyKit/ModelPrice.swift`.
//!
//! Prices as a person reads them, US dollars per million tokens, and as vani keeps them,
//! nano-USD per token ($1 per million tokens is 1000).

/// vani's config.MaxNanoUSDPerToken.
pub(crate) const MAX_NANO_USD: i64 = 1_000_000;

/// "4", "0.25" or "$4.00" as nano-USD per token. `None` for text that is not a price vani can
/// hold; rounded up, so a price is never understated.
pub fn nano_usd(dollars_per_million: &str) -> Option<i64> {
    let _ = dollars_per_million;
    todo!()
}

/// 4000 as "4"; empty when no price is known.
pub fn dollars_per_million(nano_usd: i64) -> String {
    let _ = nano_usd;
    todo!()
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
