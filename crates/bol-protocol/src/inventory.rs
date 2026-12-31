//! Verified Bedrock Edition `1.21.50` / `1.21.51` (protocol `766`) inventory
//! packet and item-stack request/response codecs (`EV-015`, `UNK-008`).
//!
//! Wire layouts are pinned against `pmmp/BedrockProtocol` tag
//! `35.0.3+bedrock-1.21.50` (commit `c4d62581cb62d29ec426914c6b4d7e0ff835da9c`),
//! whose `ProtocolInfo` declares `CURRENT_PROTOCOL = 766` and
//! `MINECRAFT_VERSION = v1.21.50`:
//! - `ItemStackRequest` (`0x93`) / `ItemStackResponse` (`0x94`)
//! - `InventoryContent` (`0x31`) / `InventorySlot` (`0x32`)
//! - `ItemStack`, `ItemStackWrapper`, `FullContainerName`, and all 18 v766
//!   `ItemStackRequestAction` variants including recipe-ingredient descriptors.

use crate::{ProtocolError, Result};
use bol_codec::{ByteReader, ByteWriter, PacketHeader};

/// `InventoryContent` packet ID (`0x31` / `49`, S->C).
pub const INVENTORY_CONTENT_ID: u16 = 0x31;
/// `InventorySlot` packet ID (`0x32` / `50`, S->C).
pub const INVENTORY_SLOT_ID: u16 = 0x32;
/// `ItemStackRequest` packet ID (`0x93` / `147`, C->S).
pub const ITEM_STACK_REQUEST_ID: u16 = 0x93;
/// `ItemStackResponse` packet ID (`0x94` / `148`, S->C).
pub const ITEM_STACK_RESPONSE_ID: u16 = 0x94;

/// `ItemStackResponse` success result code.
pub const ITEM_STACK_RESPONSE_OK: u8 = 0x00;
/// `ItemStackResponse` generic error result code.
pub const ITEM_STACK_RESPONSE_ERROR: u8 = 0x01;

/// Maximum item stacks accepted in one `InventoryContent` packet.
pub const MAX_INVENTORY_STACKS: usize = 512;
/// Maximum stack requests accepted in one `ItemStackRequest` packet.
pub const MAX_ITEM_STACK_REQUESTS: usize = 512;
/// Maximum actions accepted in one `ItemStackRequest`.
pub const MAX_ACTIONS_PER_REQUEST: usize = 256;
/// Maximum filter strings accepted in one `ItemStackRequest`.
pub const MAX_FILTER_STRINGS: usize = 256;
/// Maximum result stacks accepted in a deprecated crafting-results action.
pub const MAX_DEPRECATED_RESULTS: usize = 256;
/// Maximum descriptor/name string byte length in inventory payloads.
pub const MAX_INVENTORY_STRING_BYTES: usize = 32 * 1024;
/// Maximum raw serialized `ItemStackExtraData` byte length.
pub const MAX_ITEM_EXTRA_DATA_BYTES: usize = 256 * 1024;

const MAX_RESPONSE_CONTAINERS: usize = 256;
const MAX_RESPONSE_SLOTS: usize = 512;

fn write_header(packet_id: u16) -> ByteWriter {
    let mut w = ByteWriter::new();
    PacketHeader::simple(packet_id)
        .expect("valid packet id")
        .encode(&mut w);
    w
}

fn read_expected_header<'a>(bytes: &'a [u8], expected: u16) -> Result<ByteReader<'a>> {
    let mut r = ByteReader::new(bytes);
    let hdr = PacketHeader::decode(&mut r)?;
    if hdr.packet_id != expected {
        return Err(ProtocolError::UnexpectedPacketId {
            expected,
            actual: hdr.packet_id,
        });
    }
    Ok(r)
}

fn ensure_exhausted(r: &ByteReader<'_>) -> Result<()> {
    if r.remaining() != 0 {
        return Err(ProtocolError::InvalidInventoryPayload(
            "trailing bytes after payload",
        ));
    }
    Ok(())
}

fn read_count(r: &mut ByteReader<'_>, max: usize, what: &'static str) -> Result<usize> {
    let raw = r.read_var_u32()? as usize;
    if raw > max {
        return Err(ProtocolError::InvalidInventoryPayload(what));
    }
    Ok(raw)
}

fn write_raw_bytes(w: &mut ByteWriter, bytes: &[u8], max: usize) -> Result<()> {
    if bytes.len() > max {
        return Err(ProtocolError::InvalidInventoryPayload(
            "raw byte field exceeds limit",
        ));
    }
    let len = u32::try_from(bytes.len())
        .map_err(|_| ProtocolError::InvalidInventoryPayload("raw byte length overflow"))?;
    w.write_var_u32(len);
    w.write_bytes(bytes);
    Ok(())
}

fn read_raw_bytes(r: &mut ByteReader<'_>, max: usize, what: &'static str) -> Result<Vec<u8>> {
    let len = r.read_var_u32()? as usize;
    if len > max {
        return Err(ProtocolError::InvalidInventoryPayload(what));
    }
    Ok(r.read_slice(len)?.to_vec())
}

fn read_string_limited(r: &mut ByteReader<'_>, max: usize, what: &'static str) -> Result<String> {
    let len = r.read_var_u32()? as usize;
    if len > max {
        return Err(ProtocolError::InvalidInventoryPayload(what));
    }
    let bytes = r.read_slice(len)?;
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| ProtocolError::InvalidInventoryPayload("string is not valid UTF-8"))
}

fn write_string_limited(w: &mut ByteWriter, s: &str, max: usize) -> Result<()> {
    if s.len() > max {
        return Err(ProtocolError::InvalidInventoryPayload(
            "string exceeds limit",
        ));
    }
    let len = u32::try_from(s.len())
        .map_err(|_| ProtocolError::InvalidInventoryPayload("string length overflow"))?;
    w.write_var_u32(len);
    w.write_bytes(s.as_bytes());
    Ok(())
}

/// Bedrock UI container identifier (`FullContainerName.containerId`, `u8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct ContainerUiId(pub u8);

