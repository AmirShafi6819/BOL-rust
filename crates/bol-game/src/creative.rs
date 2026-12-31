//! Data-driven creative inventory catalog.
//!
//! Wire layout follows pinned `pmmp/BedrockProtocol`
//! `35.0.3+bedrock-1.21.50` (`c4d62581`). Catalog indexing follows
//! `pmmp/PocketMine-MP` `5.24.0` (`CreativeInventory`,
//! `CreativeInventoryCache`): network entry IDs are arbitrary `u32` values
//! supplied by the server and are preserved even when the catalog has gaps.
//! This module validates decoded [`CreativeContent`] against player stack
//! limits and does not embed vanilla item or creative tables.

use crate::inventory::{InventoryError, ItemStack, StackLimits};
use bol_protocol::{CreativeContent, CreativeContentEntry, MAX_CREATIVE_ENTRIES};
use std::collections::BTreeMap;
use std::fmt;

/// Maximum creative entries accepted by one catalog.
pub const MAX_CREATIVE_CATALOG_ENTRIES: usize = MAX_CREATIVE_ENTRIES;

/// Errors produced while building a creative catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CreativeError {
    /// Catalog exceeds [`MAX_CREATIVE_CATALOG_ENTRIES`].
    TooManyEntries(usize),
    /// Creative entry network ID is already registered.
    DuplicateEntryId(u32),
    /// Creative entry item is air (`id == 0`).
    EmptyEntry(u32),
    /// Creative entry item stack is malformed.
    InvalidStack {
        /// Creative entry network ID.
        entry_id: u32,
        /// Underlying stack validation error.
        error: InventoryError,
    },
    /// Creative entry stack count exceeds configured player stack limits.
    StackLimitExceeded {
        /// Creative entry network ID.
        entry_id: u32,
        /// Configured maximum stack size.
        max: u8,
        /// Entry stack count.
        requested: u16,
    },
}

impl fmt::Display for CreativeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyEntries(count) => write!(f, "too many creative entries: {count}"),
            Self::DuplicateEntryId(id) => write!(f, "duplicate creative entry ID {id}"),
            Self::EmptyEntry(id) => write!(f, "creative entry {id} contains air"),
            Self::InvalidStack { entry_id, error } => {
                write!(f, "creative entry {entry_id} has invalid stack: {error}")
            }
            Self::StackLimitExceeded {
                entry_id,
                max,
                requested,
            } => write!(
                f,
                "creative entry {entry_id} stack count {requested} exceeds maximum {max}"
            ),
        }
    }
}

impl std::error::Error for CreativeError {}

/// One validated creative-content entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreativeEntry {
    entry_id: u32,
    stack: ItemStack,
}

impl CreativeEntry {
    /// Network creative entry ID used by `CreativeCreate` actions.
    #[must_use]
    pub const fn entry_id(&self) -> u32 {
        self.entry_id
    }

    /// Validated item stack granted by this entry.
    #[must_use]
    pub const fn stack(&self) -> &ItemStack {
        &self.stack
    }
}

/// Bounded creative catalog keyed by network entry ID.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreativeCatalog {
    entries: Vec<CreativeEntry>,
    index: BTreeMap<u32, usize>,
}

impl CreativeCatalog {
    /// Creates an empty catalog.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of creative entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when the catalog has no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Iterates entries in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = &CreativeEntry> {
        self.entries.iter()
    }

    /// Looks up an entry by network creative ID.
    #[must_use]
    pub fn get(&self, entry_id: u32) -> Option<&ItemStack> {
        self.index
            .get(&entry_id)
            .map(|index| &self.entries[*index].stack)
    }

    /// Looks up a full entry by network creative ID.
    #[must_use]
    pub fn entry(&self, entry_id: u32) -> Option<&CreativeEntry> {
        self.index.get(&entry_id).map(|index| &self.entries[*index])
    }

    /// Returns whether `entry_id` is registered.
    #[must_use]
    pub fn contains(&self, entry_id: u32) -> bool {
        self.index.contains_key(&entry_id)
    }

    /// Inserts one validated stack under `entry_id`.
    pub fn insert(
        &mut self,
        entry_id: u32,
        stack: ItemStack,
        limits: &StackLimits,
    ) -> Result<(), CreativeError> {
        if self.entries.len() >= MAX_CREATIVE_CATALOG_ENTRIES {
            return Err(CreativeError::TooManyEntries(self.entries.len() + 1));
        }
        if self.index.contains_key(&entry_id) {
            return Err(CreativeError::DuplicateEntryId(entry_id));
        }
        let max = limits.max_stack_size(stack.item_id());
        if stack.count() > max {
            return Err(CreativeError::StackLimitExceeded {
                entry_id,
                max,
                requested: u16::from(stack.count()),
            });
        }
        let position = self.entries.len();
        self.entries.push(CreativeEntry { entry_id, stack });
        self.index.insert(entry_id, position);
        Ok(())
    }

    /// Builds a catalog from a decoded `CreativeContent` packet.
    ///
    /// Every entry must be a non-air stack accepted by `limits`; duplicate
    /// entry IDs and entries beyond [`MAX_CREATIVE_CATALOG_ENTRIES`] are
    /// rejected.
    pub fn from_content(
        content: &CreativeContent,
        limits: &StackLimits,
    ) -> Result<Self, CreativeError> {
        if content.entries.len() > MAX_CREATIVE_CATALOG_ENTRIES {
            return Err(CreativeError::TooManyEntries(content.entries.len()));
        }
        let mut catalog = Self::new();
        for entry in &content.entries {
            let stack = ItemStack::from_wire(entry.item.clone()).map_err(|error| {
                CreativeError::InvalidStack {
                    entry_id: entry.entry_id,
                    error,
                }
            })?;
            let Some(stack) = stack else {
                return Err(CreativeError::EmptyEntry(entry.entry_id));
            };
            catalog.insert(entry.entry_id, stack, limits)?;
        }
        Ok(catalog)
    }

    /// Converts this catalog back into a protocol-valid `CreativeContent`.
    #[must_use]
    pub fn to_content(&self) -> CreativeContent {
        CreativeContent {
            entries: self
                .entries
                .iter()
                .map(|entry| CreativeContentEntry {
                    entry_id: entry.entry_id,
                    item: entry.stack.to_wire(),
                })
                .collect(),
        }
    }
}

