//! Authoritative player inventory and transactional `ItemStackRequest` execution.
//!
//! Semantics follow pinned `pmmp/PocketMine-MP` `5.24.0`
//! (`ItemStackRequestExecutor`, `ItemStackResponseBuilder`,
//! `CraftingTransaction`, `CreativeInventory`, and `PlayerInventory`) plus
//! pinned `pmmp/BedrockProtocol` `35.0.3+bedrock-1.21.50` protocol-766 wire
//! types. The fixed player containers are:
//! - main inventory (`36` slots, hotbar `0..=8`; UI IDs `HOTBAR`, `INVENTORY`,
//!   and `COMBINED_HOTBAR_AND_INVENTORY` all address the same slots)
//! - armor (`4` slots)
//! - offhand (`1` slot; request slot ID is ignored like PMMP)
//! - cursor (`1` slot, UI slot `0`)
//! - 2x2 crafting input (`4` slots, UI slots `28..=31`)
//!
//! A request is executed on a staged copy and committed only if every action
//! succeeds. Server-issued positive stack network IDs guard against stale slot
//! references; within one request, a slot modified earlier may be referenced
//! by the request ID (`ItemStackRequestId` is negative and odd). Each request
//! returns response slot updates for every touched slot and explicit drop or
//! destroy events. Grid crafting recipes, virtual `CREATED_OUTPUT` slot `50`,
//! creative catalog creation, and creative-only destruction are supported.
//! Beacon, loom, grindstone, lab-table, anvil/optional recipe, mining, and
//! deprecated non-implemented actions fail with
//! [`InventoryError::UnsupportedAction`] and roll back the whole request.

use crate::crafting::{CraftingError, Ingredient, RecipeBook};
use crate::creative::CreativeCatalog;
use bol_protocol::{
    ContainerUiId, FullContainerName, ITEM_STACK_RESPONSE_ERROR, ITEM_STACK_RESPONSE_OK,
    ItemStackRequest, ItemStackRequestAction, ItemStackRequestPacket, ItemStackRequestSlotInfo,
    ItemStackResponse, ItemStackResponseContainerInfo, ItemStackResponsePacket,
    ItemStackResponseSlotInfo, ItemStackWrapper, MAX_ITEM_EXTRA_DATA_BYTES,
};
use std::collections::BTreeMap;
use std::fmt;

/// Number of main inventory slots (`hotbar 0..=8` plus `27` storage slots).
pub const INVENTORY_SLOTS: usize = 36;
/// Number of hotbar slots at the start of the main inventory.
pub const HOTBAR_SLOTS: usize = 9;
/// Number of armor slots.
pub const ARMOR_SLOTS: usize = 4;
/// Number of offhand slots.
pub const OFFHAND_SLOTS: usize = 1;
/// Number of cursor slots.
pub const CURSOR_SLOTS: usize = 1;
/// Number of 2x2 crafting input slots.
pub const CRAFTING_INPUT_SLOTS: usize = 4;
/// Default maximum stack size when no explicit override is configured.
pub const DEFAULT_MAX_STACK_SIZE: u8 = 64;
/// Maximum `ItemStackRequest` actions processed per request (PMMP limit).
pub const MAX_REQUEST_ACTIONS: usize = 60;
/// Maximum `ItemStackRequest`s processed per packet (PMMP limit).
pub const MAX_PACKET_REQUESTS: usize = 80;
/// UI slot ID of the virtual `CREATED_OUTPUT` source (`PMMP` `CREATED_ITEM_OUTPUT`).
pub const CREATED_OUTPUT_UI_SLOT: u8 = 50;

const FIRST_CRAFTING_UI_SLOT: u8 = 28;
const LAST_CRAFTING_UI_SLOT: u8 = 31;

/// Result alias for inventory operations.
pub type Result<T> = std::result::Result<T, InventoryError>;

/// Errors produced while validating or executing inventory operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InventoryError {
    /// Item ID is zero or outside the wire signed `VarInt` range.
    InvalidItemId,
    /// A non-null stack has count `0`.
    ZeroCount,
    /// Serialized item extra data exceeds the protocol byte limit.
    ExtraDataTooLarge,
    /// Protocol stack fields are structurally inconsistent.
    InvalidStackPayload(&'static str),
    /// Configured maximum stack size is `0`.
    InvalidStackLimit,
    /// Container kind index is out of bounds.
    SlotIndexOutOfBounds {
        /// Container kind.
        kind: ContainerKind,
        /// Requested slot index.
        index: usize,
        /// Container length.
        len: usize,
    },
    /// Request ID is not a negative odd `ItemStackRequestId`.
    InvalidRequestId(i32),
    /// Packet has more than [`MAX_PACKET_REQUESTS`] requests.
    TooManyRequests(usize),
    /// Request has more than [`MAX_REQUEST_ACTIONS`] actions.
    TooManyActions(usize),
    /// Container UI ID/dynamic ID is not mapped by this player inventory.
    UnsupportedContainer {
        /// Requested UI container ID.
        container_id: ContainerUiId,
    },
    /// Slot ID is invalid for the mapped container.
    InvalidSlot {
        /// Requested UI container ID.
        container_id: ContainerUiId,
        /// Requested slot ID.
        slot_id: u8,
    },
    /// Slot stack network ID does not match current server state.
    StaleStackId {
        /// Requested UI container ID.
        container_id: ContainerUiId,
        /// Requested slot ID.
        slot_id: u8,
        /// Stack ID supplied by the request.
        provided_stack_id: i32,
        /// Current server stack ID (or `0` for empty).
        actual_stack_id: i32,
    },
    /// Source slot lacks enough items for the action.
    InsufficientItems {
        /// Items currently available.
        available: u8,
        /// Items requested.
        requested: u8,
    },
    /// Destination slot contains a non-stackable item.
    CannotStack {
        /// Item ID currently in destination.
        destination_item_id: u32,
        /// Incoming item ID.
        incoming_item_id: u32,
    },
    /// Resulting stack count exceeds configured max stack size.
    StackLimitExceeded {
        /// Maximum allowed stack size.
        max: u8,
        /// Requested total count.
        requested: u16,
    },
    /// No positive server stack network IDs remain available.
    StackIdExhausted,
    /// Action requires creative mode.
    CreativeModeRequired,
    /// Creative item network ID is not in the creative catalog.
    UnknownCreativeItem(u32),
    /// No created item is waiting in the virtual `CREATED_OUTPUT` slot.
    NoCreatedItem,
    /// Requested more items than remain in the pending created output.
    CreatedItemCountExceeded {
        /// Count still available in the pending created item.
        available: u8,
        /// Requested count.
        requested: u8,
    },
    /// A pending created item was not fully taken when replaced or at end of request.
    CreatedItemRemaining {
        /// Count still required to be taken.
        remaining: u8,
    },
    /// Recipe network ID is not registered in this inventory's recipe book.
    UnknownRecipe(u32),
    /// Crafting repetition count must be at least `1`.
    InvalidCraftingRepetitions(u8),
    /// Crafting consume/result action requires an active `CraftRecipe` action.
    NoActiveCrafting,
    /// A crafting recipe has already been started in this request.
    CraftingAlreadyActive,
    /// Crafting specific-result index is outside the recipe outputs.
    InvalidCraftingResultIndex(u8),
    /// Scaling recipe output counts exceeded the protocol `u8` range.
    CraftingOutputOverflow {
        /// Base output count before scaling.
        base_count: u8,
        /// Requested repetition count.
        repetitions: u16,
    },
    /// Consumed inputs or created outputs do not balance against the recipe.
    CraftingTransactionMismatch(&'static str),
    /// Action is recognized by protocol 766 but not implemented by this executor.
    UnsupportedAction {
        /// Wire action type ID (`0..=19`).
        action_type: u8,
    },
}

impl fmt::Display for InventoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidItemId => f.write_str("item id must be in 1..=i32::MAX"),
            Self::ZeroCount => f.write_str("item stack count must be at least 1"),
            Self::ExtraDataTooLarge => f.write_str("item extra data exceeds protocol limit"),
            Self::InvalidStackPayload(msg) => write!(f, "invalid item stack payload: {msg}"),
            Self::InvalidStackLimit => f.write_str("maximum stack size must be at least 1"),
            Self::SlotIndexOutOfBounds { kind, index, len } => {
                write!(f, "{kind:?} slot {index} out of bounds (len {len})")
            }
            Self::InvalidRequestId(id) => {
                write!(f, "invalid ItemStackRequestId {id} (expected negative odd)")
            }
            Self::TooManyRequests(n) => write!(f, "too many ItemStackRequests: {n}"),
            Self::TooManyActions(n) => write!(f, "too many ItemStackRequest actions: {n}"),
            Self::UnsupportedContainer { container_id } => {
                write!(f, "unsupported container UI ID {}", container_id.0)
            }
            Self::InvalidSlot {
                container_id,
                slot_id,
            } => write!(
                f,
                "invalid slot {slot_id} for container UI ID {}",
                container_id.0
            ),
            Self::StaleStackId {
                container_id,
                slot_id,
                provided_stack_id,
                actual_stack_id,
            } => write!(
                f,
                "stale stack id for container {} slot {slot_id}: provided {provided_stack_id}, actual {actual_stack_id}",
                container_id.0
            ),
            Self::InsufficientItems {
                available,
                requested,
            } => write!(
                f,
                "insufficient items: available {available}, requested {requested}"
            ),
            Self::CannotStack {
                destination_item_id,
                incoming_item_id,
            } => write!(
                f,
                "cannot stack item {incoming_item_id} onto item {destination_item_id}"
            ),
            Self::StackLimitExceeded { max, requested } => {
                write!(f, "stack count {requested} exceeds maximum {max}")
            }
            Self::StackIdExhausted => f.write_str("server item stack ID space exhausted"),
            Self::CreativeModeRequired => f.write_str("action requires creative mode"),
            Self::UnknownCreativeItem(id) => write!(f, "unknown creative item ID {id}"),
            Self::NoCreatedItem => f.write_str("no created item is waiting to be taken"),
            Self::CreatedItemCountExceeded {
                available,
                requested,
            } => write!(
                f,
                "created item count exceeded: available {available}, requested {requested}"
            ),
            Self::CreatedItemRemaining { remaining } => {
                write!(f, "created item was not fully taken; {remaining} remaining")
            }
            Self::UnknownRecipe(id) => write!(f, "unknown crafting recipe ID {id}"),
            Self::InvalidCraftingRepetitions(repetitions) => {
                write!(
                    f,
                    "invalid crafting repetitions {repetitions} (must be at least 1)"
                )
            }
            Self::NoActiveCrafting => {
                f.write_str("crafting action requires a preceding CraftRecipe action")
            }
            Self::CraftingAlreadyActive => {
                f.write_str("another crafting recipe is already active in this request")
            }
            Self::InvalidCraftingResultIndex(index) => {
                write!(f, "invalid crafting result index {index}")
            }
            Self::CraftingOutputOverflow {
                base_count,
                repetitions,
            } => write!(
                f,
                "crafting output count {base_count} x {repetitions} repetitions exceeds u8 range"
            ),
            Self::CraftingTransactionMismatch(msg) => {
                write!(f, "crafting transaction mismatch: {msg}")
            }
            Self::UnsupportedAction { action_type } => {
                write!(f, "unsupported ItemStackRequest action type {action_type}")
            }
        }
    }
}

impl std::error::Error for InventoryError {}

/// Validated item stack stored in an inventory slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemStack {
    item_id: u32,
    meta: u32,
    count: u8,
    block_runtime_id: i32,
    extra_data: Vec<u8>,
}

impl ItemStack {
    /// Creates a validated non-empty stack.
    pub fn new(
        item_id: u32,
        meta: u32,
        count: u8,
        block_runtime_id: i32,
        extra_data: Vec<u8>,
    ) -> Result<Self> {
        if item_id == 0 || item_id > i32::MAX as u32 {
            return Err(InventoryError::InvalidItemId);
        }
        if count == 0 {
            return Err(InventoryError::ZeroCount);
        }
        if extra_data.len() > MAX_ITEM_EXTRA_DATA_BYTES {
            return Err(InventoryError::ExtraDataTooLarge);
        }
        Ok(Self {
            item_id,
            meta,
            count,
            block_runtime_id,
            extra_data,
        })
    }

