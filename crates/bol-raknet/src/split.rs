//! Bounded RakNet split-packet reassembler preventing memory/CPU DoS.

use crate::frame::SplitInfo;
use crate::{RakNetError, Result};
use std::collections::HashMap;

/// Safety limits enforced on incoming split/fragmented frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitLimits {
    /// Maximum fragments allowed in one split group (`go-raknet` uses `512`).
    pub max_split_count: u32,
    /// Maximum concurrent incomplete split groups per peer (`go-raknet` uses `16`).
    pub max_concurrent_splits: usize,
    /// Maximum reassembled payload size across all fragments in a single group.
    pub max_group_bytes: usize,
    /// Maximum aggregate buffered bytes across all incomplete split groups per peer.
    pub max_total_bytes: usize,
}

impl Default for SplitLimits {
    fn default() -> Self {
        Self {
            max_split_count: 512,
            max_concurrent_splits: 16,
            max_group_bytes: 2 * 1024 * 1024,
            max_total_bytes: 8 * 1024 * 1024,
        }
    }
}

#[derive(Debug)]
struct PendingGroup {
    total: u32,
    received: u32,
    total_bytes: usize,
    last_activity_ms: u64,
    parts: Vec<Option<Vec<u8>>>,
}

/// Reassembles fragmented RakNet frames with strict resource limits.
#[derive(Debug, Default)]
pub struct SplitReassembler {
    limits: SplitLimits,
    total_buffered_bytes: usize,
    groups: HashMap<u16, PendingGroup>,
}

impl SplitReassembler {
    /// Creates a new reassembler enforcing `limits`.
    #[must_use]
    pub fn new(limits: SplitLimits) -> Self {
        Self {
            limits,
            total_buffered_bytes: 0,
            groups: HashMap::new(),
        }
    }

    /// Drops all pending incomplete split groups.
    pub fn clear(&mut self) {
        self.groups.clear();
        self.total_buffered_bytes = 0;
    }

    /// Evicts incomplete split groups idle longer than `max_age_ms` using a
    /// caller-supplied monotonic timestamp (`now_ms`) to remain Sans-I/O.
    pub fn evict_stale(&mut self, now_ms: u64, max_age_ms: u64) -> usize {
        let mut removed_bytes = 0usize;
        let before = self.groups.len();
        self.groups.retain(|_, g| {
            let keep = now_ms.saturating_sub(g.last_activity_ms) <= max_age_ms;
            if !keep {
                removed_bytes = removed_bytes.saturating_add(g.total_bytes);
            }
            keep
        });
        self.total_buffered_bytes = self.total_buffered_bytes.saturating_sub(removed_bytes);
        before - self.groups.len()
    }

    /// Inserts one fragment at monotonic time `now_ms`. Returns `Ok(Some(reassembled))` when complete.
    pub fn push_at(
        &mut self,
        info: SplitInfo,
        data: Vec<u8>,
        now_ms: u64,
    ) -> Result<Option<Vec<u8>>> {
        if info.count == 0 || info.count > self.limits.max_split_count {
            return Err(RakNetError::InvalidSplit("split_count out of bounds"));
        }
        if info.index >= info.count {
            return Err(RakNetError::InvalidSplit("split_index >= split_count"));
        }
        let is_new_group = !self.groups.contains_key(&info.id);
        if is_new_group {
            if self.groups.len() >= self.limits.max_concurrent_splits {
                return Err(RakNetError::InvalidSplit("too many concurrent splits"));
            }
            self.groups.insert(
                info.id,
                PendingGroup {
                    total: info.count,
                    received: 0,
                    total_bytes: 0,
                    last_activity_ms: now_ms,
                    parts: vec![None; info.count as usize],
                },
            );
        }

        let group = self.groups.get_mut(&info.id).expect("inserted above");
        if group.total != info.count {
            return Err(RakNetError::InvalidSplit("inconsistent split_count"));
        }
        let slot = &mut group.parts[info.index as usize];
        if slot.is_some() {
            return Ok(None); // Ignore duplicate fragment safely.
        }
        let next_group_bytes = group
            .total_bytes
            .checked_add(data.len())
            .ok_or(RakNetError::InvalidSplit("group byte overflow"))?;
        if next_group_bytes > self.limits.max_group_bytes {
            let removed = group.total_bytes;
            self.groups.remove(&info.id);
            self.total_buffered_bytes = self.total_buffered_bytes.saturating_sub(removed);
            return Err(RakNetError::InvalidSplit("group byte limit exceeded"));
        }
        let Some(next_total_bytes) = self.total_buffered_bytes.checked_add(data.len()) else {
            if is_new_group {
                self.groups.remove(&info.id);
            }
            return Err(RakNetError::InvalidSplit("total byte overflow"));
        };
        if next_total_bytes > self.limits.max_total_bytes {
            if is_new_group {
                self.groups.remove(&info.id);
            }
            return Err(RakNetError::InvalidSplit(
                "total buffered byte limit exceeded",
            ));
        }
        group.total_bytes = next_group_bytes;
        group.last_activity_ms = now_ms;
        self.total_buffered_bytes = next_total_bytes;
        *slot = Some(data);
        group.received += 1;

        if group.received == group.total {
            let done = self.groups.remove(&info.id).expect("present");
            self.total_buffered_bytes = self.total_buffered_bytes.saturating_sub(done.total_bytes);
            let mut out = Vec::with_capacity(done.total_bytes);
            for part in done.parts.into_iter().flatten() {
                out.extend_from_slice(&part);
            }
            return Ok(Some(out));
        }
        Ok(None)
    }