#[allow(missing_docs)]
impl ContainerUiId {
    pub const ANVIL_INPUT: Self = Self(0);
    pub const ANVIL_MATERIAL: Self = Self(1);
    pub const ANVIL_RESULT_PREVIEW: Self = Self(2);
    pub const SMITHING_TABLE_INPUT: Self = Self(3);
    pub const SMITHING_TABLE_MATERIAL: Self = Self(4);
    pub const SMITHING_TABLE_RESULT_PREVIEW: Self = Self(5);
    pub const ARMOR: Self = Self(6);
    pub const LEVEL_ENTITY: Self = Self(7);
    pub const BEACON_PAYMENT: Self = Self(8);
    pub const BREWING_STAND_INPUT: Self = Self(9);
    pub const BREWING_STAND_RESULT: Self = Self(10);
    pub const BREWING_STAND_FUEL: Self = Self(11);
    pub const COMBINED_HOTBAR_AND_INVENTORY: Self = Self(12);
    pub const CRAFTING_INPUT: Self = Self(13);
    pub const CRAFTING_OUTPUT_PREVIEW: Self = Self(14);
    pub const RECIPE_CONSTRUCTION: Self = Self(15);
    pub const RECIPE_NATURE: Self = Self(16);
    pub const RECIPE_ITEMS: Self = Self(17);
    pub const RECIPE_SEARCH: Self = Self(18);
    pub const RECIPE_SEARCH_BAR: Self = Self(19);
    pub const RECIPE_EQUIPMENT: Self = Self(20);
    pub const RECIPE_BOOK: Self = Self(21);
    pub const ENCHANTING_INPUT: Self = Self(22);
    pub const ENCHANTING_MATERIAL: Self = Self(23);
    pub const FURNACE_FUEL: Self = Self(24);
    pub const FURNACE_INGREDIENT: Self = Self(25);
    pub const FURNACE_RESULT: Self = Self(26);
    pub const HORSE_EQUIP: Self = Self(27);
    pub const HOTBAR: Self = Self(28);
    pub const INVENTORY: Self = Self(29);
    pub const SHULKER_BOX: Self = Self(30);
    pub const TRADE_INGREDIENT1: Self = Self(31);
    pub const TRADE_INGREDIENT2: Self = Self(32);
    pub const TRADE_RESULT_PREVIEW: Self = Self(33);
    pub const OFFHAND: Self = Self(34);
    pub const COMPOUND_CREATOR_INPUT: Self = Self(35);
    pub const COMPOUND_CREATOR_OUTPUT_PREVIEW: Self = Self(36);
    pub const ELEMENT_CONSTRUCTOR_OUTPUT_PREVIEW: Self = Self(37);
    pub const MATERIAL_REDUCER_INPUT: Self = Self(38);
    pub const MATERIAL_REDUCER_OUTPUT: Self = Self(39);
    pub const LAB_TABLE_INPUT: Self = Self(40);
    pub const LOOM_INPUT: Self = Self(41);
    pub const LOOM_DYE: Self = Self(42);
    pub const LOOM_MATERIAL: Self = Self(43);
    pub const LOOM_RESULT_PREVIEW: Self = Self(44);
    pub const BLAST_FURNACE_INGREDIENT: Self = Self(45);
    pub const SMOKER_INGREDIENT: Self = Self(46);
    pub const TRADE2_INGREDIENT1: Self = Self(47);
    pub const TRADE2_INGREDIENT2: Self = Self(48);
    pub const TRADE2_RESULT_PREVIEW: Self = Self(49);
    pub const GRINDSTONE_INPUT: Self = Self(50);
    pub const GRINDSTONE_ADDITIONAL: Self = Self(51);
    pub const GRINDSTONE_RESULT_PREVIEW: Self = Self(52);
    pub const STONECUTTER_INPUT: Self = Self(53);
    pub const STONECUTTER_RESULT_PREVIEW: Self = Self(54);
    pub const CARTOGRAPHY_INPUT: Self = Self(55);
    pub const CARTOGRAPHY_ADDITIONAL: Self = Self(56);
    pub const CARTOGRAPHY_RESULT_PREVIEW: Self = Self(57);
    pub const BARREL: Self = Self(58);
    pub const CURSOR: Self = Self(59);
    pub const CREATED_OUTPUT: Self = Self(60);
    pub const SMITHING_TABLE_TEMPLATE: Self = Self(61);
    pub const CRAFTER: Self = Self(62);
    pub const DYNAMIC: Self = Self(63);
}

/// `FullContainerName`: container UI ID plus optional dynamic container ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FullContainerName {
    /// UI container identifier (`ContainerUiId`).
    pub container_id: ContainerUiId,
    /// Dynamic container ID for `ContainerUiId::DYNAMIC`.
    pub dynamic_id: Option<i32>,
}

impl FullContainerName {
    /// Creates a container name without a dynamic ID.
    #[must_use]
    pub const fn new(container_id: ContainerUiId) -> Self {
        Self {
            container_id,
            dynamic_id: None,
        }
    }

    /// Creates a container name with an optional dynamic ID.
    #[must_use]
    pub const fn with_dynamic(container_id: ContainerUiId, dynamic_id: Option<i32>) -> Self {
        Self {
            container_id,
            dynamic_id,
        }
    }

    /// Encodes this container name.
    pub fn encode(&self, w: &mut ByteWriter) {
        w.write_u8(self.container_id.0);
        match self.dynamic_id {
            Some(id) => {
                w.write_bool(true);
                w.write_i32_le(id);
            }
            None => w.write_bool(false),
        }
    }

    /// Decodes a container name.
    pub fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let container_id = ContainerUiId(r.read_u8()?);
        let dynamic_id = if r.read_bool()? {
            Some(r.read_i32_le()?)
        } else {
            None
        };
        Ok(Self {
            container_id,
            dynamic_id,
        })
    }
}

/// Wire `ItemStack` (`ItemStack` + raw serialized `ItemStackExtraData`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemStack {
    /// Network item ID (`0` denotes an empty/null stack).
    pub id: i32,
    /// Stack count (`1..=255` for non-null stacks).
    pub count: u8,
    /// Item aux/data value (`VarUInt32`).
    pub meta: u32,
    /// Block runtime ID (for placeable items).
    pub block_runtime_id: i32,
    /// Raw serialized `ItemStackExtraData` bytes (NBT + can-place/can-destroy lists).
    pub raw_extra_data: Vec<u8>,
}

impl ItemStack {
    /// Returns the canonical empty/air stack.
    #[must_use]
    pub const fn null() -> Self {
        Self {
            id: 0,
            count: 0,
            meta: 0,
            block_runtime_id: 0,
            raw_extra_data: Vec::new(),
        }
    }

    /// Returns `true` when this is the empty/air stack.
    #[must_use]
    pub const fn is_null(&self) -> bool {
        self.id == 0
    }

    fn validate(&self) -> Result<()> {
        if self.id < 0 {
            return Err(ProtocolError::InvalidInventoryPayload("negative item id"));
        }
        if self.id == 0 {
            if self.count != 0
                || self.meta != 0
                || self.block_runtime_id != 0
                || !self.raw_extra_data.is_empty()
            {
                return Err(ProtocolError::InvalidInventoryPayload(
                    "non-canonical null item stack",
                ));
            }
            return Ok(());
        }
        if self.count == 0 {
            return Err(ProtocolError::InvalidInventoryPayload(
                "non-null item stack has zero count",
            ));
        }
        if self.raw_extra_data.len() > MAX_ITEM_EXTRA_DATA_BYTES {
            return Err(ProtocolError::InvalidInventoryPayload(
                "item extra data exceeds limit",
            ));
        }
        Ok(())
    }

    /// Encodes a bare stack (no stack-net-ID wrapper).
    pub fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        self.validate()?;
        if self.id == 0 {
            w.write_var_i32(0);
            return Ok(());
        }
        w.write_var_i32(self.id);
        w.write_i16_le(i16::from(self.count));
        w.write_var_u32(self.meta);
        w.write_var_i32(self.block_runtime_id);
        write_raw_bytes(w, &self.raw_extra_data, MAX_ITEM_EXTRA_DATA_BYTES)
    }

    /// Decodes a bare stack (no stack-net-ID wrapper).
    pub fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let id = r.read_var_i32()?;
        if id == 0 {
            return Ok(Self::null());
        }
        if id < 0 {
            return Err(ProtocolError::InvalidInventoryPayload("negative item id"));
        }
        let raw_count = r.read_i16_le()?;
        if !(1..=255).contains(&raw_count) {
            return Err(ProtocolError::InvalidInventoryPayload(
                "item stack count out of range",
            ));
        }
        let count = raw_count as u8;
        let meta = r.read_var_u32()?;
        let block_runtime_id = r.read_var_i32()?;
        let raw_extra_data = read_raw_bytes(
            r,
            MAX_ITEM_EXTRA_DATA_BYTES,
            "item extra data exceeds limit",
        )?;
        Ok(Self {
            id,
            count,
            meta,
            block_runtime_id,
            raw_extra_data,
        })
    }
}