    /// Converts a decoded wire stack into an optional domain stack.
    ///
    /// Returns `Ok(None)` for canonical air (`id == 0`).
    pub fn from_wire(stack: bol_protocol::ItemStack) -> Result<Option<Self>> {
        if stack.id == 0 {
            if stack.count != 0
                || stack.meta != 0
                || stack.block_runtime_id != 0
                || !stack.raw_extra_data.is_empty()
            {
                return Err(InventoryError::InvalidStackPayload(
                    "non-canonical null stack",
                ));
            }
            return Ok(None);
        }
        if stack.id < 0 {
            return Err(InventoryError::InvalidItemId);
        }
        Self::new(
            stack.id as u32,
            stack.meta,
            stack.count,
            stack.block_runtime_id,
            stack.raw_extra_data,
        )
        .map(Some)
    }

    /// Converts this domain stack to its protocol-766 wire representation.
    #[must_use]
    pub fn to_wire(&self) -> bol_protocol::ItemStack {
        bol_protocol::ItemStack {
            id: self.item_id as i32,
            count: self.count,
            meta: self.meta,
            block_runtime_id: self.block_runtime_id,
            raw_extra_data: self.extra_data.clone(),
        }
    }

    /// Network item ID.
    #[must_use]
    pub const fn item_id(&self) -> u32 {
        self.item_id
    }

    /// Item aux/data value.
    #[must_use]
    pub const fn meta(&self) -> u32 {
        self.meta
    }

    /// Stack count (`1..=255`).
    #[must_use]
    pub const fn count(&self) -> u8 {
        self.count
    }

    /// Block runtime ID (for placeable items).
    #[must_use]
    pub const fn block_runtime_id(&self) -> i32 {
        self.block_runtime_id
    }

    /// Raw serialized `ItemStackExtraData` bytes.
    #[must_use]
    pub fn extra_data(&self) -> &[u8] {
        &self.extra_data
    }

    /// Returns whether two stacks share item identity ignoring count.
    #[must_use]
    pub fn same_item(&self, other: &Self) -> bool {
        self.item_id == other.item_id
            && self.meta == other.meta
            && self.block_runtime_id == other.block_runtime_id
            && self.extra_data == other.extra_data
    }

    fn with_count(&self, count: u8) -> Result<Self> {
        let mut out = self.clone();
        if count == 0 {
            return Err(InventoryError::ZeroCount);
        }
        out.count = count;
        Ok(out)
    }
}

/// Per-item maximum stack sizes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackLimits {
    default_max_stack: u8,
    overrides: BTreeMap<u32, u8>,
}

impl StackLimits {
    /// Creates limits with a default maximum and no overrides.
    pub fn new(default_max_stack: u8) -> Result<Self> {
        if default_max_stack == 0 {
            return Err(InventoryError::InvalidStackLimit);
        }
        Ok(Self {
            default_max_stack,
            overrides: BTreeMap::new(),
        })
    }

    /// Sets an item-specific maximum stack size.
    pub fn set_override(&mut self, item_id: u32, max_stack: u8) -> Result<()> {
        if item_id == 0 || item_id > i32::MAX as u32 {
            return Err(InventoryError::InvalidItemId);
        }
        if max_stack == 0 {
            return Err(InventoryError::InvalidStackLimit);
        }
        self.overrides.insert(item_id, max_stack);
        Ok(())
    }

    /// Returns the maximum stack size for `item_id`.
    #[must_use]
    pub fn max_stack_size(&self, item_id: u32) -> u8 {
        self.overrides
            .get(&item_id)
            .copied()
            .unwrap_or(self.default_max_stack)
    }
}

impl Default for StackLimits {
    fn default() -> Self {
        Self {
            default_max_stack: DEFAULT_MAX_STACK_SIZE,
            overrides: BTreeMap::new(),
        }
    }
}

/// Physical player-container kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContainerKind {
    /// Main 36-slot inventory (hotbar slots `0..=8` included).
    Inventory,
    /// Four armor slots.
    Armor,
    /// Single offhand slot.
    Offhand,
    /// Single cursor slot.
    Cursor,
    /// Four-slot 2x2 crafting input grid.
    CraftingInput,
}

impl ContainerKind {
    /// Number of slots in this container.
    #[must_use]
    pub const fn len(self) -> usize {
        match self {
            Self::Inventory => INVENTORY_SLOTS,
            Self::Armor => ARMOR_SLOTS,
            Self::Offhand => OFFHAND_SLOTS,
            Self::Cursor => CURSOR_SLOTS,
            Self::CraftingInput => CRAFTING_INPUT_SLOTS,
        }
    }

    /// Returns `false`: every fixed player container has at least one slot.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        false
    }
}

/// One tracked inventory slot with server-issued stack network ID.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Slot {
    stack: Option<ItemStack>,
    stack_id: i32,
    last_modified_request: Option<i32>,
}

impl Slot {
    /// Current stack, if any.
    #[must_use]
    pub const fn stack(&self) -> Option<&ItemStack> {
        self.stack.as_ref()
    }

    /// Current server stack network ID (`0` when empty).
    #[must_use]
    pub const fn stack_id(&self) -> i32 {
        self.stack_id
    }

    /// Returns `true` when the slot is empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.stack.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SlotAddress {
    kind: ContainerKind,
    index: usize,
}

#[derive(Debug, Clone)]
struct SlotTable {
    inventory: Vec<Slot>,
    armor: Vec<Slot>,
    offhand: Vec<Slot>,
    cursor: Vec<Slot>,
    crafting_input: Vec<Slot>,
}

impl SlotTable {
    fn new() -> Self {
        Self {
            inventory: vec![Slot::default(); INVENTORY_SLOTS],
            armor: vec![Slot::default(); ARMOR_SLOTS],
            offhand: vec![Slot::default(); OFFHAND_SLOTS],
            cursor: vec![Slot::default(); CURSOR_SLOTS],
            crafting_input: vec![Slot::default(); CRAFTING_INPUT_SLOTS],
        }
    }

    fn slots(&self, kind: ContainerKind) -> &[Slot] {
        match kind {
            ContainerKind::Inventory => &self.inventory,
            ContainerKind::Armor => &self.armor,
            ContainerKind::Offhand => &self.offhand,
            ContainerKind::Cursor => &self.cursor,
            ContainerKind::CraftingInput => &self.crafting_input,
        }
    }

    fn slots_mut(&mut self, kind: ContainerKind) -> &mut [Slot] {
        match kind {
            ContainerKind::Inventory => &mut self.inventory,
            ContainerKind::Armor => &mut self.armor,
            ContainerKind::Offhand => &mut self.offhand,
            ContainerKind::Cursor => &mut self.cursor,
            ContainerKind::CraftingInput => &mut self.crafting_input,
        }
    }

    fn get(&self, address: SlotAddress) -> &Slot {
        &self.slots(address.kind)[address.index]
    }

    fn all(&self) -> impl Iterator<Item = &Slot> {
        self.inventory
            .iter()
            .chain(self.armor.iter())
            .chain(self.offhand.iter())
            .chain(self.cursor.iter())
            .chain(self.crafting_input.iter())
    }

    fn all_mut(&mut self) -> impl Iterator<Item = &mut Slot> {
        self.inventory
            .iter_mut()
            .chain(self.armor.iter_mut())
            .chain(self.offhand.iter_mut())
            .chain(self.cursor.iter_mut())
            .chain(self.crafting_input.iter_mut())
    }

    fn has_stack_id(&self, id: i32) -> bool {
        self.all().any(|slot| slot.stack_id == id)
    }

    fn clear_request_markers(&mut self) {
        for slot in self.all_mut() {
            slot.last_modified_request = None;
        }
    }
}

#[derive(Debug, Clone)]
struct InventoryState {
    slots: SlotTable,
    next_stack_id: i32,
}

impl InventoryState {
    fn new() -> Self {
        Self {
            slots: SlotTable::new(),
            next_stack_id: 1,
        }
    }

    fn allocate_stack_id(&mut self) -> Result<i32> {
        let start = if self.next_stack_id > 0 {
            self.next_stack_id
        } else {
            1
        };
        let mut candidate = start;
        loop {
            if !self.slots.has_stack_id(candidate) {
                self.next_stack_id = if candidate == i32::MAX {
                    1
                } else {
                    candidate + 1
                };
                return Ok(candidate);
            }
            candidate = if candidate == i32::MAX {
                1
            } else {
                candidate + 1
            };
            if candidate == start {
                return Err(InventoryError::StackIdExhausted);
            }
        }
    }

    fn set_slot(
        &mut self,
        address: SlotAddress,
        stack: Option<ItemStack>,
        request_id: Option<i32>,
    ) -> Result<()> {
        let stack_id = if stack.is_some() {
            self.allocate_stack_id()?
        } else {
            0
        };
        let slot = &mut self.slots.slots_mut(address.kind)[address.index];
        *slot = Slot {
            stack,
            stack_id,
            last_modified_request: request_id,
        };
        Ok(())
    }
}

/// Server-authoritative player inventory.
#[derive(Debug, Clone)]
pub struct Inventory {
    limits: StackLimits,
    state: InventoryState,
    recipes: RecipeBook,
    creative_catalog: CreativeCatalog,
    creative_mode: bool,
}

impl Default for Inventory {
    fn default() -> Self {
        Self::new(StackLimits::default())
    }
}

impl Inventory {
    /// Creates an empty player inventory with the supplied stack limits.
    #[must_use]
    pub fn new(limits: StackLimits) -> Self {
        Self {
            limits,
            state: InventoryState::new(),
            recipes: RecipeBook::new(),
            creative_catalog: CreativeCatalog::new(),
            creative_mode: false,
        }
    }

    /// Configured stack limits.
    #[must_use]
    pub const fn limits(&self) -> &StackLimits {
        &self.limits
    }

    /// Registered grid-crafting recipe book.
    #[must_use]
    pub const fn recipes(&self) -> &RecipeBook {
        &self.recipes
    }

    /// Mutable access to the grid-crafting recipe book.
    pub fn recipes_mut(&mut self) -> &mut RecipeBook {
        &mut self.recipes
    }

    /// Replaces the grid-crafting recipe book.
    pub fn set_recipes(&mut self, recipes: RecipeBook) {
        self.recipes = recipes;
    }

    /// Registered creative content catalog.
    #[must_use]
    pub const fn creative_catalog(&self) -> &CreativeCatalog {
        &self.creative_catalog
    }

    /// Mutable access to the creative content catalog.
    pub fn creative_catalog_mut(&mut self) -> &mut CreativeCatalog {
        &mut self.creative_catalog
    }

    /// Replaces the creative content catalog.
    pub fn set_creative_catalog(&mut self, creative_catalog: CreativeCatalog) {
        self.creative_catalog = creative_catalog;
    }

    /// Returns whether creative mode actions are enabled for this player.
    #[must_use]
    pub const fn creative_mode(&self) -> bool {
        self.creative_mode
    }

    /// Enables or disables creative mode actions (`CreativeCreate`, `Destroy`).
    pub fn set_creative_mode(&mut self, enabled: bool) {
        self.creative_mode = enabled;
    }

    /// Returns all slots of a physical container.
    #[must_use]
    pub fn slots(&self, kind: ContainerKind) -> &[Slot] {
        self.state.slots.slots(kind)
    }

    /// Returns one physical slot if the index is valid.
    #[must_use]
    pub fn slot(&self, kind: ContainerKind, index: usize) -> Option<&Slot> {
        self.state.slots.slots(kind).get(index)
    }

    /// Returns protocol `ItemStackWrapper`s for all slots in a container.
    #[must_use]
    pub fn wrappers(&self, kind: ContainerKind) -> Vec<ItemStackWrapper> {
        self.slots(kind)
            .iter()
            .map(|slot| match slot.stack() {
                Some(stack) => ItemStackWrapper::new(slot.stack_id(), stack.to_wire()),
                None => ItemStackWrapper::default(),
            })
            .collect()
    }