    /// Convenience wrapper for callers that manage TTL separately via [`Self::evict_stale`].
    pub fn push(&mut self, info: SplitInfo, data: Vec<u8>) -> Result<Option<Vec<u8>>> {
        self.push_at(info, data, 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reassembles_out_of_order_and_rejects_abuse() {
        let mut reasm = SplitReassembler::new(SplitLimits {
            max_split_count: 4,
            max_concurrent_splits: 1,
            max_group_bytes: 10,
            max_total_bytes: 10,
        });
        assert_eq!(
            reasm
                .push_at(
                    SplitInfo {
                        count: 2,
                        id: 7,
                        index: 1
                    },
                    b"world".to_vec(),
                    100,
                )
                .unwrap(),
            None
        );
        // Duplicate fragment ignored safely.
        assert_eq!(
            reasm
                .push_at(
                    SplitInfo {
                        count: 2,
                        id: 7,
                        index: 1
                    },
                    b"world".to_vec(),
                    101,
                )
                .unwrap(),
            None
        );
        // Concurrent split rejected when cap is 1.
        assert!(
            reasm
                .push_at(
                    SplitInfo {
                        count: 2,
                        id: 8,
                        index: 0
                    },
                    b"x".to_vec(),
                    102,
                )
                .is_err()
        );
        // Completes when fragment 0 arrives.
        let full = reasm
            .push_at(
                SplitInfo {
                    count: 2,
                    id: 7,
                    index: 0,
                },
                b"hello".to_vec(),
                103,
            )
            .unwrap()
            .unwrap();
        assert_eq!(full, b"helloworld");

        // Stale eviction frees concurrent slot and buffered bytes.
        assert_eq!(
            reasm
                .push_at(
                    SplitInfo {
                        count: 2,
                        id: 9,
                        index: 0
                    },
                    b"abc".to_vec(),
                    200,
                )
                .unwrap(),
            None
        );
        assert_eq!(reasm.evict_stale(1000, 500), 1);
        assert_eq!(reasm.total_buffered_bytes, 0);
    }

    #[test]
    fn rejected_new_group_does_not_consume_a_concurrent_slot() {
        let mut reasm = SplitReassembler::new(SplitLimits {
            max_split_count: 4,
            max_concurrent_splits: 2,
            max_group_bytes: 10,
            max_total_bytes: 4,
        });
        assert_eq!(
            reasm
                .push_at(
                    SplitInfo {
                        count: 2,
                        id: 1,
                        index: 0,
                    },
                    b"ab".to_vec(),
                    0,
                )
                .unwrap(),
            None
        );
        assert!(
            reasm
                .push_at(
                    SplitInfo {
                        count: 2,
                        id: 2,
                        index: 0,
                    },
                    b"cde".to_vec(),
                    1,
                )
                .is_err()
        );
        assert_eq!(reasm.groups.len(), 1);
        assert_eq!(reasm.total_buffered_bytes, 2);
        assert_eq!(
            reasm
                .push_at(
                    SplitInfo {
                        count: 2,
                        id: 3,
                        index: 0,
                    },
                    b"xy".to_vec(),
                    2,
                )
                .unwrap(),
            None
        );
        assert_eq!(reasm.total_buffered_bytes, 4);
    }
}
