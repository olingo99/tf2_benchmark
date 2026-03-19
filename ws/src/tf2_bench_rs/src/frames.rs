use serde::Deserialize;
use std::fs;
use std::path::Path;

#[derive(Debug, Deserialize)]
pub struct FramesFile {
    pub version: Option<String>,
    pub timing: FrameTiming,
    pub frames: Vec<Frame>,
    pub static_transforms: Vec<StaticTf>,
    pub dynamic_transforms: Vec<DynamicTf>,
}

#[derive(Debug, Deserialize)]
pub struct Frame {
    pub id: usize,
    pub name: String,
    pub parent_id: Option<usize>,
    pub parent_name: Option<String>,
    pub depth: usize,
}

#[derive(Debug, Deserialize)]
pub struct DynamicTf {
    #[serde(alias = "stamp")]
    pub stamp_ns: i64,
    pub edge_id: usize,
    pub parent: String,
    pub child: String,
    pub translation: [f64; 3],
    pub rotation_xyzw: [f64; 4],
}

#[derive(Debug, Deserialize)]
pub struct StaticTf {
    pub edge_id: usize,
    pub parent: String,
    pub child: String,
    pub translation: [f64; 3],
    pub rotation_xyzw: [f64; 4],
}

#[derive(Debug, Deserialize)]
pub struct FrameTiming {
    pub start_ns: i64,
    pub duration_ns: i64,
    pub end_ns_exclusive: i64,
}

pub fn read_frame_file(path: impl AsRef<Path>) -> Result<FramesFile, Box<dyn std::error::Error>> {
    let s = fs::read_to_string(path)?;
    Ok(serde_json::from_str(&s)?)
}
