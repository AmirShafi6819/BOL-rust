//! Data-driven crafting recipe registry and 2x2 grid matching.
//!
//! Wire layouts come from pinned `pmmp/BedrockProtocol`
//! `35.0.3+bedrock-1.21.50` (`c4d62581`). Gameplay semantics follow
//! `pmmp/PocketMine-MP` `5.24.0` (the release pinned to
//! `pocketmine/bedrock-protocol ~35.0.0+bedrock-1.21.50`): shaped recipes
//! match the trimmed grid bounding box in normal or horizontally mirrored
//! orientation, shapeless recipes greedily assign one occupied slot per
//! ingredient, `IntIdMeta` metadata `0x7fff` is a metadata wildcard, and
//! crafting-table recipe network IDs are zero-based indices. No vanilla item,
//! tag, or recipe tables are fabricated by this module.

use crate::inventory::{CRAFTING_INPUT_SLOTS, Inventory, ItemStack, StackLimits};
use bol_protocol::{
    CraftingData, ItemDescriptor, RecipeIngredient as WireRecipeIngredient, RecipeWithTypeId,
};
use std::collections::BTreeMap;
use std::fmt;

/// Crafting grid edge length supported by the player's 2x2 grid.
pub const CRAFTING_GRID_DIM: usize = 2;
/// Maximum registered grid recipes accepted by one [`RecipeBook`].
pub const MAX_REGISTERED_RECIPES: usize = 4096;
/// Maximum shapeless ingredients per recipe (PMMP `ShapelessRecipe` limit).
pub const MAX_SHAPELESS_INGREDIENTS: usize = 9;
/// `IntIdMeta` metadata value meaning "accept any metadata" (PMMP).
pub const META_WILDCARD: i16 = 0x7fff;

/// Errors produced while building or matching a recipe book.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CraftingError {
    /// Recipe network ID is already registered.
    DuplicateRecipeId(u32),
    /// Recipe book exceeds [`MAX_REGISTERED_RECIPES`].
    TooManyRecipes(usize),
    /// Recipe wire type is not a shaped/shapeless grid recipe.
    UnsupportedRecipeType(i32),
    /// Recipe ingredient uses a descriptor this numeric-item model cannot match.
    UnsupportedIngredientDescriptor(&'static str),
    /// Recipe ingredient is structurally invalid for grid crafting.
    InvalidIngredient(&'static str),
    /// Recipe definition is structurally invalid.
    InvalidRecipe(&'static str),
    /// Recipe network ID is not registered.
    UnknownRecipeId(u32),
    /// Crafting grid is empty.
    EmptyGrid,
    /// Crafting grid does not satisfy the selected recipe.
    RecipeMismatch,
    /// Crafting grid slots do not contain enough items for the repetitions.
    InsufficientGridInputs,
    /// Player inventory has no space for all crafting outputs.
    InventoryFull,
    /// Recipe repetition count is zero.
    ZeroRepetitions,
    /// Scaling an output count by repetitions exceeded the wire `u8` range.
    OutputCountOverflow {
        /// Base output stack count.
        base_count: u8,
        /// Requested repetitions.
        repetitions: u16,
    },
    /// Wire item stack could not be converted to a domain item stack.
    InvalidOutputStack(crate::inventory::InventoryError),
}

impl fmt::Display for CraftingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DuplicateRecipeId(id) => write!(f, "duplicate recipe network ID {id}"),
            Self::TooManyRecipes(n) => write!(f, "too many registered recipes: {n}"),
            Self::UnsupportedRecipeType(id) => write!(f, "unsupported grid recipe type {id}"),
            Self::UnsupportedIngredientDescriptor(kind) => {
                write!(f, "unsupported ingredient descriptor {kind}")
            }
            Self::InvalidIngredient(msg) => write!(f, "invalid recipe ingredient: {msg}"),
            Self::InvalidRecipe(msg) => write!(f, "invalid recipe: {msg}"),
            Self::UnknownRecipeId(id) => write!(f, "unknown recipe network ID {id}"),
            Self::EmptyGrid => f.write_str("crafting grid is empty"),
            Self::RecipeMismatch => f.write_str("crafting grid does not match the recipe"),
            Self::InsufficientGridInputs => f.write_str("crafting grid lacks enough input items"),
            Self::InventoryFull => f.write_str("player inventory has no space for crafting output"),
            Self::ZeroRepetitions => f.write_str("crafting repetitions must be at least 1"),
            Self::OutputCountOverflow {
                base_count,
                repetitions,
            } => write!(
                f,
                "output count {base_count} x {repetitions} repetitions exceeds u8 range"
            ),
            Self::InvalidOutputStack(err) => write!(f, "invalid recipe output stack: {err}"),
        }
    }
}

impl std::error::Error for CraftingError {}

/// Supported recipe ingredient predicates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ingredient {
    /// Exact numeric item ID and metadata.
    Exact {
        /// Item network ID.
        item_id: u32,
        /// Exact auxiliary value.
        meta: u32,
    },
    /// Numeric item ID with any metadata (`IntIdMeta` meta `0x7fff`).
    WildcardMeta {
        /// Item network ID.
        item_id: u32,
    },
}

impl Ingredient {
    /// Returns whether `stack` satisfies this ingredient identity.
    ///
    /// Count and extra-data contents are ignored, matching PMMP's
    /// `ExactRecipeIngredient`/`MetaWildcardRecipeIngredient` behavior for
    /// recipe ingredients that carry no NBT requirement.
    #[must_use]
    pub fn accepts(&self, stack: &ItemStack) -> bool {
        match self {
            Self::Exact { item_id, meta } => stack.item_id() == *item_id && stack.meta() == *meta,
            Self::WildcardMeta { item_id } => stack.item_id() == *item_id,
        }
    }

