//! What a host program shows on the login screen in place of the App's own logo and name.
//!
//! Without a brand the login screen is drawn exactly as before.

/// The host's logo and name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brand {
    /// The name under the logo
    pub name: String,
    /// The logo, a square PNG
    pub logo_png: &'static [u8],
}
