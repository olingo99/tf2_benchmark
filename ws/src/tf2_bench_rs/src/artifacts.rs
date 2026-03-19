use serde_json::Value;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn env_run_id() -> Option<String> {
    env::var("TF2_BENCH_RUN_ID")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn generate_default_run_id() -> Result<String, Box<dyn std::error::Error>> {
    let ts_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| std::io::Error::other("system clock before unix epoch"))?
        .as_nanos();
    let pid = std::process::id();
    Ok(format!("run_{}_{}", ts_ns, pid))
}

fn effective_run_id() -> Result<String, Box<dyn std::error::Error>> {
    if let Some(run_id) = env_run_id() {
        return Ok(run_id);
    }
    generate_default_run_id()
}

fn env_dataset_name() -> String {
    env::var("TF2_BENCH_DATASET")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "dataset_unknown".to_string())
}

pub fn create_run_dir(bench_name: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let run_id = effective_run_id()?;
    let dir = PathBuf::from("bench_runs")
        .join(run_id)
        .join(env_dataset_name())
        .join(bench_name);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn create_run_dir_with_dataset(
    bench_name: &str,
    dataset_name: &str,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let run_id = effective_run_id()?;
    let dir = PathBuf::from("bench_runs")
        .join(run_id)
        .join(dataset_name)
        .join(bench_name);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn copy_input_json(
    run_dir: &Path,
    label: &str,
    src_path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let file_name = src_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("input.json");
    let dst = run_dir.join(format!("{label}__{file_name}"));
    fs::copy(src_path, dst)?;
    Ok(())
}

pub fn write_result_json(
    run_dir: &Path,
    result: &Value,
) -> Result<(), Box<dyn std::error::Error>> {
    let path = run_dir.join("result.json");
    let bytes = serde_json::to_vec_pretty(result)?;
    fs::write(path, bytes)?;
    Ok(())
}