    fn from_wire(ingredient: &WireRecipeIngredient) -> Result<Self, CraftingError> {
        if ingredient.count != 1 {
            return Err(CraftingError::InvalidIngredient(
                "only unit recipe ingredient counts are supported",
            ));
        }
        let descriptor = ingredient
            .descriptor
            .as_ref()
            .ok_or(CraftingError::InvalidIngredient("missing descriptor"))?;
        let ItemDescriptor::IntIdMeta { id, meta } = descriptor else {
            let kind = match descriptor {
                ItemDescriptor::Molang { .. } => "molang",
                ItemDescriptor::Tag(_) => "tag",
                ItemDescriptor::StringIdMeta { .. } => "string_id_meta",
                ItemDescriptor::ComplexAlias(_) => "complex_alias",
                ItemDescriptor::IntIdMeta { .. } => unreachable!(),
            };
            return Err(CraftingError::UnsupportedIngredientDescriptor(kind));
        };
        if *id <= 0 {
            return Err(CraftingError::InvalidIngredient("item ID must be positive"));
        }
        if *meta < 0 {
            return Err(CraftingError::InvalidIngredient(
                "negative metadata is not supported",
            ));
        }
        let item_id = *id as u32;
        if *meta == META_WILDCARD {
            Ok(Self::WildcardMeta { item_id })
        } else {
            Ok(Self::Exact {
                item_id,
                meta: *meta as u32,
            })
        }
    }
}

/// Registered grid-crafting recipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CraftingRecipe {
    /// Shaped recipe with optional (air) cells.
    Shaped {
        /// Recipe grid width (`1..=3`).
        width: usize,
        /// Recipe grid height (`1..=3`).
        height: usize,
        /// Row-major cells; `None` is an empty required cell.
        pattern: Vec<Vec<Option<Ingredient>>>,
        /// Output stacks for one craft.
        outputs: Vec<ItemStack>,
        /// Crafting block tag preserved from the wire.
        block: String,
        /// Priority preserved from the wire.
        priority: i32,
        /// Symmetric hint preserved from the wire.
        symmetric: bool,
    },
    /// Shapeless recipe requiring one distinct occupied grid slot per ingredient.
    Shapeless {
        /// Required ingredients.
        ingredients: Vec<Ingredient>,
        /// Output stacks for one craft.
        outputs: Vec<ItemStack>,
        /// Crafting block tag preserved from the wire.
        block: String,
        /// Priority preserved from the wire.
        priority: i32,
    },
}

impl CraftingRecipe {
    /// Output stacks produced by one execution of this recipe.
    #[must_use]
    pub fn outputs(&self) -> &[ItemStack] {
        match self {
            Self::Shaped { outputs, .. } | Self::Shapeless { outputs, .. } => outputs,
        }
    }

    /// Returns whether this recipe fits the player's 2x2 crafting grid.
    #[must_use]
    pub fn fits_player_grid(&self) -> bool {
        match self {
            Self::Shaped { width, height, .. } => {
                *width <= CRAFTING_GRID_DIM && *height <= CRAFTING_GRID_DIM
            }
            Self::Shapeless { ingredients, .. } => {
                ingredients.len() <= CRAFTING_GRID_DIM * CRAFTING_GRID_DIM
            }
        }
    }

    /// Crafting block tag (`crafting_table`, etc.).
    #[must_use]
    pub fn block(&self) -> &str {
        match self {
            Self::Shaped { block, .. } | Self::Shapeless { block, .. } => block,
        }
    }

    /// Recipe priority hint from the wire.
    #[must_use]
    pub const fn priority(&self) -> i32 {
        match self {
            Self::Shaped { priority, .. } | Self::Shapeless { priority, .. } => *priority,
        }
    }

    /// Flattened list of required ingredients.
    ///
    /// Shaped recipes list non-empty cells in row-major order; shapeless
    /// recipes return their ingredient list in wire order. Each entry consumes
    /// one item per crafting repetition.
    #[must_use]
    pub fn ingredient_list(&self) -> Vec<Ingredient> {
        match self {
            Self::Shaped { pattern, .. } => {
                pattern.iter().flatten().filter_map(Clone::clone).collect()
            }
            Self::Shapeless { ingredients, .. } => ingredients.clone(),
        }
    }

    /// Scales all outputs by `repetitions`, rejecting count overflow.
    pub fn outputs_for(&self, repetitions: u16) -> Result<Vec<ItemStack>, CraftingError> {
        if repetitions == 0 {
            return Err(CraftingError::ZeroRepetitions);
        }
        let mut outputs = Vec::with_capacity(self.outputs().len());
        for output in self.outputs() {
            let scaled = u32::from(output.count()) * u32::from(repetitions);
            let count = u8::try_from(scaled).map_err(|_| CraftingError::OutputCountOverflow {
                base_count: output.count(),
                repetitions,
            })?;
            let scaled_stack = ItemStack::new(
                output.item_id(),
                output.meta(),
                count,
                output.block_runtime_id(),
                output.extra_data().to_vec(),
            )
            .map_err(CraftingError::InvalidOutputStack)?;
            outputs.push(scaled_stack);
        }
        Ok(outputs)
    }
}

/// Player 2x2 crafting input grid snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CraftingGrid {
    slots: [Option<ItemStack>; CRAFTING_INPUT_SLOTS],
}

impl CraftingGrid {
    /// Creates a grid from four row-major slots.
    #[must_use]
    pub const fn new(slots: [Option<ItemStack>; CRAFTING_INPUT_SLOTS]) -> Self {
        Self { slots }
    }

    /// Captures the player's current 2x2 crafting input slots.
    #[must_use]
    pub fn from_inventory(inventory: &Inventory) -> Self {
        let mut slots: [Option<ItemStack>; CRAFTING_INPUT_SLOTS] = Default::default();
        for (index, slot) in inventory
            .slots(crate::inventory::ContainerKind::CraftingInput)
            .iter()
            .enumerate()
        {
            slots[index] = slot.stack().cloned();
        }
        Self { slots }
    }

