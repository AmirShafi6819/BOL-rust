//! Bedrock Edition (`1.21.50` / `1.21.51`) gameplay systems.
//!
//! This crate hosts server-authoritative gameplay state and rules independent
//! of rendering/network transport. The first implemented subsystem is the
//! player inventory and transactional `ItemStackRequest` execution.

pub mod crafting;
pub mod creative;
pub mod inventory;

pub use crafting::{
    CRAFTING_GRID_DIM, CraftingError, CraftingGrid, CraftingRecipe, Ingredient,
    MAX_REGISTERED_RECIPES, MAX_SHAPELESS_INGREDIENTS, META_WILDCARD, RecipeBook, RegisteredRecipe,
};
pub use creative::{CreativeCatalog, CreativeEntry, CreativeError, MAX_CREATIVE_CATALOG_ENTRIES};
pub use inventory::{
    ARMOR_SLOTS, CRAFTING_INPUT_SLOTS, CREATED_OUTPUT_UI_SLOT, CURSOR_SLOTS, ContainerKind,
    DEFAULT_MAX_STACK_SIZE, HOTBAR_SLOTS, INVENTORY_SLOTS, Inventory, InventoryError,
    InventoryEvent, ItemStack, MAX_PACKET_REQUESTS, MAX_REQUEST_ACTIONS, OFFHAND_SLOTS,
    PacketOutcome, RequestOutcome, Slot, StackLimits,
};
