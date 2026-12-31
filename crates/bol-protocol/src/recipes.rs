//! Protocol-766 crafting data, creative content, and recipe wire types.
//!
//! Layouts are pinned to `pmmp/BedrockProtocol` tag
//! `35.0.3+bedrock-1.21.50` (commit `c4d62581cb62d29ec426914c6b4d7e0ff835da9c`);
//! recipe/creative packet ordering and zero-based recipe network IDs follow
//! `pmmp/PocketMine-MP` `5.24.0` (`CraftingDataCache`, `CraftingDataPacket`,
//! `CreativeContentPacket`, and `protocol/types/recipe/*`).

use crate::inventory::{ItemStack, MAX_INVENTORY_STRING_BYTES, RecipeIngredient};
use crate::{ProtocolError, Result};
use bol_codec::{ByteReader, ByteWriter, PacketHeader};

/// `CraftingData` packet ID (`0x34` / `52`, S->C).
pub const CRAFTING_DATA_ID: u16 = 0x34;
/// `CreativeContent` packet ID (`0x91` / `145`, S->C).
pub const CREATIVE_CONTENT_ID: u16 = 0x91;

/// Crafting-data recipe entry type: shapeless crafting (`0`).
pub const RECIPE_ENTRY_SHAPELESS: i32 = 0;
/// Crafting-data recipe entry type: shaped crafting (`1`).
pub const RECIPE_ENTRY_SHAPED: i32 = 1;
/// Crafting-data recipe entry type: furnace without data (`2`).
pub const RECIPE_ENTRY_FURNACE: i32 = 2;
/// Crafting-data recipe entry type: furnace with data (`3`).
pub const RECIPE_ENTRY_FURNACE_DATA: i32 = 3;
/// Crafting-data recipe entry type: multi/recipe-book UID entry (`4`).
pub const RECIPE_ENTRY_MULTI: i32 = 4;
/// Crafting-data recipe entry type: user-data shapeless (`5`).
pub const RECIPE_ENTRY_USER_DATA_SHAPELESS: i32 = 5;
/// Crafting-data recipe entry type: shapeless chemistry (`6`).
pub const RECIPE_ENTRY_SHAPELESS_CHEMISTRY: i32 = 6;
/// Crafting-data recipe entry type: shaped chemistry (`7`).
pub const RECIPE_ENTRY_SHAPED_CHEMISTRY: i32 = 7;
/// Crafting-data recipe entry type: smithing transform (`8`).
pub const RECIPE_ENTRY_SMITHING_TRANSFORM: i32 = 8;
/// Crafting-data recipe entry type: smithing trim (`9`).
pub const RECIPE_ENTRY_SMITHING_TRIM: i32 = 9;

/// Maximum recipe entries accepted in one `CraftingData` packet.
pub const MAX_CRAFTING_RECIPES: usize = 4096;
/// Maximum recipe outputs per recipe.
pub const MAX_RECIPE_OUTPUTS: usize = 64;
/// Maximum ingredient/output entries per auxiliary crafting table.
pub const MAX_CRAFTING_AUX_ENTRIES: usize = 4096;
/// Maximum material-reducer outputs per recipe.
pub const MAX_MATERIAL_REDUCER_OUTPUTS: usize = 64;
/// Maximum shaped recipe dimensions accepted from the wire.
pub const MAX_RECIPE_GRID_DIM: i32 = 3;
/// Maximum unlocking ingredients per recipe unlocking requirement.
pub const MAX_UNLOCKING_INGREDIENTS: usize = 64;
/// Maximum creative-content entries accepted in one packet.
pub const MAX_CREATIVE_ENTRIES: usize = 4096;

/// A 16-byte UUID in canonical byte order.
///
/// On the Bedrock wire, each 8-byte half is reversed (two little-endian
/// 64-bit fields), matching PMMP `PacketSerializer::getUUID`/`putUUID`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Uuid([u8; 16]);

impl Uuid {
    /// Nil UUID (`00000000-0000-0000-0000-000000000000`).
    pub const NIL: Self = Self([0; 16]);

    /// Creates a UUID from canonical bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// Returns the canonical bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    /// Encodes the UUID in Bedrock's two reversed-8-byte-halves layout.
    pub fn encode(&self, w: &mut ByteWriter) {
        for half in self.0.chunks_exact(8) {
            for byte in half.iter().rev() {
                w.write_u8(*byte);
            }
        }
    }

    /// Decodes the UUID from Bedrock's two reversed-8-byte-halves layout.
    pub fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let mut out = [0u8; 16];
        for half_index in 0..2 {
            let mut half = [0u8; 8];
            for byte in &mut half {
                *byte = r.read_u8()?;
            }
            half.reverse();
            out[half_index * 8..(half_index + 1) * 8].copy_from_slice(&half);
        }
        Ok(Self(out))
    }
}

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
        return Err(ProtocolError::InvalidRecipePayload(
            "trailing bytes after payload",
        ));
    }
    Ok(())
}

fn read_count(r: &mut ByteReader<'_>, max: usize, what: &'static str) -> Result<usize> {
    let raw = r.read_var_u32()? as usize;
    if raw > max {
        return Err(ProtocolError::InvalidRecipePayload(what));
    }
    Ok(raw)
}

fn read_string_limited(r: &mut ByteReader<'_>, what: &'static str) -> Result<String> {
    let len = r.read_var_u32()? as usize;
    if len > MAX_INVENTORY_STRING_BYTES {
        return Err(ProtocolError::InvalidRecipePayload(what));
    }
    let bytes = r.read_slice(len)?;
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| ProtocolError::InvalidRecipePayload("string is not valid UTF-8"))
}

fn write_string_limited(w: &mut ByteWriter, s: &str) -> Result<()> {
    if s.len() > MAX_INVENTORY_STRING_BYTES {
        return Err(ProtocolError::InvalidRecipePayload(
            "recipe string exceeds limit",
        ));
    }
    let len = u32::try_from(s.len())
        .map_err(|_| ProtocolError::InvalidRecipePayload("string length overflow"))?;
    w.write_var_u32(len);
    w.write_bytes(s.as_bytes());
    Ok(())
}

fn read_bytes_limited(r: &mut ByteReader<'_>, what: &'static str) -> Result<Vec<u8>> {
    let len = r.read_var_u32()? as usize;
    if len > MAX_INVENTORY_STRING_BYTES {
        return Err(ProtocolError::InvalidRecipePayload(what));
    }
    Ok(r.read_slice(len)?.to_vec())
}

