//! The list of clips and how each is to be read.
use anyhow::{Context, Result};
use cctv_core::NormRect;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub clip: Vec<Clip>,
}

/// Thresholds are chosen on `Tune` and results are reported on `Held`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Part {
    Tune,
    Held,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TruthKind {
    /// Eye positions and ids of the faces in view.
    Chokepoint,
    /// Boxes of everybody in view.
    Caviar,
    /// Boxes of people while they enter or leave through a door.
    Meva,
    /// Checked by eye: nobody is in the clip.
    Empty,
    /// Nothing is known; for stress and speed only.
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Clip {
    pub id: String,
    pub file: String,
    pub part: Part,
    pub truth: TruthKind,
    /// Annotations, relative to the footage directory.
    #[serde(default)]
    pub notes: Option<String>,
    pub size: [u32; 2],
    pub fps: u32,
    /// Door area as x, y, width, height in 0..1.
    #[serde(default)]
    pub door: Option<[f32; 4]>,
    /// Where people are out of the camera's sight, though annotated.
    #[serde(default)]
    pub hidden: Vec<[f32; 4]>,
    /// What makes it hard; results are also given for each of these.
    #[serde(default)]
    pub tags: Vec<String>,
    /// ffmpeg filters that turn it into a harder variant.
    #[serde(default)]
    pub filter: Option<String>,
    /// Rate the annotators counted frames at, if `filter` changes it.
    #[serde(default)]
    pub notes_fps: Option<u32>,
    /// Every how many frames one is lost on the way in.
    #[serde(default)]
    pub lose_every: Option<u64>,
    /// Played this often in a row.
    #[serde(default)]
    pub repeat: Option<u32>,
}

impl Clip {
    pub fn door_rect(&self) -> Option<NormRect> {
        self.door.map(|[x, y, w, h]| NormRect { x, y, w, h })
    }
    /// The data set, which is the first part of the id.
    pub fn dataset(&self) -> &str {
        self.id.split('/').next().unwrap_or(&self.id)
    }
}

impl Manifest {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }
}
