//! Built-in protocol-766 vanilla block-state palette (`M2-003`).
//!
//! Bedrock has not sent the full vanilla block palette in `StartGame` since
//! 1.16.100: `StartGame.block_palette` carries custom block definitions only
//! (empty on an ordinary vanilla server). The client resolves runtime block
//! IDs against its own version-specific vanilla state list, ordered by the
//! unsigned FNV-1 64-bit name hash (the same ordering as the protocol-766
//! client/server palette).
//!
//! The embedded table in `data/vanilla_block_palette_1_21_50.tsv` contains
//! 15,162 states for Bedrock 1.21.50/1.21.51 (protocol 766). It was generated
//! from the MIT-licensed `GeyserMC/Geyser` resource
//! `core/src/main/resources/bedrock/block_palette.1_21_50.nbt` (commit
//! `9e276c10777ddf73dacb4d35769f1801d42882d6`) and cross-checked against
//! `pmmp/BedrockData` `2.15.0+bedrock-1.21.50`
//! `canonical_block_states.nbt` (same 15,162 states in the same order and
//! version `18163713`). Each state's `network_hash` is the FNV-1a 32 canonical
//! block-state hash used when `block_network_ids_are_hashes` is set.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use bol_session::Tag;

const PALETTE_DATA: &str = include_str!("../data/vanilla_block_palette_1_21_50.tsv");

/// One vanilla protocol-766 block state in runtime-ID order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VanillaPaletteEntry {
    /// Canonical FNV-1a 32 block-state hash (`network_id` in the palette dump).
    pub(crate) network_hash: i32,
    /// Block identifier without the `minecraft:` namespace.
    pub(crate) name: &'static str,
    /// Raw `key=value,key=value` state text (empty when the block has no states).
    pub(crate) states: &'static str,
}

/// Parsed protocol-766 vanilla block-state palette.
#[derive(Debug)]
pub(crate) struct VanillaPalette {
    entries: Vec<VanillaPaletteEntry>,
}

impl VanillaPalette {
    /// Returns all vanilla states in runtime-ID order.
    pub(crate) fn entries(&self) -> &[VanillaPaletteEntry] {
        &self.entries
    }
}

/// Returns the parsed protocol-766 vanilla palette (built once per process).
pub(crate) fn vanilla_palette() -> &'static VanillaPalette {
    static PALETTE: OnceLock<VanillaPalette> = OnceLock::new();
    PALETTE.get_or_init(|| parse_palette(PALETTE_DATA).expect("embedded vanilla palette is valid"))
}

/// Parses the compact palette TSV (`@id<TAB>name` definitions followed by
/// `network_hash<TAB>name_id[<TAB>states]` entries in runtime-ID order).
fn parse_palette(data: &'static str) -> Result<VanillaPalette, String> {
    let mut names: Vec<&'static str> = Vec::new();
    let mut entries = Vec::new();
    for (line_number, raw_line) in data.lines().enumerate() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(definition) = line.strip_prefix('@') {
            let (index, name) = definition
                .split_once('\t')
                .ok_or_else(|| format!("palette name line {} is malformed", line_number + 1))?;
            let index: usize = index.parse().map_err(|_| {
                format!("palette name index on line {} is invalid", line_number + 1)
            })?;
            if index != names.len() || name.is_empty() {
                return Err(format!(
                    "palette name table on line {} is out of order",
                    line_number + 1
                ));
            }
            names.push(name);
            continue;
        }
        let mut fields = line.split('\t');
        let hash_field = fields
            .next()
            .ok_or_else(|| format!("palette entry line {} is empty", line_number + 1))?;
        let name_field = fields
            .next()
            .ok_or_else(|| format!("palette entry line {} lacks a name", line_number + 1))?;
        let states = fields.next().unwrap_or("");
        if fields.next().is_some() {
            return Err(format!(
                "palette entry line {} has trailing fields",
                line_number + 1
            ));
        }
        let network_hash: i32 = hash_field
            .parse()
            .map_err(|_| format!("palette hash on line {} is invalid", line_number + 1))?;
        let name_index: usize = name_field
            .parse()
            .map_err(|_| format!("palette name index on line {} is invalid", line_number + 1))?;
        let name = names
            .get(name_index)
            .copied()
            .ok_or_else(|| format!("palette name index on line {} is unknown", line_number + 1))?;
        entries.push(VanillaPaletteEntry {
            network_hash,
            name,
            states,
        });
    }
    if entries.is_empty() {
        return Err("embedded vanilla palette has no block states".to_owned());
    }
    Ok(VanillaPalette { entries })
}

