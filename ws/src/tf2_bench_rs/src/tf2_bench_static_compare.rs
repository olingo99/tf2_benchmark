mod artifacts;
mod frames;
mod querries;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use artifacts::{copy_input_json, create_run_dir_with_dataset, write_result_json};
use frames::{read_frame_file, FramesFile};
use querries::{read_query_file, QueryWorkloadFile};
use serde_json::json;
use tf2_rs::{BufferCore, LookupTime, Tf2Error, TransformStamped};

#[derive(Clone)]
struct QuerySpec {
    seq: u64,
    target: String,
    source: String,
    stamp_ns: i64,
}

fn split_ns(stamp_ns: i64) -> (i32, u32) {
    let sec_i64 = stamp_ns.div_euclid(1_000_000_000);
    let nsec_i64 = stamp_ns.rem_euclid(1_000_000_000);
    let sec = i32::try_from(sec_i64).unwrap_or(i32::MAX);
    let nanosec = u32::try_from(nsec_i64).unwrap_or(0);
    (sec, nanosec)
}

fn lookup_time_from_ns(stamp_ns: i64) -> LookupTime {
    if stamp_ns <= 0 {
        return LookupTime::Latest;
    }
    let (sec, nanosec) = split_ns(stamp_ns);
    LookupTime::Time { sec, nanosec }
}

fn build_queries(workload: &QueryWorkloadFile, max_queries: usize) -> Result<Vec<QuerySpec>, Box<dyn std::error::Error>> {
    if workload.queries.is_empty() {
        return Err(std::io::Error::other("query workload is empty").into());
    }

    let mut out = workload
        .queries
        .iter()
        .enumerate()
        .map(|(i, q)| QuerySpec {
            seq: q.seq.unwrap_or(i as u64),
            target: q.target_frame.clone(),
            source: q.source_frame.clone(),
            stamp_ns: q.stamp_ns,
        })
        .collect::<Vec<_>>();

    out.sort_by_key(|q| q.seq);
    if max_queries > 0 && out.len() > max_queries {
        out.truncate(max_queries);
    }
    Ok(out)
}

fn preload_all_tf(
    buffer: &mut BufferCore,
    frames: &FramesFile,
) -> Result<(usize, usize), Box<dyn std::error::Error>> {
    let (static_sec, static_nanosec) = split_ns(frames.timing.start_ns);
    for tf in &frames.static_transforms {
        let tf = TransformStamped {
            stamp_sec: static_sec,
            stamp_nanosec: static_nanosec,
            parent_frame: tf.parent.clone(),
            child_frame: tf.child.clone(),
            translation: tf.translation,
            rotation: tf.rotation_xyzw,
        };
        buffer.set_transform(&tf, "correctness_preload", true)?;
    }

    for tf in &frames.dynamic_transforms {
        let (sec, nanosec) = split_ns(tf.stamp_ns);
        let tf = TransformStamped {
            stamp_sec: sec,
            stamp_nanosec: nanosec,
            parent_frame: tf.parent.clone(),
            child_frame: tf.child.clone(),
            translation: tf.translation,
            rotation: tf.rotation_xyzw,
        };
        buffer.set_transform(&tf, "correctness_preload", false)?;
    }

    Ok((
        frames.static_transforms.len(),
        frames.dynamic_transforms.len(),
    ))
}

fn resolve_paths_from_dataset_dir(dataset_dir: &Path) -> Result<(String, String), Box<dyn std::error::Error>> {
    let dataset_name = dataset_dir
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| std::io::Error::other("dataset directory must have a valid UTF-8 name"))?;

    let frame_path: PathBuf = dataset_dir.join(format!("{}.json", dataset_name));
    let queries_querries: PathBuf = dataset_dir.join(format!("{}_querries.json", dataset_name));
    let queries_queries: PathBuf = dataset_dir.join(format!("{}_queries.json", dataset_name));

    let query_path = if queries_querries.exists() {
        queries_querries
    } else {
        queries_queries
    };

    Ok((
        query_path.to_string_lossy().into_owned(),
        frame_path.to_string_lossy().into_owned(),
    ))
}

fn parse_cli_args() -> Result<(String, String, usize), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.is_empty() {
        return Err(std::io::Error::other(
            "usage: expected <dataset_dir> [max_queries] or <queries.json> <frames.json> [max_queries]",
        )
        .into());
    }

    let first = Path::new(&args[0]);
    if first.is_dir() {
        let (workload_path, frame_path) = resolve_paths_from_dataset_dir(first)?;
        let max_queries = args.get(1).map(|s| s.parse::<usize>()).transpose()?.unwrap_or(500);
        return Ok((workload_path, frame_path, max_queries));
    }

    let workload_path = args[0].clone();
    let frame_path = args
        .get(1)
        .cloned()
        .ok_or_else(|| std::io::Error::other("expected <frames.json> after <queries.json>"))?;
    let max_queries = args.get(2).map(|s| s.parse::<usize>()).transpose()?.unwrap_or(500);

    Ok((workload_path, frame_path, max_queries))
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

fn classify_lookup_error(err: &Tf2Error) -> &'static str {
    match err {
        Tf2Error::Lookup(_) => "LookupException",
        Tf2Error::Connectivity(_) => "ConnectivityException",
        Tf2Error::Extrapolation(_) => "ExtrapolationException",
        Tf2Error::InvalidArgument(_) => "InvalidArgumentException",
        Tf2Error::Other(_) => "OtherException",
    }
}

