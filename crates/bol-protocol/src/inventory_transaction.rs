//! Verified Bedrock Edition `1.21.50` / `1.21.51` (protocol `766`)
//! `InventoryTransaction` (`0x1E`) codec (`M3-003`).
//!
//! Wire layout is pinned against `Sandertv/gophertunnel@e181313e71`
//! (`minecraft/protocol/inventory.go`, `minecraft/protocol/packet/inventory_transaction.go`,
//! `minecraft/protocol/reader.go`/`writer.go` `ItemInstance`). Every inventory
//! action item and held item is a `gophertunnel` `ItemInstance` (optional stack
//! network ID + bare `ItemStack`), which on this codebase is
//! [`crate::inventory::ItemStackWrapper`].

use crate::inventory::ItemStackWrapper;
use crate::world_events::{
    UBlockPos, ensure_eof, read_expected_header, read_vec3, write_header, write_vec3,
};
use crate::{ProtocolError, Result};
use bol_codec::{ByteReader, ByteWriter};

/// `InventoryTransaction` packet ID (`0x1E` / `30`, C->S).
pub const INVENTORY_TRANSACTION_ID: u16 = 0x1E;

/// Maximum legacy slot-change entries accepted in one packet.
pub const MAX_LEGACY_SET_ITEM_SLOTS: usize = 256;
/// Maximum bytes in one legacy slot list.
pub const MAX_LEGACY_SLOTS_PER_ENTRY: usize = 256;
/// Maximum inventory actions accepted in one packet.
pub const MAX_TRANSACTION_ACTIONS: usize = 256;

/// `InventoryTransactionData` concrete kind discriminant.
pub mod inventory_transaction_type {
    /// Normal transaction (`0`).
    pub const NORMAL: u32 = 0;
    /// Mismatch transaction (`1`).
    pub const MISMATCH: u32 = 1;
    /// Use-item transaction (`2`).
    pub const USE_ITEM: u32 = 2;
    /// Use-item-on-entity transaction (`3`).
    pub const USE_ITEM_ON_ENTITY: u32 = 3;
    /// Release-item transaction (`4`).
    pub const RELEASE_ITEM: u32 = 4;
}

/// `InventoryAction` source type constants.
pub mod inventory_action_source {
    /// Container/window source (`0`).
    pub const CONTAINER: u32 = 0;
    /// World source (`2`).
    pub const WORLD: u32 = 2;
    /// Creative source (`3`).
    pub const CREATIVE: u32 = 3;
    /// Sentinel TODO source (`99999`).
    pub const TODO: u32 = 99999;
}

/// `UseItemTransactionData` trigger type constants.
pub mod trigger_type {
    /// Unknown trigger (`0`).
    pub const UNKNOWN: u32 = 0;
    /// Player input trigger (`1`).
    pub const PLAYER_INPUT: u32 = 1;
    /// Simulation tick trigger (`2`).
    pub const SIMULATION_TICK: u32 = 2;
}

/// `UseItemTransactionData` client prediction result constants.
pub mod predicted_result {
    /// Client predicted failure (`0`).
    pub const FAILURE: u32 = 0;
    /// Client predicted success (`1`).
    pub const SUCCESS: u32 = 1;
}

/// `UseItemTransactionData` action type constants.
pub mod item_use_action {
    /// Clicked a block (`0`).
    pub const CLICK_BLOCK: u32 = 0;
    /// Clicked air (`1`).
    pub const CLICK_AIR: u32 = 1;
    /// Broke a block (`2`).
    pub const BREAK_BLOCK: u32 = 2;
}

/// `UseItemOnEntityTransactionData` action type constants.
pub mod use_item_on_entity_action {
    /// Interacted with the entity (`0`).
    pub const INTERACT: u32 = 0;
    /// Attacked the entity (`1`).
    pub const ATTACK: u32 = 1;
}

/// `ReleaseItemTransactionData` action type constants.
pub mod release_item_action {
    /// Released the item (`0`).
    pub const RELEASE: u32 = 0;
    /// Consumed the item (`1`).
    pub const CONSUME: u32 = 1;
}