fn write_bytes_limited(w: &mut ByteWriter, bytes: &[u8]) -> Result<()> {
    if bytes.len() > MAX_INVENTORY_STRING_BYTES {
        return Err(ProtocolError::InvalidRecipePayload(
            "recipe identifier exceeds limit",
        ));
    }
    let len = u32::try_from(bytes.len())
        .map_err(|_| ProtocolError::InvalidRecipePayload("identifier length overflow"))?;
    w.write_var_u32(len);
    w.write_bytes(bytes);
    Ok(())
}

fn write_recipe_net_id(w: &mut ByteWriter, id: u32) {
    w.write_var_u32(id);
}

fn read_recipe_net_id(r: &mut ByteReader<'_>) -> Result<u32> {
    Ok(r.read_var_u32()?)
}

/// `RecipeUnlockingRequirement`: optional unlocking ingredient list.
///
/// The wire bool is `true` when the requirement list is absent. When `false`,
/// a `VarUInt` count followed by that many [`RecipeIngredient`]s follows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipeUnlockingRequirement {
    /// Unlocking ingredients, or `None` when no list is sent.
    pub unlocking_ingredients: Option<Vec<RecipeIngredient>>,
}

impl RecipeUnlockingRequirement {
    /// Creates a requirement with no unlocking ingredient list.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            unlocking_ingredients: None,
        }
    }

    fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        match &self.unlocking_ingredients {
            None => w.write_bool(true),
            Some(ingredients) => {
                if ingredients.len() > MAX_UNLOCKING_INGREDIENTS {
                    return Err(ProtocolError::InvalidRecipePayload(
                        "too many unlocking ingredients",
                    ));
                }
                w.write_bool(false);
                w.write_var_u32(ingredients.len() as u32);
                for ingredient in ingredients {
                    ingredient.encode(w)?;
                }
            }
        }
        Ok(())
    }

    fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let absent = r.read_bool()?;
        if absent {
            return Ok(Self::none());
        }
        let count = read_count(
            r,
            MAX_UNLOCKING_INGREDIENTS,
            "too many unlocking ingredients",
        )?;
        let mut ingredients = Vec::with_capacity(count);
        for _ in 0..count {
            ingredients.push(RecipeIngredient::decode(r)?);
        }
        Ok(Self {
            unlocking_ingredients: Some(ingredients),
        })
    }
}

fn validate_recipe_type_id(type_id: i32, allowed: &[i32]) -> Result<()> {
    if allowed.contains(&type_id) {
        Ok(())
    } else {
        Err(ProtocolError::UnknownRecipeType(type_id))
    }
}

fn validate_outputs_count(len: usize) -> Result<()> {
    if len > MAX_RECIPE_OUTPUTS {
        Err(ProtocolError::InvalidRecipePayload(
            "too many recipe outputs",
        ))
    } else {
        Ok(())
    }
}

fn write_outputs(w: &mut ByteWriter, outputs: &[ItemStack]) -> Result<()> {
    validate_outputs_count(outputs.len())?;
    w.write_var_u32(outputs.len() as u32);
    for output in outputs {
        output.encode(w)?;
    }
    Ok(())
}

fn read_outputs(r: &mut ByteReader<'_>) -> Result<Vec<ItemStack>> {
    let count = read_count(r, MAX_RECIPE_OUTPUTS, "too many recipe outputs")?;
    let mut outputs = Vec::with_capacity(count);
    for _ in 0..count {
        outputs.push(ItemStack::decode(r)?);
    }
    Ok(outputs)
}

/// Shaped crafting recipe (`type_id` `1` or `7`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShapedRecipe {
    /// Wire recipe type ID (`1` or `7`).
    pub type_id: i32,
    /// Opaque recipe identifier bytes (BE-packed network ID or UTF-8 text).
    pub recipe_id: Vec<u8>,
    /// Grid width (`1..=3`).
    pub width: i32,
    /// Grid height (`1..=3`).
    pub height: i32,
    /// Ingredient grid in row-major order (`height` rows of `width` cells).
    pub input: Vec<Vec<RecipeIngredient>>,
    /// Result stacks.
    pub output: Vec<ItemStack>,
    /// Recipe UUID.
    pub uuid: Uuid,
    /// Crafting block tag (e.g. `crafting_table`).
    pub block: String,
    /// Recipe priority.
    pub priority: i32,
    /// Crafting-symmetric hint (preserved on the wire; matching is mirrored).
    pub symmetric: bool,
    /// Unlocking requirement.
    pub unlocking_requirement: RecipeUnlockingRequirement,
    /// Network recipe ID (`VarUInt`).
    pub recipe_net_id: u32,
}

impl ShapedRecipe {
    /// Validates shaped dimensions and grid consistency.
    pub fn validate(&self) -> Result<()> {
        validate_recipe_type_id(
            self.type_id,
            &[RECIPE_ENTRY_SHAPED, RECIPE_ENTRY_SHAPED_CHEMISTRY],
        )?;
        if !(1..=MAX_RECIPE_GRID_DIM).contains(&self.width)
            || !(1..=MAX_RECIPE_GRID_DIM).contains(&self.height)
        {
            return Err(ProtocolError::InvalidRecipePayload(
                "shaped recipe dimensions must be 1..=3",
            ));
        }
        if self.input.len() != self.height as usize
            || self
                .input
                .iter()
                .any(|row| row.len() != self.width as usize)
        {
            return Err(ProtocolError::InvalidRecipePayload(
                "shaped recipe input does not match dimensions",
            ));
        }
        validate_outputs_count(self.output.len())?;
        Ok(())
    }

    fn encode_payload(&self, w: &mut ByteWriter) -> Result<()> {
        self.validate()?;
        write_bytes_limited(w, &self.recipe_id)?;
        w.write_var_i32(self.width);
        w.write_var_i32(self.height);
        for row in &self.input {
            for ingredient in row {
                ingredient.encode(w)?;
            }
        }
        write_outputs(w, &self.output)?;
        self.uuid.encode(w);
        write_string_limited(w, &self.block)?;
        w.write_var_i32(self.priority);
        w.write_bool(self.symmetric);
        self.unlocking_requirement.encode(w)?;
        write_recipe_net_id(w, self.recipe_net_id);
        Ok(())
    }