/// `ItemStackWrapper`: optional server stack network ID + `ItemStack`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemStackWrapper {
    /// Server-issued stack network ID (`0` when absent).
    pub stack_id: i32,
    /// Wrapped item stack.
    pub stack: ItemStack,
}

impl ItemStackWrapper {
    /// Creates a wrapper with a stack network ID.
    #[must_use]
    pub const fn new(stack_id: i32, stack: ItemStack) -> Self {
        Self { stack_id, stack }
    }

    /// Encodes this wrapper.
    pub fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        if self.stack_id < 0 {
            return Err(ProtocolError::InvalidInventoryPayload(
                "negative stack network id",
            ));
        }
        self.stack.validate()?;
        if self.stack.id == 0 {
            if self.stack_id != 0 {
                return Err(ProtocolError::InvalidInventoryPayload(
                    "null stack wrapper has stack network id",
                ));
            }
            w.write_var_i32(0);
            return Ok(());
        }
        w.write_var_i32(self.stack.id);
        w.write_i16_le(i16::from(self.stack.count));
        w.write_var_u32(self.stack.meta);
        let has_stack_id = self.stack_id != 0;
        w.write_bool(has_stack_id);
        if has_stack_id {
            w.write_var_i32(self.stack_id);
        }
        w.write_var_i32(self.stack.block_runtime_id);
        write_raw_bytes(w, &self.stack.raw_extra_data, MAX_ITEM_EXTRA_DATA_BYTES)
    }

    /// Decodes a wrapper.
    pub fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let id = r.read_var_i32()?;
        if id == 0 {
            return Ok(Self::default());
        }
        if id < 0 {
            return Err(ProtocolError::InvalidInventoryPayload("negative item id"));
        }
        let raw_count = r.read_i16_le()?;
        if !(1..=255).contains(&raw_count) {
            return Err(ProtocolError::InvalidInventoryPayload(
                "item stack count out of range",
            ));
        }
        let meta = r.read_var_u32()?;
        let has_stack_id = r.read_bool()?;
        let stack_id = if has_stack_id {
            let value = r.read_var_i32()?;
            if value < 0 {
                return Err(ProtocolError::InvalidInventoryPayload(
                    "negative stack network id",
                ));
            }
            value
        } else {
            0
        };
        let block_runtime_id = r.read_var_i32()?;
        let raw_extra_data = read_raw_bytes(
            r,
            MAX_ITEM_EXTRA_DATA_BYTES,
            "item extra data exceeds limit",
        )?;
        Ok(Self {
            stack_id,
            stack: ItemStack {
                id,
                count: raw_count as u8,
                meta,
                block_runtime_id,
                raw_extra_data,
            },
        })
    }
}

/// `InventoryContent` (`0x31`, S->C, protocol `766`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryContent {
    /// Window ID (`VarUInt32`).
    pub window_id: u32,
    /// Stacks in slot order.
    pub items: Vec<ItemStackWrapper>,
    /// Container name.
    pub container_name: FullContainerName,
    /// Storage stack wrapper.
    pub storage: ItemStackWrapper,
}

impl InventoryContent {
    /// Encodes this packet including its packet header.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.items.len() > MAX_INVENTORY_STACKS {
            return Err(ProtocolError::InvalidInventoryPayload(
                "too many inventory stacks",
            ));
        }
        let mut w = write_header(INVENTORY_CONTENT_ID);
        w.write_var_u32(self.window_id);
        w.write_var_u32(self.items.len() as u32);
        for item in &self.items {
            item.encode(&mut w)?;
        }
        self.container_name.encode(&mut w);
        self.storage.encode(&mut w)?;
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, INVENTORY_CONTENT_ID)?;
        let window_id = r.read_var_u32()?;
        let count = read_count(&mut r, MAX_INVENTORY_STACKS, "too many inventory stacks")?;
        let mut items = Vec::with_capacity(count);
        for _ in 0..count {
            items.push(ItemStackWrapper::decode(&mut r)?);
        }
        let container_name = FullContainerName::decode(&mut r)?;
        let storage = ItemStackWrapper::decode(&mut r)?;
        ensure_exhausted(&r)?;
        Ok(Self {
            window_id,
            items,
            container_name,
            storage,
        })
    }
}

/// `InventorySlot` (`0x32`, S->C, protocol `766`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventorySlot {
    /// Window ID (`VarUInt32`).
    pub window_id: u32,
    /// Inventory slot index (`VarUInt32`).
    pub inventory_slot: u32,
    /// Container name.
    pub container_name: FullContainerName,
    /// Storage stack wrapper.
    pub storage: ItemStackWrapper,
    /// Slot item stack wrapper.
    pub item: ItemStackWrapper,
}

impl InventorySlot {
    /// Encodes this packet including its packet header.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut w = write_header(INVENTORY_SLOT_ID);
        w.write_var_u32(self.window_id);
        w.write_var_u32(self.inventory_slot);
        self.container_name.encode(&mut w);
        self.storage.encode(&mut w)?;
        self.item.encode(&mut w)?;
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, INVENTORY_SLOT_ID)?;
        let window_id = r.read_var_u32()?;
        let inventory_slot = r.read_var_u32()?;
        let container_name = FullContainerName::decode(&mut r)?;
        let storage = ItemStackWrapper::decode(&mut r)?;
        let item = ItemStackWrapper::decode(&mut r)?;
        ensure_exhausted(&r)?;
        Ok(Self {
            window_id,
            inventory_slot,
            container_name,
            storage,
            item,
        })
    }
}

/// Request-side slot reference (`ItemStackRequestSlotInfo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemStackRequestSlotInfo {
    /// Container name.
    pub container: FullContainerName,
    /// Slot ID (`u8`).
    pub slot_id: u8,
    /// Item-stack network ID variant (`VarInt`, signed).
    pub stack_id: i32,
}

impl ItemStackRequestSlotInfo {
    fn encode(&self, w: &mut ByteWriter) {
        self.container.encode(w);
        w.write_u8(self.slot_id);
        w.write_var_i32(self.stack_id);
    }

    fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let container = FullContainerName::decode(r)?;
        let slot_id = r.read_u8()?;
        let stack_id = r.read_var_i32()?;
        Ok(Self {
            container,
            slot_id,
            stack_id,
        })
    }
}

/// Recipe ingredient descriptor type IDs (`ItemDescriptorType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ItemDescriptorType {
    /// Integer item ID + auxiliary value (`1`).
    IntIdMeta = 1,
    /// Molang expression + version (`2`).
    Molang = 2,
    /// Item tag string (`3`).
    Tag = 3,
    /// String item identifier + auxiliary value (`4`).
    StringIdMeta = 4,
    /// Complex alias string (`5`).
    ComplexAlias = 5,
}

/// Recipe ingredient item descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemDescriptor {
    /// Numeric item ID and metadata (`i16 LE` each).
    IntIdMeta {
        /// Numeric item ID.
        id: i16,
        /// Numeric metadata/aux value.
        meta: i16,
    },
    /// Molang expression selector.
    Molang {
        /// Molang expression.
        expression: String,
        /// Molang version byte.
        version: u8,
    },
    /// Item tag selector.
    Tag(String),
    /// String item identifier and unsigned metadata (`u16 LE`).
    StringIdMeta {
        /// Item identifier string.
        id: String,
        /// Metadata/aux value.
        meta: u16,
    },
    /// Complex alias selector.
    ComplexAlias(String),
}