    /// Returns the slot at `(x, y)` in row-major 2x2 coordinates.
    #[must_use]
    pub fn get(&self, x: usize, y: usize) -> Option<&ItemStack> {
        if x >= CRAFTING_GRID_DIM || y >= CRAFTING_GRID_DIM {
            return None;
        }
        self.slots[y * CRAFTING_GRID_DIM + x].as_ref()
    }

    /// Sets a slot at `(x, y)`.
    pub fn set(&mut self, x: usize, y: usize, stack: Option<ItemStack>) -> bool {
        if x >= CRAFTING_GRID_DIM || y >= CRAFTING_GRID_DIM {
            return false;
        }
        self.slots[y * CRAFTING_GRID_DIM + x] = stack;
        true
    }

    /// Returns `true` when every slot is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }

    fn bounds(&self) -> Option<GridBounds> {
        let mut min_x = CRAFTING_GRID_DIM;
        let mut max_x = 0;
        let mut min_y = CRAFTING_GRID_DIM;
        let mut max_y = 0;
        let mut empty = true;
        for y in 0..CRAFTING_GRID_DIM {
            for x in 0..CRAFTING_GRID_DIM {
                if self.get(x, y).is_some() {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                    empty = false;
                }
            }
        }
        if empty {
            None
        } else {
            Some(GridBounds {
                min_x,
                min_y,
                width: max_x - min_x + 1,
                height: max_y - min_y + 1,
            })
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct GridBounds {
    min_x: usize,
    min_y: usize,
    width: usize,
    height: usize,
}

/// One registered recipe and its network ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredRecipe {
    /// Protocol network recipe ID used by `CraftRecipe` actions.
    pub network_id: u32,
    /// Validated recipe definition.
    pub recipe: CraftingRecipe,
}

/// Data-driven grid recipe book.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecipeBook {
    recipes: Vec<RegisteredRecipe>,
    index: BTreeMap<u32, usize>,
}

impl RecipeBook {
    /// Creates an empty recipe book.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of registered grid recipes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.recipes.len()
    }

