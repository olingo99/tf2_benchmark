mod artifacts;
mod frames;

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use artifacts::{copy_input_json, create_run_dir_with_dataset, write_result_json};
use frames::{read_frame_file, FramesFile};
use serde_json::json;
use tf2_rs::TransformStamped;

#[derive(Clone)]
struct IngestRecord {
    seq: usize,
    transform_kind: &'static str,
    stamp_ns: i64,
    parent_frame: String,
    child_frame: String,
    translation: [f64; 3],
    rotation: [f64; 4],
}

fn split_ns(stamp_ns: i64) -> (i32, u32) {
    let sec_i64 = stamp_ns.div_euclid(1_000_000_000);
    let nsec_i64 = stamp_ns.rem_euclid(1_000_000_000);
    let sec = i32::try_from(sec_i64).unwrap_or(i32::MAX);
    let nanosec = u32::try_from(nsec_i64).unwrap_or(0);
    (sec, nanosec)
}

fn resolve_frame_path(input: &Path) -> Result<String, Box<dyn std::error::Error>> {
    if input.is_dir() {
        let dataset_name = input
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| std::io::Error::other("dataset directory must have a valid UTF-8 name"))?;
        let frame_path = input.join(format!("{}.json", dataset_name));
        return Ok(frame_path.to_string_lossy().into_owned());
    }
    Ok(input.to_string_lossy().into_owned())
}

fn parse_cli_args() -> Result<(String, usize), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.is_empty() {
        return Err(std::io::Error::other(
            "usage: expected <dataset_dir|frames.json> [max_transforms]",
        )
        .into());
    }

    let frame_path = resolve_frame_path(Path::new(&args[0]))?;
    let max_transforms = args
        .get(1)
        .map(|s| s.parse::<usize>())
        .transpose()?
        .unwrap_or(0);
    Ok((frame_path, max_transforms))
}

fn infer_dataset_name(frame_path: &str) -> String {
    Path::new(frame_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown_dataset")
        .to_string()
}

fn print_optimization_check() {
    let profile = if cfg!(debug_assertions) { "debug" } else { "release" };
    let optimized = !cfg!(debug_assertions);
    println!(
        "optimization_check: profile={} optimized={} debug_assertions={}",
        profile,
        optimized,
        cfg!(debug_assertions)
    );
}

fn fmt_f64(v: f64) -> String {
    v.to_string()
}

fn fmt_f64_bits(v: f64) -> String {
    format!("{:016x}", v.to_bits())
}

fn build_records(frames: &FramesFile, max_transforms: usize) -> Vec<IngestRecord> {
    let mut records = Vec::with_capacity(frames.static_transforms.len() + frames.dynamic_transforms.len());
    let (static_sec, static_nanosec) = split_ns(frames.timing.start_ns);
    let mut seq = 0usize;

    for tf in &frames.static_transforms {
        if max_transforms > 0 && records.len() >= max_transforms {
            return records;
        }
        let tf = TransformStamped {
            stamp_sec: static_sec,
            stamp_nanosec: static_nanosec,
            parent_frame: tf.parent.clone(),
            child_frame: tf.child.clone(),
            translation: tf.translation,
            rotation: tf.rotation_xyzw,
        };
        records.push(IngestRecord {
            seq,
            transform_kind: "static",
            stamp_ns: frames.timing.start_ns,
            parent_frame: tf.parent_frame,
            child_frame: tf.child_frame,
            translation: tf.translation,
            rotation: tf.rotation,
        });
        seq += 1;
    }

    for tf in &frames.dynamic_transforms {
        if max_transforms > 0 && records.len() >= max_transforms {
            return records;
        }
        let (sec, nanosec) = split_ns(tf.stamp_ns);
        let tf = TransformStamped {
            stamp_sec: sec,
            stamp_nanosec: nanosec,
            parent_frame: tf.parent.clone(),
            child_frame: tf.child.clone(),
            translation: tf.translation,
            rotation: tf.rotation_xyzw,
        };
        records.push(IngestRecord {
            seq,
            transform_kind: "dynamic",
            stamp_ns: tf.stamp_sec as i64 * 1_000_000_000 + i64::from(tf.stamp_nanosec),
            parent_frame: tf.parent_frame,
            child_frame: tf.child_frame,
            translation: tf.translation,
            rotation: tf.rotation,
        });
        seq += 1;
    }

    records
}

fn write_ingest_results_csv(
    run_dir: &Path,
    records: &[IngestRecord],
) -> Result<String, Box<dyn std::error::Error>> {
    let file_name = "ingest_results.csv".to_string();
    let out_path = run_dir.join(&file_name);
    let mut writer = BufWriter::new(File::create(&out_path)?);
    writer.write_all(
        b"seq,transform_kind,stamp_ns,parent_frame,child_frame,tx,ty,tz,qx,qy,qz,qw,tx_bits,ty_bits,tz_bits,qx_bits,qy_bits,qz_bits,qw_bits\n",
    )?;

    for record in records {
        writeln!(
            writer,
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            record.seq,
            record.transform_kind,
            record.stamp_ns,
            record.parent_frame,
            record.child_frame,
            fmt_f64(record.translation[0]),
            fmt_f64(record.translation[1]),
            fmt_f64(record.translation[2]),
            fmt_f64(record.rotation[0]),
            fmt_f64(record.rotation[1]),
            fmt_f64(record.rotation[2]),
            fmt_f64(record.rotation[3]),
            fmt_f64_bits(record.translation[0]),
            fmt_f64_bits(record.translation[1]),
            fmt_f64_bits(record.translation[2]),
            fmt_f64_bits(record.rotation[0]),
            fmt_f64_bits(record.rotation[1]),
            fmt_f64_bits(record.rotation[2]),
            fmt_f64_bits(record.rotation[3]),
        )?;
    }

    Ok(file_name)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (frame_path, max_transforms) = parse_cli_args()?;
    let dataset_name = infer_dataset_name(&frame_path);
    print_optimization_check();

    let frames = read_frame_file(&frame_path)?;
    let records = build_records(&frames, max_transforms);

    let run_dir = create_run_dir_with_dataset("tf2_bench_rs_ingest_compare", &dataset_name)?;
    copy_input_json(&run_dir, "frames", Path::new(&frame_path))?;
    let csv_name = write_ingest_results_csv(&run_dir, &records)?;

    let result = json!({
        "schema_version": "tf2_bench_result_v1",
        "benchmark": {
            "name": "transform_ingest_compare",
            "mode": "offline_ingest_compare"
        },
        "implementation": {
            "name": "tf2_rs",
            "language": "rust"
        },
        "inputs": {
            "dataset_name": dataset_name,
            "frames_path": frame_path,
            "transform_count": records.len(),
            "static_transform_count": frames.static_transforms.len(),
            "dynamic_transform_count": frames.dynamic_transforms.len(),
        },
        "ingest": {
            "records_csv": csv_name
        }
    });
    write_result_json(&run_dir, &result)?;

    println!("=== transform_ingest_compare summary ===");
    println!("implementation: tf2_rs");
    println!("dataset_name: {}", dataset_name);
    println!("transform_count: {}", records.len());
    println!("saved ingest results to {}", run_dir.join("ingest_results.csv").display());
    Ok(())
}