/// Parses raw `key=value,key=value` state text into string state tags.
///
/// The palette table stores state values as text; rendering only needs the
/// state value strings (for example wood/stone variant selection). Hashed
/// runtime IDs use the precomputed `network_hash`, so exact NBT value types are
/// not reconstructed for vanilla entries.
pub(crate) fn parse_state_text(raw: &str) -> BTreeMap<String, Tag> {
    let mut states = BTreeMap::new();
    if raw.is_empty() {
        return states;
    }
    for pair in raw.split(',') {
        if let Some((key, value)) = pair.split_once('=') {
            states.insert(key.to_owned(), Tag::String(value.to_owned()));
        }
    }
    states
}

#[cfg(test)]
mod tests {
    use super::*;
    use bol_session::canonical_block_state_hash;

    #[test]
    fn palette_contains_protocol_766_vanilla_states_in_runtime_order() {
        let palette = vanilla_palette();
        assert_eq!(palette.entries().len(), 15_162);
        let entry = |index: usize| {
            let entry = palette.entries()[index];
            (entry.name, entry.states, entry.network_hash)
        };
        assert_eq!(entry(0).0, "cyan_terracotta");
        assert_eq!(entry(2403), ("stone", "", -2_144_268_767));
        assert_eq!(entry(9362).0, "dirt");
        assert_eq!(entry(10_539).0, "grass_block");
        assert_eq!(entry(11_996), ("air", "", -604_749_536));
        assert_eq!(entry(13_758).0, "oak_planks");
        assert_eq!(entry(8785), ("water", "liquid_depth=0", 1_211_861_802));
        assert_eq!(
            entry(2623),
            ("oak_leaves", "persistent_bit=0,update_bit=0", 2_110_714_365)
        );
        assert_eq!(entry(15_161).0, "dandelion");
    }

    #[test]
    fn palette_network_hashes_match_canonical_hash_and_unknown_sentinel() {
        let palette = vanilla_palette();
        let index_for_hash = |hash: i32| {
            palette
                .entries()
                .iter()
                .position(|entry| entry.network_hash == hash)
        };
        assert_eq!(
            index_for_hash(
                canonical_block_state_hash("minecraft:stone", &BTreeMap::new()).unwrap()
            ),
            Some(2403)
        );
        assert_eq!(
            index_for_hash(canonical_block_state_hash("minecraft:air", &BTreeMap::new()).unwrap()),
            Some(11_996)
        );
        assert_eq!(
            index_for_hash(
                canonical_block_state_hash("minecraft:unknown", &BTreeMap::new()).unwrap()
            ),
            Some(6_407)
        );
        assert_eq!(palette.entries()[6_407].name, "unknown");
        assert_eq!(palette.entries()[6_407].network_hash, -2);
    }

    #[test]
    fn state_text_parses_variant_values() {
        let states = parse_state_text("liquid_depth=0,persistent_bit=1");
        assert_eq!(
            states.get("liquid_depth"),
            Some(&Tag::String("0".to_owned()))
        );
        assert_eq!(
            states.get("persistent_bit"),
            Some(&Tag::String("1".to_owned()))
        );
        assert!(parse_state_text("").is_empty());
    }
}
