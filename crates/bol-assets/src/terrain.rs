//! Parsers for Bedrock `textures/terrain_texture.json`, `flipbook_textures.json`,
//! and root `blocks.json` sound group mappings.

use crate::pack_stack::normalize_relative_asset_path;
use crate::{AssetError, Result};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

/// Maximum allowed JSON document size for terrain/flipbook/block metadata (`8 MiB`).
pub const MAX_ASSET_JSON_BYTES: usize = 8 * 1024 * 1024;

/// Parsed `terrain_texture.json` alias -> relative texture path list mapping.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerrainTextureAtlasMap {
    /// Atlas name (`"texture_name"`, typically `"atlas.terrain"`).
    pub atlas_name: String,
    /// Texture alias -> one or more validated variant paths (without `.png` extension).
    pub entries: HashMap<String, Vec<String>>,
}

/// Strips JavaScript-style `//` line comments and `/* ... */` block comments
/// outside JSON string literals.
///
/// Vanilla Bedrock `blocks.json` and `textures/terrain_texture.json` files
/// contain `//` comments, which strict JSON parsers reject. Comment markers
/// inside quoted strings are preserved verbatim; line comments leave the
/// terminating newline in place and block comments become a single space so
/// adjacent tokens cannot merge.
pub fn strip_json_comments(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        if c == '"' {
            in_string = true;
            out.push(c);
            continue;
        }
        if c == '/' {
            match chars.peek() {
                Some('/') => {
                    chars.next();
                    while let Some(&next) = chars.peek() {
                        if next == '\n' || next == '\r' {
                            break;
                        }
                        chars.next();
                    }
                    continue;
                }
                Some('*') => {
                    chars.next();
                    let mut prev = ' ';
                    for next in chars.by_ref() {
                        if prev == '*' && next == '/' {
                            break;
                        }
                        prev = next;
                    }
                    out.push(' ');
                    continue;
                }
                _ => {}
            }
        }
        out.push(c);
    }
    out
}

impl TerrainTextureAtlasMap {
    /// Parses a Bedrock `terrain_texture.json` string (supports string, array, and object variants).
    pub fn parse_json(raw: &str) -> Result<Self> {
        if raw.len() > MAX_ASSET_JSON_BYTES {
            return Err(AssetError::Json(
                "terrain_texture.json exceeds size cap".into(),
            ));
        }
        let stripped = strip_json_comments(raw);
        let doc: Value =
            serde_json::from_str(&stripped).map_err(|e| AssetError::Json(e.to_string()))?;
        let atlas_name = doc
            .get("texture_name")
            .and_then(Value::as_str)
            .unwrap_or("atlas.terrain")
            .to_owned();
        let mut entries = HashMap::new();
        if let Some(data) = doc.get("texture_data").and_then(Value::as_object) {
            for (alias, def) in data {
                let mut paths = Vec::new();
                if let Some(tex) = def.get("textures") {
                    collect_texture_paths(tex, &mut paths)?;
                }
                if !paths.is_empty() {
                    entries.insert(alias.clone(), paths);
                }
            }
        }
        Ok(Self {
            atlas_name,
            entries,
        })
    }

    /// Overlays `higher`-priority aliases onto this map: matching aliases are
    /// replaced and new aliases are added.
    pub fn merge_higher(&mut self, higher: &Self) {
        if !higher.atlas_name.is_empty() {
            self.atlas_name.clone_from(&higher.atlas_name);
        }
        for (alias, paths) in &higher.entries {
            self.entries.insert(alias.clone(), paths.clone());
        }
    }
}

/// Per-face terrain texture aliases for one block from `blocks.json`.
///
/// Face order matches `bol-mesh` / the atlas contract: `Down`, `Up`, `North`,
/// `South`, `West`, `East`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockTextureSet {
    /// `-Y` face alias.
    pub down: Option<String>,
    /// `+Y` face alias.
    pub up: Option<String>,
    /// `-Z` face alias.
    pub north: Option<String>,
    /// `+Z` face alias.
    pub south: Option<String>,
    /// `-X` face alias.
    pub west: Option<String>,
    /// `+X` face alias.
    pub east: Option<String>,
}

impl BlockTextureSet {
    /// Creates a set using the same alias on every face.
    #[must_use]
    pub fn uniform(alias: impl Into<String>) -> Self {
        let alias = alias.into();
        Self {
            down: Some(alias.clone()),
            up: Some(alias.clone()),
            north: Some(alias.clone()),
            south: Some(alias.clone()),
            west: Some(alias.clone()),
            east: Some(alias),
        }
    }

    /// Returns the six face aliases in atlas/mesher face order.
    #[must_use]
    pub fn face_aliases(&self) -> [Option<&str>; 6] {
        [
            self.down.as_deref(),
            self.up.as_deref(),
            self.north.as_deref(),
            self.south.as_deref(),
            self.west.as_deref(),
            self.east.as_deref(),
        ]
    }

