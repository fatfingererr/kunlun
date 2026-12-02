//! How an instrument is shown where its code and name appear together: `名称 (代码)`.
//!
//! | Case | Text |
//! |---|---|
//! | A name | the name exactly as the exchange gives it (prefixes such as `*ST`, `C`, `N`, `XD`, suffixes such as `-U`, full-width letters and double spaces included), one ASCII space, the code in ASCII parentheses: `贵州茅台 (600519)` |
//! | No name (not in the instrument master, the master not loaded, an FX pair, a server without the master) | the code alone: `600519`, `EURUSD` |
//!
//! The name is never shortened. A caller that adds more (the trading kind of a position, for
//! example) appends it after one space: `贵州茅台 (600519) 融资`.

/// The text of `symbol` with its `name`: `名称 (代码)`, or the code alone when the name is
/// absent or blank.
///
/// ```
/// use kunlun_common::instrument::instrument_label;
///
/// assert_eq!(instrument_label("600519", Some("贵州茅台")), "贵州茅台 (600519)");
/// assert_eq!(instrument_label("EURUSD", None), "EURUSD");
/// ```
pub fn instrument_label(symbol: &str, name: Option<&str>) -> String {
    match name {
        Some(n) if !n.trim().is_empty() => format!("{n} ({symbol})"),
        _ => symbol.to_string(),
    }
}
