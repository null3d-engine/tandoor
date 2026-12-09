//! The manifest that records what a bake read and what it wrote.
//!
//! The manifest is the baker's own record. It is not part of Null3D's light-map
//! format; the encoder reads the EXR and the glTF, and this file says where they
//! came from.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The manifest's format name.
pub const FORMAT: &str = "tandoor.manifest";

/// The manifest's schema version.
pub const SCHEMA_VERSION: u32 = 0;

/// One bake's record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    /// The format name, `tandoor.manifest`.
    pub format: String,
    /// The manifest's schema version.
    pub schema_version: u32,
    /// The baker's name and version.
    pub baker: Baker,
    /// The GPU that ran the bake, when one did.
    #[serde(default)]
    pub adapter: Option<Adapter>,
    /// Hashes of every input, keyed by a stable name.
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
    /// The settings, as the bake description held them.
    #[serde(default)]
    pub settings: serde_json::Value,
    /// The files the bake wrote.
    #[serde(default)]
    pub outputs: Vec<Output>,
    /// The measured times, in seconds.
    #[serde(default)]
    pub timings: BTreeMap<String, f64>,
    /// The texel counts.
    #[serde(default)]
    pub texels: TexelCounts,
    /// The footprint result: light that landed outside a packed chart.
    #[serde(default)]
    pub footprint: Footprint,
    /// Anything the bake wants the reader to know.
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// The baker's identity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Baker {
    pub name: String,
    pub version: String,
}

/// The adapter that ran the bake.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Adapter {
    pub name: String,
    pub backend: String,
    pub driver: String,
    pub driver_info: String,
    pub device_type: String,
}

/// One output file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Output {
    pub file: String,
    pub kind: String,
    #[serde(default)]
    pub light_group: Option<String>,
}

/// How many texels a page held.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TexelCounts {
    pub page_texels: u64,
    pub valid_texels: u64,
    pub back_facing: u64,
    pub outside_chart: u64,
}

/// The footprint result.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Footprint {
    pub checked_texels: u64,
    pub outside_chart_texels: u64,
    pub passed: bool,
}

impl Manifest {
    /// A manifest for a run that has not yet written outputs.
    pub fn new(version: &str) -> Self {
        Self {
            format: FORMAT.to_owned(),
            schema_version: SCHEMA_VERSION,
            baker: Baker {
                name: "tandoor".to_owned(),
                version: version.to_owned(),
            },
            adapter: None,
            inputs: BTreeMap::new(),
            settings: serde_json::Value::Null,
            outputs: Vec::new(),
            timings: BTreeMap::new(),
            texels: TexelCounts::default(),
            footprint: Footprint::default(),
            warnings: Vec::new(),
        }
    }
}