    /// Returns `true` when no grid recipes are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.recipes.is_empty()
    }

    /// Iterates registered recipes in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = &RegisteredRecipe> {
        self.recipes.iter()
    }

    /// Looks up a recipe by its protocol network ID.
    #[must_use]
    pub fn recipe(&self, network_id: u32) -> Option<&CraftingRecipe> {
        self.index
            .get(&network_id)
            .map(|index| &self.recipes[*index].recipe)
    }

    /// Registers a recipe under an explicit protocol network ID.
    pub fn register(
        &mut self,
        network_id: u32,
        recipe: CraftingRecipe,
    ) -> Result<(), CraftingError> {
        if self.recipes.len() >= MAX_REGISTERED_RECIPES {
            return Err(CraftingError::TooManyRecipes(self.recipes.len() + 1));
        }
        if self.index.contains_key(&network_id) {
            return Err(CraftingError::DuplicateRecipeId(network_id));
        }
        let position = self.recipes.len();
        self.recipes.push(RegisteredRecipe { network_id, recipe });
        self.index.insert(network_id, position);
        Ok(())
    }

    /// Registers one protocol recipe entry if it is a grid-crafting recipe.
    ///
    /// Furnace, multi/recipe-book, and smithing entries are ignored and
    /// return `Ok(false)`. Shaped/shapeless entries register under their
    /// embedded `recipe_net_id` and return `Ok(true)`.
    pub fn register_wire_recipe(
        &mut self,
        recipe: &RecipeWithTypeId,
    ) -> Result<bool, CraftingError> {
        match recipe {
            RecipeWithTypeId::Shaped(shaped) => {
                let width = usize::try_from(shaped.width)
                    .map_err(|_| CraftingError::InvalidRecipe("negative recipe width"))?;
                let height = usize::try_from(shaped.height)
                    .map_err(|_| CraftingError::InvalidRecipe("negative recipe height"))?;
                if !(1..=3).contains(&width) || !(1..=3).contains(&height) {
                    return Err(CraftingError::InvalidRecipe(
                        "shaped dimensions must be 1..=3",
                    ));
                }
                if shaped.input.len() != height || shaped.input.iter().any(|row| row.len() != width)
                {
                    return Err(CraftingError::InvalidRecipe(
                        "shaped input does not match dimensions",
                    ));
                }
                let mut pattern = Vec::with_capacity(height);
                for row in &shaped.input {
                    let mut converted_row = Vec::with_capacity(width);
                    for cell in row {
                        if cell.descriptor.is_none() {
                            converted_row.push(None);
                        } else {
                            converted_row.push(Some(Ingredient::from_wire(cell)?));
                        }
                    }
                    pattern.push(converted_row);
                }
                if !pattern.iter().flatten().any(Option::is_some) {
                    return Err(CraftingError::InvalidRecipe(
                        "shaped recipe needs at least one ingredient",
                    ));
                }
                let outputs = convert_outputs(&shaped.output)?;
                self.register(
                    shaped.recipe_net_id,
                    CraftingRecipe::Shaped {
                        width,
                        height,
                        pattern,
                        outputs,
                        block: shaped.block.clone(),
                        priority: shaped.priority,
                        symmetric: shaped.symmetric,
                    },
                )?;
                Ok(true)
            }
            RecipeWithTypeId::Shapeless(shapeless) => {
                if shapeless.input.is_empty() {
                    return Err(CraftingError::InvalidRecipe(
                        "shapeless recipe needs at least one ingredient",
                    ));
                }
                if shapeless.input.len() > MAX_SHAPELESS_INGREDIENTS {
                    return Err(CraftingError::InvalidRecipe(
                        "too many shapeless ingredients",
                    ));
                }
                let mut ingredients = Vec::with_capacity(shapeless.input.len());
                for ingredient in &shapeless.input {
                    ingredients.push(Ingredient::from_wire(ingredient)?);
                }
                let outputs = convert_outputs(&shapeless.output)?;
                self.register(
                    shapeless.recipe_net_id,
                    CraftingRecipe::Shapeless {
                        ingredients,
                        outputs,
                        block: shapeless.block.clone(),
                        priority: shapeless.priority,
                    },
                )?;
                Ok(true)
            }
            RecipeWithTypeId::Furnace(_)
            | RecipeWithTypeId::Multi(_)
            | RecipeWithTypeId::SmithingTransform(_)
            | RecipeWithTypeId::SmithingTrim(_) => Ok(false),
        }
    }

    /// Builds a recipe book from a decoded `CraftingData` packet.
    ///
    /// Non-grid crafting entries are skipped; auxiliary potion and
    /// material-reducer tables are intentionally outside this grid book.
    pub fn from_crafting_data(data: &CraftingData) -> Result<Self, CraftingError> {
        let mut book = Self::new();
        for recipe in &data.recipes_with_type_ids {
            book.register_wire_recipe(recipe)?;
        }
        Ok(book)
    }

    /// Finds the first matching shaped recipe (insertion order), then the
    /// first matching shapeless recipe; mirrors PMMP `matchRecipe`.
    #[must_use]
    pub fn match_grid(&self, grid: &CraftingGrid) -> Option<&RegisteredRecipe> {
        let bounds = grid.bounds()?;
        let mut shapeless_matches = None;
        for registered in &self.recipes {
            match &registered.recipe {
                CraftingRecipe::Shaped {
                    width,
                    height,
                    pattern,
                    ..
                } => {
                    if shaped_matches(*width, *height, pattern, grid, bounds) {
                        return Some(registered);
                    }
                }
                CraftingRecipe::Shapeless { ingredients, .. } => {
                    if shapeless_matches.is_none() && shapeless_recipe_matches(ingredients, grid) {
                        shapeless_matches = Some(registered);
                    }
                }
            }
        }
        shapeless_matches
    }

    /// Finds the first grid recipe matching both the grid and expected output
    /// identities (counts ignored), mirroring PMMP `matchRecipe` output-hash
    /// candidate filtering.
    #[must_use]
    pub fn match_grid_for_outputs(
        &self,
        grid: &CraftingGrid,
        outputs: &[ItemStack],
    ) -> Option<&RegisteredRecipe> {
        let bounds = grid.bounds()?;
        let mut shapeless_matches = None;
        for registered in &self.recipes {
            if !same_output_identities(registered.recipe.outputs(), outputs) {
                continue;
            }
            match &registered.recipe {
                CraftingRecipe::Shaped {
                    width,
                    height,
                    pattern,
                    ..
                } => {
                    if shaped_matches(*width, *height, pattern, grid, bounds) {
                        return Some(registered);
                    }
                }
                CraftingRecipe::Shapeless { ingredients, .. } => {
                    if shapeless_matches.is_none() && shapeless_recipe_matches(ingredients, grid) {
                        shapeless_matches = Some(registered);
                    }
                }
            }
        }
        shapeless_matches
    }

    /// Returns scaled outputs for a registered recipe.
    pub fn outputs_for(
        &self,
        network_id: u32,
        repetitions: u16,
    ) -> Result<Vec<ItemStack>, CraftingError> {
        let recipe = self
            .recipe(network_id)
            .ok_or(CraftingError::UnknownRecipeId(network_id))?;
        recipe.outputs_for(repetitions)
    }

    /// Executes a deterministic server-side craft directly into a player
    /// inventory: consumes one item per occupied crafting-input slot per
    /// repetition, then adds the scaled outputs to the inventory with
    /// stack-limit checks.
    ///
    /// This helper does not model the interactive `ItemStackRequest` action
    /// sequence; it is intended for scripted/server-side crafting and tests.
    /// Validation happens before mutation, and failures (including
    /// [`CraftingError::InventoryFull`]) leave inventory unchanged because the
    /// helper works on a staged inventory copy.
    pub fn craft_from_inventory(
        &self,
        inventory: &mut Inventory,
        recipe_id: u32,
        repetitions: u16,
    ) -> Result<Vec<ItemStack>, CraftingError> {
        if repetitions == 0 {
            return Err(CraftingError::ZeroRepetitions);
        }
        let recipe = self
            .recipe(recipe_id)
            .ok_or(CraftingError::UnknownRecipeId(recipe_id))?;
        let grid = CraftingGrid::from_inventory(inventory);
        let bounds = grid.bounds().ok_or(CraftingError::EmptyGrid)?;
        if !recipe_matches_bounds(recipe, &grid, bounds) {
            return Err(CraftingError::RecipeMismatch);
        }
        let mut needed: Vec<(usize, u8)> = Vec::new();
        for (index, slot) in grid.slots.iter().enumerate() {
            if let Some(stack) = slot {
                if u16::from(stack.count()) < repetitions {
                    return Err(CraftingError::InsufficientGridInputs);
                }
                needed.push((index, repetitions as u8));
            }
        }
        let outputs = recipe.outputs_for(repetitions)?;
        let mut staged = inventory.clone();
        for (index, count) in needed {
            let current = staged
                .slot(crate::inventory::ContainerKind::CraftingInput, index)
                .and_then(|slot| slot.stack())
                .cloned()
                .ok_or(CraftingError::InsufficientGridInputs)?;
            let remaining = current.count() - count;
            let replacement = if remaining == 0 {
                None
            } else {
                Some(
                    ItemStack::new(
                        current.item_id(),
                        current.meta(),
                        remaining,
                        current.block_runtime_id(),
                        current.extra_data().to_vec(),
                    )
                    .map_err(CraftingError::InvalidOutputStack)?,
                )
            };
            staged
                .set_stack(
                    crate::inventory::ContainerKind::CraftingInput,
                    index,
                    replacement,
                )
                .map_err(CraftingError::InvalidOutputStack)?;
        }
        add_outputs_to_inventory(&mut staged, &outputs)?;
        *inventory = staged;
        Ok(outputs)
    }
}