    /// Directly sets a slot during server-side world load or item grant.
    ///
    /// Assigns a fresh stack network ID and clears request-local tracking.
    pub fn set_stack(
        &mut self,
        kind: ContainerKind,
        index: usize,
        stack: Option<ItemStack>,
    ) -> Result<()> {
        let len = kind.len();
        if index >= len {
            return Err(InventoryError::SlotIndexOutOfBounds { kind, index, len });
        }
        if let Some(ref item) = stack {
            let max = self.limits.max_stack_size(item.item_id());
            if item.count() > max {
                return Err(InventoryError::StackLimitExceeded {
                    max,
                    requested: u16::from(item.count()),
                });
            }
        }
        self.state
            .set_slot(SlotAddress { kind, index }, stack, None)
    }

    /// Executes one request atomically, returning its response and world events.
    ///
    /// On any error, no slot, stack ID, or event is changed/yielded.
    pub fn execute_request(&mut self, request: &ItemStackRequest) -> Result<RequestOutcome> {
        if request.request_id >= 0 || (request.request_id & 1) == 0 {
            return Err(InventoryError::InvalidRequestId(request.request_id));
        }
        if request.actions.len() > MAX_REQUEST_ACTIONS {
            return Err(InventoryError::TooManyActions(request.actions.len()));
        }

        let (containers, events, state) = {
            let mut context = RequestContext {
                state: self.state.clone(),
                limits: &self.limits,
                recipes: &self.recipes,
                creative_catalog: &self.creative_catalog,
                creative_mode: self.creative_mode,
                request_id: request.request_id,
                touches: TouchTracker::default(),
                events: Vec::new(),
                session: RequestSession::default(),
            };
            for action in &request.actions {
                context.process_action(action)?;
            }
            context.finish()?;
            let containers = context.touches.build(&context.state);
            let mut state = context.state;
            state.slots.clear_request_markers();
            (containers, context.events, state)
        };
        self.state = state;
        Ok(RequestOutcome {
            response: ItemStackResponse {
                result: ITEM_STACK_RESPONSE_OK,
                request_id: request.request_id,
                containers,
            },
            events,
        })
    }

    /// Executes an `ItemStackRequest` packet.
    ///
    /// Per-request validation/execution failures become `RESULT_ERROR`
    /// responses without mutating inventory; packet-level limit violations
    /// reject the entire packet before any mutation.
    pub fn execute_packet(&mut self, packet: &ItemStackRequestPacket) -> Result<PacketOutcome> {
        if packet.requests.len() > MAX_PACKET_REQUESTS {
            return Err(InventoryError::TooManyRequests(packet.requests.len()));
        }
        if let Some(request) = packet
            .requests
            .iter()
            .find(|request| request.actions.len() > MAX_REQUEST_ACTIONS)
        {
            return Err(InventoryError::TooManyActions(request.actions.len()));
        }

        let mut responses = Vec::with_capacity(packet.requests.len());
        let mut events = Vec::new();
        for request in &packet.requests {
            match self.execute_request(request) {
                Ok(outcome) => {
                    responses.push(outcome.response);
                    events.extend(outcome.events);
                }
                Err(_) => responses.push(ItemStackResponse {
                    result: ITEM_STACK_RESPONSE_ERROR,
                    request_id: request.request_id,
                    containers: Vec::new(),
                }),
            }
        }
        Ok(PacketOutcome {
            response: ItemStackResponsePacket { responses },
            events,
        })
    }

    fn resolve_container(container: FullContainerName, slot_id: u8) -> Result<SlotAddress> {
        if container.dynamic_id.is_some() {
            return Err(InventoryError::UnsupportedContainer {
                container_id: container.container_id,
            });
        }
        let ui = container.container_id;
        let (kind, index) = match ui {
            ContainerUiId::ARMOR => {
                let index = usize::from(slot_id);
                if index >= ARMOR_SLOTS {
                    return Err(InventoryError::InvalidSlot {
                        container_id: ui,
                        slot_id,
                    });
                }
                (ContainerKind::Armor, index)
            }
            ContainerUiId::INVENTORY
            | ContainerUiId::HOTBAR
            | ContainerUiId::COMBINED_HOTBAR_AND_INVENTORY => {
                let index = usize::from(slot_id);
                if index >= INVENTORY_SLOTS {
                    return Err(InventoryError::InvalidSlot {
                        container_id: ui,
                        slot_id,
                    });
                }
                (ContainerKind::Inventory, index)
            }
            ContainerUiId::OFFHAND => (ContainerKind::Offhand, 0),
            ContainerUiId::CURSOR => {
                if slot_id != 0 {
                    return Err(InventoryError::InvalidSlot {
                        container_id: ui,
                        slot_id,
                    });
                }
                (ContainerKind::Cursor, 0)
            }
            ContainerUiId::CRAFTING_INPUT => {
                if !(FIRST_CRAFTING_UI_SLOT..=LAST_CRAFTING_UI_SLOT).contains(&slot_id) {
                    return Err(InventoryError::InvalidSlot {
                        container_id: ui,
                        slot_id,
                    });
                }
                (ContainerKind::CraftingInput, usize::from(slot_id - 28))
            }
            _ => {
                return Err(InventoryError::UnsupportedContainer { container_id: ui });
            }
        };
        Ok(SlotAddress { kind, index })
    }

    fn verify_slot(
        state: &InventoryState,
        request_id: i32,
        info: &ItemStackRequestSlotInfo,
    ) -> Result<SlotAddress> {
        let address = Self::resolve_container(info.container, info.slot_id)?;
        let slot = state.slots.get(address);
        let valid = if info.stack_id == request_id {
            slot.last_modified_request == Some(request_id)
        } else {
            slot.stack_id == info.stack_id
        };
        if !valid {
            return Err(InventoryError::StaleStackId {
                container_id: info.container.container_id,
                slot_id: info.slot_id,
                provided_stack_id: info.stack_id,
                actual_stack_id: slot.stack_id,
            });
        }
        Ok(address)
    }
}

/// Result of executing a single `ItemStackRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestOutcome {
    /// Protocol response to send back.
    pub response: ItemStackResponse,
    /// World-side events produced by committed actions.
    pub events: Vec<InventoryEvent>,
}

/// Result of executing an `ItemStackRequest` packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PacketOutcome {
    /// Protocol response packet.
    pub response: ItemStackResponsePacket,
    /// World-side events from all successful requests.
    pub events: Vec<InventoryEvent>,
}

/// World-side effects emitted by committed inventory actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InventoryEvent {
    /// Items dropped by a `Drop` action.
    Dropped {
        /// Dropped stack (count equals the dropped amount).
        stack: ItemStack,
        /// Client `randomly` hint from the action.
        randomly: bool,
    },
    /// Items destroyed by a `Destroy` action.
    Destroyed {
        /// Destroyed stack.
        stack: ItemStack,
    },
}

#[derive(Debug, Clone, Copy)]
struct TouchEntry {
    container_id: ContainerUiId,
    slot_id: u8,
    address: SlotAddress,
}

#[derive(Debug, Default)]
struct TouchTracker {
    entries: Vec<TouchEntry>,
}

impl TouchTracker {
    fn touch(&mut self, container_id: ContainerUiId, slot_id: u8, address: SlotAddress) {
        if !self
            .entries
            .iter()
            .any(|entry| entry.container_id == container_id && entry.slot_id == slot_id)
        {
            self.entries.push(TouchEntry {
                container_id,
                slot_id,
                address,
            });
        }
    }

    fn build(&self, state: &InventoryState) -> Vec<ItemStackResponseContainerInfo> {
        let mut groups: Vec<(ContainerUiId, Vec<ItemStackResponseSlotInfo>)> = Vec::new();
        for entry in &self.entries {
            let slot = state.slots.get(entry.address);
            let count = slot.stack().map_or(0, ItemStack::count);
            let info = ItemStackResponseSlotInfo {
                slot: entry.slot_id,
                hotbar_slot: entry.slot_id,
                count,
                item_stack_id: slot.stack_id(),
                custom_name: String::new(),
                filtered_custom_name: String::new(),
                durability_correction: 0,
            };
            if let Some((_, slots)) = groups
                .iter_mut()
                .find(|(container_id, _)| *container_id == entry.container_id)
            {
                slots.push(info);
            } else {
                groups.push((entry.container_id, vec![info]));
            }
        }
        groups
            .into_iter()
            .map(|(container_id, slots)| ItemStackResponseContainerInfo {
                container: FullContainerName::new(container_id),
                slots,
            })
            .collect()
    }
}

fn map_crafting_error(error: CraftingError) -> InventoryError {
    match error {
        CraftingError::OutputCountOverflow {
            base_count,
            repetitions,
        } => InventoryError::CraftingOutputOverflow {
            base_count,
            repetitions,
        },
        CraftingError::UnknownRecipeId(id) => InventoryError::UnknownRecipe(id),
        CraftingError::ZeroRepetitions => InventoryError::InvalidCraftingRepetitions(0),
        _ => InventoryError::CraftingTransactionMismatch("recipe output scaling failed"),
    }
}

fn created_output_source(info: &ItemStackRequestSlotInfo) -> Result<bool> {
    if info.container.container_id != ContainerUiId::CREATED_OUTPUT {
        return Ok(false);
    }
    if info.container.dynamic_id.is_some() {
        return Err(InventoryError::UnsupportedContainer {
            container_id: ContainerUiId::CREATED_OUTPUT,
        });
    }
    if info.slot_id != CREATED_OUTPUT_UI_SLOT {
        return Err(InventoryError::InvalidSlot {
            container_id: ContainerUiId::CREATED_OUTPUT,
            slot_id: info.slot_id,
        });
    }
    Ok(true)
}

#[derive(Debug, Clone)]
struct PendingCreatedItem {
    stack: ItemStack,
    taken: u16,
    creative: bool,
}

#[derive(Debug, Clone)]
struct CraftingSession {
    repetitions: u8,
    ingredients: Vec<Ingredient>,
    expected_outputs: Vec<ItemStack>,
    consumed_inputs: Vec<ItemStack>,
    taken_outputs: Vec<ItemStack>,
}

#[derive(Debug, Default)]
struct RequestSession {
    crafting: Option<CraftingSession>,
    created_item: Option<PendingCreatedItem>,
}

struct RequestContext<'a> {
    state: InventoryState,
    limits: &'a StackLimits,
    recipes: &'a RecipeBook,
    creative_catalog: &'a CreativeCatalog,
    creative_mode: bool,
    request_id: i32,
    touches: TouchTracker,
    events: Vec<InventoryEvent>,
    session: RequestSession,
}