fn read_count(r: &mut ByteReader<'_>, max: usize, what: &'static str) -> Result<usize> {
    let raw = r.read_var_u32()? as usize;
    if raw > max {
        return Err(ProtocolError::InvalidInventoryPayload(what));
    }
    Ok(raw)
}

fn check_finite_vec3(v: [f32; 3], what: &'static str) -> Result<()> {
    if v.iter().all(|component| component.is_finite()) {
        Ok(())
    } else {
        Err(ProtocolError::InvalidInventoryPayload(what))
    }
}

/// One `LegacySetItemSlot` entry (`container_id` + changed slot bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacySetItemSlot {
    /// Container identifier byte.
    pub container_id: u8,
    /// Changed slot indices.
    pub slots: Vec<u8>,
}

impl LegacySetItemSlot {
    /// Encodes this entry.
    pub fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        if self.slots.len() > MAX_LEGACY_SLOTS_PER_ENTRY {
            return Err(ProtocolError::InvalidInventoryPayload(
                "legacy slot list too long",
            ));
        }
        w.write_u8(self.container_id);
        w.write_var_u32(self.slots.len() as u32);
        w.write_bytes(&self.slots);
        Ok(())
    }

    /// Decodes this entry.
    pub fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let container_id = r.read_u8()?;
        let count = read_count(r, MAX_LEGACY_SLOTS_PER_ENTRY, "legacy slot list too long")?;
        let slots = r.read_slice(count)?.to_vec();
        Ok(Self {
            container_id,
            slots,
        })
    }
}

/// One `gophertunnel` `InventoryAction` entry.
///
/// `old_item`/`new_item` are full `ItemInstance` values (with optional stack
/// network ID), encoded through [`ItemStackWrapper`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryAction {
    /// Source type (see [`inventory_action_source`]).
    pub source_type: u32,
    /// Window ID for container/TODO sources (`0` otherwise).
    pub window_id: i32,
    /// World source flags (`0` unless `source_type == WORLD`).
    pub source_flags: u32,
    /// Slot index within the source container.
    pub inventory_slot: u32,
    /// Item present before the action.
    pub old_item: ItemStackWrapper,
    /// Item after the action.
    pub new_item: ItemStackWrapper,
}

impl InventoryAction {
    /// Encodes this action.
    pub fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        w.write_var_u32(self.source_type);
        match self.source_type {
            inventory_action_source::CONTAINER | inventory_action_source::TODO => {
                w.write_var_i32(self.window_id);
            }
            inventory_action_source::WORLD => {
                w.write_var_u32(self.source_flags);
            }
            inventory_action_source::CREATIVE => {}
            _ => {
                return Err(ProtocolError::InvalidInventoryPayload(
                    "unknown inventory action source type",
                ));
            }
        }
        w.write_var_u32(self.inventory_slot);
        self.old_item.encode(w)?;
        self.new_item.encode(w)?;
        Ok(())
    }

    /// Decodes an action.
    pub fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let source_type = r.read_var_u32()?;
        let (window_id, source_flags) = match source_type {
            inventory_action_source::CONTAINER | inventory_action_source::TODO => {
                (r.read_var_i32()?, 0)
            }
            inventory_action_source::WORLD => (0, r.read_var_u32()?),
            inventory_action_source::CREATIVE => (0, 0),
            _ => {
                return Err(ProtocolError::InvalidInventoryPayload(
                    "unknown inventory action source type",
                ));
            }
        };
        let inventory_slot = r.read_var_u32()?;
        let old_item = ItemStackWrapper::decode(r)?;
        let new_item = ItemStackWrapper::decode(r)?;
        Ok(Self {
            source_type,
            window_id,
            source_flags,
            inventory_slot,
            old_item,
            new_item,
        })
    }
}

