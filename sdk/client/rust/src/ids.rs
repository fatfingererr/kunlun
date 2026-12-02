//! Correlation numbers: the `client_ref` of new orders, cancels, and replaces, and the
//! `request_id` of queries.
//!
//! One counter per client hands out both kinds, so each number names exactly one request of
//! that client and a `Reject`, which echoes it, is never ambiguous. The counter starts at 1,
//! increases with every request, skips 0 after wrapping, and is shared by every connection of
//! the client, so an answer to a request sent before a reconnect is never mistaken for the
//! answer to a newer one. The server only echoes the number; ClOrdIDs are assigned by the
//! server.

use std::sync::atomic::{AtomicU32, Ordering};

/// Thread-safe correlation-number source shared by every clone of a client.
#[derive(Debug, Default)]
pub(crate) struct RefGen {
    seq: AtomicU32,
}

impl RefGen {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Next correlation number; never 0.
    pub(crate) fn next(&self) -> u32 {
        loop {
            let n = self.seq.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            if n != 0 {
                return n;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_increase_from_one_and_skip_zero() {
        let refs = RefGen::new();
        assert_eq!(refs.next(), 1);
        assert_eq!(refs.next(), 2);
        refs.seq.store(u32::MAX - 1, Ordering::Relaxed);
        assert_eq!(refs.next(), u32::MAX);
        assert_eq!(refs.next(), 1);
    }

    #[test]
    fn numbers_are_unique_across_threads() {
        let refs = std::sync::Arc::new(RefGen::new());
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let r = refs.clone();
                std::thread::spawn(move || (0..1_000).map(|_| r.next()).collect::<Vec<_>>())
            })
            .collect();
        let mut all: Vec<u32> = handles.into_iter().flat_map(|h| h.join().unwrap()).collect();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), 4_000);
        assert!(!all.contains(&0));
    }
}