impl ItemDescriptor {
    fn type_id(&self) -> ItemDescriptorType {
        match self {
            Self::IntIdMeta { .. } => ItemDescriptorType::IntIdMeta,
            Self::Molang { .. } => ItemDescriptorType::Molang,
            Self::Tag(_) => ItemDescriptorType::Tag,
            Self::StringIdMeta { .. } => ItemDescriptorType::StringIdMeta,
            Self::ComplexAlias(_) => ItemDescriptorType::ComplexAlias,
        }
    }

    fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        w.write_u8(self.type_id() as u8);
        match self {
            Self::IntIdMeta { id, meta } => {
                if *id == 0 && *meta != 0 {
                    return Err(ProtocolError::InvalidInventoryPayload(
                        "air item descriptor has non-zero meta",
                    ));
                }
                w.write_i16_le(*id);
                if *id != 0 {
                    w.write_i16_le(*meta);
                }
            }
            Self::Molang {
                expression,
                version,
            } => {
                write_string_limited(w, expression, MAX_INVENTORY_STRING_BYTES)?;
                w.write_u8(*version);
            }
            Self::Tag(tag) => write_string_limited(w, tag, MAX_INVENTORY_STRING_BYTES)?,
            Self::StringIdMeta { id, meta } => {
                write_string_limited(w, id, MAX_INVENTORY_STRING_BYTES)?;
                w.write_u16_le(*meta);
            }
            Self::ComplexAlias(alias) => {
                write_string_limited(w, alias, MAX_INVENTORY_STRING_BYTES)?;
            }
        }
        Ok(())
    }
}

/// `RecipeIngredient`: optional descriptor + signed VarInt count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeIngredient {
    /// Optional item descriptor (`None` encodes type `0`).
    pub descriptor: Option<ItemDescriptor>,
    /// Ingredient count (`VarInt`).
    pub count: i32,
}

impl RecipeIngredient {
    pub(crate) fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        if self.count < 0 {
            return Err(ProtocolError::InvalidInventoryPayload(
                "negative recipe ingredient count",
            ));
        }
        match &self.descriptor {
            Some(descriptor) => descriptor.encode(w)?,
            None => w.write_u8(0),
        }
        w.write_var_i32(self.count);
        Ok(())
    }

    pub(crate) fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let type_id = r.read_u8()?;
        let descriptor = if type_id == 0 {
            None
        } else {
            let descriptor = ItemDescriptor::decode_with_type_id(r, type_id)?;
            Some(descriptor)
        };
        let count = r.read_var_i32()?;
        if count < 0 {
            return Err(ProtocolError::InvalidInventoryPayload(
                "negative recipe ingredient count",
            ));
        }
        Ok(Self { descriptor, count })
    }
}

impl ItemDescriptor {
    fn decode_with_type_id(r: &mut ByteReader<'_>, type_id: u8) -> Result<Self> {
        match type_id {
            1 => {
                let id = r.read_i16_le()?;
                let meta = if id != 0 { r.read_i16_le()? } else { 0 };
                Ok(Self::IntIdMeta { id, meta })
            }
            2 => Ok(Self::Molang {
                expression: read_string_limited(
                    r,
                    MAX_INVENTORY_STRING_BYTES,
                    "molang expression exceeds limit",
                )?,
                version: r.read_u8()?,
            }),
            3 => Ok(Self::Tag(read_string_limited(
                r,
                MAX_INVENTORY_STRING_BYTES,
                "tag descriptor exceeds limit",
            )?)),
            4 => Ok(Self::StringIdMeta {
                id: read_string_limited(
                    r,
                    MAX_INVENTORY_STRING_BYTES,
                    "item identifier exceeds limit",
                )?,
                meta: r.read_u16_le()?,
            }),
            5 => Ok(Self::ComplexAlias(read_string_limited(
                r,
                MAX_INVENTORY_STRING_BYTES,
                "alias descriptor exceeds limit",
            )?)),
            _ => Err(ProtocolError::InvalidInventoryPayload(
                "unknown recipe descriptor type",
            )),
        }
    }
}

/// One `ItemStackRequest` action (protocol `766`, action type `0..=19`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemStackRequestAction {
    /// Take `count` items from `source` and add them to `destination` (type `0`).
    Take {
        /// Number of items to transfer.
        count: u8,
        /// Source slot.
        source: ItemStackRequestSlotInfo,
        /// Destination slot.
        destination: ItemStackRequestSlotInfo,
    },
    /// Place `count` items from `source` into `destination` (type `1`).
    Place {
        /// Number of items to transfer.
        count: u8,
        /// Source slot.
        source: ItemStackRequestSlotInfo,
        /// Destination slot.
        destination: ItemStackRequestSlotInfo,
    },
    /// Swap the contents of two slots (type `2`).
    Swap {
        /// First slot.
        slot1: ItemStackRequestSlotInfo,
        /// Second slot.
        slot2: ItemStackRequestSlotInfo,
    },
    /// Drop `count` items from `source` (type `3`).
    Drop {
        /// Number of items dropped.
        count: u8,
        /// Source slot.
        source: ItemStackRequestSlotInfo,
        /// Whether the drop was random (client hint).
        randomly: bool,
    },
    /// Destroy `count` items from `source` (type `4`).
    Destroy {
        /// Number of items destroyed.
        count: u8,
        /// Source slot.
        source: ItemStackRequestSlotInfo,
    },
    /// Consume crafting input from `source` (type `5`).
    CraftingConsumeInput {
        /// Number of items consumed.
        count: u8,
        /// Source slot.
        source: ItemStackRequestSlotInfo,
    },
    /// Create the crafting result at `result_index` (type `6`).
    CraftingCreateSpecificResult {
        /// Result index (`u8`).
        result_index: u8,
    },
    /// Lab-table combine action with no payload (type `9`).
    LabTableCombine,
    /// Beacon payment effect choice (type `10`).
    BeaconPayment {
        /// Primary effect ID (`VarInt`).
        primary_effect_id: i32,
        /// Secondary effect ID (`VarInt`).
        secondary_effect_id: i32,
    },
    /// Mine a block using hotbar slot, predicted durability, and stack ID (type `11`).
    MineBlock {
        /// Hotbar slot (`VarInt`).
        hotbar_slot: i32,
        /// Predicted durability (`VarInt`).
        predicted_durability: i32,
        /// Item-stack network ID variant (`VarInt`).
        stack_id: i32,
    },
    /// Craft recipe by network recipe ID (type `12`).
    CraftRecipe {
        /// Unsigned VarInt recipe network ID.
        recipe_id: u32,
        /// Repetition count (`u8`).
        repetitions: u8,
    },
    /// Auto-craft recipe with ingredient descriptors (type `13`).
    CraftRecipeAuto {
        /// Unsigned VarInt recipe network ID.
        recipe_id: u32,
        /// Primary repetition count (`u8`).
        repetitions: u8,
        /// Duplicate repetition field (`u8`).
        repetitions2: u8,
        /// Recipe ingredients (count-prefixed by `u8`).
        ingredients: Vec<RecipeIngredient>,
    },
    /// Create a creative item by network ID (type `14`).
    CreativeCreate {
        /// Unsigned VarInt creative-item network ID.
        creative_item_id: u32,
        /// Repetition count (`u8`).
        repetitions: u8,
    },
    /// Optional recipe selection (anvil/cartography rename) (type `15`).
    CraftRecipeOptional {
        /// Unsigned VarInt recipe network ID.
        recipe_id: u32,
        /// Filter string index (`i32 LE`).
        filter_string_index: i32,
    },
    /// Grindstone recipe action (type `16`).
    Grindstone {
        /// Unsigned VarInt recipe network ID.
        recipe_id: u32,
        /// Repair cost (`VarInt`, may be negative).
        repair_cost: i32,
        /// Repetition count (`u8`).
        repetitions: u8,
    },
    /// Loom pattern action (type `17`).
    Loom {
        /// Pattern identifier string.
        pattern_id: String,
        /// Repetition count (`u8`).
        repetitions: u8,
    },
    /// Deprecated non-implemented crafting action (type `18`, no payload).
    DeprecatedCraftingNonImplemented,
    /// Deprecated crafting-results action (type `19`).
    DeprecatedCraftingResults {
        /// Result stacks.
        results: Vec<ItemStack>,
        /// Iteration count (`u8`).
        iterations: u8,
    },
}

