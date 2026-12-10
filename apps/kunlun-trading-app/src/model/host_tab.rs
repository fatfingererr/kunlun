//! A tab a host program adds in front of the tab bar's own: its title and whether it asks for
//! attention. The host draws the tab's content below the bar while it is selected.
//!
//! The tab is absent unless a host sets it, and without it the tab bar is drawn exactly as before.

/// The host's tab.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HostTab {
    /// The title in the bar
    pub title: String,
    /// The title is drawn in the warning colour while the tab is not selected
    pub alert: bool,
}