fn convert_outputs(outputs: &[bol_protocol::ItemStack]) -> Result<Vec<ItemStack>, CraftingError> {
    if outputs.is_empty() {
        return Err(CraftingError::InvalidRecipe("recipe has no outputs"));
    }
    if outputs.len() > bol_protocol::MAX_RECIPE_OUTPUTS {
        return Err(CraftingError::InvalidRecipe("too many recipe outputs"));
    }
    let mut converted = Vec::with_capacity(outputs.len());
    for output in outputs {
        let stack = ItemStack::from_wire(output.clone())
            .map_err(CraftingError::InvalidOutputStack)?
            .ok_or(CraftingError::InvalidRecipe("recipe output is air"))?;
        converted.push(stack);
    }
    Ok(converted)
}

fn add_outputs_to_inventory(
    inventory: &mut Inventory,
    outputs: &[ItemStack],
) -> Result<(), CraftingError> {
    for output in outputs {
        let limits = inventory.limits().clone();
        add_stack_to_inventory(inventory, &limits, output)?;
    }
    Ok(())
}

fn add_stack_to_inventory(
    inventory: &mut Inventory,
    limits: &StackLimits,
    stack: &ItemStack,
) -> Result<(), CraftingError> {
    let mut remaining = stack.count();
    // First fill existing stacks of the same item.
    for index in 0..crate::inventory::INVENTORY_SLOTS {
        if remaining == 0 {
            break;
        }
        let Some(existing) = inventory
            .slot(crate::inventory::ContainerKind::Inventory, index)
            .and_then(|slot| slot.stack())
            .cloned()
        else {
            continue;
        };
        if !existing.same_item(stack) {
            continue;
        }
        let max = limits.max_stack_size(existing.item_id());
        let space = max.saturating_sub(existing.count());
        let take = remaining.min(space);
        if take > 0 {
            let merged = ItemStack::new(
                existing.item_id(),
                existing.meta(),
                existing.count() + take,
                existing.block_runtime_id(),
                existing.extra_data().to_vec(),
            )
            .map_err(CraftingError::InvalidOutputStack)?;
            inventory
                .set_stack(
                    crate::inventory::ContainerKind::Inventory,
                    index,
                    Some(merged),
                )
                .map_err(CraftingError::InvalidOutputStack)?;
            remaining -= take;
        }
    }
    // Then place into empty slots.
    for index in 0..crate::inventory::INVENTORY_SLOTS {
        if remaining == 0 {
            break;
        }
        if inventory
            .slot(crate::inventory::ContainerKind::Inventory, index)
            .is_some_and(|slot| slot.is_empty())
        {
            let max = limits.max_stack_size(stack.item_id());
            let take = remaining.min(max);
            let piece = ItemStack::new(
                stack.item_id(),
                stack.meta(),
                take,
                stack.block_runtime_id(),
                stack.extra_data().to_vec(),
            )
            .map_err(CraftingError::InvalidOutputStack)?;
            inventory
                .set_stack(
                    crate::inventory::ContainerKind::Inventory,
                    index,
                    Some(piece),
                )
                .map_err(CraftingError::InvalidOutputStack)?;
            remaining -= take;
        }
    }
    if remaining > 0 {
        return Err(CraftingError::InventoryFull);
    }
    Ok(())
}

fn recipe_matches_bounds(recipe: &CraftingRecipe, grid: &CraftingGrid, bounds: GridBounds) -> bool {
    match recipe {
        CraftingRecipe::Shaped {
            width,
            height,
            pattern,
            ..
        } => shaped_matches(*width, *height, pattern, grid, bounds),
        CraftingRecipe::Shapeless { ingredients, .. } => {
            shapeless_recipe_matches(ingredients, grid)
        }
    }
}

fn shapeless_recipe_matches(ingredients: &[Ingredient], grid: &CraftingGrid) -> bool {
    let mut occupied: Vec<&ItemStack> = grid.slots.iter().filter_map(Option::as_ref).collect();
    if occupied.len() != ingredients.len() {
        return false;
    }
    // Exact sets are subsets of the corresponding metadata wildcard.
    let exact = ingredients
        .iter()
        .filter(|i| matches!(i, Ingredient::Exact { .. }));
    let wildcard = ingredients
        .iter()
        .filter(|i| matches!(i, Ingredient::WildcardMeta { .. }));
    for ingredient in exact.chain(wildcard) {
        let Some(index) = occupied.iter().position(|stack| ingredient.accepts(stack)) else {
            return false;
        };
        occupied.remove(index);
    }
    occupied.is_empty()
}

fn shaped_matches(
    width: usize,
    height: usize,
    pattern: &[Vec<Option<Ingredient>>],
    grid: &CraftingGrid,
    bounds: GridBounds,
) -> bool {
    if width != bounds.width || height != bounds.height {
        return false;
    }
    shaped_matches_orientation(width, pattern, grid, bounds, false)
        || shaped_matches_orientation(width, pattern, grid, bounds, true)
}

fn shaped_matches_orientation(
    width: usize,
    pattern: &[Vec<Option<Ingredient>>],
    grid: &CraftingGrid,
    bounds: GridBounds,
    reverse: bool,
) -> bool {
    for (y, row) in pattern.iter().enumerate() {
        for (x, cell) in row.iter().enumerate() {
            let grid_x = if reverse { width - x - 1 } else { x };
            let given = grid.get(bounds.min_x + grid_x, bounds.min_y + y);
            match cell {
                None => {
                    if given.is_some() {
                        return false;
                    }
                }
                Some(ingredient) => {
                    if !given.is_some_and(|stack| ingredient.accepts(stack)) {
                        return false;
                    }
                }
            }
        }
    }
    true
}

