use super::*;

#[test]
fn price_conversion() {
    for (text, nano) in [
        ("4", 4000),
        ("$4.00", 4000),
        ("0.25", 250),
        (" 1000 ", 1_000_000),
        ("0.0001", 1),
        (".5", 500),
    ] {
        assert_eq!(nano_usd(text), Some(nano), "{text}");
    }
    let nines = "9".repeat(300);
    for bad in [
        "",
        "$",
        ".",
        "0",
        "-4",
        "+4",
        "4 dollars",
        "1,5",
        "1e3",
        "1000.001",
        "٤",
        "NaN",
        &nines,
    ] {
        assert_eq!(nano_usd(bad), None, "{bad}");
    }
    assert_eq!(nano_usd("1.2.3"), None, "two decimal points is not 1.2");
    assert_eq!(
        nano_usd(&format!("0.{}1", "0".repeat(300))),
        Some(1),
        "a fraction of a nano-dollar is one, never nothing"
    );
    for nano in [1, 250, 4000, 999_999] {
        assert_eq!(nano_usd(&dollars_per_million(nano)), Some(nano));
    }
    assert_eq!(dollars_per_million(4000), "4");
    assert_eq!(dollars_per_million(250), "0.25");
    assert_eq!(dollars_per_million(0), "");
    assert_eq!(dollars_per_million(-1), "");
}
