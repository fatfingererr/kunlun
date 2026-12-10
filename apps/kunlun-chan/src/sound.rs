//! The sounds of the window: which event makes which sound ([`SoundEvent`], the same in every
//! build) and, in a build with the `sound` feature, the player that plays the WAV files of the
//! character folder's `sounds/`. Without the feature the player does nothing.
//!
//! The files are `fill.wav`, `profit_exit.wav`, `stop_out.wav`, `notice.wav` and `pause.wav`;
//! `tools/make_sounds.py` writes simple tones for them. A file that is missing or cannot be played
//! is skipped and logged once.

use std::path::PathBuf;

use crate::chan::events::OrderEvent;
use crate::character::params::ParamEvent;

/// A thing the window has a sound for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SoundEvent {
    /// An order was filled
    Fill,
    /// She closed a position with a profit
    ProfitExit,
    /// A lot of hers closed at a loss
    StopOut,
    /// An announcement came
    Notice,
    /// She was paused or resumed
    Pause,
}

impl SoundEvent {
    /// Every sound.
    pub const ALL: [SoundEvent; 5] = [
        SoundEvent::Fill,
        SoundEvent::ProfitExit,
        SoundEvent::StopOut,
        SoundEvent::Notice,
        SoundEvent::Pause,
    ];

    /// The name of the file of the sound.
    pub fn file(self) -> &'static str {
        match self {
            SoundEvent::Fill => "fill.wav",
            SoundEvent::ProfitExit => "profit_exit.wav",
            SoundEvent::StopOut => "stop_out.wav",
            SoundEvent::Notice => "notice.wav",
            SoundEvent::Pause => "pause.wav",
        }
    }
}

/// The sound of an order event: a fill, of any origin.
pub fn sound_for_order(event: &OrderEvent) -> Option<SoundEvent> {
    matches!(event, OrderEvent::Fill { .. }).then_some(SoundEvent::Fill)
}

/// The sound of an event of her parameters: a lot closed with a profit or at a loss.
pub fn sound_for_param(event: &ParamEvent) -> Option<SoundEvent> {
    match event {
        ParamEvent::ProfitExit { .. } => Some(SoundEvent::ProfitExit),
        ParamEvent::StopOut => Some(SoundEvent::StopOut),
        _ => None,
    }
}

/// The folders the sound files are read from, the first that holds the file wins.
pub fn sound_dirs(character_dirs: &[PathBuf]) -> Vec<PathBuf> {
    character_dirs.iter().map(|d| d.join("sounds")).collect()
}

#[cfg(feature = "sound")]
mod play {
    use std::collections::HashSet;
    use std::fs::File;
    use std::io::BufReader;
    use std::path::PathBuf;

    use super::SoundEvent;

    /// The audio output and the folders of the files.
    pub struct Player {
        sink: rodio::MixerDeviceSink,
        dirs: Vec<PathBuf>,
        failed: HashSet<SoundEvent>,
    }

    impl Player {
        /// Opens the default audio output; `None` (logged) without one.
        pub fn new(dirs: Vec<PathBuf>) -> Option<Self> {
            match rodio::DeviceSinkBuilder::open_default_sink() {
                Ok(sink) => Some(Player {
                    sink,
                    dirs,
                    failed: HashSet::new(),
                }),
                Err(e) => {
                    tracing::warn!("chan.sound: output.failed err=\"{e}\"");
                    None
                }
            }
        }

        /// Plays the sound of `event` alongside what plays already.
        pub fn play(&mut self, event: SoundEvent) {
            if self.failed.contains(&event) {
                return;
            }
            let file = self.dirs.iter().map(|d| d.join(event.file())).find(|p| p.is_file());
            let started = file.and_then(|path| {
                let reader = BufReader::new(File::open(&path).ok()?);
                rodio::play(self.sink.mixer(), reader).ok()
            });
            match started {
                Some(player) => player.detach(),
                None => {
                    self.failed.insert(event);
                    tracing::warn!("chan.sound: play.failed file={}", event.file());
                }
            }
        }
    }
}

#[cfg(not(feature = "sound"))]
mod play {
    use std::path::PathBuf;

    use super::SoundEvent;

    /// The player of a build without sound: it never opens anything.
    pub struct Player;

    impl Player {
        /// No output in this build.
        pub fn new(_dirs: Vec<PathBuf>) -> Option<Self> {
            None
        }

        /// Does nothing.
        pub fn play(&mut self, _event: SoundEvent) {}
    }
}

pub use play::Player;

/// Whether this build can play sounds.
pub const BUILT: bool = cfg!(feature = "sound");

#[cfg(test)]
mod tests {
    use kunlun_client::{OrdStatus, OrdType, Side};

    use super::*;
    use crate::chan::view::{OrderView, Origin};

    fn order() -> OrderView {
        OrderView {
            order_id: Some(1),
            client_ref: None,
            symbol: "600519".into(),
            side: Side::Buy,
            ord_type: Some(OrdType::Limit),
            price: None,
            qty: 100,
            cum_qty: 0,
            leaves_qty: 100,
            avg_px: None,
            status: OrdStatus::New,
            queued: false,
            release_at_us: None,
            origin: Origin::Player,
            updated_us: 1,
            reject: None,
            cancel_sent: false,
        }
    }

    #[test]
    fn sound_for_maps_events_to_sounds() {
        let fill = OrderEvent::Fill {
            order: order(),
            qty: 100,
            price: None,
        };
        assert_eq!(sound_for_order(&fill), Some(SoundEvent::Fill));
        assert_eq!(sound_for_order(&OrderEvent::Done { order: order() }), None);
        assert_eq!(sound_for_order(&OrderEvent::Appeared { order: order() }), None);
        assert_eq!(
            sound_for_param(&ParamEvent::ProfitExit { r: 1.5 }),
            Some(SoundEvent::ProfitExit)
        );
        assert_eq!(sound_for_param(&ParamEvent::StopOut), Some(SoundEvent::StopOut));
        for quiet in [
            ParamEvent::OrderRejected,
            ParamEvent::WatchPaidOff,
            ParamEvent::PlayerTookAdvice,
            ParamEvent::GapOrBreakout { at_us: 1 },
        ] {
            assert_eq!(sound_for_param(&quiet), None, "{quiet:?}");
        }
        // Each sound has its own file.
        let files: std::collections::BTreeSet<&str> = SoundEvent::ALL.iter().map(|s| s.file()).collect();
        assert_eq!(files.len(), SoundEvent::ALL.len());
    }

    #[test]
    fn the_player_of_a_build_without_the_feature_opens_nothing() {
        if !BUILT {
            assert!(Player::new(vec![PathBuf::from("sounds")]).is_none());
        }
    }
}
