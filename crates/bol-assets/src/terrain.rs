//! Parsers for Bedrock `textures/terrain_texture.json`, `flipbook_textures.json`,
//! and root `blocks.json` sound group mappings.

use crate::{AssetError, Result};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

/// Parsed `terrain_texture.json` alias -> relative texture path list mapping.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerrainTextureAtlasMap {
    /// Atlas name (typically `"atlas.terrain"`).
    pub atlas_name: String,
    /// Texture alias -> one or more variant paths (without `.png` extension).
    pub entries: HashMap<String, Vec<String>>,
}

impl TerrainTextureAtlasMap {
    /// Parses a Bedrock `terrain_texture.json` string (supports string, array, and object variants).
    pub fn parse_json(raw: &str) -> Result<Self> {
        let doc: Value = serde_json::from_str(raw).map_err(|e| AssetError::Json(e.to_string()))?;
        let atlas_name = doc
            .get("resource_pack_name")
            .and_then(Value::as_str)
            .unwrap_or("atlas.terrain")
            .to_owned();
        let mut entries = HashMap::new();
        if let Some(data) = doc.get("texture_data").and_then(Value::as_object) {
            for (alias, def) in data {
                let mut paths = Vec::new();
                if let Some(tex) = def.get("textures") {
                    collect_texture_paths(tex, &mut paths);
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
}

fn collect_texture_paths(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.push(s.clone()),
        Value::Object(obj) => {
            if let Some(p) = obj.get("path").and_then(Value::as_str) {
                out.push(p.to_owned());
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_texture_paths(item, out);
            }
        }
        _ => {}
    }
}

/// One animated flipbook texture descriptor from `flipbook_textures.json`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct FlipbookEntry {
    /// Relative path to vertical frame strip image.
    pub flipbook_texture: String,
    /// Target `terrain_texture.json` alias name.
    pub atlas_tile: String,
    /// Simulation ticks (20 Hz) per animation frame.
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
    /// Parses a Bedrock `flipbook_textures.json` array.
    pub fn parse_list_json(raw: &str) -> Result<Vec<Self>> {
        serde_json::from_str(raw).map_err(|e| AssetError::Json(e.to_string()))
    }
}

/// Extracts `block_name -> sound_group` mappings from a Bedrock root `blocks.json`.
pub fn parse_blocks_sound_map(raw: &str) -> Result<HashMap<String, String>> {
    let doc: Value = serde_json::from_str(raw).map_err(|e| AssetError::Json(e.to_string()))?;
    let mut map = HashMap::new();
    if let Some(obj) = doc.as_object() {
        for (block_name, def) in obj {
            if block_name == "format_version" {
                continue;
            }
            if let Some(sound) = def.get("sound").and_then(Value::as_str) {
                map.insert(block_name.clone(), sound.to_owned());
            }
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
}