impl ItemStackRequestAction {
    /// Returns the wire action type ID (`0..=19`).
    #[must_use]
    pub const fn type_id(&self) -> u8 {
        match self {
            Self::Take { .. } => 0,
            Self::Place { .. } => 1,
            Self::Swap { .. } => 2,
            Self::Drop { .. } => 3,
            Self::Destroy { .. } => 4,
            Self::CraftingConsumeInput { .. } => 5,
            Self::CraftingCreateSpecificResult { .. } => 6,
            Self::LabTableCombine => 9,
            Self::BeaconPayment { .. } => 10,
            Self::MineBlock { .. } => 11,
            Self::CraftRecipe { .. } => 12,
            Self::CraftRecipeAuto { .. } => 13,
            Self::CreativeCreate { .. } => 14,
            Self::CraftRecipeOptional { .. } => 15,
            Self::Grindstone { .. } => 16,
            Self::Loom { .. } => 17,
            Self::DeprecatedCraftingNonImplemented => 18,
            Self::DeprecatedCraftingResults { .. } => 19,
        }
    }

    fn encode_payload(&self, w: &mut ByteWriter) -> Result<()> {
        match self {
            Self::Take {
                count,
                source,
                destination,
            }
            | Self::Place {
                count,
                source,
                destination,
            } => {
                w.write_u8(*count);
                source.encode(w);
                destination.encode(w);
            }
            Self::Swap { slot1, slot2 } => {
                slot1.encode(w);
                slot2.encode(w);
            }
            Self::Drop {
                count,
                source,
                randomly,
            } => {
                w.write_u8(*count);
                source.encode(w);
                w.write_bool(*randomly);
            }
            Self::Destroy { count, source } | Self::CraftingConsumeInput { count, source } => {
                w.write_u8(*count);
                source.encode(w);
            }
            Self::CraftingCreateSpecificResult { result_index } => {
                w.write_u8(*result_index);
            }
            Self::LabTableCombine | Self::DeprecatedCraftingNonImplemented => {}
            Self::BeaconPayment {
                primary_effect_id,
                secondary_effect_id,
            } => {
                w.write_var_i32(*primary_effect_id);
                w.write_var_i32(*secondary_effect_id);
            }
            Self::MineBlock {
                hotbar_slot,
                predicted_durability,
                stack_id,
            } => {
                w.write_var_i32(*hotbar_slot);
                w.write_var_i32(*predicted_durability);
                w.write_var_i32(*stack_id);
            }
            Self::CraftRecipe {
                recipe_id,
                repetitions,
            } => {
                w.write_var_u32(*recipe_id);
                w.write_u8(*repetitions);
            }
            Self::CraftRecipeAuto {
                recipe_id,
                repetitions,
                repetitions2,
                ingredients,
            } => {
                w.write_var_u32(*recipe_id);
                w.write_u8(*repetitions);
                w.write_u8(*repetitions2);
                let count = u8::try_from(ingredients.len()).map_err(|_| {
                    ProtocolError::InvalidInventoryPayload("too many recipe ingredients")
                })?;
                w.write_u8(count);
                for ingredient in ingredients {
                    ingredient.encode(w)?;
                }
            }
            Self::CreativeCreate {
                creative_item_id,
                repetitions,
            } => {
                w.write_var_u32(*creative_item_id);
                w.write_u8(*repetitions);
            }
            Self::CraftRecipeOptional {
                recipe_id,
                filter_string_index,
            } => {
                w.write_var_u32(*recipe_id);
                w.write_i32_le(*filter_string_index);
            }
            Self::Grindstone {
                recipe_id,
                repair_cost,
                repetitions,
            } => {
                w.write_var_u32(*recipe_id);
                w.write_var_i32(*repair_cost);
                w.write_u8(*repetitions);
            }
            Self::Loom {
                pattern_id,
                repetitions,
            } => {
                write_string_limited(w, pattern_id, MAX_INVENTORY_STRING_BYTES)?;
                w.write_u8(*repetitions);
            }
            Self::DeprecatedCraftingResults {
                results,
                iterations,
            } => {
                if results.len() > MAX_DEPRECATED_RESULTS {
                    return Err(ProtocolError::InvalidInventoryPayload(
                        "too many deprecated crafting results",
                    ));
                }
                w.write_var_u32(results.len() as u32);
                for stack in results {
                    stack.encode(w)?;
                }
                w.write_u8(*iterations);
            }
        }
        Ok(())
    }

    fn decode_payload(r: &mut ByteReader<'_>, type_id: u8) -> Result<Self> {
        Ok(match type_id {
            0 => Self::Take {
                count: r.read_u8()?,
                source: ItemStackRequestSlotInfo::decode(r)?,
                destination: ItemStackRequestSlotInfo::decode(r)?,
            },
            1 => Self::Place {
                count: r.read_u8()?,
                source: ItemStackRequestSlotInfo::decode(r)?,
                destination: ItemStackRequestSlotInfo::decode(r)?,
            },
            2 => Self::Swap {
                slot1: ItemStackRequestSlotInfo::decode(r)?,
                slot2: ItemStackRequestSlotInfo::decode(r)?,
            },
            3 => Self::Drop {
                count: r.read_u8()?,
                source: ItemStackRequestSlotInfo::decode(r)?,
                randomly: r.read_bool()?,
            },
            4 => Self::Destroy {
                count: r.read_u8()?,
                source: ItemStackRequestSlotInfo::decode(r)?,
            },
            5 => Self::CraftingConsumeInput {
                count: r.read_u8()?,
                source: ItemStackRequestSlotInfo::decode(r)?,
            },
            6 => Self::CraftingCreateSpecificResult {
                result_index: r.read_u8()?,
            },
            9 => Self::LabTableCombine,
            10 => Self::BeaconPayment {
                primary_effect_id: r.read_var_i32()?,
                secondary_effect_id: r.read_var_i32()?,
            },
            11 => Self::MineBlock {
                hotbar_slot: r.read_var_i32()?,
                predicted_durability: r.read_var_i32()?,
                stack_id: r.read_var_i32()?,
            },
            12 => Self::CraftRecipe {
                recipe_id: r.read_var_u32()?,
                repetitions: r.read_u8()?,
            },
            13 => {
                let recipe_id = r.read_var_u32()?;
                let repetitions = r.read_u8()?;
                let repetitions2 = r.read_u8()?;
                let count = usize::from(r.read_u8()?);
                let mut ingredients = Vec::with_capacity(count);
                for _ in 0..count {
                    ingredients.push(RecipeIngredient::decode(r)?);
                }
                Self::CraftRecipeAuto {
                    recipe_id,
                    repetitions,
                    repetitions2,
                    ingredients,
                }
            }
            14 => Self::CreativeCreate {
                creative_item_id: r.read_var_u32()?,
                repetitions: r.read_u8()?,
            },
            15 => Self::CraftRecipeOptional {
                recipe_id: r.read_var_u32()?,
                filter_string_index: r.read_i32_le()?,
            },
            16 => Self::Grindstone {
                recipe_id: r.read_var_u32()?,
                repair_cost: r.read_var_i32()?,
                repetitions: r.read_u8()?,
            },
            17 => Self::Loom {
                pattern_id: read_string_limited(
                    r,
                    MAX_INVENTORY_STRING_BYTES,
                    "loom pattern exceeds limit",
                )?,
                repetitions: r.read_u8()?,
            },
            18 => Self::DeprecatedCraftingNonImplemented,
            19 => {
                let count = read_count(
                    r,
                    MAX_DEPRECATED_RESULTS,
                    "too many deprecated crafting results",
                )?;
                let mut results = Vec::with_capacity(count);
                for _ in 0..count {
                    results.push(ItemStack::decode(r)?);
                }
                Self::DeprecatedCraftingResults {
                    results,
                    iterations: r.read_u8()?,
                }
            }
            other => return Err(ProtocolError::UnknownItemStackRequestAction(other)),
        })
    }
}