fn write_lookup_results_csv(
    run_dir: &Path,
    rows: &[Vec<String>],
) -> Result<String, Box<dyn std::error::Error>> {
    let file_name = "lookup_results.csv".to_string();
    let out_path = run_dir.join(&file_name);
    let mut writer = BufWriter::new(File::create(&out_path)?);
    writer.write_all(
        b"seq,target_frame,source_frame,stamp_ns,status,error_type,parent_frame,child_frame,tx,ty,tz,qx,qy,qz,qw,tx_bits,ty_bits,tz_bits,qx_bits,qy_bits,qz_bits,qw_bits\n",
    )?;

    for row in rows {
        writeln!(writer, "{}", row.join(","))?;
    }

    Ok(file_name)
}

fn fmt_f64(v: f64) -> String {
    v.to_string()
}

fn fmt_f64_bits(v: f64) -> String {
    format!("{:016x}", v.to_bits())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (workload_path, frame_path, max_queries) = parse_cli_args()?;
    let dataset_name = infer_dataset_name(&frame_path);
    print_optimization_check();

    let workload: QueryWorkloadFile = read_query_file(&workload_path)?;
    let queries = build_queries(&workload, max_queries)?;
    let frames: FramesFile = read_frame_file(&frame_path)?;

    let mut buffer = BufferCore::new(Duration::from_secs(60));
    let (static_count, dynamic_count) = preload_all_tf(&mut buffer, &frames)?;

    let mut success = 0u64;
    let mut errors = 0u64;
    let mut error_counts = BTreeMap::<String, u64>::new();
    let mut rows = Vec::<Vec<String>>::with_capacity(queries.len());

    for q in &queries {
        let lookup_stamp = lookup_time_from_ns(q.stamp_ns);
        match buffer.lookup_transform(&q.target, &q.source, lookup_stamp) {
            Ok(tf) => {
                success += 1;
                rows.push(vec![
                    q.seq.to_string(),
                    q.target.clone(),
                    q.source.clone(),
                    q.stamp_ns.to_string(),
                    "ok".to_string(),
                    "".to_string(),
                    tf.parent_frame,
                    tf.child_frame,
                    fmt_f64(tf.translation[0]),
                    fmt_f64(tf.translation[1]),
                    fmt_f64(tf.translation[2]),
                    fmt_f64(tf.rotation[0]),
                    fmt_f64(tf.rotation[1]),
                    fmt_f64(tf.rotation[2]),
                    fmt_f64(tf.rotation[3]),
                    fmt_f64_bits(tf.translation[0]),
                    fmt_f64_bits(tf.translation[1]),
                    fmt_f64_bits(tf.translation[2]),
                    fmt_f64_bits(tf.rotation[0]),
                    fmt_f64_bits(tf.rotation[1]),
                    fmt_f64_bits(tf.rotation[2]),
                    fmt_f64_bits(tf.rotation[3]),
                ]);
            }
            Err(err) => {
                errors += 1;
                let kind = classify_lookup_error(&err).to_string();
                *error_counts.entry(kind.clone()).or_insert(0) += 1;
                rows.push(vec![
                    q.seq.to_string(),
                    q.target.clone(),
                    q.source.clone(),
                    q.stamp_ns.to_string(),
                    "error".to_string(),
                    kind,
                    "".to_string(),
                    "".to_string(),
                    "".to_string(),
                    "".to_string(),
                    "".to_string(),
                    "".to_string(),
                    "".to_string(),
                    "".to_string(),
                    "".to_string(),
                    "".to_string(),
                    "".to_string(),
                    "".to_string(),
                    "".to_string(),
                    "".to_string(),
                    "".to_string(),
                    "".to_string(),
                ]);
            }
        }
    }

    let run_dir = create_run_dir_with_dataset("tf2_bench_rs_static_compare", &dataset_name)?;
    copy_input_json(&run_dir, "queries", Path::new(&workload_path))?;
    copy_input_json(&run_dir, "frames", Path::new(&frame_path))?;
    let csv_name = write_lookup_results_csv(&run_dir, &rows)?;

    let result = json!({
        "schema_version": "tf2_bench_result_v1",
        "benchmark": {
            "name": "static_lookup_compare",
            "mode": "offline_correctness"
        },
        "implementation": {
            "name": "tf2_rs",
            "language": "rust"
        },
        "inputs": {
            "dataset_name": dataset_name,
            "queries_path": workload_path,
            "frames_path": frame_path,
            "query_count": queries.len(),
            "static_transform_count": static_count,
            "dynamic_transform_count": dynamic_count,
        },
        "lookup": {
            "attempts": queries.len(),
            "successes": success,
            "errors": errors,
            "error_counts": error_counts,
            "results_csv": csv_name,
        }
    });
    write_result_json(&run_dir, &result)?;

    println!("=== static_lookup_compare summary ===");
    println!("implementation: tf2_rs");
    println!("dataset_name: {}", dataset_name);
    println!("attempts: {}", queries.len());
    println!("successes: {}", success);
    println!("errors: {}", errors);
    if !error_counts.is_empty() {
        println!("error_counts_by_type:");
        for (kind, count) in &error_counts {
            println!("  {}: {}", kind, count);
        }
    }
    println!("saved lookup results to {}", run_dir.join("lookup_results.csv").display());

    Ok(())
}