    fn from_textures_value(value: &Value) -> Option<Self> {
        if let Some(alias) = value.as_str() {
            return Some(Self::uniform(alias));
        }
        let obj = value.as_object()?;
        let get = |key: &str| obj.get(key).and_then(Value::as_str).map(str::to_owned);
        let side = get("side");
        let up = get("up");
        let down = get("down");
        let north = get("north").or_else(|| side.clone());
        let south = get("south").or_else(|| side.clone());
        let west = get("west").or_else(|| side.clone());
        let east = get("east").or_else(|| side.clone());
        let fallback = side
            .or_else(|| up.clone())
            .or_else(|| down.clone())
            .or_else(|| north.clone())
            .or_else(|| south.clone())
            .or_else(|| west.clone())
            .or_else(|| east.clone())?;
        let fill = |value: Option<String>| value.or_else(|| Some(fallback.clone()));
        Some(Self {
            down: fill(down),
            up: fill(up),
            north: fill(north),
            south: fill(south),
            west: fill(west),
            east: fill(east),
        })
    }
}

/// Parsed root `blocks.json` mapping block names to per-face texture aliases.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlocksTextureMap {
    /// Block name (without `minecraft:` namespace) -> face aliases.
    pub blocks: HashMap<String, BlockTextureSet>,
}

impl BlocksTextureMap {
    /// Parses a Bedrock root `blocks.json` string (comments stripped).
    pub fn parse_json(raw: &str) -> Result<Self> {
        if raw.len() > MAX_ASSET_JSON_BYTES {
            return Err(AssetError::Json("blocks.json exceeds size cap".into()));
        }
        let stripped = strip_json_comments(raw);
        let doc: Value =
            serde_json::from_str(&stripped).map_err(|e| AssetError::Json(e.to_string()))?;
        let obj = doc
            .as_object()
            .ok_or_else(|| AssetError::Json("blocks.json root must be a JSON object".into()))?;
        let mut blocks = HashMap::new();
        for (block_name, def) in obj {
            if block_name == "format_version" {
                continue;
            }
            let Some(textures) = def.get("textures") else {
                continue;
            };
            if let Some(set) = BlockTextureSet::from_textures_value(textures) {
                let key = block_name.strip_prefix("minecraft:").unwrap_or(block_name);
                blocks.insert(key.to_owned(), set);
            }
        }
        Ok(Self { blocks })
    }

    /// Overlays `higher`-priority block entries onto this map.
    pub fn merge_higher(&mut self, higher: &Self) {
        for (block, set) in &higher.blocks {
            self.blocks.insert(block.clone(), set.clone());
        }
    }

    /// Looks up a block by identifier, accepting an optional `minecraft:`
    /// namespace prefix.
    #[must_use]
    pub fn resolve(&self, block_name: &str) -> Option<&BlockTextureSet> {
        let key = block_name.strip_prefix("minecraft:").unwrap_or(block_name);
        self.blocks.get(key)
    }
}