fn same_output_identities(left: &[ItemStack], right: &[ItemStack]) -> bool {
    fn unique_stacks(stacks: &[ItemStack]) -> Vec<&ItemStack> {
        let mut unique: Vec<&ItemStack> = Vec::new();
        for stack in stacks {
            if !unique.iter().any(|existing| existing.same_item(stack)) {
                unique.push(stack);
            }
        }
        unique
    }
    let left = unique_stacks(left);
    let right = unique_stacks(right);
    left.len() == right.len()
        && left
            .iter()
            .all(|item| right.iter().any(|other| item.same_item(other)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::{ContainerKind, InventoryError};
    use bol_protocol::{
        CraftingData, ItemDescriptor, MultiRecipe, RecipeIngredient, RecipeUnlockingRequirement,
        RecipeWithTypeId, ShapedRecipe, ShapelessRecipe, Uuid,
    };

    fn stack(item_id: u32, meta: u32, count: u8) -> ItemStack {
        ItemStack::new(item_id, meta, count, 0, Vec::new()).unwrap()
    }

    fn wire_stack(item_id: i32, meta: u32, count: u8) -> bol_protocol::ItemStack {
        bol_protocol::ItemStack {
            id: item_id,
            count,
            meta,
            block_runtime_id: 0,
            raw_extra_data: Vec::new(),
        }
    }

    fn wire_ingredient(id: i16, meta: i16) -> RecipeIngredient {
        RecipeIngredient {
            descriptor: Some(ItemDescriptor::IntIdMeta { id, meta }),
            count: 1,
        }
    }

    fn wire_empty() -> RecipeIngredient {
        RecipeIngredient {
            descriptor: None,
            count: 0,
        }
    }

    fn shaped_wire(
        id: u32,
        width: i32,
        height: i32,
        input: Vec<Vec<RecipeIngredient>>,
        output: Vec<bol_protocol::ItemStack>,
    ) -> RecipeWithTypeId {
        RecipeWithTypeId::Shaped(ShapedRecipe {
            type_id: bol_protocol::RECIPE_ENTRY_SHAPED,
            recipe_id: id.to_string().into_bytes(),
            width,
            height,
            input,
            output,
            uuid: Uuid::NIL,
            block: "crafting_table".to_owned(),
            priority: 50,
            symmetric: true,
            unlocking_requirement: RecipeUnlockingRequirement::none(),
            recipe_net_id: id,
        })
    }

    fn shapeless_wire(
        id: u32,
        input: Vec<RecipeIngredient>,
        output: Vec<bol_protocol::ItemStack>,
    ) -> RecipeWithTypeId {
        RecipeWithTypeId::Shapeless(ShapelessRecipe {
            type_id: bol_protocol::RECIPE_ENTRY_SHAPELESS,
            recipe_id: id.to_string().into_bytes(),
            input,
            output,
            uuid: Uuid::NIL,
            block: "crafting_table".to_owned(),
            priority: 50,
            unlocking_requirement: RecipeUnlockingRequirement::none(),
            recipe_net_id: id,
        })
    }

    #[test]
    fn wildcard_first_is_independent_of_grid_order() {
        let recipe = [
            Ingredient::WildcardMeta { item_id: 5 },
            Ingredient::Exact {
                item_id: 5,
                meta: 1,
            },
        ];
        for (a, b) in [(1, 2), (2, 1)] {
            let grid = CraftingGrid::new([Some(stack(5, a, 1)), Some(stack(5, b, 1)), None, None]);
            assert!(shapeless_recipe_matches(&recipe, &grid));
        }
        let wrong = CraftingGrid::new([Some(stack(5, 2, 1)), Some(stack(5, 2, 1)), None, None]);
        assert!(!shapeless_recipe_matches(&recipe, &wrong));
    }

    #[test]
    fn shaped_recipe_matches_trimmed_and_mirrored_grid() {
        // 2x2 recipe: diagonal planks and a chest-like empty center.
        let recipe = shaped_wire(
            0,
            2,
            2,
            vec![
                vec![wire_ingredient(5, 0), wire_ingredient(7, 0)],
                vec![wire_ingredient(7, 0), wire_empty()],
            ],
            vec![wire_stack(9, 0, 1)],
        );
        let mut book = RecipeBook::new();
        assert!(book.register_wire_recipe(&recipe).unwrap());

        // Top-left 2x2 area.
        let mut grid = CraftingGrid::default();
        grid.set(0, 0, Some(stack(5, 0, 1)));
        grid.set(1, 0, Some(stack(7, 0, 1)));
        grid.set(0, 1, Some(stack(7, 0, 1)));
        assert_eq!(book.match_grid(&grid).unwrap().network_id, 0);

        // Mirrored orientation.
        let mut mirrored = CraftingGrid::default();
        mirrored.set(1, 0, Some(stack(5, 0, 1)));
        mirrored.set(0, 0, Some(stack(7, 0, 1)));
        mirrored.set(1, 1, Some(stack(7, 0, 1)));
        assert_eq!(book.match_grid(&mirrored).unwrap().network_id, 0);

        // Shifted inside the 2x2 grid? A 2x2 shape cannot shift on a 2x2 grid.
        // Extra unrelated item must not match.
        let mut extra = grid.clone();
        extra.set(1, 1, Some(stack(9, 0, 1)));
        assert!(book.match_grid(&extra).is_none());

        // Empty cell must stay empty; wrong item must fail.
        let mut hole_filled = CraftingGrid::default();
        hole_filled.set(1, 1, Some(stack(99, 0, 1)));
        hole_filled.set(0, 0, Some(stack(5, 0, 1)));
        hole_filled.set(1, 0, Some(stack(7, 0, 1)));
        hole_filled.set(0, 1, Some(stack(7, 0, 1)));
        assert!(book.match_grid(&hole_filled).is_none());
    }

    #[test]
    fn one_by_one_shape_uses_bounding_box_position() {
        let recipe = shaped_wire(
            3,
            1,
            1,
            vec![vec![wire_ingredient(10, 2)]],
            vec![wire_stack(11, 0, 4)],
        );
        let mut book = RecipeBook::new();
        book.register_wire_recipe(&recipe).unwrap();
        for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let mut grid = CraftingGrid::default();
            grid.set(x, y, Some(stack(10, 2, 1)));
            assert_eq!(book.match_grid(&grid).unwrap().network_id, 3);
        }
        let mut wrong_meta = CraftingGrid::default();
        wrong_meta.set(1, 1, Some(stack(10, 3, 1)));
        assert!(book.match_grid(&wrong_meta).is_none());
    }

    #[test]
    fn metadata_wildcard_accepts_any_meta_but_exact_requires_match() {
        let wildcard = shaped_wire(
            0,
            1,
            1,
            vec![vec![wire_ingredient(5, META_WILDCARD)]],
            vec![wire_stack(9, 0, 1)],
        );
        let mut book = RecipeBook::new();
        book.register_wire_recipe(&wildcard).unwrap();
        for meta in [0, 1, 2, 99] {
            let mut grid = CraftingGrid::default();
            grid.set(0, 0, Some(stack(5, meta, 1)));
            assert!(book.match_grid(&grid).is_some());
        }
        let mut wrong_item = CraftingGrid::default();
        wrong_item.set(0, 0, Some(stack(6, 0, 1)));
        assert!(book.match_grid(&wrong_item).is_none());

        let exact = shaped_wire(
            1,
            1,
            1,
            vec![vec![wire_ingredient(5, 2)]],
            vec![wire_stack(9, 0, 1)],
        );
        let mut exact_book = RecipeBook::new();
        exact_book.register_wire_recipe(&exact).unwrap();
        let mut ok = CraftingGrid::default();
        ok.set(0, 0, Some(stack(5, 2, 1)));
        assert!(exact_book.match_grid(&ok).is_some());
        let mut bad = CraftingGrid::default();
        bad.set(0, 0, Some(stack(5, 1, 1)));
        assert!(exact_book.match_grid(&bad).is_none());
    }

    #[test]
    fn shapeless_matches_one_occupied_slot_per_ingredient() {
        let recipe = shapeless_wire(
            7,
            vec![wire_ingredient(5, 0), wire_ingredient(6, 0)],
            vec![wire_stack(9, 0, 2)],
        );
        let mut book = RecipeBook::new();
        book.register_wire_recipe(&recipe).unwrap();
        let mut grid = CraftingGrid::default();
        grid.set(1, 1, Some(stack(6, 0, 1)));
        grid.set(0, 1, Some(stack(5, 0, 1)));
        assert_eq!(book.match_grid(&grid).unwrap().network_id, 7);

        // Duplicate ingredient in an extra slot fails; swapped slot positions work.
        let mut dup = CraftingGrid::default();
        dup.set(0, 0, Some(stack(5, 0, 1)));
        dup.set(1, 0, Some(stack(5, 0, 1)));
        assert!(book.match_grid(&dup).is_none());

        // Same ingredient in two slots for a recipe requiring two copies.
        let two_same = shapeless_wire(
            8,
            vec![wire_ingredient(5, 0), wire_ingredient(5, 0)],
            vec![wire_stack(9, 0, 1)],
        );
        book.register_wire_recipe(&two_same).unwrap();
        assert_eq!(book.match_grid(&dup).unwrap().network_id, 8);
    }

    #[test]
    fn shaped_takes_precedence_over_shapeless_and_output_filter_works() {
        let shaped = shaped_wire(
            10,
            1,
            1,
            vec![vec![wire_ingredient(5, 0)]],
            vec![wire_stack(9, 0, 1)],
        );
        let shapeless = shapeless_wire(20, vec![wire_ingredient(5, 0)], vec![wire_stack(9, 0, 1)]);
        let mut book = RecipeBook::new();
        book.register_wire_recipe(&shapeless).unwrap();
        book.register_wire_recipe(&shaped).unwrap();
        let mut grid = CraftingGrid::default();
        grid.set(0, 0, Some(stack(5, 0, 1)));
        assert_eq!(book.match_grid(&grid).unwrap().network_id, 10);
        assert_eq!(
            book.match_grid_for_outputs(&grid, &[stack(9, 0, 3)])
                .unwrap()
                .network_id,
            10
        );
        assert!(
            book.match_grid_for_outputs(&grid, &[stack(99, 0, 1)])
                .is_none()
        );
    }

    #[test]
    fn crafting_data_decoding_builds_book_and_skips_non_grid() {
        let data = CraftingData {
            recipes_with_type_ids: vec![
                shaped_wire(
                    0,
                    1,
                    1,
                    vec![vec![wire_ingredient(5, 0)]],
                    vec![wire_stack(9, 0, 1)],
                ),
                RecipeWithTypeId::Multi(MultiRecipe {
                    uuid: Uuid::NIL,
                    recipe_net_id: 1,
                }),
                shapeless_wire(2, vec![wire_ingredient(5, 0)], vec![wire_stack(9, 0, 1)]),
            ],
            clean_recipes: true,
            ..CraftingData::default()
        };
        let encoded = data.encode().unwrap();
        let decoded = CraftingData::decode(&encoded).unwrap();
        let book = RecipeBook::from_crafting_data(&decoded).unwrap();
        assert_eq!(book.len(), 2);
        assert!(book.recipe(0).is_some());
        assert!(book.recipe(2).is_some());
        assert!(book.recipe(1).is_none());
    }

    #[test]
    fn unsupported_descriptors_and_duplicates_are_rejected() {
        let mut book = RecipeBook::new();
        let duplicate = shaped_wire(
            0,
            1,
            1,
            vec![vec![wire_ingredient(5, 0)]],
            vec![wire_stack(9, 0, 1)],
        );
        assert!(book.register_wire_recipe(&duplicate).unwrap());
        assert_eq!(
            book.register_wire_recipe(&duplicate),
            Err(CraftingError::DuplicateRecipeId(0))
        );

        let tag_recipe = shapeless_wire(
            1,
            vec![RecipeIngredient {
                descriptor: Some(ItemDescriptor::Tag("minecraft:planks".to_owned())),
                count: 1,
            }],
            vec![wire_stack(9, 0, 1)],
        );
        assert_eq!(
            book.register_wire_recipe(&tag_recipe),
            Err(CraftingError::UnsupportedIngredientDescriptor("tag"))
        );

        let negative_meta = shaped_wire(
            2,
            1,
            1,
            vec![vec![wire_ingredient(5, -1)]],
            vec![wire_stack(9, 0, 1)],
        );
        assert_eq!(
            book.register_wire_recipe(&negative_meta),
            Err(CraftingError::InvalidIngredient(
                "negative metadata is not supported"
            ))
        );

        let air_output = shaped_wire(
            3,
            1,
            1,
            vec![vec![wire_ingredient(5, 0)]],
            vec![bol_protocol::ItemStack::null()],
        );
        assert_eq!(
            book.register_wire_recipe(&air_output),
            Err(CraftingError::InvalidRecipe("recipe output is air"))
        );

        let no_outputs = shaped_wire(4, 1, 1, vec![vec![wire_ingredient(5, 0)]], Vec::new());
        assert_eq!(
            book.register_wire_recipe(&no_outputs),
            Err(CraftingError::InvalidRecipe("recipe has no outputs"))
        );
    }

    #[test]
    fn output_scaling_and_grid_crafting_mutate_inventory() {
        let recipe = shaped_wire(
            0,
            1,
            1,
            vec![vec![wire_ingredient(5, 0)]],
            vec![wire_stack(9, 0, 1)],
        );
        let mut book = RecipeBook::new();
        book.register_wire_recipe(&recipe).unwrap();
        assert_eq!(book.outputs_for(0, 0), Err(CraftingError::ZeroRepetitions));
        let scaled = book.outputs_for(0, 2).unwrap();
        assert_eq!(scaled[0].count(), 2);
        assert_eq!(
            book.outputs_for(0, 256),
            Err(CraftingError::OutputCountOverflow {
                base_count: 1,
                repetitions: 256
            })
        );

        let mut inventory = Inventory::default();
        inventory
            .set_stack(ContainerKind::CraftingInput, 0, Some(stack(5, 0, 3)))
            .unwrap();
        let outputs = book.craft_from_inventory(&mut inventory, 0, 2).unwrap();
        assert_eq!(outputs[0].count(), 2);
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
            book.craft_from_inventory(&mut inventory, 0, 2),
            Err(CraftingError::InsufficientGridInputs)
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
    }

    #[test]
    fn craft_helper_rolls_back_when_output_inventory_is_full() {
        let recipe = shaped_wire(
            0,
            1,
            1,
            vec![vec![wire_ingredient(5, 0)]],
            vec![wire_stack(9, 0, 1)],
        );
        let mut book = RecipeBook::new();
        book.register_wire_recipe(&recipe).unwrap();
        let mut inventory = Inventory::default();
        inventory
            .set_stack(ContainerKind::CraftingInput, 0, Some(stack(5, 0, 1)))
            .unwrap();
        for index in 0..crate::inventory::INVENTORY_SLOTS {
            inventory
                .set_stack(ContainerKind::Inventory, index, Some(stack(99, 0, 64)))
                .unwrap();
        }
        assert_eq!(
            book.craft_from_inventory(&mut inventory, 0, 1),
            Err(CraftingError::InventoryFull)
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
        assert_eq!(
            inventory.limits().max_stack_size(9),
            64,
            "sanity check for default stack limit"
        );
        let _ = InventoryError::InvalidItemId;
    }

    #[test]
    fn non_unit_ingredient_counts_are_rejected() {
        let mut bad_shaped = wire_ingredient(5, 0);
        bad_shaped.count = 2;
        let recipe = shaped_wire(0, 1, 1, vec![vec![bad_shaped]], vec![wire_stack(9, 0, 1)]);
        let mut book = RecipeBook::new();
        assert_eq!(
            book.register_wire_recipe(&recipe),
            Err(CraftingError::InvalidIngredient(
                "only unit recipe ingredient counts are supported"
            ))
        );

        let mut bad_shapeless = wire_ingredient(6, 0);
        bad_shapeless.count = 3;
        let recipe = shapeless_wire(1, vec![bad_shapeless], vec![wire_stack(9, 0, 1)]);
        assert_eq!(
            book.register_wire_recipe(&recipe),
            Err(CraftingError::InvalidIngredient(
                "only unit recipe ingredient counts are supported"
            ))
        );
        assert!(book.is_empty());
    }

    #[test]
    fn player_grid_fit_rejects_larger_recipes() {
        let fit_shaped = shaped_wire(
            0,
            2,
            2,
            vec![vec![wire_ingredient(5, 0), wire_ingredient(5, 0)]; 2],
            vec![wire_stack(9, 0, 1)],
        );
        let mut book = RecipeBook::new();
        book.register_wire_recipe(&fit_shaped).unwrap();
        assert!(book.recipe(0).unwrap().fits_player_grid());

        let big_shaped = shaped_wire(
            1,
            3,
            3,
            vec![vec![wire_ingredient(5, 0); 3]; 3],
            vec![wire_stack(9, 0, 1)],
        );
        book.register_wire_recipe(&big_shaped).unwrap();
        assert!(!book.recipe(1).unwrap().fits_player_grid());

        let four_shapeless =
            shapeless_wire(2, vec![wire_ingredient(5, 0); 4], vec![wire_stack(9, 0, 1)]);
        book.register_wire_recipe(&four_shapeless).unwrap();
        assert!(book.recipe(2).unwrap().fits_player_grid());

        let five_shapeless =
            shapeless_wire(3, vec![wire_ingredient(5, 0); 5], vec![wire_stack(9, 0, 1)]);
        book.register_wire_recipe(&five_shapeless).unwrap();
        assert!(!book.recipe(3).unwrap().fits_player_grid());
    }
}