/// One `ItemStackRequest` transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemStackRequest {
    /// Request ID (`VarInt`).
    pub request_id: i32,
    /// Ordered actions.
    pub actions: Vec<ItemStackRequestAction>,
    /// Filter strings (e.g. custom names).
    pub filter_strings: Vec<String>,
    /// Filter string cause (`i32 LE`).
    pub filter_string_cause: i32,
}

impl ItemStackRequest {
    fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        if self.actions.len() > MAX_ACTIONS_PER_REQUEST {
            return Err(ProtocolError::InvalidInventoryPayload(
                "too many item stack request actions",
            ));
        }
        if self.filter_strings.len() > MAX_FILTER_STRINGS {
            return Err(ProtocolError::InvalidInventoryPayload(
                "too many item stack filter strings",
            ));
        }
        w.write_var_i32(self.request_id);
        w.write_var_u32(self.actions.len() as u32);
        for action in &self.actions {
            w.write_u8(action.type_id());
            action.encode_payload(w)?;
        }
        w.write_var_u32(self.filter_strings.len() as u32);
        for filter in &self.filter_strings {
            write_string_limited(w, filter, MAX_INVENTORY_STRING_BYTES)?;
        }
        w.write_i32_le(self.filter_string_cause);
        Ok(())
    }

    fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let request_id = r.read_var_i32()?;
        let action_count = read_count(
            r,
            MAX_ACTIONS_PER_REQUEST,
            "too many item stack request actions",
        )?;
        let mut actions = Vec::with_capacity(action_count);
        for _ in 0..action_count {
            let type_id = r.read_u8()?;
            actions.push(ItemStackRequestAction::decode_payload(r, type_id)?);
        }
        let filter_count = read_count(r, MAX_FILTER_STRINGS, "too many item stack filter strings")?;
        let mut filter_strings = Vec::with_capacity(filter_count);
        for _ in 0..filter_count {
            filter_strings.push(read_string_limited(
                r,
                MAX_INVENTORY_STRING_BYTES,
                "filter string exceeds limit",
            )?);
        }
        let filter_string_cause = r.read_i32_le()?;
        Ok(Self {
            request_id,
            actions,
            filter_strings,
            filter_string_cause,
        })
    }
}

/// `ItemStackRequest` packet (`0x93`, C->S).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemStackRequestPacket {
    /// Requests in this packet.
    pub requests: Vec<ItemStackRequest>,
}

impl ItemStackRequestPacket {
    /// Encodes this packet including its packet header.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.requests.len() > MAX_ITEM_STACK_REQUESTS {
            return Err(ProtocolError::InvalidInventoryPayload(
                "too many item stack requests",
            ));
        }
        let mut w = write_header(ITEM_STACK_REQUEST_ID);
        w.write_var_u32(self.requests.len() as u32);
        for request in &self.requests {
            request.encode(&mut w)?;
        }
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, ITEM_STACK_REQUEST_ID)?;
        let count = read_count(
            &mut r,
            MAX_ITEM_STACK_REQUESTS,
            "too many item stack requests",
        )?;
        let mut requests = Vec::with_capacity(count);
        for _ in 0..count {
            requests.push(ItemStackRequest::decode(&mut r)?);
        }
        ensure_exhausted(&r)?;
        Ok(Self { requests })
    }
}

/// Response slot update (`ItemStackResponseSlotInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemStackResponseSlotInfo {
    /// Slot index (`u8`).
    pub slot: u8,
    /// Hotbar slot index (`u8`).
    pub hotbar_slot: u8,
    /// New stack count (`u8`).
    pub count: u8,
    /// New server stack network ID (`VarInt`).
    pub item_stack_id: i32,
    /// Custom name.
    pub custom_name: String,
    /// Filtered custom name.
    pub filtered_custom_name: String,
    /// Durability correction (`VarInt`).
    pub durability_correction: i32,
}

impl ItemStackResponseSlotInfo {
    fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        w.write_u8(self.slot);
        w.write_u8(self.hotbar_slot);
        w.write_u8(self.count);
        w.write_var_i32(self.item_stack_id);
        write_string_limited(w, &self.custom_name, MAX_INVENTORY_STRING_BYTES)?;
        write_string_limited(w, &self.filtered_custom_name, MAX_INVENTORY_STRING_BYTES)?;
        w.write_var_i32(self.durability_correction);
        Ok(())
    }

    fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        Ok(Self {
            slot: r.read_u8()?,
            hotbar_slot: r.read_u8()?,
            count: r.read_u8()?,
            item_stack_id: r.read_var_i32()?,
            custom_name: read_string_limited(
                r,
                MAX_INVENTORY_STRING_BYTES,
                "custom name exceeds limit",
            )?,
            filtered_custom_name: read_string_limited(
                r,
                MAX_INVENTORY_STRING_BYTES,
                "filtered custom name exceeds limit",
            )?,
            durability_correction: r.read_var_i32()?,
        })
    }
}

/// Response container updates (`ItemStackResponseContainerInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemStackResponseContainerInfo {
    /// Container name.
    pub container: FullContainerName,
    /// Updated slots.
    pub slots: Vec<ItemStackResponseSlotInfo>,
}

impl ItemStackResponseContainerInfo {
    fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        if self.slots.len() > MAX_RESPONSE_SLOTS {
            return Err(ProtocolError::InvalidInventoryPayload(
                "too many response slots",
            ));
        }
        self.container.encode(w);
        w.write_var_u32(self.slots.len() as u32);
        for slot in &self.slots {
            slot.encode(w)?;
        }
        Ok(())
    }

    fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let container = FullContainerName::decode(r)?;
        let count = read_count(r, MAX_RESPONSE_SLOTS, "too many response slots")?;
        let mut slots = Vec::with_capacity(count);
        for _ in 0..count {
            slots.push(ItemStackResponseSlotInfo::decode(r)?);
        }
        Ok(Self { container, slots })
    }
}