/// Concrete data block of an `InventoryTransaction` packet.
#[derive(Debug, Clone, PartialEq)]
pub enum InventoryTransactionData {
    /// Normal transaction with no extra payload (`0`).
    Normal,
    /// Mismatch transaction with no extra payload (`1`).
    Mismatch,
    /// Item use on block/air (`2`).
    UseItem {
        /// `UseItem` action type (see [`item_use_action`]).
        action_type: u32,
        /// Trigger type (see [`trigger_type`]).
        trigger_type: u32,
        /// Block position interacted with.
        block_position: UBlockPos,
        /// Block face (`0..=5`).
        block_face: i32,
        /// Selected hotbar slot.
        hotbar_slot: i32,
        /// Held item instance.
        item_in_hand: ItemStackWrapper,
        /// Player feet position.
        player_position: [f32; 3],
        /// Clicked position relative to the block.
        clicked_position: [f32; 3],
        /// Block runtime ID interacted with (`VarUInt32`).
        block_runtime_id: u32,
        /// Client prediction result (see [`predicted_result`]).
        client_prediction: u32,
    },
    /// Item use on an entity (`3`).
    UseItemOnEntity {
        /// Target entity runtime ID (`VarUInt64`).
        target_entity_runtime_id: u64,
        /// Action type (see [`use_item_on_entity_action`]).
        action_type: u32,
        /// Selected hotbar slot.
        hotbar_slot: i32,
        /// Held item instance.
        item_in_hand: ItemStackWrapper,
        /// Player feet position.
        player_position: [f32; 3],
        /// Clicked position relative to the entity.
        clicked_position: [f32; 3],
    },
    /// Item release/consume (`4`).
    ReleaseItem {
        /// Action type (see [`release_item_action`]).
        action_type: u32,
        /// Selected hotbar slot.
        hotbar_slot: i32,
        /// Held item instance.
        item_in_hand: ItemStackWrapper,
        /// Player head position.
        head_position: [f32; 3],
    },
}

impl InventoryTransactionData {
    /// Returns the wire discriminant for this data variant.
    #[must_use]
    pub const fn transaction_type(&self) -> u32 {
        match self {
            Self::Normal => inventory_transaction_type::NORMAL,
            Self::Mismatch => inventory_transaction_type::MISMATCH,
            Self::UseItem { .. } => inventory_transaction_type::USE_ITEM,
            Self::UseItemOnEntity { .. } => inventory_transaction_type::USE_ITEM_ON_ENTITY,
            Self::ReleaseItem { .. } => inventory_transaction_type::RELEASE_ITEM,
        }
    }

    /// Encodes the variant-specific body.
    pub fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        match self {
            Self::Normal | Self::Mismatch => Ok(()),
            Self::UseItem {
                action_type,
                trigger_type,
                block_position,
                block_face,
                hotbar_slot,
                item_in_hand,
                player_position,
                clicked_position,
                block_runtime_id,
                client_prediction,
            } => {
                check_finite_vec3(*player_position, "non-finite use-item position")?;
                check_finite_vec3(*clicked_position, "non-finite use-item click position")?;
                w.write_var_u32(*action_type);
                w.write_var_u32(*trigger_type);
                block_position.encode(w);
                w.write_var_i32(*block_face);
                w.write_var_i32(*hotbar_slot);
                item_in_hand.encode(w)?;
                write_vec3(w, *player_position);
                write_vec3(w, *clicked_position);
                w.write_var_u32(*block_runtime_id);
                w.write_var_u32(*client_prediction);
                Ok(())
            }
            Self::UseItemOnEntity {
                target_entity_runtime_id,
                action_type,
                hotbar_slot,
                item_in_hand,
                player_position,
                clicked_position,
            } => {
                check_finite_vec3(*player_position, "non-finite entity-use position")?;
                check_finite_vec3(*clicked_position, "non-finite entity-use click position")?;
                w.write_var_u64(*target_entity_runtime_id);
                w.write_var_u32(*action_type);
                w.write_var_i32(*hotbar_slot);
                item_in_hand.encode(w)?;
                write_vec3(w, *player_position);
                write_vec3(w, *clicked_position);
                Ok(())
            }
            Self::ReleaseItem {
                action_type,
                hotbar_slot,
                item_in_hand,
                head_position,
            } => {
                check_finite_vec3(*head_position, "non-finite release head position")?;
                w.write_var_u32(*action_type);
                w.write_var_i32(*hotbar_slot);
                item_in_hand.encode(w)?;
                write_vec3(w, *head_position);
                Ok(())
            }
        }
    }

    /// Decodes the variant-specific body for `transaction_type`.
    pub fn decode(transaction_type: u32, r: &mut ByteReader<'_>) -> Result<Self> {
        match transaction_type {
            inventory_transaction_type::NORMAL => Ok(Self::Normal),
            inventory_transaction_type::MISMATCH => Ok(Self::Mismatch),
            inventory_transaction_type::USE_ITEM => Ok(Self::UseItem {
                action_type: r.read_var_u32()?,
                trigger_type: r.read_var_u32()?,
                block_position: UBlockPos::decode(r)?,
                block_face: r.read_var_i32()?,
                hotbar_slot: r.read_var_i32()?,
                item_in_hand: ItemStackWrapper::decode(r)?,
                player_position: read_vec3(r)?,
                clicked_position: read_vec3(r)?,
                block_runtime_id: r.read_var_u32()?,
                client_prediction: r.read_var_u32()?,
            }),
            inventory_transaction_type::USE_ITEM_ON_ENTITY => Ok(Self::UseItemOnEntity {
                target_entity_runtime_id: r.read_var_u64()?,
                action_type: r.read_var_u32()?,
                hotbar_slot: r.read_var_i32()?,
                item_in_hand: ItemStackWrapper::decode(r)?,
                player_position: read_vec3(r)?,
                clicked_position: read_vec3(r)?,
            }),
            inventory_transaction_type::RELEASE_ITEM => Ok(Self::ReleaseItem {
                action_type: r.read_var_u32()?,
                hotbar_slot: r.read_var_i32()?,
                item_in_hand: ItemStackWrapper::decode(r)?,
                head_position: read_vec3(r)?,
            }),
            _ => Err(ProtocolError::InvalidInventoryPayload(
                "unknown inventory transaction type",
            )),
        }
    }
}