    fn decode_payload(type_id: i32, r: &mut ByteReader<'_>) -> Result<Self> {
        validate_recipe_type_id(
            type_id,
            &[RECIPE_ENTRY_SHAPED, RECIPE_ENTRY_SHAPED_CHEMISTRY],
        )?;
        let recipe_id = read_bytes_limited(r, "recipe id exceeds limit")?;
        let width = r.read_var_i32()?;
        let height = r.read_var_i32()?;
        if !(1..=MAX_RECIPE_GRID_DIM).contains(&width)
            || !(1..=MAX_RECIPE_GRID_DIM).contains(&height)
        {
            return Err(ProtocolError::InvalidRecipePayload(
                "shaped recipe dimensions must be 1..=3",
            ));
        }
        let mut input = Vec::with_capacity(height as usize);
        for _ in 0..height {
            let mut row = Vec::with_capacity(width as usize);
            for _ in 0..width {
                row.push(RecipeIngredient::decode(r)?);
            }
            input.push(row);
        }
        let output = read_outputs(r)?;
        let uuid = Uuid::decode(r)?;
        let block = read_string_limited(r, "recipe block name exceeds limit")?;
        let priority = r.read_var_i32()?;
        let symmetric = r.read_bool()?;
        let unlocking_requirement = RecipeUnlockingRequirement::decode(r)?;
        let recipe_net_id = read_recipe_net_id(r)?;
        let recipe = Self {
            type_id,
            recipe_id,
            width,
            height,
            input,
            output,
            uuid,
            block,
            priority,
            symmetric,
            unlocking_requirement,
            recipe_net_id,
        };
        recipe.validate()?;
        Ok(recipe)
    }
}

/// Shapeless crafting recipe (`type_id` `0`, `5`, or `6`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShapelessRecipe {
    /// Wire recipe type ID (`0`, `5`, or `6`).
    pub type_id: i32,
    /// Opaque recipe identifier bytes (BE-packed network ID or UTF-8 text).
    pub recipe_id: Vec<u8>,
    /// Ingredient list.
    pub input: Vec<RecipeIngredient>,
    /// Result stacks.
    pub output: Vec<ItemStack>,
    /// Recipe UUID.
    pub uuid: Uuid,
    /// Crafting block tag.
    pub block: String,
    /// Recipe priority.
    pub priority: i32,
    /// Unlocking requirement.
    pub unlocking_requirement: RecipeUnlockingRequirement,
    /// Network recipe ID.
    pub recipe_net_id: u32,
}

impl ShapelessRecipe {
    /// Validates recipe type and list bounds.
    pub fn validate(&self) -> Result<()> {
        validate_recipe_type_id(
            self.type_id,
            &[
                RECIPE_ENTRY_SHAPELESS,
                RECIPE_ENTRY_USER_DATA_SHAPELESS,
                RECIPE_ENTRY_SHAPELESS_CHEMISTRY,
            ],
        )?;
        if self.input.len() > MAX_UNLOCKING_INGREDIENTS {
            return Err(ProtocolError::InvalidRecipePayload(
                "too many shapeless ingredients",
            ));
        }
        validate_outputs_count(self.output.len())?;
        Ok(())
    }

    fn encode_payload(&self, w: &mut ByteWriter) -> Result<()> {
        self.validate()?;
        write_bytes_limited(w, &self.recipe_id)?;
        w.write_var_u32(self.input.len() as u32);
        for ingredient in &self.input {
            ingredient.encode(w)?;
        }
        write_outputs(w, &self.output)?;
        self.uuid.encode(w);
        write_string_limited(w, &self.block)?;
        w.write_var_i32(self.priority);
        self.unlocking_requirement.encode(w)?;
        write_recipe_net_id(w, self.recipe_net_id);
        Ok(())
    }

    fn decode_payload(type_id: i32, r: &mut ByteReader<'_>) -> Result<Self> {
        validate_recipe_type_id(
            type_id,
            &[
                RECIPE_ENTRY_SHAPELESS,
                RECIPE_ENTRY_USER_DATA_SHAPELESS,
                RECIPE_ENTRY_SHAPELESS_CHEMISTRY,
            ],
        )?;
        let recipe_id = read_bytes_limited(r, "recipe id exceeds limit")?;
        let count = read_count(
            r,
            MAX_UNLOCKING_INGREDIENTS,
            "too many shapeless ingredients",
        )?;
        let mut input = Vec::with_capacity(count);
        for _ in 0..count {
            input.push(RecipeIngredient::decode(r)?);
        }
        let output = read_outputs(r)?;
        let uuid = Uuid::decode(r)?;
        let block = read_string_limited(r, "recipe block name exceeds limit")?;
        let priority = r.read_var_i32()?;
        let unlocking_requirement = RecipeUnlockingRequirement::decode(r)?;
        let recipe_net_id = read_recipe_net_id(r)?;
        let recipe = Self {
            type_id,
            recipe_id,
            input,
            output,
            uuid,
            block,
            priority,
            unlocking_requirement,
            recipe_net_id,
        };
        recipe.validate()?;
        Ok(recipe)
    }
}

/// Furnace recipe (`type_id` `2` without input meta, or `3` with input meta).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FurnaceRecipe {
    /// Wire recipe type ID (`2` or `3`).
    pub type_id: i32,
    /// Input item ID.
    pub input_id: i32,
    /// Input aux value; required for type `3`, absent for type `2`.
    pub input_meta: Option<i32>,
    /// Smelting result stack.
    pub result: ItemStack,
    /// Furnace block tag.
    pub block: String,
}

impl FurnaceRecipe {
    /// Validates recipe type and input-meta presence.
    pub fn validate(&self) -> Result<()> {
        match self.type_id {
            RECIPE_ENTRY_FURNACE => {
                if self.input_meta.is_some() {
                    return Err(ProtocolError::InvalidRecipePayload(
                        "furnace recipe type 2 must not carry input meta",
                    ));
                }
            }
            RECIPE_ENTRY_FURNACE_DATA => {
                if self.input_meta.is_none() {
                    return Err(ProtocolError::InvalidRecipePayload(
                        "furnace recipe type 3 requires input meta",
                    ));
                }
            }
            other => return Err(ProtocolError::UnknownRecipeType(other)),
        }
        Ok(())
    }

    fn encode_payload(&self, w: &mut ByteWriter) -> Result<()> {
        self.validate()?;
        w.write_var_i32(self.input_id);
        if self.type_id == RECIPE_ENTRY_FURNACE_DATA {
            w.write_var_i32(self.input_meta.expect("validated furnace meta"));
        }
        self.result.encode(w)?;
        write_string_limited(w, &self.block)?;
        Ok(())
    }

    fn decode_payload(type_id: i32, r: &mut ByteReader<'_>) -> Result<Self> {
        if type_id != RECIPE_ENTRY_FURNACE && type_id != RECIPE_ENTRY_FURNACE_DATA {
            return Err(ProtocolError::UnknownRecipeType(type_id));
        }
        let input_id = r.read_var_i32()?;
        let input_meta = if type_id == RECIPE_ENTRY_FURNACE_DATA {
            Some(r.read_var_i32()?)
        } else {
            None
        };
        let result = ItemStack::decode(r)?;
        let block = read_string_limited(r, "furnace block name exceeds limit")?;
        Ok(Self {
            type_id,
            input_id,
            input_meta,
            result,
            block,
        })
    }
}

