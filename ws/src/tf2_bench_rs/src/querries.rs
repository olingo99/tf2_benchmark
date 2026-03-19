use serde::Deserialize;
use std::fs;
use std::path::Path;

#[derive(Debug, Deserialize)]
pub struct QueryWorkloadFile {
    pub version: Option<String>,
    pub timing: DatasetTiming,
    pub query_window: Option<QueryWindow>,
    pub queries: Vec<QueryRecord>,
}

#[derive(Debug, Deserialize)]
pub struct DatasetTiming {
    pub start_ns: i64,
    pub duration_ns: i64,
    pub end_ns_exclusive: i64,
}

#[derive(Debug, Deserialize)]
pub struct QueryWindow {
    pub start_ns: i64,
    pub end_ns_exclusive: i64,
    pub rate_hz: f64,
}

#[derive(Debug, Deserialize)]
pub struct QueryRecord {
    pub seq: Option<u64>,
    pub stamp_ns: i64,
    pub target_frame: String,
    pub source_frame: String,
}

pub fn read_query_file(path: impl AsRef<Path>) -> Result<QueryWorkloadFile, Box<dyn std::error::Error>> {
    let s = fs::read_to_string(path)?;
    Ok(serde_json::from_str(&s)?)
}