/// One `ItemStackResponse` result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemStackResponse {
    /// Result code (`0` = OK, non-zero = error).
    pub result: u8,
    /// Request ID echoed from `ItemStackRequest`.
    pub request_id: i32,
    /// Container updates; must be empty when `result != 0`.
    pub containers: Vec<ItemStackResponseContainerInfo>,
}

impl ItemStackResponse {
    fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        if self.result != ITEM_STACK_RESPONSE_OK && !self.containers.is_empty() {
            return Err(ProtocolError::InvalidInventoryPayload(
                "error response contains container updates",
            ));
        }
        if self.containers.len() > MAX_RESPONSE_CONTAINERS {
            return Err(ProtocolError::InvalidInventoryPayload(
                "too many response containers",
            ));
        }
        w.write_u8(self.result);
        w.write_var_i32(self.request_id);
        if self.result == ITEM_STACK_RESPONSE_OK {
            w.write_var_u32(self.containers.len() as u32);
            for container in &self.containers {
                container.encode(w)?;
            }
        }
        Ok(())
    }

    fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let result = r.read_u8()?;
        let request_id = r.read_var_i32()?;
        let mut containers = Vec::new();
        if result == ITEM_STACK_RESPONSE_OK {
            let count = read_count(r, MAX_RESPONSE_CONTAINERS, "too many response containers")?;
            containers.reserve(count);
            for _ in 0..count {
                containers.push(ItemStackResponseContainerInfo::decode(r)?);
            }
        }
        Ok(Self {
            result,
            request_id,
            containers,
        })
    }
}

/// `ItemStackResponse` packet (`0x94`, S->C).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemStackResponsePacket {
    /// Responses in this packet.
    pub responses: Vec<ItemStackResponse>,
}