impl RequestContext<'_> {
    fn settle_created_item(&mut self) -> Result<()> {
        let Some(pending) = self.session.created_item.take() else {
            return Ok(());
        };
        if pending.creative {
            if pending.taken == 0 {
                return Err(InventoryError::CreatedItemRemaining {
                    remaining: pending.stack.count(),
                });
            }
            return Ok(());
        }
        let expected = u16::from(pending.stack.count());
        if pending.taken < expected {
            return Err(InventoryError::CreatedItemRemaining {
                remaining: (expected - pending.taken) as u8,
            });
        }
        Ok(())
    }

    fn set_next_created_item(&mut self, item: Option<(ItemStack, bool)>) -> Result<()> {
        self.settle_created_item()?;
        self.session.created_item = item.map(|(stack, creative)| PendingCreatedItem {
            stack,
            taken: 0,
            creative,
        });
        Ok(())
    }

    fn take_created_item(&mut self, count: u8, count_as_output: bool) -> Result<ItemStack> {
        if count == 0 {
            return Err(InventoryError::ZeroCount);
        }
        let (taken_stack, creative, complete) = {
            let Some(pending) = self.session.created_item.as_mut() else {
                return Err(InventoryError::NoCreatedItem);
            };
            let expected = u16::from(pending.stack.count());
            if !pending.creative {
                let available = expected.saturating_sub(pending.taken);
                if u16::from(count) > available {
                    return Err(InventoryError::CreatedItemCountExceeded {
                        available: available as u8,
                        requested: count,
                    });
                }
            }
            let taken_stack = pending.stack.with_count(count)?;
            let creative = pending.creative;
            pending.taken = pending.taken.saturating_add(u16::from(count));
            let complete = !creative && pending.taken == expected;
            (taken_stack, creative, complete)
        };
        if complete {
            self.session.created_item = None;
        }
        if !creative && count_as_output {
            let Some(crafting) = self.session.crafting.as_mut() else {
                return Err(InventoryError::NoActiveCrafting);
            };
            crafting.taken_outputs.push(taken_stack.clone());
        }
        Ok(taken_stack)
    }

    fn begin_crafting(&mut self, recipe_id: u32, repetitions: u8) -> Result<()> {
        if self.session.crafting.is_some() {
            return Err(InventoryError::CraftingAlreadyActive);
        }
        if repetitions == 0 {
            return Err(InventoryError::InvalidCraftingRepetitions(repetitions));
        }
        let recipe = self
            .recipes
            .recipe(recipe_id)
            .ok_or(InventoryError::UnknownRecipe(recipe_id))?;
        if !recipe.fits_player_grid() {
            return Err(InventoryError::CraftingTransactionMismatch(
                "recipe does not fit the player's 2x2 crafting grid",
            ));
        }
        let expected_outputs = recipe
            .outputs_for(u16::from(repetitions))
            .map_err(map_crafting_error)?;
        let ingredients = recipe.ingredient_list();
        if ingredients.is_empty() {
            return Err(InventoryError::CraftingTransactionMismatch(
                "recipe has no ingredients",
            ));
        }
        let single_output = if expected_outputs.len() == 1 {
            Some(expected_outputs[0].clone())
        } else {
            None
        };
        self.session.crafting = Some(CraftingSession {
            repetitions,
            ingredients,
            expected_outputs,
            consumed_inputs: Vec::new(),
            taken_outputs: Vec::new(),
        });
        if let Some(output) = single_output {
            self.set_next_created_item(Some((output, false)))?;
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<()> {
        self.settle_created_item()?;
        let Some(crafting) = self.session.crafting.take() else {
            return Ok(());
        };
        match_consumed_ingredients(
            &crafting.consumed_inputs,
            &crafting.ingredients,
            crafting.repetitions,
        )?;
        if !stack_totals_match(&crafting.expected_outputs, &crafting.taken_outputs) {
            return Err(InventoryError::CraftingTransactionMismatch(
                "crafted outputs do not match recipe results",
            ));
        }
        Ok(())
    }

    fn remove_from_slot(
        &mut self,
        info: &ItemStackRequestSlotInfo,
        count: u8,
        count_as_output: bool,
    ) -> Result<ItemStack> {
        if count == 0 {
            return Err(InventoryError::ZeroCount);
        }
        if created_output_source(info)? {
            return self.take_created_item(count, count_as_output);
        }
        let address = Inventory::verify_slot(&self.state, self.request_id, info)?;
        let current = self.state.slots.get(address).stack().cloned().ok_or(
            InventoryError::InsufficientItems {
                available: 0,
                requested: count,
            },
        )?;
        if current.count() < count {
            return Err(InventoryError::InsufficientItems {
                available: current.count(),
                requested: count,
            });
        }
        let removed = current.with_count(count)?;
        let remaining = if current.count() == count {
            None
        } else {
            Some(current.with_count(current.count() - count)?)
        };
        self.state
            .set_slot(address, remaining, Some(self.request_id))?;
        self.touches
            .touch(info.container.container_id, info.slot_id, address);
        Ok(removed)
    }

    fn add_to_slot(
        &mut self,
        info: &ItemStackRequestSlotInfo,
        added: &ItemStack,
        count: u8,
    ) -> Result<()> {
        if count == 0 {
            return Err(InventoryError::ZeroCount);
        }
        let address = Inventory::verify_slot(&self.state, self.request_id, info)?;
        let existing = self.state.slots.get(address).stack().cloned();
        let combined = match existing.as_ref() {
            None => {
                let max = self.limits.max_stack_size(added.item_id());
                if count > max {
                    return Err(InventoryError::StackLimitExceeded {
                        max,
                        requested: u16::from(count),
                    });
                }
                added.with_count(count)?
            }
            Some(current) => {
                if !current.same_item(added) {
                    return Err(InventoryError::CannotStack {
                        destination_item_id: current.item_id(),
                        incoming_item_id: added.item_id(),
                    });
                }
                let total = u16::from(current.count()) + u16::from(count);
                let max = self.limits.max_stack_size(current.item_id());
                if total > u16::from(max) {
                    return Err(InventoryError::StackLimitExceeded {
                        max,
                        requested: total,
                    });
                }
                current.with_count(total as u8)?
            }
        };
        self.state
            .set_slot(address, Some(combined), Some(self.request_id))?;
        self.touches
            .touch(info.container.container_id, info.slot_id, address);
        Ok(())
    }

    fn process_action(&mut self, action: &ItemStackRequestAction) -> Result<()> {
        match action {
            ItemStackRequestAction::Take {
                count,
                source,
                destination,
            }
            | ItemStackRequestAction::Place {
                count,
                source,
                destination,
            } => {
                let removed = self.remove_from_slot(source, *count, true)?;
                self.add_to_slot(destination, &removed, *count)
            }
            ItemStackRequestAction::Swap { slot1, slot2 } => {
                let addr1 = Inventory::verify_slot(&self.state, self.request_id, slot1)?;
                let addr2 = Inventory::verify_slot(&self.state, self.request_id, slot2)?;
                let stack1 = self.state.slots.get(addr1).stack().cloned();
                let stack2 = self.state.slots.get(addr2).stack().cloned();
                self.state.set_slot(addr1, stack2, Some(self.request_id))?;
                self.state.set_slot(addr2, stack1, Some(self.request_id))?;
                self.touches
                    .touch(slot1.container.container_id, slot1.slot_id, addr1);
                self.touches
                    .touch(slot2.container.container_id, slot2.slot_id, addr2);
                Ok(())
            }
            ItemStackRequestAction::Drop {
                count,
                source,
                randomly,
            } => {
                let removed = self.remove_from_slot(source, *count, true)?;
                let max = self.limits.max_stack_size(removed.item_id());
                if removed.count() > max {
                    return Err(InventoryError::StackLimitExceeded {
                        max,
                        requested: u16::from(removed.count()),
                    });
                }
                self.events.push(InventoryEvent::Dropped {
                    stack: removed,
                    randomly: *randomly,
                });
                Ok(())
            }
            ItemStackRequestAction::Destroy { count, source } => {
                let removed = self.remove_from_slot(source, *count, true)?;
                if !self.creative_mode {
                    return Err(InventoryError::CreativeModeRequired);
                }
                self.events
                    .push(InventoryEvent::Destroyed { stack: removed });
                Ok(())
            }
            ItemStackRequestAction::CraftingConsumeInput { count, source } => {
                if self.session.crafting.is_none() {
                    return Err(InventoryError::NoActiveCrafting);
                }
                let virtual_source = created_output_source(source)?;
                let removed = self.remove_from_slot(source, *count, false)?;
                if !virtual_source {
                    let Some(crafting) = self.session.crafting.as_mut() else {
                        return Err(InventoryError::NoActiveCrafting);
                    };
                    crafting.consumed_inputs.push(removed);
                }
                Ok(())
            }
            ItemStackRequestAction::CraftingCreateSpecificResult { result_index } => {
                let output = {
                    let Some(crafting) = self.session.crafting.as_ref() else {
                        return Err(InventoryError::NoActiveCrafting);
                    };
                    crafting
                        .expected_outputs
                        .get(usize::from(*result_index))
                        .cloned()
                        .ok_or(InventoryError::InvalidCraftingResultIndex(*result_index))?
                };
                self.set_next_created_item(Some((output, false)))
            }
            ItemStackRequestAction::CraftRecipe {
                recipe_id,
                repetitions,
            } => self.begin_crafting(*recipe_id, *repetitions),
            ItemStackRequestAction::CraftRecipeAuto {
                recipe_id,
                repetitions,
                ..
            } => self.begin_crafting(*recipe_id, *repetitions),
            ItemStackRequestAction::CreativeCreate {
                creative_item_id, ..
            } => {
                let stack = self
                    .creative_catalog
                    .get(*creative_item_id)
                    .cloned()
                    .ok_or(InventoryError::UnknownCreativeItem(*creative_item_id))?;
                if !self.creative_mode {
                    return Err(InventoryError::CreativeModeRequired);
                }
                self.set_next_created_item(Some((stack, true)))
            }
            ItemStackRequestAction::DeprecatedCraftingResults { .. } => Ok(()),
            other => Err(InventoryError::UnsupportedAction {
                action_type: other.type_id(),
            }),
        }
    }
}

struct PackedInput {
    stack: ItemStack,
    count: u32,
}

fn match_consumed_ingredients(
    consumed: &[ItemStack],
    ingredients: &[Ingredient],
    repetitions: u8,
) -> Result<()> {
    if ingredients.is_empty() {
        return Err(InventoryError::CraftingTransactionMismatch(
            "recipe has no ingredients",
        ));
    }
    if consumed.is_empty() {
        return Err(InventoryError::CraftingTransactionMismatch(
            "no crafting inputs consumed",
        ));
    }
    let mut packed: Vec<PackedInput> = Vec::new();
    for stack in consumed {
        if let Some(existing) = packed
            .iter_mut()
            .find(|existing| existing.stack.same_item(stack))
        {
            existing.count += u32::from(stack.count());
        } else {
            packed.push(PackedInput {
                stack: stack.clone(),
                count: u32::from(stack.count()),
            });
        }
    }
    let mut accepted: Vec<Vec<usize>> = Vec::with_capacity(ingredients.len());
    let mut matched = vec![false; packed.len()];
    for ingredient in ingredients {
        let mut indices = Vec::new();
        for (index, item) in packed.iter().enumerate() {
            if ingredient.accepts(&item.stack) {
                matched[index] = true;
                indices.push(index);
            }
        }
        if indices.is_empty() {
            return Err(InventoryError::CraftingTransactionMismatch(
                "no consumed item satisfies recipe ingredient",
            ));
        }
        accepted.push(indices);
    }
    if matched.iter().any(|used| !used) {
        return Err(InventoryError::CraftingTransactionMismatch(
            "consumed item is not accepted by any recipe ingredient",
        ));
    }
    let mut order: Vec<usize> = (0..ingredients.len()).collect();
    order.sort_by_key(|&index| accepted[index].len());
    for index in order {
        let mut needed = u32::from(repetitions);
        for &item_index in &accepted[index] {
            if needed == 0 {
                break;
            }
            let taken = needed.min(packed[item_index].count);
            packed[item_index].count -= taken;
            needed -= taken;
        }
        if needed > 0 {
            return Err(InventoryError::CraftingTransactionMismatch(
                "not enough consumed items for recipe ingredient",
            ));
        }
    }
    if packed.iter().any(|item| item.count > 0) {
        return Err(InventoryError::CraftingTransactionMismatch(
            "not all consumed items were used by recipe",
        ));
    }
    Ok(())
}

fn grouped_stack_totals(stacks: &[ItemStack]) -> Vec<(&ItemStack, u32)> {
    let mut groups: Vec<(&ItemStack, u32)> = Vec::new();
    for stack in stacks {
        if let Some((_, total)) = groups
            .iter_mut()
            .find(|(sample, _)| sample.same_item(stack))
        {
            *total += u32::from(stack.count());
        } else {
            groups.push((stack, u32::from(stack.count())));
        }
    }
    groups
}

fn stack_totals_match(expected: &[ItemStack], actual: &[ItemStack]) -> bool {
    let expected_groups = grouped_stack_totals(expected);
    let actual_groups = grouped_stack_totals(actual);
    expected_groups.len() == actual_groups.len()
        && expected_groups
            .iter()
            .all(|(expected_stack, expected_total)| {
                actual_groups.iter().any(|(actual_stack, actual_total)| {
                    expected_stack.same_item(actual_stack) && expected_total == actual_total
                })
            })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bol_protocol::{
        ContainerUiId, FullContainerName, ITEM_STACK_RESPONSE_ERROR, ITEM_STACK_RESPONSE_OK,
        ItemStackRequest, ItemStackRequestAction, ItemStackRequestPacket, ItemStackRequestSlotInfo,
        ItemStackResponsePacket,
    };

    fn stack(item_id: u32, count: u8) -> ItemStack {
        ItemStack::new(item_id, 0, count, 0, Vec::new()).unwrap()
    }

    fn info(container: ContainerUiId, slot_id: u8, stack_id: i32) -> ItemStackRequestSlotInfo {
        ItemStackRequestSlotInfo {
            container: FullContainerName::new(container),
            slot_id,
            stack_id,
        }
    }

    fn request(request_id: i32, actions: Vec<ItemStackRequestAction>) -> ItemStackRequest {
        ItemStackRequest {
            request_id,
            actions,
            filter_strings: Vec::new(),
            filter_string_cause: 0,
        }
    }

    fn inventory_with_slot(kind: ContainerKind, index: usize, stack: ItemStack) -> Inventory {
        let mut inventory = Inventory::default();
        inventory.set_stack(kind, index, Some(stack)).unwrap();
        inventory
    }

    #[test]
    fn stack_limits_validate_and_override() {
        let mut limits = StackLimits::new(64).unwrap();
        limits.set_override(7, 16).unwrap();
        assert_eq!(limits.max_stack_size(1), 64);
        assert_eq!(limits.max_stack_size(7), 16);
        assert_eq!(StackLimits::new(0), Err(InventoryError::InvalidStackLimit));
        assert_eq!(
            limits.set_override(0, 1),
            Err(InventoryError::InvalidItemId)
        );
        assert_eq!(
            limits.set_override(8, 0),
            Err(InventoryError::InvalidStackLimit)
        );
    }

    #[test]
    fn protocol_stack_conversion_roundtrips() {
        let domain = ItemStack::new(5, 2, 3, 10, vec![0xAA, 0xBB]).unwrap();
        let wire = domain.to_wire();
        assert_eq!(wire.id, 5);
        assert_eq!(ItemStack::from_wire(wire.clone()).unwrap(), Some(domain));
        assert_eq!(
            ItemStack::from_wire(bol_protocol::ItemStack::null()).unwrap(),
            None
        );
        let noncanonical = bol_protocol::ItemStack {
            id: 0,
            count: 1,
            ..bol_protocol::ItemStack::null()
        };
        assert_eq!(
            ItemStack::from_wire(noncanonical),
            Err(InventoryError::InvalidStackPayload(
                "non-canonical null stack"
            ))
        );
        assert_eq!(
            ItemStack::new(0, 0, 1, 0, Vec::new()),
            Err(InventoryError::InvalidItemId)
        );
        assert_eq!(
            ItemStack::new(1, 0, 0, 0, Vec::new()),
            Err(InventoryError::ZeroCount)
        );
        assert_eq!(
            ItemStack::new(1, 0, 1, 0, vec![0; MAX_ITEM_EXTRA_DATA_BYTES + 1]),
            Err(InventoryError::ExtraDataTooLarge)
        );
    }

    #[test]
    fn take_place_in_one_request_tracks_new_stack_ids() {
        let mut inventory = inventory_with_slot(ContainerKind::Inventory, 0, stack(5, 10));
        let source = info(ContainerUiId::INVENTORY, 0, 1);
        let dest = info(ContainerUiId::INVENTORY, 1, 0);
        let req = request(
            -1,
            vec![
                ItemStackRequestAction::Take {
                    count: 3,
                    source,
                    destination: dest,
                },
                ItemStackRequestAction::Place {
                    count: 2,
                    source: info(ContainerUiId::INVENTORY, 1, -1),
                    destination: info(ContainerUiId::INVENTORY, 0, -1),
                },
            ],
        );
        let outcome = inventory.execute_request(&req).unwrap();
        assert_eq!(outcome.response.result, ITEM_STACK_RESPONSE_OK);
        assert_eq!(outcome.events, Vec::new());
        assert_eq!(
            inventory
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            9
        );
        assert_eq!(
            inventory
                .slot(ContainerKind::Inventory, 1)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            1
        );

        let containers = &outcome.response.containers;
        assert_eq!(containers.len(), 1);
        assert_eq!(
            containers[0].container,
            FullContainerName::new(ContainerUiId::INVENTORY)
        );
        assert_eq!(containers[0].slots.len(), 2);
        assert_eq!(containers[0].slots[0].slot, 0);
        assert_eq!(containers[0].slots[0].count, 9);
        assert_eq!(containers[0].slots[1].slot, 1);
        assert_eq!(containers[0].slots[1].count, 1);
        let id0 = containers[0].slots[0].item_stack_id;
        let id1 = containers[0].slots[1].item_stack_id;
        assert!(id0 > 0 && id1 > 0 && id0 != id1);
        assert_eq!(
            inventory
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .stack_id(),
            id0
        );
        assert_eq!(
            inventory
                .slot(ContainerKind::Inventory, 1)
                .unwrap()
                .stack_id(),
            id1
        );
    }

    #[test]
    fn stale_stack_id_is_rejected_without_mutation() {
        let mut inventory = inventory_with_slot(ContainerKind::Inventory, 0, stack(5, 10));
        let old_id = inventory
            .slot(ContainerKind::Inventory, 0)
            .unwrap()
            .stack_id();
        let req = request(
            -1,
            vec![ItemStackRequestAction::Drop {
                count: 1,
                source: info(ContainerUiId::INVENTORY, 0, old_id),
                randomly: false,
            }],
        );
        let outcome = inventory.execute_request(&req).unwrap();
        let new_id = outcome.response.containers[0].slots[0].item_stack_id;
        assert_ne!(new_id, old_id);

        let stale = request(
            -3,
            vec![ItemStackRequestAction::Destroy {
                count: 1,
                source: info(ContainerUiId::INVENTORY, 0, old_id),
            }],
        );
        assert_eq!(
            inventory.execute_request(&stale),
            Err(InventoryError::StaleStackId {
                container_id: ContainerUiId::INVENTORY,
                slot_id: 0,
                provided_stack_id: old_id,
                actual_stack_id: new_id,
            })
        );
        assert_eq!(
            inventory
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            9
        );
    }

    #[test]
    fn request_id_cannot_be_reused_as_unmodified_slot_reference() {
        let mut inventory = inventory_with_slot(ContainerKind::Inventory, 0, stack(5, 10));
        let first = request(
            -1,
            vec![ItemStackRequestAction::Take {
                count: 1,
                source: info(ContainerUiId::INVENTORY, 0, 1),
                destination: info(ContainerUiId::INVENTORY, 1, 0),
            }],
        );
        inventory.execute_request(&first).unwrap();
        let reused = request(
            -1,
            vec![ItemStackRequestAction::Drop {
                count: 1,
                source: info(ContainerUiId::INVENTORY, 0, -1),
                randomly: false,
            }],
        );
        assert!(matches!(
            inventory.execute_request(&reused),
            Err(InventoryError::StaleStackId { .. })
        ));
    }

    #[test]
    fn swap_nonstackable_and_limit_errors_roll_back_entire_request() {
        let mut inventory = Inventory::default();
        inventory
            .set_stack(ContainerKind::Inventory, 0, Some(stack(5, 10)))
            .unwrap();
        inventory
            .set_stack(ContainerKind::Inventory, 1, Some(stack(6, 2)))
            .unwrap();
        let id0 = inventory
            .slot(ContainerKind::Inventory, 0)
            .unwrap()
            .stack_id();
        let id1 = inventory
            .slot(ContainerKind::Inventory, 1)
            .unwrap()
            .stack_id();
        let swap = request(
            -1,
            vec![ItemStackRequestAction::Swap {
                slot1: info(ContainerUiId::INVENTORY, 0, id0),
                slot2: info(ContainerUiId::INVENTORY, 1, id1),
            }],
        );
        let outcome = inventory.execute_request(&swap).unwrap();
        assert_eq!(outcome.response.containers[0].slots.len(), 2);
        assert_eq!(outcome.response.containers[0].slots[0].count, 2);
        assert_eq!(outcome.response.containers[0].slots[1].count, 10);

        let new_id0 = inventory
            .slot(ContainerKind::Inventory, 0)
            .unwrap()
            .stack_id();
        let new_id1 = inventory
            .slot(ContainerKind::Inventory, 1)
            .unwrap()
            .stack_id();
        // Move 10 of item 5 onto item 6 fails after staging source removal.
        let cannot_stack = request(
            -3,
            vec![ItemStackRequestAction::Take {
                count: 10,
                source: info(ContainerUiId::INVENTORY, 1, new_id1),
                destination: info(ContainerUiId::INVENTORY, 0, new_id0),
            }],
        );
        assert_eq!(
            inventory.execute_request(&cannot_stack),
            Err(InventoryError::CannotStack {
                destination_item_id: 6,
                incoming_item_id: 5,
            })
        );
        assert_eq!(
            inventory
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .stack()
                .unwrap()
                .item_id(),
            6
        );
        assert_eq!(
            inventory
                .slot(ContainerKind::Inventory, 1)
                .unwrap()
                .stack()
                .unwrap()
                .item_id(),
            5
        );

        // Split 10 -> 5+5 then move the split back in the same request.
        let overflow = request(
            -5,
            vec![
                ItemStackRequestAction::Take {
                    count: 5,
                    source: info(ContainerUiId::INVENTORY, 1, new_id1),
                    destination: info(ContainerUiId::INVENTORY, 2, 0),
                },
                ItemStackRequestAction::Place {
                    count: 5,
                    source: info(ContainerUiId::INVENTORY, 2, -5),
                    destination: info(ContainerUiId::INVENTORY, 1, -5),
                },
            ],
        );
        // 5 + 5 = 10 <= 64, so this is valid and moves the split back.
        let outcome = inventory.execute_request(&overflow).unwrap();
        assert_eq!(outcome.response.containers[0].slots[0].count, 10);
        assert_eq!(outcome.response.containers[0].slots[1].count, 0);

        let mut limited = Inventory::new(StackLimits::new(10).unwrap());
        limited
            .set_stack(ContainerKind::Inventory, 0, Some(stack(5, 5)))
            .unwrap();
        limited
            .set_stack(ContainerKind::Inventory, 1, Some(stack(5, 8)))
            .unwrap();
        let id0 = limited
            .slot(ContainerKind::Inventory, 0)
            .unwrap()
            .stack_id();
        let id1 = limited
            .slot(ContainerKind::Inventory, 1)
            .unwrap()
            .stack_id();
        let overflow = request(
            -7,
            vec![ItemStackRequestAction::Take {
                count: 3,
                source: info(ContainerUiId::INVENTORY, 0, id0),
                destination: info(ContainerUiId::INVENTORY, 1, id1),
            }],
        );
        assert_eq!(
            limited.execute_request(&overflow),
            Err(InventoryError::StackLimitExceeded {
                max: 10,
                requested: 11,
            })
        );
        assert_eq!(
            limited
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            5
        );
        assert_eq!(
            limited
                .slot(ContainerKind::Inventory, 1)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            8
        );
    }

    #[test]
    fn drop_destroy_events_commit_atomically() {
        let mut inventory = inventory_with_slot(ContainerKind::Inventory, 0, stack(5, 10));
        inventory.set_creative_mode(true);
        let id = inventory
            .slot(ContainerKind::Inventory, 0)
            .unwrap()
            .stack_id();
        let failing = request(
            -1,
            vec![
                ItemStackRequestAction::Drop {
                    count: 2,
                    source: info(ContainerUiId::INVENTORY, 0, id),
                    randomly: true,
                },
                ItemStackRequestAction::Destroy {
                    count: 20,
                    source: info(ContainerUiId::INVENTORY, 0, -1),
                },
            ],
        );
        assert_eq!(
            inventory.execute_request(&failing),
            Err(InventoryError::InsufficientItems {
                available: 8,
                requested: 20,
            })
        );
        assert_eq!(
            inventory
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            10
        );

        let valid = request(
            -3,
            vec![
                ItemStackRequestAction::Drop {
                    count: 2,
                    source: info(ContainerUiId::INVENTORY, 0, id),
                    randomly: true,
                },
                ItemStackRequestAction::Destroy {
                    count: 3,
                    source: info(ContainerUiId::INVENTORY, 0, -3),
                },
            ],
        );
        let outcome = inventory.execute_request(&valid).unwrap();
        assert_eq!(
            inventory
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            5
        );
        assert_eq!(outcome.events.len(), 2);
        assert!(matches!(
            &outcome.events[0],
            InventoryEvent::Dropped { stack, randomly: true } if stack.count() == 2 && stack.item_id() == 5
        ));
        assert!(matches!(
            &outcome.events[1],
            InventoryEvent::Destroyed { stack } if stack.count() == 3 && stack.item_id() == 5
        ));
    }

    #[test]
    fn container_aliases_and_ui_offsets_map_to_physical_slots() {
        let mut inventory = inventory_with_slot(ContainerKind::Inventory, 2, stack(5, 4));
        let id = inventory
            .slot(ContainerKind::Inventory, 2)
            .unwrap()
            .stack_id();
        let hotbar = request(
            -1,
            vec![ItemStackRequestAction::Take {
                count: 1,
                source: info(ContainerUiId::HOTBAR, 2, id),
                destination: info(ContainerUiId::OFFHAND, 9, 0),
            }],
        );
        let outcome = inventory.execute_request(&hotbar).unwrap();
        assert_eq!(
            inventory
                .slot(ContainerKind::Offhand, 0)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            1
        );
        assert_eq!(outcome.response.containers.len(), 2);
        assert_eq!(
            outcome.response.containers[0].container.container_id,
            ContainerUiId::HOTBAR
        );
        assert_eq!(
            outcome.response.containers[1].container.container_id,
            ContainerUiId::OFFHAND
        );
        assert_eq!(outcome.response.containers[1].slots[0].slot, 9);

        let offhand_id = inventory
            .slot(ContainerKind::Offhand, 0)
            .unwrap()
            .stack_id();
        let cursor = request(
            -3,
            vec![ItemStackRequestAction::Place {
                count: 1,
                source: info(ContainerUiId::OFFHAND, 0, offhand_id),
                destination: info(ContainerUiId::CURSOR, 0, 0),
            }],
        );
        inventory.execute_request(&cursor).unwrap();
        assert_eq!(
            inventory
                .slot(ContainerKind::Cursor, 0)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            1
        );

        let cursor_id = inventory.slot(ContainerKind::Cursor, 0).unwrap().stack_id();
        let crafting = request(
            -5,
            vec![ItemStackRequestAction::Take {
                count: 1,
                source: info(ContainerUiId::CURSOR, 0, cursor_id),
                destination: info(ContainerUiId::CRAFTING_INPUT, 28, 0),
            }],
        );
        inventory.execute_request(&crafting).unwrap();
        assert_eq!(
            inventory
                .slot(ContainerKind::CraftingInput, 0)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            1
        );

        let bad_cursor = request(
            -7,
            vec![ItemStackRequestAction::Drop {
                count: 1,
                source: info(ContainerUiId::CURSOR, 1, 0),
                randomly: false,
            }],
        );
        assert_eq!(
            inventory.execute_request(&bad_cursor),
            Err(InventoryError::InvalidSlot {
                container_id: ContainerUiId::CURSOR,
                slot_id: 1,
            })
        );
        let bad_crafting = request(
            -9,
            vec![ItemStackRequestAction::Drop {
                count: 1,
                source: info(ContainerUiId::CRAFTING_INPUT, 27, 0),
                randomly: false,
            }],
        );
        assert_eq!(
            inventory.execute_request(&bad_crafting),
            Err(InventoryError::InvalidSlot {
                container_id: ContainerUiId::CRAFTING_INPUT,
                slot_id: 27,
            })
        );
        let unsupported = request(
            -11,
            vec![ItemStackRequestAction::Drop {
                count: 1,
                source: info(ContainerUiId::BARREL, 0, 0),
                randomly: false,
            }],
        );
        assert_eq!(
            inventory.execute_request(&unsupported),
            Err(InventoryError::UnsupportedContainer {
                container_id: ContainerUiId::BARREL,
            })
        );
        let dynamic = request(
            -13,
            vec![ItemStackRequestAction::Drop {
                count: 1,
                source: ItemStackRequestSlotInfo {
                    container: FullContainerName::with_dynamic(ContainerUiId::DYNAMIC, Some(1)),
                    slot_id: 0,
                    stack_id: 0,
                },
                randomly: false,
            }],
        );
        assert_eq!(
            inventory.execute_request(&dynamic),
            Err(InventoryError::UnsupportedContainer {
                container_id: ContainerUiId::DYNAMIC,
            })
        );
    }

    #[test]
    fn unsupported_actions_and_invalid_ids_are_rejected() {
        let mut inventory = inventory_with_slot(ContainerKind::Inventory, 0, stack(5, 10));
        let id = inventory
            .slot(ContainerKind::Inventory, 0)
            .unwrap()
            .stack_id();
        let unsupported = request(
            -1,
            vec![
                ItemStackRequestAction::Take {
                    count: 1,
                    source: info(ContainerUiId::INVENTORY, 0, id),
                    destination: info(ContainerUiId::INVENTORY, 1, 0),
                },
                ItemStackRequestAction::BeaconPayment {
                    primary_effect_id: 1,
                    secondary_effect_id: 2,
                },
            ],
        );
        assert_eq!(
            inventory.execute_request(&unsupported),
            Err(InventoryError::UnsupportedAction { action_type: 10 })
        );
        assert_eq!(
            inventory
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            10
        );
        assert!(
            inventory
                .slot(ContainerKind::Inventory, 1)
                .unwrap()
                .is_empty()
        );

        for bad_id in [0, 1, -2, i32::MIN] {
            let bad = request(bad_id, Vec::new());
            assert_eq!(
                inventory.execute_request(&bad),
                Err(InventoryError::InvalidRequestId(bad_id))
            );
        }
        let empty = request(-1, Vec::new());
        let outcome = inventory.execute_request(&empty).unwrap();
        assert_eq!(outcome.response.result, ITEM_STACK_RESPONSE_OK);
        assert!(outcome.response.containers.is_empty());
    }

    #[test]
    fn packet_execution_returns_per_request_results_and_enforces_limits() {
        let mut inventory = inventory_with_slot(ContainerKind::Inventory, 0, stack(5, 10));
        let id = inventory
            .slot(ContainerKind::Inventory, 0)
            .unwrap()
            .stack_id();
        let valid = request(
            -1,
            vec![ItemStackRequestAction::Drop {
                count: 2,
                source: info(ContainerUiId::INVENTORY, 0, id),
                randomly: false,
            }],
        );
        let invalid = request(
            -3,
            vec![ItemStackRequestAction::Destroy {
                count: 1,
                source: info(ContainerUiId::INVENTORY, 0, id),
            }],
        );
        let packet = ItemStackRequestPacket {
            requests: vec![valid, invalid],
        };
        let outcome = inventory.execute_packet(&packet).unwrap();
        assert_eq!(outcome.response.responses.len(), 2);
        assert_eq!(outcome.response.responses[0].result, ITEM_STACK_RESPONSE_OK);
        assert_eq!(
            outcome.response.responses[1].result,
            ITEM_STACK_RESPONSE_ERROR
        );
        assert_eq!(outcome.events.len(), 1);
        assert_eq!(
            inventory
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            8
        );

        let too_many = ItemStackRequestPacket {
            requests: vec![request(-1, Vec::new()); MAX_PACKET_REQUESTS + 1],
        };
        assert_eq!(
            inventory.execute_packet(&too_many),
            Err(InventoryError::TooManyRequests(MAX_PACKET_REQUESTS + 1))
        );

        let too_many_actions = ItemStackRequestPacket {
            requests: vec![request(
                -1,
                vec![ItemStackRequestAction::LabTableCombine; 61],
            )],
        };
        assert_eq!(
            inventory.execute_packet(&too_many_actions),
            Err(InventoryError::TooManyActions(61))
        );
    }

    #[test]
    fn response_groups_dedup_slots_and_roundtrips_over_protocol() {
        let mut inventory = Inventory::default();
        inventory.set_creative_mode(true);
        inventory
            .set_stack(ContainerKind::Inventory, 0, Some(stack(5, 10)))
            .unwrap();
        inventory
            .set_stack(
                ContainerKind::Armor,
                1,
                Some(ItemStack::new(9, 1, 1, 0, vec![0xAA]).unwrap()),
            )
            .unwrap();
        let inv_id = inventory
            .slot(ContainerKind::Inventory, 0)
            .unwrap()
            .stack_id();
        let armor_id = inventory.slot(ContainerKind::Armor, 1).unwrap().stack_id();
        let req = request(
            -9,
            vec![
                ItemStackRequestAction::Drop {
                    count: 1,
                    source: info(ContainerUiId::INVENTORY, 0, inv_id),
                    randomly: false,
                },
                ItemStackRequestAction::Destroy {
                    count: 1,
                    source: info(ContainerUiId::INVENTORY, 0, -9),
                },
                ItemStackRequestAction::Drop {
                    count: 1,
                    source: info(ContainerUiId::ARMOR, 1, armor_id),
                    randomly: false,
                },
            ],
        );
        let packet = ItemStackRequestPacket {
            requests: vec![req],
        };
        let wire_request = packet.encode().unwrap();
        let decoded = ItemStackRequestPacket::decode(&wire_request).unwrap();
        let outcome = inventory.execute_packet(&decoded).unwrap();
        assert_eq!(outcome.response.responses[0].containers.len(), 2);
        assert_eq!(
            outcome.response.responses[0].containers[0]
                .container
                .container_id,
            ContainerUiId::INVENTORY
        );
        assert_eq!(outcome.response.responses[0].containers[0].slots.len(), 1);
        assert_eq!(
            outcome.response.responses[0].containers[0].slots[0].count,
            8
        );
        assert_eq!(outcome.response.responses.len(), 1);

        let wire_response = outcome.response.encode().unwrap();
        let decoded_response = ItemStackResponsePacket::decode(&wire_response).unwrap();
        assert_eq!(decoded_response, outcome.response);

        let wrappers = inventory.wrappers(ContainerKind::Inventory);
        assert_eq!(
            wrappers[0].stack_id,
            outcome.response.responses[0].containers[0].slots[0].item_stack_id
        );
        assert_eq!(
            ItemStack::from_wire(wrappers[0].stack.clone())
                .unwrap()
                .unwrap()
                .count(),
            8
        );
        assert!(wrappers[1].stack.is_null());
        assert_eq!(wrappers[1].stack_id, 0);
    }

    #[test]
    fn direct_set_stack_validates_bounds_and_limits() {
        let mut inventory = Inventory::default();
        assert_eq!(
            inventory.set_stack(ContainerKind::Cursor, 1, None),
            Err(InventoryError::SlotIndexOutOfBounds {
                kind: ContainerKind::Cursor,
                index: 1,
                len: 1,
            })
        );
        assert_eq!(
            inventory.set_stack(ContainerKind::Inventory, 0, Some(stack(5, 65))),
            Err(InventoryError::StackLimitExceeded {
                max: 64,
                requested: 65,
            })
        );
        inventory
            .set_stack(ContainerKind::Inventory, 0, Some(stack(5, 1)))
            .unwrap();
        let first_id = inventory
            .slot(ContainerKind::Inventory, 0)
            .unwrap()
            .stack_id();
        assert!(first_id > 0);
        inventory
            .set_stack(ContainerKind::Inventory, 0, None)
            .unwrap();
        let empty = inventory.slot(ContainerKind::Inventory, 0).unwrap();
        assert!(empty.is_empty());
        assert_eq!(empty.stack_id(), 0);
        inventory
            .set_stack(ContainerKind::Inventory, 0, Some(stack(5, 1)))
            .unwrap();
        let second_id = inventory
            .slot(ContainerKind::Inventory, 0)
            .unwrap()
            .stack_id();
        assert_ne!(first_id, second_id);
    }
    fn shaped_grid_recipe(
        ingredient_id: u32,
        output: ItemStack,
    ) -> crate::crafting::CraftingRecipe {
        crate::crafting::CraftingRecipe::Shaped {
            width: 1,
            height: 1,
            pattern: vec![vec![Some(Ingredient::Exact {
                item_id: ingredient_id,
                meta: 0,
            })]],
            outputs: vec![output],
            block: "crafting_table".to_owned(),
            priority: 50,
            symmetric: true,
        }
    }

    fn created_output_info(stack_id: i32) -> ItemStackRequestSlotInfo {
        info(
            ContainerUiId::CREATED_OUTPUT,
            CREATED_OUTPUT_UI_SLOT,
            stack_id,
        )
    }

    #[test]
    fn noncreative_destroy_is_rejected_and_creative_destroy_emits_event() {
        let mut inventory = inventory_with_slot(ContainerKind::Inventory, 0, stack(5, 5));
        let id = inventory
            .slot(ContainerKind::Inventory, 0)
            .unwrap()
            .stack_id();
        let destroy = request(
            -1,
            vec![ItemStackRequestAction::Destroy {
                count: 1,
                source: info(ContainerUiId::INVENTORY, 0, id),
            }],
        );
        assert_eq!(
            inventory.execute_request(&destroy),
            Err(InventoryError::CreativeModeRequired)
        );
        let slot = inventory.slot(ContainerKind::Inventory, 0).unwrap();
        assert_eq!(slot.stack().unwrap().count(), 5);
        assert_eq!(slot.stack_id(), id);

        inventory.set_creative_mode(true);
        assert!(inventory.creative_mode());
        let outcome = inventory.execute_request(&destroy).unwrap();
        assert_eq!(
            inventory
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            4
        );
        assert!(matches!(
            outcome.events.as_slice(),
            [InventoryEvent::Destroyed { stack }] if stack.item_id() == 5 && stack.count() == 1
        ));
    }

    #[test]
    fn creative_create_uses_virtual_output_and_respects_gating() {
        let content = bol_protocol::CreativeContent {
            entries: vec![
                bol_protocol::CreativeContentEntry {
                    entry_id: 7,
                    item: bol_protocol::ItemStack {
                        id: 5,
                        count: 16,
                        meta: 2,
                        block_runtime_id: 0,
                        raw_extra_data: vec![0xAA, 0xBB],
                    },
                },
                bol_protocol::CreativeContentEntry {
                    entry_id: 8,
                    item: bol_protocol::ItemStack {
                        id: 6,
                        count: 1,
                        meta: 0,
                        block_runtime_id: 0,
                        raw_extra_data: Vec::new(),
                    },
                },
            ],
        };
        let catalog = CreativeCatalog::from_content(&content, &StackLimits::default()).unwrap();
        let mut inventory = Inventory::default();
        inventory.set_creative_catalog(catalog);
        assert_eq!(inventory.creative_catalog().len(), 2);
        assert_eq!(inventory.creative_catalog().get(7).unwrap().item_id(), 5);

        let create = request(
            -1,
            vec![
                ItemStackRequestAction::CreativeCreate {
                    creative_item_id: 7,
                    repetitions: 1,
                },
                ItemStackRequestAction::Take {
                    count: 4,
                    source: created_output_info(0),
                    destination: info(ContainerUiId::INVENTORY, 0, 0),
                },
            ],
        );
        assert_eq!(
            inventory.execute_request(&create),
            Err(InventoryError::CreativeModeRequired)
        );
        assert!(
            inventory
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .is_empty()
        );

        inventory.set_creative_mode(true);
        let unknown = request(
            -3,
            vec![ItemStackRequestAction::CreativeCreate {
                creative_item_id: 99,
                repetitions: 1,
            }],
        );
        assert_eq!(
            inventory.execute_request(&unknown),
            Err(InventoryError::UnknownCreativeItem(99))
        );

        let untaken = request(
            -5,
            vec![ItemStackRequestAction::CreativeCreate {
                creative_item_id: 7,
                repetitions: 1,
            }],
        );
        assert_eq!(
            inventory.execute_request(&untaken),
            Err(InventoryError::CreatedItemRemaining { remaining: 16 })
        );

        let replaced = request(
            -7,
            vec![
                ItemStackRequestAction::CreativeCreate {
                    creative_item_id: 7,
                    repetitions: 1,
                },
                ItemStackRequestAction::CreativeCreate {
                    creative_item_id: 8,
                    repetitions: 1,
                },
            ],
        );
        assert_eq!(
            inventory.execute_request(&replaced),
            Err(InventoryError::CreatedItemRemaining { remaining: 16 })
        );

        let bad_slot = request(
            -9,
            vec![
                ItemStackRequestAction::CreativeCreate {
                    creative_item_id: 7,
                    repetitions: 1,
                },
                ItemStackRequestAction::Take {
                    count: 1,
                    source: info(ContainerUiId::CREATED_OUTPUT, 49, 0),
                    destination: info(ContainerUiId::INVENTORY, 0, 0),
                },
            ],
        );
        assert_eq!(
            inventory.execute_request(&bad_slot),
            Err(InventoryError::InvalidSlot {
                container_id: ContainerUiId::CREATED_OUTPUT,
                slot_id: 49,
            })
        );

        let dynamic = request(
            -11,
            vec![
                ItemStackRequestAction::CreativeCreate {
                    creative_item_id: 7,
                    repetitions: 1,
                },
                ItemStackRequestAction::Take {
                    count: 1,
                    source: ItemStackRequestSlotInfo {
                        container: FullContainerName::with_dynamic(
                            ContainerUiId::CREATED_OUTPUT,
                            Some(1),
                        ),
                        slot_id: CREATED_OUTPUT_UI_SLOT,
                        stack_id: 0,
                    },
                    destination: info(ContainerUiId::INVENTORY, 0, 0),
                },
            ],
        );
        assert_eq!(
            inventory.execute_request(&dynamic),
            Err(InventoryError::UnsupportedContainer {
                container_id: ContainerUiId::CREATED_OUTPUT,
            })
        );

        let happy = request(
            -13,
            vec![
                ItemStackRequestAction::CreativeCreate {
                    creative_item_id: 7,
                    repetitions: 99,
                },
                ItemStackRequestAction::Take {
                    count: 4,
                    source: created_output_info(0),
                    destination: info(ContainerUiId::INVENTORY, 0, 0),
                },
                ItemStackRequestAction::Take {
                    count: 2,
                    source: created_output_info(12345),
                    destination: info(ContainerUiId::INVENTORY, 1, 0),
                },
            ],
        );
        let outcome = inventory.execute_request(&happy).unwrap();
        assert_eq!(outcome.response.result, ITEM_STACK_RESPONSE_OK);
        assert!(outcome.events.is_empty());
        let slot0 = inventory.slot(ContainerKind::Inventory, 0).unwrap();
        let slot1 = inventory.slot(ContainerKind::Inventory, 1).unwrap();
        assert_eq!(slot0.stack().unwrap().count(), 4);
        assert_eq!(slot0.stack().unwrap().meta(), 2);
        assert_eq!(slot0.stack().unwrap().extra_data(), &[0xAA, 0xBB]);
        assert_eq!(slot1.stack().unwrap().count(), 2);
        assert_eq!(outcome.response.containers.len(), 1);
        assert_eq!(
            outcome.response.containers[0].container.container_id,
            ContainerUiId::INVENTORY
        );
        assert_eq!(outcome.response.containers[0].slots.len(), 2);
    }

    #[test]
    fn craft_recipe_request_consumes_inputs_and_takes_output() {
        let mut book = RecipeBook::new();
        book.register(0, shaped_grid_recipe(5, stack(9, 1)))
            .unwrap();
        let mut inventory = Inventory::default();
        inventory.set_recipes(book);
        inventory
            .set_stack(ContainerKind::CraftingInput, 0, Some(stack(5, 3)))
            .unwrap();
        assert_eq!(inventory.recipes().len(), 1);
        let input_id = inventory
            .slot(ContainerKind::CraftingInput, 0)
            .unwrap()
            .stack_id();
        let req = request(
            -1,
            vec![
                ItemStackRequestAction::CraftRecipe {
                    recipe_id: 0,
                    repetitions: 2,
                },
                ItemStackRequestAction::CraftingConsumeInput {
                    count: 2,
                    source: info(ContainerUiId::CRAFTING_INPUT, 28, input_id),
                },
                ItemStackRequestAction::Take {
                    count: 2,
                    source: created_output_info(0),
                    destination: info(ContainerUiId::INVENTORY, 0, 0),
                },
            ],
        );
        let outcome = inventory.execute_request(&req).unwrap();
        assert_eq!(outcome.response.result, ITEM_STACK_RESPONSE_OK);
        assert_eq!(
            inventory
                .slot(ContainerKind::CraftingInput, 0)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            1
        );
        assert_eq!(
            inventory
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            2
        );
        assert_eq!(
            inventory
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .stack()
                .unwrap()
                .item_id(),
            9
        );
        let container_ids: Vec<ContainerUiId> = outcome
            .response
            .containers
            .iter()
            .map(|container| container.container.container_id)
            .collect();
        assert_eq!(
            container_ids,
            vec![ContainerUiId::CRAFTING_INPUT, ContainerUiId::INVENTORY]
        );
        assert!(outcome.events.is_empty());

        let mut auto_inventory = Inventory::default();
        let mut auto_book = RecipeBook::new();
        auto_book
            .register(4, shaped_grid_recipe(5, stack(9, 1)))
            .unwrap();
        auto_inventory.set_recipes(auto_book);
        auto_inventory
            .set_stack(ContainerKind::CraftingInput, 0, Some(stack(5, 1)))
            .unwrap();
        let auto_input_id = auto_inventory
            .slot(ContainerKind::CraftingInput, 0)
            .unwrap()
            .stack_id();
        let auto_req = request(
            -3,
            vec![
                ItemStackRequestAction::CraftRecipeAuto {
                    recipe_id: 4,
                    repetitions: 1,
                    repetitions2: 99,
                    ingredients: Vec::new(),
                },
                ItemStackRequestAction::CraftingConsumeInput {
                    count: 1,
                    source: info(ContainerUiId::CRAFTING_INPUT, 28, auto_input_id),
                },
                ItemStackRequestAction::Take {
                    count: 1,
                    source: created_output_info(0),
                    destination: info(ContainerUiId::INVENTORY, 0, 0),
                },
            ],
        );
        auto_inventory.execute_request(&auto_req).unwrap();
        assert!(
            auto_inventory
                .slot(ContainerKind::CraftingInput, 0)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            auto_inventory
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            1
        );
    }

    #[test]
    fn crafting_multi_output_uses_specific_result_and_scales_repetitions() {
        let mut book = RecipeBook::new();
        book.register(
            7,
            crate::crafting::CraftingRecipe::Shaped {
                width: 1,
                height: 1,
                pattern: vec![vec![Some(Ingredient::Exact {
                    item_id: 5,
                    meta: 0,
                })]],
                outputs: vec![stack(9, 1), stack(10, 1)],
                block: "crafting_table".to_owned(),
                priority: 50,
                symmetric: true,
            },
        )
        .unwrap();
        let mut inventory = Inventory::default();
        inventory.set_recipes(book);
        inventory
            .set_stack(ContainerKind::CraftingInput, 0, Some(stack(5, 4)))
            .unwrap();
        let input_id = inventory
            .slot(ContainerKind::CraftingInput, 0)
            .unwrap()
            .stack_id();
        let req = request(
            -1,
            vec![
                ItemStackRequestAction::CraftRecipe {
                    recipe_id: 7,
                    repetitions: 2,
                },
                ItemStackRequestAction::CraftingConsumeInput {
                    count: 2,
                    source: info(ContainerUiId::CRAFTING_INPUT, 28, input_id),
                },
                ItemStackRequestAction::CraftingCreateSpecificResult { result_index: 0 },
                ItemStackRequestAction::Take {
                    count: 2,
                    source: created_output_info(0),
                    destination: info(ContainerUiId::INVENTORY, 0, 0),
                },
                ItemStackRequestAction::CraftingCreateSpecificResult { result_index: 1 },
                ItemStackRequestAction::Take {
                    count: 2,
                    source: created_output_info(0),
                    destination: info(ContainerUiId::INVENTORY, 1, 0),
                },
            ],
        );
        let outcome = inventory.execute_request(&req).unwrap();
        assert_eq!(
            inventory
                .slot(ContainerKind::CraftingInput, 0)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            2
        );
        let out0 = inventory.slot(ContainerKind::Inventory, 0).unwrap();
        let out1 = inventory.slot(ContainerKind::Inventory, 1).unwrap();
        assert_eq!(out0.stack().unwrap().item_id(), 9);
        assert_eq!(out0.stack().unwrap().count(), 2);
        assert_eq!(out1.stack().unwrap().item_id(), 10);
        assert_eq!(out1.stack().unwrap().count(), 2);
        assert_eq!(outcome.response.containers.len(), 2);
        assert_eq!(
            outcome.response.containers[0].container.container_id,
            ContainerUiId::CRAFTING_INPUT
        );
        assert_eq!(
            outcome.response.containers[1].container.container_id,
            ContainerUiId::INVENTORY
        );
        assert_eq!(outcome.response.containers[1].slots.len(), 2);
    }

    #[test]
    fn craft_recipe_rejects_recipes_larger_than_player_grid() {
        let mut book = RecipeBook::new();
        book.register(
            10,
            crate::crafting::CraftingRecipe::Shaped {
                width: 3,
                height: 3,
                pattern: vec![
                    vec![
                        Some(Ingredient::Exact {
                            item_id: 5,
                            meta: 0
                        });
                        3
                    ];
                    3
                ],
                outputs: vec![stack(9, 1)],
                block: "crafting_table".to_owned(),
                priority: 50,
                symmetric: true,
            },
        )
        .unwrap();
        book.register(
            11,
            crate::crafting::CraftingRecipe::Shapeless {
                ingredients: vec![
                    Ingredient::Exact {
                        item_id: 5,
                        meta: 0
                    };
                    5
                ],
                outputs: vec![stack(9, 1)],
                block: "crafting_table".to_owned(),
                priority: 50,
            },
        )
        .unwrap();
        let mut inventory = Inventory::default();
        inventory.set_recipes(book);
        inventory
            .set_stack(ContainerKind::CraftingInput, 0, Some(stack(5, 1)))
            .unwrap();
        assert_eq!(
            inventory.execute_request(&request(
                -1,
                vec![ItemStackRequestAction::CraftRecipe {
                    recipe_id: 10,
                    repetitions: 1,
                }],
            )),
            Err(InventoryError::CraftingTransactionMismatch(
                "recipe does not fit the player's 2x2 crafting grid"
            ))
        );
        assert_eq!(
            inventory.execute_request(&request(
                -3,
                vec![ItemStackRequestAction::CraftRecipeAuto {
                    recipe_id: 11,
                    repetitions: 1,
                    repetitions2: 0,
                    ingredients: Vec::new(),
                }],
            )),
            Err(InventoryError::CraftingTransactionMismatch(
                "recipe does not fit the player's 2x2 crafting grid"
            ))
        );
        assert_eq!(
            inventory
                .slot(ContainerKind::CraftingInput, 0)
                .unwrap()
                .stack()
                .unwrap()
                .count(),
            1
        );
        assert!(
            inventory
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn crafting_action_precondition_errors_roll_back() {
        let mut book = RecipeBook::new();
        book.register(0, shaped_grid_recipe(5, stack(9, 1)))
            .unwrap();
        book.register(1, shaped_grid_recipe(5, stack(9, 64)))
            .unwrap();
        book.register(
            2,
            crate::crafting::CraftingRecipe::Shaped {
                width: 1,
                height: 1,
                pattern: vec![vec![Some(Ingredient::Exact {
                    item_id: 5,
                    meta: 0,
                })]],
                outputs: vec![stack(9, 1), stack(10, 1)],
                block: "crafting_table".to_owned(),
                priority: 50,
                symmetric: true,
            },
        )
        .unwrap();
        let mut inventory = Inventory::default();
        inventory.set_recipes(book);
        inventory
            .set_stack(ContainerKind::CraftingInput, 0, Some(stack(5, 3)))
            .unwrap();
        let input_id = inventory
            .slot(ContainerKind::CraftingInput, 0)
            .unwrap()
            .stack_id();
        let source = info(ContainerUiId::CRAFTING_INPUT, 28, input_id);

        assert_eq!(
            inventory.execute_request(&request(
                -1,
                vec![ItemStackRequestAction::CraftRecipe {
                    recipe_id: 0,
                    repetitions: 0,
                }],
            )),
            Err(InventoryError::InvalidCraftingRepetitions(0))
        );
        assert_eq!(
            inventory.execute_request(&request(
                -3,
                vec![ItemStackRequestAction::CraftRecipe {
                    recipe_id: 99,
                    repetitions: 1,
                }],
            )),
            Err(InventoryError::UnknownRecipe(99))
        );
        assert_eq!(
            inventory.execute_request(&request(
                -5,
                vec![ItemStackRequestAction::CraftRecipe {
                    recipe_id: 1,
                    repetitions: 4,
                }],
            )),
            Err(InventoryError::CraftingOutputOverflow {
                base_count: 64,
                repetitions: 4,
            })
        );
        assert_eq!(
            inventory.execute_request(&request(
                -7,
                vec![
                    ItemStackRequestAction::CraftRecipe {
                        recipe_id: 0,
                        repetitions: 1,
                    },
                    ItemStackRequestAction::CraftRecipe {
                        recipe_id: 2,
                        repetitions: 1,
                    },
                ],
            )),
            Err(InventoryError::CraftingAlreadyActive)
        );
        assert_eq!(
            inventory.execute_request(&request(
                -9,
                vec![ItemStackRequestAction::CraftingConsumeInput { count: 1, source }],
            )),
            Err(InventoryError::NoActiveCrafting)
        );
        assert_eq!(
            inventory.execute_request(&request(
                -11,
                vec![ItemStackRequestAction::CraftingCreateSpecificResult { result_index: 0 }],
            )),
            Err(InventoryError::NoActiveCrafting)
        );
        assert_eq!(
            inventory.execute_request(&request(
                -13,
                vec![
                    ItemStackRequestAction::CraftRecipe {
                        recipe_id: 2,
                        repetitions: 1,
                    },
                    ItemStackRequestAction::CraftingCreateSpecificResult { result_index: 2 },
                ],
            )),
            Err(InventoryError::InvalidCraftingResultIndex(2))
        );
        assert_eq!(
            inventory.execute_request(&request(
                -15,
                vec![ItemStackRequestAction::Take {
                    count: 1,
                    source: created_output_info(0),
                    destination: info(ContainerUiId::INVENTORY, 0, 0),
                }],
            )),
            Err(InventoryError::NoCreatedItem)
        );
        assert_eq!(
            inventory.execute_request(&request(
                -17,
                vec![
                    ItemStackRequestAction::CraftRecipe {
                        recipe_id: 0,
                        repetitions: 2,
                    },
                    ItemStackRequestAction::CraftingConsumeInput { count: 2, source },
                    ItemStackRequestAction::Take {
                        count: 3,
                        source: created_output_info(0),
                        destination: info(ContainerUiId::INVENTORY, 0, 0),
                    },
                ],
            )),
            Err(InventoryError::CreatedItemCountExceeded {
                available: 2,
                requested: 3,
            })
        );

        let slot = inventory.slot(ContainerKind::CraftingInput, 0).unwrap();
        assert_eq!(slot.stack().unwrap().count(), 3);
        assert_eq!(slot.stack_id(), input_id);
        assert!(
            inventory
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn crafting_transaction_mismatches_are_atomic() {
        let mut book = RecipeBook::new();
        book.register(0, shaped_grid_recipe(5, stack(9, 1)))
            .unwrap();
        let mut inventory = Inventory::default();
        inventory.set_recipes(book);
        inventory
            .set_stack(ContainerKind::CraftingInput, 0, Some(stack(5, 3)))
            .unwrap();
        let input_id = inventory
            .slot(ContainerKind::CraftingInput, 0)
            .unwrap()
            .stack_id();
        let source = info(ContainerUiId::CRAFTING_INPUT, 28, input_id);

        let missing_output = request(
            -1,
            vec![
                ItemStackRequestAction::CraftRecipe {
                    recipe_id: 0,
                    repetitions: 1,
                },
                ItemStackRequestAction::CraftingConsumeInput { count: 1, source },
            ],
        );
        assert_eq!(
            inventory.execute_request(&missing_output),
            Err(InventoryError::CreatedItemRemaining { remaining: 1 })
        );

        let missing_inputs = request(
            -3,
            vec![
                ItemStackRequestAction::CraftRecipe {
                    recipe_id: 0,
                    repetitions: 1,
                },
                ItemStackRequestAction::Take {
                    count: 1,
                    source: created_output_info(0),
                    destination: info(ContainerUiId::INVENTORY, 0, 0),
                },
            ],
        );
        assert_eq!(
            inventory.execute_request(&missing_inputs),
            Err(InventoryError::CraftingTransactionMismatch(
                "no crafting inputs consumed"
            ))
        );

        let excess_input = request(
            -5,
            vec![
                ItemStackRequestAction::CraftRecipe {
                    recipe_id: 0,
                    repetitions: 1,
                },
                ItemStackRequestAction::CraftingConsumeInput { count: 2, source },
                ItemStackRequestAction::Take {
                    count: 1,
                    source: created_output_info(0),
                    destination: info(ContainerUiId::INVENTORY, 0, 0),
                },
            ],
        );
        assert_eq!(
            inventory.execute_request(&excess_input),
            Err(InventoryError::CraftingTransactionMismatch(
                "not all consumed items were used by recipe"
            ))
        );

        let short_inputs = request(
            -7,
            vec![
                ItemStackRequestAction::CraftRecipe {
                    recipe_id: 0,
                    repetitions: 2,
                },
                ItemStackRequestAction::CraftingConsumeInput { count: 1, source },
                ItemStackRequestAction::Take {
                    count: 2,
                    source: created_output_info(0),
                    destination: info(ContainerUiId::INVENTORY, 0, 0),
                },
            ],
        );
        assert_eq!(
            inventory.execute_request(&short_inputs),
            Err(InventoryError::CraftingTransactionMismatch(
                "not enough consumed items for recipe ingredient"
            ))
        );

        let slot = inventory.slot(ContainerKind::CraftingInput, 0).unwrap();
        assert_eq!(slot.stack().unwrap().count(), 3);
        assert_eq!(slot.stack_id(), input_id);
        assert!(
            inventory
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .is_empty()
        );

        // Wrong item consumed for the recipe's ingredient.
        inventory
            .set_stack(ContainerKind::CraftingInput, 0, Some(stack(6, 1)))
            .unwrap();
        let wrong_id = inventory
            .slot(ContainerKind::CraftingInput, 0)
            .unwrap()
            .stack_id();
        let wrong_input = request(
            -9,
            vec![
                ItemStackRequestAction::CraftRecipe {
                    recipe_id: 0,
                    repetitions: 1,
                },
                ItemStackRequestAction::CraftingConsumeInput {
                    count: 1,
                    source: info(ContainerUiId::CRAFTING_INPUT, 28, wrong_id),
                },
                ItemStackRequestAction::Take {
                    count: 1,
                    source: created_output_info(0),
                    destination: info(ContainerUiId::INVENTORY, 0, 0),
                },
            ],
        );
        assert_eq!(
            inventory.execute_request(&wrong_input),
            Err(InventoryError::CraftingTransactionMismatch(
                "no consumed item satisfies recipe ingredient"
            ))
        );
        let slot = inventory.slot(ContainerKind::CraftingInput, 0).unwrap();
        assert_eq!(slot.stack().unwrap().item_id(), 6);
        assert_eq!(slot.stack_id(), wrong_id);
        assert!(
            inventory
                .slot(ContainerKind::Inventory, 0)
                .unwrap()
                .is_empty()
        );
    }
}