/// Multi/recipe-book UUID entry (`type_id` `4`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiRecipe {
    /// Recipe UUID.
    pub uuid: Uuid,
    /// Network recipe ID.
    pub recipe_net_id: u32,
}

impl MultiRecipe {
    fn encode_payload(&self, w: &mut ByteWriter) {
        self.uuid.encode(w);
        write_recipe_net_id(w, self.recipe_net_id);
    }

    fn decode_payload(r: &mut ByteReader<'_>) -> Result<Self> {
        Ok(Self {
            uuid: Uuid::decode(r)?,
            recipe_net_id: read_recipe_net_id(r)?,
        })
    }
}

/// Smithing transform recipe (`type_id` `8`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmithingTransformRecipe {
    /// Opaque recipe identifier bytes (BE-packed network ID or UTF-8 text).
    pub recipe_id: Vec<u8>,
    /// Template ingredient.
    pub template: RecipeIngredient,
    /// Base input ingredient.
    pub input: RecipeIngredient,
    /// Addition ingredient.
    pub addition: RecipeIngredient,
    /// Transformation result.
    pub output: ItemStack,
    /// Smithing block tag.
    pub block: String,
    /// Network recipe ID.
    pub recipe_net_id: u32,
}

impl SmithingTransformRecipe {
    fn encode_payload(&self, w: &mut ByteWriter) -> Result<()> {
        write_bytes_limited(w, &self.recipe_id)?;
        self.template.encode(w)?;
        self.input.encode(w)?;
        self.addition.encode(w)?;
        self.output.encode(w)?;
        write_string_limited(w, &self.block)?;
        write_recipe_net_id(w, self.recipe_net_id);
        Ok(())
    }

    fn decode_payload(r: &mut ByteReader<'_>) -> Result<Self> {
        Ok(Self {
            recipe_id: read_bytes_limited(r, "recipe id exceeds limit")?,
            template: RecipeIngredient::decode(r)?,
            input: RecipeIngredient::decode(r)?,
            addition: RecipeIngredient::decode(r)?,
            output: ItemStack::decode(r)?,
            block: read_string_limited(r, "smithing block name exceeds limit")?,
            recipe_net_id: read_recipe_net_id(r)?,
        })
    }
}

/// Smithing trim recipe (`type_id` `9`, no output stack on the wire).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmithingTrimRecipe {
    /// Opaque recipe identifier bytes (BE-packed network ID or UTF-8 text).
    pub recipe_id: Vec<u8>,
    /// Template ingredient.
    pub template: RecipeIngredient,
    /// Base input ingredient.
    pub input: RecipeIngredient,
    /// Addition ingredient.
    pub addition: RecipeIngredient,
    /// Smithing block tag.
    pub block: String,
    /// Network recipe ID.
    pub recipe_net_id: u32,
}

impl SmithingTrimRecipe {
    fn encode_payload(&self, w: &mut ByteWriter) -> Result<()> {
        write_bytes_limited(w, &self.recipe_id)?;
        self.template.encode(w)?;
        self.input.encode(w)?;
        self.addition.encode(w)?;
        write_string_limited(w, &self.block)?;
        write_recipe_net_id(w, self.recipe_net_id);
        Ok(())
    }

    fn decode_payload(r: &mut ByteReader<'_>) -> Result<Self> {
        Ok(Self {
            recipe_id: read_bytes_limited(r, "recipe id exceeds limit")?,
            template: RecipeIngredient::decode(r)?,
            input: RecipeIngredient::decode(r)?,
            addition: RecipeIngredient::decode(r)?,
            block: read_string_limited(r, "smithing block name exceeds limit")?,
            recipe_net_id: read_recipe_net_id(r)?,
        })
    }
}

/// One typed recipe entry in a `CraftingData` packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecipeWithTypeId {
    /// Shaped recipe (type IDs `1`, `7`).
    Shaped(ShapedRecipe),
    /// Shapeless recipe (type IDs `0`, `5`, `6`).
    Shapeless(ShapelessRecipe),
    /// Furnace recipe (type IDs `2`, `3`).
    Furnace(FurnaceRecipe),
    /// Multi/UUID recipe entry (type ID `4`).
    Multi(MultiRecipe),
    /// Smithing transform recipe (type ID `8`).
    SmithingTransform(SmithingTransformRecipe),
    /// Smithing trim recipe (type ID `9`).
    SmithingTrim(SmithingTrimRecipe),
}

impl RecipeWithTypeId {
    /// Returns the wire type ID.
    #[must_use]
    pub const fn type_id(&self) -> i32 {
        match self {
            Self::Shaped(r) => r.type_id,
            Self::Shapeless(r) => r.type_id,
            Self::Furnace(r) => r.type_id,
            Self::Multi(_) => RECIPE_ENTRY_MULTI,
            Self::SmithingTransform(_) => RECIPE_ENTRY_SMITHING_TRANSFORM,
            Self::SmithingTrim(_) => RECIPE_ENTRY_SMITHING_TRIM,
        }
    }

    fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        w.write_var_i32(self.type_id());
        match self {
            Self::Shaped(r) => r.encode_payload(w),
            Self::Shapeless(r) => r.encode_payload(w),
            Self::Furnace(r) => r.encode_payload(w),
            Self::Multi(r) => {
                r.encode_payload(w);
                Ok(())
            }
            Self::SmithingTransform(r) => r.encode_payload(w),
            Self::SmithingTrim(r) => r.encode_payload(w),
        }
    }

    fn decode(type_id: i32, r: &mut ByteReader<'_>) -> Result<Self> {
        Ok(match type_id {
            RECIPE_ENTRY_SHAPELESS
            | RECIPE_ENTRY_USER_DATA_SHAPELESS
            | RECIPE_ENTRY_SHAPELESS_CHEMISTRY => {
                Self::Shapeless(ShapelessRecipe::decode_payload(type_id, r)?)
            }
            RECIPE_ENTRY_SHAPED | RECIPE_ENTRY_SHAPED_CHEMISTRY => {
                Self::Shaped(ShapedRecipe::decode_payload(type_id, r)?)
            }
            RECIPE_ENTRY_FURNACE | RECIPE_ENTRY_FURNACE_DATA => {
                Self::Furnace(FurnaceRecipe::decode_payload(type_id, r)?)
            }
            RECIPE_ENTRY_MULTI => Self::Multi(MultiRecipe::decode_payload(r)?),
            RECIPE_ENTRY_SMITHING_TRANSFORM => {
                Self::SmithingTransform(SmithingTransformRecipe::decode_payload(r)?)
            }
            RECIPE_ENTRY_SMITHING_TRIM => {
                Self::SmithingTrim(SmithingTrimRecipe::decode_payload(r)?)
            }
            other => return Err(ProtocolError::UnknownRecipeType(other)),
        })
    }
}