/// `InventoryTransaction` (`0x1E`, C->S, protocol `766`).
#[derive(Debug, Clone, PartialEq)]
pub struct InventoryTransaction {
    /// Legacy stack-request ID (`0` when unused).
    pub legacy_request_id: i32,
    /// Legacy changed slots (present only when `legacy_request_id != 0`).
    pub legacy_set_item_slots: Vec<LegacySetItemSlot>,
    /// Inventory actions forming the transaction.
    pub actions: Vec<InventoryAction>,
    /// Type-specific transaction data.
    pub transaction_data: InventoryTransactionData,
}

impl InventoryTransaction {
    /// Encodes this packet including its packet header.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.legacy_request_id != 0
            && self.legacy_set_item_slots.len() > MAX_LEGACY_SET_ITEM_SLOTS
        {
            return Err(ProtocolError::InvalidInventoryPayload(
                "too many legacy set item slots",
            ));
        }
        if self.actions.len() > MAX_TRANSACTION_ACTIONS {
            return Err(ProtocolError::InvalidInventoryPayload(
                "too many inventory transaction actions",
            ));
        }
        let mut w = write_header(INVENTORY_TRANSACTION_ID);
        w.write_var_i32(self.legacy_request_id);
        if self.legacy_request_id != 0 {
            w.write_var_u32(self.legacy_set_item_slots.len() as u32);
            for entry in &self.legacy_set_item_slots {
                entry.encode(&mut w)?;
            }
        }
        w.write_var_u32(self.transaction_data.transaction_type());
        w.write_var_u32(self.actions.len() as u32);
        for action in &self.actions {
            action.encode(&mut w)?;
        }
        self.transaction_data.encode(&mut w)?;
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, INVENTORY_TRANSACTION_ID)?;
        let legacy_request_id = r.read_var_i32()?;
        let legacy_set_item_slots = if legacy_request_id != 0 {
            let count = read_count(
                &mut r,
                MAX_LEGACY_SET_ITEM_SLOTS,
                "too many legacy set item slots",
            )?;
            let mut entries = Vec::with_capacity(count);
            for _ in 0..count {
                entries.push(LegacySetItemSlot::decode(&mut r)?);
            }
            entries
        } else {
            Vec::new()
        };
        let transaction_type = r.read_var_u32()?;
        let action_count = read_count(
            &mut r,
            MAX_TRANSACTION_ACTIONS,
            "too many inventory transaction actions",
        )?;
        let mut actions = Vec::with_capacity(action_count);
        for _ in 0..action_count {
            actions.push(InventoryAction::decode(&mut r)?);
        }
        let transaction_data = InventoryTransactionData::decode(transaction_type, &mut r)?;
        ensure_eof(&r)?;
        Ok(Self {
            legacy_request_id,
            legacy_set_item_slots,
            actions,
            transaction_data,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::ItemStack;

    fn stack_id(id: i32, count: u8, meta: u32) -> ItemStack {
        ItemStack {
            id,
            count,
            meta,
            block_runtime_id: 0,
            raw_extra_data: Vec::new(),
        }
    }

    fn held(stack_network_id: i32) -> ItemStackWrapper {
        ItemStackWrapper::new(stack_network_id, stack_id(1, 1, 0))
    }

    #[test]
    fn use_item_layout_matches_pinned_gophertunnel_wire_bytes() {
        // Hand-built layout from gophertunnel v1.43.0:
        // header 0x1E, legacyRequestID 0, type 2,
        // 0 actions, then UseItemTransactionData with air held item.
        let mut expected = vec![0x1E, 0x00, 0x02, 0x00];
        expected.extend_from_slice(&[0x00, 0x01]); // action type click block(0), trigger player input(1)
        expected.extend_from_slice(&[0x00, 0x00, 0x00]); // UBlockPos(0,0,0)
        expected.push(0x02); // BlockFace 1 (zigzag 2)
        expected.push(0x00); // HotBarSlot 0
        expected.extend_from_slice(&[0x00]); // HeldItem air (varint32 0)
        expected.extend_from_slice(&[0u8; 24]); // Position + ClickedPosition f32x3 each
        expected.extend_from_slice(&[0x01, 0x01]); // BlockRuntimeID 1, ClientPrediction 1
        let packet = InventoryTransaction {
            legacy_request_id: 0,
            legacy_set_item_slots: Vec::new(),
            actions: Vec::new(),
            transaction_data: InventoryTransactionData::UseItem {
                action_type: item_use_action::CLICK_BLOCK,
                trigger_type: trigger_type::PLAYER_INPUT,
                block_position: UBlockPos::new(0, 0, 0),
                block_face: 1,
                hotbar_slot: 0,
                item_in_hand: ItemStackWrapper::default(),
                player_position: [0.0; 3],
                clicked_position: [0.0; 3],
                block_runtime_id: 1,
                client_prediction: predicted_result::SUCCESS,
            },
        };
        let encoded = packet.encode().unwrap();
        assert_eq!(encoded, expected);
        assert_eq!(InventoryTransaction::decode(&encoded).unwrap(), packet);
    }

    #[test]
    fn item_instance_network_id_flag_is_present_only_for_nonzero_stack_id() {
        let mut no_id = InventoryTransaction {
            legacy_request_id: 0,
            legacy_set_item_slots: Vec::new(),
            actions: Vec::new(),
            transaction_data: InventoryTransactionData::ReleaseItem {
                action_type: release_item_action::RELEASE,
                hotbar_slot: 2,
                item_in_hand: held(0),
                head_position: [1.0, 2.0, 3.0],
            },
        };
        let bytes = no_id.encode().unwrap();
        // Layout: header(0) legacy(1) type(2) count(3) action(4) hotbar(5)
        // item id(6) count(7..9) meta(9) has_stack_id(10) block_rid(11) extra_len(12).
        assert_eq!(
            &bytes[..13],
            &[
                0x1E, 0x00, 0x04, 0x00, 0x00, 0x04, 0x02, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00
            ]
        );
        assert_eq!(InventoryTransaction::decode(&bytes).unwrap(), no_id);

        no_id.transaction_data = InventoryTransactionData::ReleaseItem {
            action_type: release_item_action::RELEASE,
            hotbar_slot: 2,
            item_in_hand: held(7),
            head_position: [1.0, 2.0, 3.0],
        };
        let bytes = no_id.encode().unwrap();
        // Non-zero stack id sets the bool (index 10) and writes VarInt32(7) = 0x0E.
        assert_eq!(
            &bytes[..14],
            &[
                0x1E, 0x00, 0x04, 0x00, 0x00, 0x04, 0x02, 0x01, 0x00, 0x00, 0x01, 0x0E, 0x00, 0x00
            ]
        );
        assert_eq!(InventoryTransaction::decode(&bytes).unwrap(), no_id);
    }

    #[test]
    fn all_transaction_variants_roundtrip() {
        let action = InventoryAction {
            source_type: 2,
            window_id: 0,
            source_flags: 0x10,
            inventory_slot: 3,
            old_item: held(0),
            new_item: ItemStackWrapper::new(5, stack_id(1, 2, 1)),
        };
        let packets = [
            InventoryTransaction {
                legacy_request_id: 0,
                legacy_set_item_slots: Vec::new(),
                actions: Vec::new(),
                transaction_data: InventoryTransactionData::Normal,
            },
            InventoryTransaction {
                legacy_request_id: 0,
                legacy_set_item_slots: Vec::new(),
                actions: Vec::new(),
                transaction_data: InventoryTransactionData::Mismatch,
            },
            InventoryTransaction {
                legacy_request_id: 0,
                legacy_set_item_slots: Vec::new(),
                actions: vec![action.clone()],
                transaction_data: InventoryTransactionData::UseItem {
                    action_type: item_use_action::BREAK_BLOCK,
                    trigger_type: trigger_type::SIMULATION_TICK,
                    block_position: UBlockPos::new(1, -2, 3),
                    block_face: 5,
                    hotbar_slot: 8,
                    item_in_hand: held(12),
                    player_position: [1.5, 64.0, -3.25],
                    clicked_position: [0.5, 1.0, 0.25],
                    block_runtime_id: 42,
                    client_prediction: predicted_result::SUCCESS,
                },
            },
            InventoryTransaction {
                legacy_request_id: 7,
                legacy_set_item_slots: vec![LegacySetItemSlot {
                    container_id: 28,
                    slots: vec![0, 1, 8],
                }],
                actions: vec![action],
                transaction_data: InventoryTransactionData::UseItemOnEntity {
                    target_entity_runtime_id: u64::MAX,
                    action_type: use_item_on_entity_action::ATTACK,
                    hotbar_slot: 4,
                    item_in_hand: held(0),
                    player_position: [0.0, 0.0, 0.0],
                    clicked_position: [0.1, 0.2, 0.3],
                },
            },
            InventoryTransaction {
                legacy_request_id: 0,
                legacy_set_item_slots: Vec::new(),
                actions: Vec::new(),
                transaction_data: InventoryTransactionData::ReleaseItem {
                    action_type: release_item_action::CONSUME,
                    hotbar_slot: 1,
                    item_in_hand: held(3),
                    head_position: [4.0, 5.0, 6.0],
                },
            },
        ];
        for packet in packets {
            let bytes = packet.encode().unwrap();
            assert_eq!(InventoryTransaction::decode(&bytes).unwrap(), packet);
        }
    }

    #[test]
    fn malformed_transactions_are_rejected() {
        assert!(InventoryTransaction::decode(&[0x1F, 0x00]).is_err());
        // Unknown transaction data type.
        assert!(InventoryTransaction::decode(&[0x1E, 0x00, 0x09, 0x00]).is_err());
        // Unknown inventory action source type.
        let packet = InventoryTransaction {
            legacy_request_id: 0,
            legacy_set_item_slots: Vec::new(),
            actions: vec![InventoryAction {
                source_type: 99,
                window_id: 0,
                source_flags: 0,
                inventory_slot: 0,
                old_item: ItemStackWrapper::default(),
                new_item: ItemStackWrapper::default(),
            }],
            transaction_data: InventoryTransactionData::Normal,
        };
        assert!(packet.encode().is_err());
        // Non-finite positions rejected on encode.
        let bad = InventoryTransaction {
            legacy_request_id: 0,
            legacy_set_item_slots: Vec::new(),
            actions: Vec::new(),
            transaction_data: InventoryTransactionData::UseItem {
                action_type: item_use_action::CLICK_AIR,
                trigger_type: trigger_type::UNKNOWN,
                block_position: UBlockPos::new(0, 0, 0),
                block_face: 0,
                hotbar_slot: 0,
                item_in_hand: ItemStackWrapper::default(),
                player_position: [f32::NAN, 0.0, 0.0],
                clicked_position: [0.0; 3],
                block_runtime_id: 0,
                client_prediction: predicted_result::FAILURE,
            },
        };
        assert!(bad.encode().is_err());
    }
}
