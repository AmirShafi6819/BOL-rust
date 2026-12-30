//! Bedrock Edition (`1.21.50` / `1.21.51`) gameplay systems.
//!
//! This crate hosts server-authoritative gameplay state and rules independent
//! of rendering/network transport. The first implemented subsystem is the
//! player inventory and transactional `ItemStackRequest` execution.

pub mod inventory;

pub use inventory::{
    ARMOR_SLOTS, CRAFTING_INPUT_SLOTS, CURSOR_SLOTS, ContainerKind, DEFAULT_MAX_STACK_SIZE,
    HOTBAR_SLOTS, INVENTORY_SLOTS, Inventory, InventoryError, InventoryEvent, ItemStack,
    MAX_PACKET_REQUESTS, MAX_REQUEST_ACTIONS, OFFHAND_SLOTS, PacketOutcome, RequestOutcome, Slot,
    StackLimits,
};