/// Potion brewing type recipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PotionTypeRecipe {
    /// Input potion item ID.
    pub input_item_id: i32,
    /// Input potion aux value.
    pub input_item_meta: i32,
    /// Ingredient item ID.
    pub ingredient_item_id: i32,
    /// Ingredient aux value.
    pub ingredient_item_meta: i32,
    /// Output potion item ID.
    pub output_item_id: i32,
    /// Output potion aux value.
    pub output_item_meta: i32,
}

impl PotionTypeRecipe {
    fn encode(&self, w: &mut ByteWriter) {
        w.write_var_i32(self.input_item_id);
        w.write_var_i32(self.input_item_meta);
        w.write_var_i32(self.ingredient_item_id);
        w.write_var_i32(self.ingredient_item_meta);
        w.write_var_i32(self.output_item_id);
        w.write_var_i32(self.output_item_meta);
    }

    fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        Ok(Self {
            input_item_id: r.read_var_i32()?,
            input_item_meta: r.read_var_i32()?,
            ingredient_item_id: r.read_var_i32()?,
            ingredient_item_meta: r.read_var_i32()?,
            output_item_id: r.read_var_i32()?,
            output_item_meta: r.read_var_i32()?,
        })
    }
}

/// Potion container-change recipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PotionContainerChangeRecipe {
    /// Input container item ID.
    pub input_item_id: i32,
    /// Ingredient item ID.
    pub ingredient_item_id: i32,
    /// Output container item ID.
    pub output_item_id: i32,
}

impl PotionContainerChangeRecipe {
    fn encode(&self, w: &mut ByteWriter) {
        w.write_var_i32(self.input_item_id);
        w.write_var_i32(self.ingredient_item_id);
        w.write_var_i32(self.output_item_id);
    }

    fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        Ok(Self {
            input_item_id: r.read_var_i32()?,
            ingredient_item_id: r.read_var_i32()?,
            output_item_id: r.read_var_i32()?,
        })
    }
}

/// Material-reducer output item/count entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaterialReducerRecipeOutput {
    /// Output item ID (`VarInt`).
    pub item_id: i32,
    /// Output item count (`VarInt`).
    pub count: i32,
}

/// Material-reducer recipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterialReducerRecipe {
    /// Input item ID.
    pub input_item_id: i32,
    /// Input aux value.
    pub input_item_meta: i32,
    /// Reduced outputs.
    pub outputs: Vec<MaterialReducerRecipeOutput>,
}

impl MaterialReducerRecipe {
    fn combined_input(&self) -> Result<i32> {
        if self.input_item_id < 0
            || self.input_item_meta < 0
            || self.input_item_id > 0x7fff
            || self.input_item_meta > 0x7fff
        {
            return Err(ProtocolError::InvalidRecipePayload(
                "material reducer input id/meta out of 15-bit range",
            ));
        }
        Ok((self.input_item_id << 16) | self.input_item_meta)
    }

    fn encode(&self, w: &mut ByteWriter) -> Result<()> {
        w.write_var_i32(self.combined_input()?);
        if self.outputs.len() > MAX_MATERIAL_REDUCER_OUTPUTS {
            return Err(ProtocolError::InvalidRecipePayload(
                "too many material reducer outputs",
            ));
        }
        w.write_var_u32(self.outputs.len() as u32);
        for output in &self.outputs {
            w.write_var_i32(output.item_id);
            w.write_var_i32(output.count);
        }
        Ok(())
    }

    fn decode(r: &mut ByteReader<'_>) -> Result<Self> {
        let combined = r.read_var_i32()?;
        if combined < 0 {
            return Err(ProtocolError::InvalidRecipePayload(
                "negative material reducer input id/meta",
            ));
        }
        let input_item_id = combined >> 16;
        let input_item_meta = combined & 0x7fff;
        if input_item_id > 0x7fff || input_item_meta > 0x7fff {
            return Err(ProtocolError::InvalidRecipePayload(
                "material reducer input id/meta out of 15-bit range",
            ));
        }
        let count = read_count(
            r,
            MAX_MATERIAL_REDUCER_OUTPUTS,
            "too many material reducer outputs",
        )?;
        let mut outputs = Vec::with_capacity(count);
        for _ in 0..count {
            outputs.push(MaterialReducerRecipeOutput {
                item_id: r.read_var_i32()?,
                count: r.read_var_i32()?,
            });
        }
        Ok(Self {
            input_item_id,
            input_item_meta,
            outputs,
        })
    }
}

/// `CraftingData` packet (`0x34`, S->C).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CraftingData {
    /// Recipe entries with type IDs.
    pub recipes_with_type_ids: Vec<RecipeWithTypeId>,
    /// Potion-type recipes.
    pub potion_type_recipes: Vec<PotionTypeRecipe>,
    /// Potion-container recipes.
    pub potion_container_recipes: Vec<PotionContainerChangeRecipe>,
    /// Material-reducer recipes.
    pub material_reducer_recipes: Vec<MaterialReducerRecipe>,
    /// Whether recipes should be cleaned/cleared before applying.
    pub clean_recipes: bool,
}

impl CraftingData {
    /// Returns a packet with no recipes and `clean_recipes = true`.
    #[must_use]
    pub fn empty_clean() -> Self {
        Self {
            clean_recipes: true,
            ..Self::default()
        }
    }

