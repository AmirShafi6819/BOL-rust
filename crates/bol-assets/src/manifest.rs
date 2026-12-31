//! Bedrock resource-pack `manifest.json` parser (`format_version` 1/2).

use crate::{AssetError, Result};
use serde::Deserialize;

/// Parsed Bedrock pack manifest header.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PackHeader {
    /// Pack display name.
    pub name: String,
    /// Optional pack description.
    #[serde(default)]
    pub description: String,
    /// Pack UUID string.
    pub uuid: String,
    /// Semantic version triple `[major, minor, patch]`.
    pub version: [u32; 3],
    /// Minimum supported game engine version (optional).
    #[serde(default)]
    pub min_engine_version: Option<[u32; 3]>,
}

/// One module entry inside a Bedrock `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PackModule {
    /// Module type (`"resources"`, `"data"`, `"script"`, etc.).
    #[serde(rename = "type")]
    pub module_type: String,
    /// Module UUID string.
    pub uuid: String,
    /// Semantic version triple.
    pub version: [u32; 3],
}

/// Parsed Bedrock `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PackManifest {
    /// Format version (`1` or `2`).
    pub format_version: u32,
    /// Pack metadata header.
    pub header: PackHeader,
    /// Declared modules.
    #[serde(default)]
    pub modules: Vec<PackModule>,
}

/// Maximum allowed size of a `manifest.json` file (`256 KiB`).
pub const MAX_MANIFEST_JSON_BYTES: usize = 256 * 1024;

fn is_valid_uuid(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(i, &b)| match i {
        8 | 13 | 18 | 23 => b == b'-',
        _ => b.is_ascii_hexdigit(),
    })
}

impl PackManifest {
    /// Parses and validates `manifest.json` bytes bounded to
    /// [`MAX_MANIFEST_JSON_BYTES`].
    ///
    /// # Errors
    ///
    /// Returns [`AssetError::InvalidManifest`] if the bytes exceed
    /// [`MAX_MANIFEST_JSON_BYTES`] or are not valid UTF-8, and the same
    /// errors as [`PackManifest::parse_json`] otherwise.
    pub fn parse_bytes(raw: &[u8]) -> Result<Self> {
        if raw.len() > MAX_MANIFEST_JSON_BYTES {
            return Err(AssetError::InvalidManifest(
                "manifest.json exceeds size cap",
            ));
        }
        let text = std::str::from_utf8(raw)
            .map_err(|_| AssetError::InvalidManifest("manifest.json is not valid UTF-8"))?;
        Self::parse_json(text)
    }

    /// Parses and validates a Bedrock `manifest.json` string.
    pub fn parse_json(raw: &str) -> Result<Self> {
        if raw.len() > MAX_MANIFEST_JSON_BYTES {
            return Err(AssetError::InvalidManifest(
                "manifest.json exceeds size cap",
            ));
        }
        let manifest: Self =
            serde_json::from_str(raw).map_err(|e| AssetError::Json(e.to_string()))?;
        if manifest.format_version == 0 || manifest.format_version > 2 {
            return Err(AssetError::InvalidManifest("unsupported format_version"));
        }
        if !is_valid_uuid(&manifest.header.uuid) {
            return Err(AssetError::InvalidManifest("invalid header.uuid"));
        }
        if manifest.modules.iter().any(|m| !is_valid_uuid(&m.uuid)) {
            return Err(AssetError::InvalidManifest("invalid module.uuid"));
        }
        Ok(manifest)
    }

    /// Returns `true` if this pack provides a `"resources"` module.
    #[must_use]
    pub fn is_resource_pack(&self) -> bool {
        self.modules.iter().any(|m| m.module_type == "resources")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_resource_pack_manifest() {
        let json = r#"{
            "format_version": 2,
            "header": {
                "name": "BOL Clean Test Pack",
                "uuid": "11111111-1111-1111-1111-111111111111",
                "version": [1, 0, 0],
                "min_engine_version": [1, 21, 50]
            },
            "modules": [{
                "type": "resources",
                "uuid": "22222222-2222-2222-2222-222222222222",
                "version": [1, 0, 0]
            }]
        }"#;
        let m = PackManifest::parse_json(json).unwrap();
        assert!(m.is_resource_pack());
        assert_eq!(m.header.version, [1, 0, 0]);
        assert!(
            PackManifest::parse_json(
                r#"{"format_version":99,"header":{"name":"x","uuid":"u","version":[1,0,0]}}"#
            )
            .is_err()
        );

        // Byte-slice entry point enforces UTF-8 and the byte cap.
        let parsed = PackManifest::parse_bytes(json.as_bytes()).unwrap();
        assert_eq!(parsed, m);
        assert!(matches!(
            PackManifest::parse_bytes(&[0xFF, 0xFE]).unwrap_err(),
            AssetError::InvalidManifest(_)
        ));
        let oversized = vec![b' '; MAX_MANIFEST_JSON_BYTES + 1];
        assert!(matches!(
            PackManifest::parse_bytes(&oversized).unwrap_err(),
            AssetError::InvalidManifest(_)
        ));
    }
}