impl From<&CreativeCatalog> for CreativeContent {
    fn from(catalog: &CreativeCatalog) -> Self {
        catalog.to_content()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bol_protocol::{CreativeContent, ItemStack as WireItemStack};

    fn wire_stack(id: i32, meta: u32, count: u8, extra: Vec<u8>) -> WireItemStack {
        WireItemStack {
            id,
            count,
            meta,
            block_runtime_id: 0,
            raw_extra_data: extra,
        }
    }

    #[test]
    fn catalog_preserves_ids_order_and_stack_data() {
        let content = CreativeContent {
            entries: vec![
                CreativeContentEntry {
                    entry_id: 7,
                    item: wire_stack(5, 2, 16, vec![0xAA, 0xBB]),
                },
                CreativeContentEntry {
                    entry_id: 42,
                    item: wire_stack(9, 0, 1, Vec::new()),
                },
            ],
        };
        let limits = StackLimits::default();
        let catalog = CreativeCatalog::from_content(&content, &limits).unwrap();
        assert_eq!(catalog.len(), 2);
        assert!(!catalog.is_empty());
        assert!(catalog.contains(42));
        assert!(!catalog.contains(1));
        assert_eq!(catalog.get(7).unwrap().item_id(), 5);
        assert_eq!(catalog.get(7).unwrap().meta(), 2);
        assert_eq!(catalog.get(7).unwrap().count(), 16);
        assert_eq!(catalog.get(7).unwrap().extra_data(), &[0xAA, 0xBB]);
        assert_eq!(catalog.entry(42).unwrap().entry_id(), 42);
        let ids: Vec<u32> = catalog.iter().map(CreativeEntry::entry_id).collect();
        assert_eq!(ids, vec![7, 42]);

        let roundtrip = catalog.to_content();
        assert_eq!(roundtrip, content);
        let bytes = roundtrip.encode().unwrap();
        let decoded = CreativeContent::decode(&bytes).unwrap();
        assert_eq!(decoded, content);
        assert_eq!(CreativeContent::from(&catalog), content);
    }

    #[test]
    fn catalog_rejects_duplicates_air_malformed_and_stack_limits() {
        let limits = StackLimits::default();
        let mut catalog = CreativeCatalog::new();
        catalog
            .insert(1, ItemStack::new(5, 0, 64, 0, Vec::new()).unwrap(), &limits)
            .unwrap();
        assert_eq!(
            catalog.insert(1, ItemStack::new(5, 0, 1, 0, Vec::new()).unwrap(), &limits),
            Err(CreativeError::DuplicateEntryId(1))
        );

        let duplicate_content = CreativeContent {
            entries: vec![
                CreativeContentEntry {
                    entry_id: 1,
                    item: wire_stack(5, 0, 1, Vec::new()),
                },
                CreativeContentEntry {
                    entry_id: 1,
                    item: wire_stack(6, 0, 1, Vec::new()),
                },
            ],
        };
        assert_eq!(
            CreativeCatalog::from_content(&duplicate_content, &limits),
            Err(CreativeError::DuplicateEntryId(1))
        );

        let air = CreativeContent {
            entries: vec![CreativeContentEntry {
                entry_id: 3,
                item: WireItemStack::null(),
            }],
        };
        assert_eq!(
            CreativeCatalog::from_content(&air, &limits),
            Err(CreativeError::EmptyEntry(3))
        );

        let malformed = CreativeContent {
            entries: vec![CreativeContentEntry {
                entry_id: 4,
                item: wire_stack(-5, 0, 1, Vec::new()),
            }],
        };
        assert!(matches!(
            CreativeCatalog::from_content(&malformed, &limits),
            Err(CreativeError::InvalidStack {
                entry_id: 4,
                error: InventoryError::InvalidItemId
            })
        ));

        let mut small = StackLimits::new(16).unwrap();
        small.set_override(7, 1).unwrap();
        let too_large = CreativeContent {
            entries: vec![CreativeContentEntry {
                entry_id: 5,
                item: wire_stack(7, 0, 2, Vec::new()),
            }],
        };
        assert_eq!(
            CreativeCatalog::from_content(&too_large, &small),
            Err(CreativeError::StackLimitExceeded {
                entry_id: 5,
                max: 1,
                requested: 2,
            })
        );
    }

    #[test]
    fn catalog_enforces_protocol_entry_limit() {
        let content = CreativeContent {
            entries: vec![
                CreativeContentEntry {
                    entry_id: 0,
                    item: wire_stack(5, 0, 1, Vec::new()),
                };
                MAX_CREATIVE_CATALOG_ENTRIES + 1
            ],
        };
        assert_eq!(
            CreativeCatalog::from_content(&content, &StackLimits::default()),
            Err(CreativeError::TooManyEntries(
                MAX_CREATIVE_CATALOG_ENTRIES + 1
            ))
        );
    }
}