fn collect_texture_paths(v: &Value, out: &mut Vec<String>) -> Result<()> {
    match v {
        Value::String(s) => {
            normalize_relative_asset_path(s)?;
            out.push(s.clone());
        }
        Value::Object(obj) => {
            if let Some(p) = obj.get("path").and_then(Value::as_str) {
                normalize_relative_asset_path(p)?;
                out.push(p.to_owned());
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_texture_paths(item, out)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// One animated flipbook texture descriptor from `flipbook_textures.json`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FlipbookEntry {
    /// Relative path to vertical frame strip image.
    pub flipbook_texture: String,
    /// Target `terrain_texture.json` alias name.
    pub atlas_tile: String,
    /// Simulation ticks (20 Hz) per animation frame (`>= 1`).
    #[serde(default = "default_ticks_per_frame")]
    pub ticks_per_frame: u32,
    /// Whether to linearly interpolate between frames.
    #[serde(default)]
    pub blend_frames: bool,
}

const fn default_ticks_per_frame() -> u32 {
    1
}

impl FlipbookEntry {
    /// Parses and validates a Bedrock `flipbook_textures.json` array.
    pub fn parse_list_json(raw: &str) -> Result<Vec<Self>> {
        if raw.len() > MAX_ASSET_JSON_BYTES {
            return Err(AssetError::Json(
                "flipbook_textures.json exceeds size cap".into(),
            ));
        }
        let entries: Vec<Self> =
            serde_json::from_str(raw).map_err(|e| AssetError::Json(e.to_string()))?;
        for e in &entries {
            if e.ticks_per_frame == 0 {
                return Err(AssetError::Json(
                    "flipbook ticks_per_frame must be >= 1".into(),
                ));
            }
            normalize_relative_asset_path(&e.flipbook_texture)?;
        }
        Ok(entries)
    }
}

/// Extracts `block_name -> sound_group` mappings from a Bedrock root `blocks.json`.
pub fn parse_blocks_sound_map(raw: &str) -> Result<HashMap<String, String>> {
    if raw.len() > MAX_ASSET_JSON_BYTES {
        return Err(AssetError::Json("blocks.json exceeds size cap".into()));
    }
    let stripped = strip_json_comments(raw);
    let doc: Value =
        serde_json::from_str(&stripped).map_err(|e| AssetError::Json(e.to_string()))?;
    let obj = doc
        .as_object()
        .ok_or_else(|| AssetError::Json("blocks.json root must be a JSON object".into()))?;
    let mut map = HashMap::new();
    for (block_name, def) in obj {
        if block_name == "format_version" {
            continue;
        }
        if let Some(sound) = def.get("sound").and_then(Value::as_str) {
            map.insert(block_name.clone(), sound.to_owned());
        }
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_terrain_flipbook_and_block_sounds() {
        let terrain = TerrainTextureAtlasMap::parse_json(
            r#"{"texture_data":{
                "stone":{"textures":"textures/blocks/stone"},
                "dirt":{"textures":[{"path":"textures/blocks/dirt_0"},"textures/blocks/dirt_1"]}
            }}"#,
        )
        .unwrap();
        assert_eq!(terrain.entries["stone"], vec!["textures/blocks/stone"]);
        assert_eq!(terrain.entries["dirt"].len(), 2);

        let flips = FlipbookEntry::parse_list_json(
            r#"[{"flipbook_texture":"textures/blocks/water_still","atlas_tile":"water","ticks_per_frame":2,"blend_frames":true}]"#,
        )
        .unwrap();
        assert_eq!(flips[0].atlas_tile, "water");
        assert!(flips[0].blend_frames);

        let sounds = parse_blocks_sound_map(
            r#"{"format_version":"1.19.30","stone":{"sound":"stone"},"grass":{"sound":"grass"}}"#,
        )
        .unwrap();
        assert_eq!(sounds["stone"], "stone");
        assert!(!sounds.contains_key("format_version"));
    }

    #[test]
    fn strips_json_comments_without_touching_strings() {
        let raw = r#"{
            // line comment
            "url": "http://example.invalid/a//b", /* block
            comment */ "value": 1
        }"#;
        let stripped = strip_json_comments(raw);
        let doc: Value = serde_json::from_str(&stripped).unwrap();
        assert_eq!(doc["url"], "http://example.invalid/a//b");
        assert_eq!(doc["value"], 1);
    }

    #[test]
    fn parses_blocks_texture_map_and_merges_overrides() {
        let base = BlocksTextureMap::parse_json(
            r#"{
                "format_version": [1, 1, 0],
                // stone is uniform
                "stone": {"textures": "stone", "sound": "stone"},
                "grass": {"textures": {"up": "grass_top", "down": "dirt", "side": "grass_side"}},
                "planks": {"textures": "planks"},
                "empty": {"sound": "wood"}
            }"#,
        )
        .unwrap();
        let stone = base.resolve("minecraft:stone").unwrap();
        assert_eq!(
            stone.face_aliases(),
            [
                Some("stone"),
                Some("stone"),
                Some("stone"),
                Some("stone"),
                Some("stone"),
                Some("stone")
            ]
        );
        let grass = base.resolve("grass").unwrap();
        assert_eq!(grass.up.as_deref(), Some("grass_top"));
        assert_eq!(grass.down.as_deref(), Some("dirt"));
        assert_eq!(grass.north.as_deref(), Some("grass_side"));
        assert!(base.resolve("empty").is_none());

        let mut merged = base;
        let overlay = BlocksTextureMap::parse_json(
            r#"{"stone": {"textures": "stone_new"}, "minecraft:grass": {"textures": "grass_new"}, "pale_oak_planks": {"textures": "pale_oak_planks"}}"#,
        )
        .unwrap();
        merged.merge_higher(&overlay);
        assert_eq!(
            merged.resolve("stone").unwrap().up.as_deref(),
            Some("stone_new")
        );
        assert_eq!(
            merged.resolve("minecraft:grass").unwrap().up.as_deref(),
            Some("grass_new")
        );
        assert_eq!(
            merged.blocks.get("grass").unwrap().up.as_deref(),
            Some("grass_new")
        );
        assert_eq!(
            merged.resolve("pale_oak_planks").unwrap().down.as_deref(),
            Some("pale_oak_planks")
        );
        assert_eq!(
            merged.resolve("planks").unwrap().up.as_deref(),
            Some("planks")
        );
    }
}