impl ItemStackResponsePacket {
    /// Encodes this packet including its packet header.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.responses.len() > MAX_ITEM_STACK_REQUESTS {
            return Err(ProtocolError::InvalidInventoryPayload(
                "too many item stack responses",
            ));
        }
        let mut w = write_header(ITEM_STACK_RESPONSE_ID);
        w.write_var_u32(self.responses.len() as u32);
        for response in &self.responses {
            response.encode(&mut w)?;
        }
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, ITEM_STACK_RESPONSE_ID)?;
        let count = read_count(
            &mut r,
            MAX_ITEM_STACK_REQUESTS,
            "too many item stack responses",
        )?;
        let mut responses = Vec::with_capacity(count);
        for _ in 0..count {
            responses.push(ItemStackResponse::decode(&mut r)?);
        }
        ensure_exhausted(&r)?;
        Ok(Self { responses })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(container: ContainerUiId, slot_id: u8, stack_id: i32) -> ItemStackRequestSlotInfo {
        ItemStackRequestSlotInfo {
            container: FullContainerName::new(container),
            slot_id,
            stack_id,
        }
    }

    #[test]
    fn stack_and_wrapper_bytes_match_v766_layout() {
        let stack = ItemStack {
            id: 5,
            count: 3,
            meta: 2,
            block_runtime_id: 10,
            raw_extra_data: vec![0xAA, 0xBB],
        };
        let mut bare = ByteWriter::new();
        stack.encode(&mut bare).unwrap();
        assert_eq!(
            bare.as_bytes(),
            &[0x0A, 0x03, 0x00, 0x02, 0x14, 0x02, 0xAA, 0xBB]
        );
        let mut r = ByteReader::new(bare.as_bytes());
        assert_eq!(ItemStack::decode(&mut r).unwrap(), stack);
        assert!(r.is_empty());

        let wrapper = ItemStackWrapper::new(7, stack);
        let mut wrapped = ByteWriter::new();
        wrapper.encode(&mut wrapped).unwrap();
        assert_eq!(
            wrapped.as_bytes(),
            &[0x0A, 0x03, 0x00, 0x02, 0x01, 0x0E, 0x14, 0x02, 0xAA, 0xBB]
        );
        let mut r = ByteReader::new(wrapped.as_bytes());
        assert_eq!(ItemStackWrapper::decode(&mut r).unwrap(), wrapper);

        let mut null = ByteWriter::new();
        ItemStack::null().encode(&mut null).unwrap();
        assert_eq!(null.as_bytes(), &[0x00]);
        let mut r = ByteReader::new(null.as_bytes());
        assert_eq!(ItemStack::decode(&mut r).unwrap(), ItemStack::null());
    }

    #[test]
    fn rejects_negative_ids_counts_and_noncanonical_nulls() {
        let bad = ItemStack {
            id: -1,
            count: 1,
            ..ItemStack::null()
        };
        assert!(bad.encode(&mut ByteWriter::new()).is_err());
        let mut r = ByteReader::new(&[0x01, 0x00, 0x80, 0x01, 0x00, 0x00]);
        assert!(ItemStack::decode(&mut r).is_err());
        let noncanonical = ItemStack {
            id: 0,
            count: 1,
            ..ItemStack::null()
        };
        assert!(noncanonical.encode(&mut ByteWriter::new()).is_err());
        let mut r = ByteReader::new(&[0x00]);
        assert_eq!(ItemStack::decode(&mut r).unwrap(), ItemStack::null());
    }

    #[test]
    fn container_name_dynamic_roundtrip() {
        for name in [
            FullContainerName::new(ContainerUiId::INVENTORY),
            FullContainerName::with_dynamic(ContainerUiId::DYNAMIC, Some(42)),
            FullContainerName::with_dynamic(ContainerUiId::DYNAMIC, Some(-7)),
        ] {
            let mut w = ByteWriter::new();
            name.encode(&mut w);
            let mut r = ByteReader::new(w.as_bytes());
            assert_eq!(FullContainerName::decode(&mut r).unwrap(), name);
            assert!(r.is_empty());
        }
        let mut w = ByteWriter::new();
        FullContainerName::new(ContainerUiId::INVENTORY).encode(&mut w);
        assert_eq!(w.as_bytes(), &[29, 0]);
    }

    #[test]
    fn item_stack_request_all_action_variants_roundtrip() {
        let src = slot(ContainerUiId::INVENTORY, 1, 11);
        let dst = slot(ContainerUiId::CURSOR, 0, 0);
        let actions = vec![
            ItemStackRequestAction::Take {
                count: 2,
                source: src,
                destination: dst,
            },
            ItemStackRequestAction::Place {
                count: 1,
                source: dst,
                destination: src,
            },
            ItemStackRequestAction::Swap {
                slot1: src,
                slot2: dst,
            },
            ItemStackRequestAction::Drop {
                count: 3,
                source: src,
                randomly: true,
            },
            ItemStackRequestAction::Destroy {
                count: 4,
                source: src,
            },
            ItemStackRequestAction::CraftingConsumeInput {
                count: 5,
                source: src,
            },
            ItemStackRequestAction::CraftingCreateSpecificResult { result_index: 6 },
            ItemStackRequestAction::LabTableCombine,
            ItemStackRequestAction::BeaconPayment {
                primary_effect_id: 1,
                secondary_effect_id: -2,
            },
            ItemStackRequestAction::MineBlock {
                hotbar_slot: 3,
                predicted_durability: 17,
                stack_id: 99,
            },
            ItemStackRequestAction::CraftRecipe {
                recipe_id: 700,
                repetitions: 2,
            },
            ItemStackRequestAction::CraftRecipeAuto {
                recipe_id: 701,
                repetitions: 2,
                repetitions2: 2,
                ingredients: vec![
                    RecipeIngredient {
                        descriptor: Some(ItemDescriptor::IntIdMeta { id: 5, meta: 2 }),
                        count: 1,
                    },
                    RecipeIngredient {
                        descriptor: Some(ItemDescriptor::IntIdMeta { id: 0, meta: 0 }),
                        count: 0,
                    },
                    RecipeIngredient {
                        descriptor: Some(ItemDescriptor::Molang {
                            expression: "query.any_tag('stone')".to_owned(),
                            version: 1,
                        }),
                        count: 2,
                    },
                    RecipeIngredient {
                        descriptor: Some(ItemDescriptor::Tag("minecraft:planks".to_owned())),
                        count: 3,
                    },
                    RecipeIngredient {
                        descriptor: Some(ItemDescriptor::StringIdMeta {
                            id: "minecraft:stone".to_owned(),
                            meta: 7,
                        }),
                        count: 4,
                    },
                    RecipeIngredient {
                        descriptor: Some(ItemDescriptor::ComplexAlias("oak".to_owned())),
                        count: 5,
                    },
                    RecipeIngredient {
                        descriptor: None,
                        count: 0,
                    },
                ],
            },
            ItemStackRequestAction::CreativeCreate {
                creative_item_id: 900,
                repetitions: 3,
            },
            ItemStackRequestAction::CraftRecipeOptional {
                recipe_id: 123,
                filter_string_index: -1,
            },
            ItemStackRequestAction::Grindstone {
                recipe_id: 55,
                repair_cost: -3,
                repetitions: 1,
            },
            ItemStackRequestAction::Loom {
                pattern_id: "minecraft:flower".to_owned(),
                repetitions: 2,
            },
            ItemStackRequestAction::DeprecatedCraftingNonImplemented,
            ItemStackRequestAction::DeprecatedCraftingResults {
                results: vec![
                    ItemStack::null(),
                    ItemStack {
                        id: 9,
                        count: 1,
                        meta: 0,
                        block_runtime_id: 0,
                        raw_extra_data: Vec::new(),
                    },
                ],
                iterations: 2,
            },
        ];
        let packet = ItemStackRequestPacket {
            requests: vec![ItemStackRequest {
                request_id: -7,
                actions,
                filter_strings: vec!["Renamed".to_owned(), "Filtered".to_owned()],
                filter_string_cause: 1,
            }],
        };
        let bytes = packet.encode().unwrap();
        assert_eq!(bytes[0], 0x93);
        assert_eq!(ItemStackRequestPacket::decode(&bytes).unwrap(), packet);
    }

    #[test]
    fn request_packet_exact_golden_bytes() {
        let packet = ItemStackRequestPacket {
            requests: vec![ItemStackRequest {
                request_id: -1,
                actions: vec![ItemStackRequestAction::Take {
                    count: 2,
                    source: slot(ContainerUiId::INVENTORY, 1, 3),
                    destination: slot(ContainerUiId::CURSOR, 0, 0),
                }],
                filter_strings: Vec::new(),
                filter_string_cause: 0,
            }],
        };
        let bytes = packet.encode().unwrap();
        assert_eq!(
            bytes,
            vec![
                0x93, 0x01, 0x01, 0x01, 0x01, 0x00, 0x02, 0x1D, 0x00, 0x01, 0x06, 0x3B, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00
            ]
        );
        assert_eq!(ItemStackRequestPacket::decode(&bytes).unwrap(), packet);
    }

    #[test]
    fn response_packet_ok_and_error_roundtrip() {
        let error = ItemStackResponsePacket {
            responses: vec![ItemStackResponse {
                result: ITEM_STACK_RESPONSE_ERROR,
                request_id: -7,
                containers: Vec::new(),
            }],
        };
        let bytes = error.encode().unwrap();
        assert_eq!(bytes, vec![0x94, 0x01, 0x01, 0x01, 0x0D]);
        assert_eq!(ItemStackResponsePacket::decode(&bytes).unwrap(), error);

        let ok = ItemStackResponsePacket {
            responses: vec![ItemStackResponse {
                result: ITEM_STACK_RESPONSE_OK,
                request_id: -7,
                containers: vec![ItemStackResponseContainerInfo {
                    container: FullContainerName::with_dynamic(ContainerUiId::DYNAMIC, Some(5)),
                    slots: vec![ItemStackResponseSlotInfo {
                        slot: 2,
                        hotbar_slot: 2,
                        count: 5,
                        item_stack_id: 12,
                        custom_name: String::new(),
                        filtered_custom_name: String::new(),
                        durability_correction: -1,
                    }],
                }],
            }],
        };
        let bytes = ok.encode().unwrap();
        assert_eq!(ItemStackResponsePacket::decode(&bytes).unwrap(), ok);

        let invalid = ItemStackResponsePacket {
            responses: vec![ItemStackResponse {
                result: ITEM_STACK_RESPONSE_ERROR,
                request_id: 1,
                containers: ok.responses[0].containers.clone(),
            }],
        };
        assert!(invalid.encode().is_err());
    }

    #[test]
    fn inventory_packets_roundtrip() {
        let stack = ItemStack {
            id: 5,
            count: 9,
            meta: 1,
            block_runtime_id: 0,
            raw_extra_data: vec![0, 0, 0, 0],
        };
        let content = InventoryContent {
            window_id: 3,
            items: vec![
                ItemStackWrapper::new(1, stack.clone()),
                ItemStackWrapper::default(),
            ],
            container_name: FullContainerName::new(ContainerUiId::INVENTORY),
            storage: ItemStackWrapper::default(),
        };
        let bytes = content.encode().unwrap();
        assert_eq!(bytes[0], 0x31);
        assert_eq!(InventoryContent::decode(&bytes).unwrap(), content);

        let slot = InventorySlot {
            window_id: 3,
            inventory_slot: 1,
            container_name: FullContainerName::new(ContainerUiId::CURSOR),
            storage: ItemStackWrapper::default(),
            item: ItemStackWrapper::new(2, stack),
        };
        let bytes = slot.encode().unwrap();
        assert_eq!(bytes[0], 0x32);
        assert_eq!(InventorySlot::decode(&bytes).unwrap(), slot);
    }

    #[test]
    fn rejects_unknown_action_oversize_and_trailing_bytes() {
        let unknown = [0x93, 0x01, 0x01, 0x01, 0x01, 0x07, 0, 0, 0];
        assert_eq!(
            ItemStackRequestPacket::decode(&unknown),
            Err(ProtocolError::UnknownItemStackRequestAction(7))
        );

        let mut trailing = ItemStackRequestPacket::default().encode().unwrap();
        trailing.push(0);
        assert_eq!(
            ItemStackRequestPacket::decode(&trailing),
            Err(ProtocolError::InvalidInventoryPayload(
                "trailing bytes after payload"
            ))
        );

        let mut oversize = vec![0x93];
        oversize.extend_from_slice(&[0x80, 0x80, 0x80, 0x01]);
        assert!(ItemStackRequestPacket::decode(&oversize).is_err());

        let mut huge_extra = ByteWriter::new();
        huge_extra.write_var_i32(1);
        huge_extra.write_i16_le(1);
        huge_extra.write_var_u32(0);
        huge_extra.write_var_i32(0);
        huge_extra.write_var_u32((MAX_ITEM_EXTRA_DATA_BYTES + 1) as u32);
        let mut r = ByteReader::new(huge_extra.as_bytes());
        assert!(ItemStack::decode(&mut r).is_err());

        let bad_descriptor = [2, 1, 0, 1, 1, 99];
        let mut r = ByteReader::new(&bad_descriptor);
        assert!(RecipeIngredient::decode(&mut r).is_err());
    }
}
