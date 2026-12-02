//! Updates of the App and of its settings file.
//!
//! | Module | Contents |
//! |---|---|
//! | [`updater`] | [`Updater`]: the status the About window shows, checks and downloads started from it |
//! | [`task`] | the check and the download on threads of their own |
//! | [`stage`] | downloading a release into `.update/staging-<to>/`, resuming, verifying it |
//! | [`handoff`] | installing: the running App starts the apply step from `.update/helper-<to>/` and closes once it reports |
//! | [`apply`] | the apply step (`--apply-update`): replacing the files, merging `.env`, starting the new version, rolling back |
//! | [`plan`] | which installed files the apply step replaces and removes |
//! | [`journal`] | `.update/journal.json`, the apply step's moves, and their undo |
//! | [`startup`] | at the start of the App: undoing an interrupted apply step, confirming a new version, the notice of a roll-back |
//! | [`launch`] | starting the processes of an update |
//! | [`layout`] | the paths of `.update/` inside the installation directory |
//! | [`state`] | `.update/state.json`, the phase of an update between runs |
//! | [`lock`] | `.update/app.lock`, held by the running App, and `.update/apply.lock`, held by the apply step |
//! | [`disk`] | free disk space |
//! | [`envmerge`] | line-by-line edits of `.env` text and their atomic write (the settings menu saves the language with it), and the merge of `.env` with a new template |
//!
//! The update connection is the SDK's (`kunlun_client::update`): the hello names this App
//! ([`kunlun_common::client_update::TRADING_APP_NAME`]), its platform ([`update_platform`]: the
//! release directory of this operating system), the target triple and version it was built as, its
//! commit, and the interface language.
//!
//! [`UPDATE_PUBLIC_KEYS`] holds the minisign public keys that verify updates, compiled in from
//! `update-keys/` by `build.rs`; `--update-keys` prints them. [`embedded_keys`] is the key set a
//! release must be signed with; without keys the App checks for updates but does not download
//! them.

pub mod apply;
pub mod disk;
pub mod envmerge;
pub mod handoff;
pub mod journal;
pub mod launch;
pub mod layout;
pub mod lock;
pub mod plan;
pub mod stage;
pub mod startup;
pub mod state;
pub mod task;
pub mod updater;

#[cfg(test)]
pub(crate) mod tests;

use kunlun_common::client_update::{AppVersion, TrustedKey, TrustedKeys, PLATFORM_MACOS, PLATFORM_WINDOWS};

pub use updater::{Blocker, UpdateFailure, UpdateStatus, Updater};

include!(concat!(env!("OUT_DIR"), "/update_keys.rs"));

/// The release directory of this operating system: `windows` or `macos`; `None` elsewhere, where
/// the App is not updated online.
pub fn update_platform() -> Option<&'static str> {
    if cfg!(windows) {
        Some(PLATFORM_WINDOWS)
    } else if cfg!(target_os = "macos") {
        Some(PLATFORM_MACOS)
    } else {
        None
    }
}

/// The version of this executable.
pub fn current_version() -> AppVersion {
    crate::build_info::VERSION.parse().unwrap_or(AppVersion::new(0, 0, 0))
}

/// The keys of [`UPDATE_PUBLIC_KEYS`]; `None` when there are none or they cannot be used (logged).
pub fn embedded_keys() -> Option<TrustedKeys> {
    if UPDATE_PUBLIC_KEYS.is_empty() {
        tracing::warn!("gui.update: keys.none note=\"this build has no update public key; updates are checked but not downloaded\"");
        return None;
    }
    let keys = UPDATE_PUBLIC_KEYS
        .iter()
        .map(|line| TrustedKey::from_base64(line))
        .collect::<Result<Vec<_>, _>>()
        .and_then(TrustedKeys::new);
    match keys {
        Ok(keys) => Some(keys),
        Err(e) => {
            tracing::error!("gui.update: keys.invalid err=\"{e}\"");
            None
        }
    }
}