    /// Encodes this packet including its packet header.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.recipes_with_type_ids.len() > MAX_CRAFTING_RECIPES {
            return Err(ProtocolError::InvalidRecipePayload(
                "too many crafting recipes",
            ));
        }
        if self.potion_type_recipes.len() > MAX_CRAFTING_AUX_ENTRIES {
            return Err(ProtocolError::InvalidRecipePayload(
                "too many potion type recipes",
            ));
        }
        if self.potion_container_recipes.len() > MAX_CRAFTING_AUX_ENTRIES {
            return Err(ProtocolError::InvalidRecipePayload(
                "too many potion container recipes",
            ));
        }
        if self.material_reducer_recipes.len() > MAX_CRAFTING_AUX_ENTRIES {
            return Err(ProtocolError::InvalidRecipePayload(
                "too many material reducer recipes",
            ));
        }
        let mut w = write_header(CRAFTING_DATA_ID);
        w.write_var_u32(self.recipes_with_type_ids.len() as u32);
        for recipe in &self.recipes_with_type_ids {
            recipe.encode(&mut w)?;
        }
        w.write_var_u32(self.potion_type_recipes.len() as u32);
        for recipe in &self.potion_type_recipes {
            recipe.encode(&mut w);
        }
        w.write_var_u32(self.potion_container_recipes.len() as u32);
        for recipe in &self.potion_container_recipes {
            recipe.encode(&mut w);
        }
        w.write_var_u32(self.material_reducer_recipes.len() as u32);
        for recipe in &self.material_reducer_recipes {
            recipe.encode(&mut w)?;
        }
        w.write_bool(self.clean_recipes);
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, CRAFTING_DATA_ID)?;
        let recipe_count = read_count(&mut r, MAX_CRAFTING_RECIPES, "too many crafting recipes")?;
        let mut recipes_with_type_ids = Vec::with_capacity(recipe_count);
        for _ in 0..recipe_count {
            let type_id = r.read_var_i32()?;
            recipes_with_type_ids.push(RecipeWithTypeId::decode(type_id, &mut r)?);
        }
        let potion_count = read_count(
            &mut r,
            MAX_CRAFTING_AUX_ENTRIES,
            "too many potion type recipes",
        )?;
        let mut potion_type_recipes = Vec::with_capacity(potion_count);
        for _ in 0..potion_count {
            potion_type_recipes.push(PotionTypeRecipe::decode(&mut r)?);
        }
        let container_count = read_count(
            &mut r,
            MAX_CRAFTING_AUX_ENTRIES,
            "too many potion container recipes",
        )?;
        let mut potion_container_recipes = Vec::with_capacity(container_count);
        for _ in 0..container_count {
            potion_container_recipes.push(PotionContainerChangeRecipe::decode(&mut r)?);
        }
        let reducer_count = read_count(
            &mut r,
            MAX_CRAFTING_AUX_ENTRIES,
            "too many material reducer recipes",
        )?;
        let mut material_reducer_recipes = Vec::with_capacity(reducer_count);
        for _ in 0..reducer_count {
            material_reducer_recipes.push(MaterialReducerRecipe::decode(&mut r)?);
        }
        let clean_recipes = r.read_bool()?;
        ensure_exhausted(&r)?;
        Ok(Self {
            recipes_with_type_ids,
            potion_type_recipes,
            potion_container_recipes,
            material_reducer_recipes,
            clean_recipes,
        })
    }
}

/// Creative-content entry: network entry ID + item stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreativeContentEntry {
    /// Creative item network ID (`VarUInt`).
    pub entry_id: u32,
    /// Item stack (encoded without a stack network ID).
    pub item: ItemStack,
}

/// `CreativeContent` packet (`0x91`, S->C).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CreativeContent {
    /// Creative entries.
    pub entries: Vec<CreativeContentEntry>,
}

impl CreativeContent {
    /// Encodes this packet including its packet header.
    pub fn encode(&self) -> Result<Vec<u8>> {
        if self.entries.len() > MAX_CREATIVE_ENTRIES {
            return Err(ProtocolError::InvalidRecipePayload(
                "too many creative content entries",
            ));
        }
        let mut w = write_header(CREATIVE_CONTENT_ID);
        w.write_var_u32(self.entries.len() as u32);
        for entry in &self.entries {
            w.write_var_u32(entry.entry_id);
            entry.item.encode(&mut w)?;
        }
        Ok(w.into_bytes())
    }

