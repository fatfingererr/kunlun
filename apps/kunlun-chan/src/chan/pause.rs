//! The pause switch. While paused the character starts no round and carries out no decision; whether
//! her open orders are cancelled too is a setting. The state is not kept between runs: a program
//! started again does not begin paused.

/// Whether the character is paused.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Pause {
    /// She is paused
    pub paused: bool,
    /// When the pause began (unix microseconds)
    pub since_us: Option<u64>,
}

/// What a pause does besides stopping the rounds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PauseCfg {
    /// Pausing cancels her open and queued orders
    pub cancel_orders: bool,
}

impl Pause {
    /// Flips the switch at `now_us`; whether she is paused now.
    pub fn toggle(&mut self, now_us: u64) -> bool {
        self.paused = !self.paused;
        self.since_us = self.paused.then_some(now_us);
        self.paused
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_toggles_and_remembers_when_it_began() {
        let mut p = Pause::default();
        assert!(!p.paused);
        assert!(p.toggle(5));
        assert_eq!((p.paused, p.since_us), (true, Some(5)));
        assert!(!p.toggle(9));
        assert_eq!((p.paused, p.since_us), (false, None));
    }

    #[test]
    fn a_pause_keeps_her_orders_unless_the_setting_says_so() {
        assert!(!PauseCfg::default().cancel_orders);
    }
}
