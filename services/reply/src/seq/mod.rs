//! reply_seq: client-facing report sequence number.
//!
//! System centrally allocates ranges over K10 and uses a distribution log to prevent reuse
//! across restarts. Reply records which range arrived, but not the current position, so it
//! always acquires a new range after restart.

mod reply_seq;

pub use reply_seq::{RangeSource, ReplySeqGenerator, SeqParams, SystemRangeSource, SEQ_LOG_FILE};