    /// Decodes this packet.
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = read_expected_header(bytes, CREATIVE_CONTENT_ID)?;
        let count = read_count(
            &mut r,
            MAX_CREATIVE_ENTRIES,
            "too many creative content entries",
        )?;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            entries.push(CreativeContentEntry {
                entry_id: r.read_var_u32()?,
                item: ItemStack::decode(&mut r)?,
            });
        }
        ensure_exhausted(&r)?;
        Ok(Self { entries })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::{ItemDescriptor, RecipeIngredient};

    fn stack(id: i32, count: u8, meta: u32) -> ItemStack {
        ItemStack {
            id,
            count,
            meta,
            block_runtime_id: 0,
            raw_extra_data: Vec::new(),
        }
    }

    fn ingredient(id: i16, meta: i16) -> RecipeIngredient {
        RecipeIngredient {
            descriptor: Some(ItemDescriptor::IntIdMeta { id, meta }),
            count: 1,
        }
    }

    fn unlocking() -> RecipeUnlockingRequirement {
        RecipeUnlockingRequirement::none()
    }

    #[test]
    fn uuid_wire_layout_reverses_each_half() {
        let uuid = Uuid::from_bytes([
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15,
            0x16, 0x17,
        ]);
        let mut w = ByteWriter::new();
        uuid.encode(&mut w);
        assert_eq!(
            w.as_bytes(),
            &[
                0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01, 0x00, 0x17, 0x16, 0x15, 0x14, 0x13, 0x12,
                0x11, 0x10
            ]
        );
        let mut r = ByteReader::new(w.as_bytes());
        assert_eq!(Uuid::decode(&mut r).unwrap(), uuid);
        assert!(r.is_empty());

        let mut nil = ByteWriter::new();
        Uuid::NIL.encode(&mut nil);
        assert_eq!(nil.as_bytes(), &[0u8; 16]);
    }

    #[test]
    fn shaped_and_shapeless_recipe_roundtrip() {
        let shaped = RecipeWithTypeId::Shaped(ShapedRecipe {
            type_id: RECIPE_ENTRY_SHAPED,
            recipe_id: "1700000001".as_bytes().to_vec(),
            width: 2,
            height: 2,
            input: vec![
                vec![
                    ingredient(5, 0),
                    RecipeIngredient {
                        descriptor: None,
                        count: 0,
                    },
                ],
                vec![
                    RecipeIngredient {
                        descriptor: None,
                        count: 0,
                    },
                    ingredient(5, 0),
                ],
            ],
            output: vec![stack(9, 2, 1)],
            uuid: Uuid::NIL,
            block: "crafting_table".to_owned(),
            priority: 50,
            symmetric: true,
            unlocking_requirement: unlocking(),
            recipe_net_id: 1,
        });
        let shapeless = RecipeWithTypeId::Shapeless(ShapelessRecipe {
            type_id: RECIPE_ENTRY_SHAPELESS,
            recipe_id: "1700000002".as_bytes().to_vec(),
            input: vec![
                ingredient(5, 0),
                RecipeIngredient {
                    descriptor: Some(ItemDescriptor::Tag("minecraft:planks".to_owned())),
                    count: 1,
                },
            ],
            output: vec![stack(9, 4, 0)],
            uuid: Uuid::from_bytes([0xAB; 16]),
            block: "crafting_table".to_owned(),
            priority: 50,
            unlocking_requirement: RecipeUnlockingRequirement {
                unlocking_ingredients: Some(vec![ingredient(5, 2)]),
            },
            recipe_net_id: 2,
        });
        let packet = CraftingData {
            recipes_with_type_ids: vec![shaped, shapeless],
            clean_recipes: true,
            ..CraftingData::default()
        };
        let bytes = packet.encode().unwrap();
        assert_eq!(bytes[0], CRAFTING_DATA_ID as u8);
        assert_eq!(CraftingData::decode(&bytes).unwrap(), packet);
    }

    #[test]
    fn binary_recipe_ids_roundtrip_without_utf8() {
        let shaped = RecipeWithTypeId::Shaped(ShapedRecipe {
            type_id: RECIPE_ENTRY_SHAPED,
            recipe_id: vec![0x00, 0x00, 0x00, 0x80],
            width: 1,
            height: 1,
            input: vec![vec![ingredient(5, 0)]],
            output: vec![stack(9, 1, 0)],
            uuid: Uuid::NIL,
            block: "crafting_table".to_owned(),
            priority: 50,
            symmetric: true,
            unlocking_requirement: unlocking(),
            recipe_net_id: 128,
        });
        let shapeless = RecipeWithTypeId::Shapeless(ShapelessRecipe {
            type_id: RECIPE_ENTRY_SHAPELESS,
            recipe_id: vec![0xFF, 0xFE, 0x00, 0x81],
            input: vec![ingredient(6, 0)],
            output: vec![stack(10, 1, 0)],
            uuid: Uuid::NIL,
            block: "crafting_table".to_owned(),
            priority: 50,
            unlocking_requirement: unlocking(),
            recipe_net_id: 129,
        });
        let packet = CraftingData {
            recipes_with_type_ids: vec![shaped, shapeless],
            clean_recipes: true,
            ..CraftingData::default()
        };
        let bytes = packet.encode().unwrap();
        let decoded = CraftingData::decode(&bytes).unwrap();
        assert_eq!(decoded, packet);
        let RecipeWithTypeId::Shaped(decoded_shaped) = &decoded.recipes_with_type_ids[0] else {
            panic!("expected shaped recipe");
        };
        assert_eq!(decoded_shaped.recipe_id, vec![0x00, 0x00, 0x00, 0x80]);
    }

    #[test]
    fn all_recipe_families_and_aux_tables_roundtrip() {
        let packet = CraftingData {
            recipes_with_type_ids: vec![
                RecipeWithTypeId::Shaped(ShapedRecipe {
                    type_id: RECIPE_ENTRY_SHAPED_CHEMISTRY,
                    recipe_id: "chem_shaped".as_bytes().to_vec(),
                    width: 1,
                    height: 1,
                    input: vec![vec![ingredient(7, 3)]],
                    output: vec![stack(8, 1, 0)],
                    uuid: Uuid::NIL,
                    block: "crafting_table".to_owned(),
                    priority: 50,
                    symmetric: false,
                    unlocking_requirement: unlocking(),
                    recipe_net_id: 10,
                }),
                RecipeWithTypeId::Shapeless(ShapelessRecipe {
                    type_id: RECIPE_ENTRY_SHAPELESS_CHEMISTRY,
                    recipe_id: "chem_shapeless".as_bytes().to_vec(),
                    input: vec![ingredient(7, 0)],
                    output: vec![stack(8, 1, 0)],
                    uuid: Uuid::NIL,
                    block: "crafting_table".to_owned(),
                    priority: 50,
                    unlocking_requirement: unlocking(),
                    recipe_net_id: 11,
                }),
                RecipeWithTypeId::Furnace(FurnaceRecipe {
                    type_id: RECIPE_ENTRY_FURNACE,
                    input_id: 12,
                    input_meta: None,
                    result: stack(13, 1, 0),
                    block: "furnace".to_owned(),
                }),
                RecipeWithTypeId::Furnace(FurnaceRecipe {
                    type_id: RECIPE_ENTRY_FURNACE_DATA,
                    input_id: 12,
                    input_meta: Some(3),
                    result: stack(13, 1, 0),
                    block: "blast_furnace".to_owned(),
                }),
                RecipeWithTypeId::Multi(MultiRecipe {
                    uuid: Uuid::from_bytes([
                        0x44, 0x22, 0xB0, 0x75, 0x4B, 0xA1, 0x40, 0xAE, 0x87, 0x89, 0xAF, 0x86,
                        0x8D, 0x56, 0xF6, 0xCE,
                    ]),
                    recipe_net_id: 12,
                }),
                RecipeWithTypeId::SmithingTransform(SmithingTransformRecipe {
                    recipe_id: "smith_transform".as_bytes().to_vec(),
                    template: ingredient(1, 0),
                    input: ingredient(2, 1),
                    addition: ingredient(3, 2),
                    output: stack(4, 1, 0),
                    block: "smithing_table".to_owned(),
                    recipe_net_id: 13,
                }),
                RecipeWithTypeId::SmithingTrim(SmithingTrimRecipe {
                    recipe_id: "smith_trim".as_bytes().to_vec(),
                    template: ingredient(1, 0),
                    input: ingredient(2, 1),
                    addition: ingredient(3, 2),
                    block: "smithing_table".to_owned(),
                    recipe_net_id: 14,
                }),
            ],
            potion_type_recipes: vec![PotionTypeRecipe {
                input_item_id: 20,
                input_item_meta: 1,
                ingredient_item_id: 21,
                ingredient_item_meta: 2,
                output_item_id: 22,
                output_item_meta: 3,
            }],
            potion_container_recipes: vec![PotionContainerChangeRecipe {
                input_item_id: 20,
                ingredient_item_id: 21,
                output_item_id: 22,
            }],
            material_reducer_recipes: vec![MaterialReducerRecipe {
                input_item_id: 5,
                input_item_meta: 2,
                outputs: vec![
                    MaterialReducerRecipeOutput {
                        item_id: 1,
                        count: 2,
                    },
                    MaterialReducerRecipeOutput {
                        item_id: 3,
                        count: 4,
                    },
                ],
            }],
            clean_recipes: false,
        };
        let bytes = packet.encode().unwrap();
        assert_eq!(CraftingData::decode(&bytes).unwrap(), packet);
    }

    #[test]
    fn crafting_data_exact_empty_and_golden_shaped_bytes() {
        let empty = CraftingData::empty_clean();
        assert_eq!(
            empty.encode().unwrap(),
            vec![CRAFTING_DATA_ID as u8, 0, 0, 0, 0, 1]
        );

        let recipe = RecipeWithTypeId::Shaped(ShapedRecipe {
            type_id: RECIPE_ENTRY_SHAPED,
            recipe_id: "r".as_bytes().to_vec(),
            width: 1,
            height: 1,
            input: vec![vec![RecipeIngredient {
                descriptor: Some(ItemDescriptor::IntIdMeta { id: 5, meta: 0 }),
                count: 1,
            }]],
            output: vec![ItemStack::null()],
            uuid: Uuid::NIL,
            block: "crafting_table".to_owned(),
            priority: 50,
            symmetric: true,
            unlocking_requirement: unlocking(),
            recipe_net_id: 1,
        });
        let packet = CraftingData {
            recipes_with_type_ids: vec![recipe],
            clean_recipes: true,
            ..CraftingData::default()
        };
        let bytes = packet.encode().unwrap();
        // header 0x34, recipe count 1, type 1 zigzag (02), id "r" (01 72),
        // width 1 zigzag (02), height 1 zigzag (02), descriptor type 1,
        // signed LShort id 5 (05 00), signed LShort meta 0 (00 00),
        // ingredient count signed VarInt 1 (02), outputs 1, null stack 0,
        // UUID 16 zero bytes, block "crafting_table" (0E + 14 bytes),
        // priority 50 zigzag (64), symmetric 1, unlocking none bool 1,
        // net id 1, three empty aux counts 0 0 0, clean_recipes bool 1.
        assert_eq!(
            bytes,
            vec![
                0x34, 0x01, 0x02, 0x01, b'r', 0x02, 0x02, 0x01, 0x05, 0x00, 0x00, 0x00, 0x02, 0x01,
                0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x0E, b'c', b'r', b'a', b'f',
                b't', b'i', b'n', b'g', b'_', b't', b'a', b'b', b'l', b'e', 0x64, 0x01, 0x01, 0x01,
                0x00, 0x00, 0x00, 0x01
            ]
        );
        assert_eq!(CraftingData::decode(&bytes).unwrap(), packet);
    }

    #[test]
    fn creative_content_roundtrip_and_bounds() {
        let packet = CreativeContent {
            entries: vec![
                CreativeContentEntry {
                    entry_id: 1,
                    item: stack(5, 1, 0),
                },
                CreativeContentEntry {
                    entry_id: 2,
                    item: ItemStack::null(),
                },
            ],
        };
        let bytes = packet.encode().unwrap();
        assert_eq!(bytes[0], CREATIVE_CONTENT_ID as u8);
        assert_eq!(CreativeContent::decode(&bytes).unwrap(), packet);

        let mut too_many = vec![CREATIVE_CONTENT_ID as u8];
        let mut count = ByteWriter::new();
        count.write_var_u32((MAX_CREATIVE_ENTRIES + 1) as u32);
        too_many.extend_from_slice(count.as_bytes());
        assert!(CreativeContent::decode(&too_many).is_err());

        let mut trailing = CreativeContent::default().encode().unwrap();
        trailing.push(0);
        assert!(CreativeContent::decode(&trailing).is_err());
    }

    #[test]
    fn malformed_recipes_and_limits_are_rejected() {
        let bad_dim = RecipeWithTypeId::Shaped(ShapedRecipe {
            type_id: RECIPE_ENTRY_SHAPED,
            recipe_id: "bad".as_bytes().to_vec(),
            width: 0,
            height: 1,
            input: Vec::new(),
            output: Vec::new(),
            uuid: Uuid::NIL,
            block: "crafting_table".to_owned(),
            priority: 0,
            symmetric: false,
            unlocking_requirement: unlocking(),
            recipe_net_id: 1,
        });
        assert!(bad_dim.encode(&mut ByteWriter::new()).is_err());

        let bad_type = RecipeWithTypeId::Shaped(ShapedRecipe {
            type_id: RECIPE_ENTRY_SHAPELESS,
            recipe_id: "bad".as_bytes().to_vec(),
            width: 1,
            height: 1,
            input: vec![vec![RecipeIngredient {
                descriptor: None,
                count: 0,
            }]],
            output: vec![ItemStack::null()],
            uuid: Uuid::NIL,
            block: "crafting_table".to_owned(),
            priority: 0,
            symmetric: false,
            unlocking_requirement: unlocking(),
            recipe_net_id: 1,
        });
        assert!(bad_type.encode(&mut ByteWriter::new()).is_err());

        let bad_furnace = RecipeWithTypeId::Furnace(FurnaceRecipe {
            type_id: RECIPE_ENTRY_FURNACE,
            input_id: 1,
            input_meta: Some(1),
            result: ItemStack::null(),
            block: "furnace".to_owned(),
        });
        assert!(bad_furnace.encode(&mut ByteWriter::new()).is_err());

        let mut unknown_type = vec![CRAFTING_DATA_ID as u8];
        unknown_type.extend_from_slice(&[1, 20]); // count 1; type 10 zigzag = 20
        assert_eq!(
            CraftingData::decode(&unknown_type),
            Err(ProtocolError::UnknownRecipeType(10))
        );

        let mut trailing = CraftingData::empty_clean().encode().unwrap();
        trailing.push(0);
        assert!(CraftingData::decode(&trailing).is_err());

        let mut oversize = vec![CRAFTING_DATA_ID as u8];
        let mut count = ByteWriter::new();
        count.write_var_u32((MAX_CRAFTING_RECIPES + 1) as u32);
        oversize.extend_from_slice(count.as_bytes());
        assert!(CraftingData::decode(&oversize).is_err());

        // Shaped dimensions declared as 4x1 must be rejected before reading cells.
        let mut dims = vec![CRAFTING_DATA_ID as u8, 1, RECIPE_ENTRY_SHAPED as u8];
        dims.extend_from_slice(&[1, b'r']);
        let mut number = ByteWriter::new();
        number.write_var_i32(4);
        dims.extend_from_slice(number.as_bytes());
        let mut number = ByteWriter::new();
        number.write_var_i32(1);
        dims.extend_from_slice(number.as_bytes());
        assert!(CraftingData::decode(&dims).is_err());
    }

    #[test]
    fn material_reducer_rejects_negative_and_oversized_meta() {
        let bad_meta = MaterialReducerRecipe {
            input_item_id: 1,
            input_item_meta: 0x8000,
            outputs: Vec::new(),
        };
        assert!(bad_meta.encode(&mut ByteWriter::new()).is_err());

        let mut negative = vec![CRAFTING_DATA_ID as u8, 0, 0, 0, 1];
        let mut value = ByteWriter::new();
        value.write_var_i32(-1);
        negative.extend_from_slice(value.as_bytes());
        negative.push(0);
        negative.push(1);
        assert!(CraftingData::decode(&negative).is_err());
    }
}
