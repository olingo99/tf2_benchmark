mod artifacts;
mod frames;
mod memory;
mod metrics;
mod querries;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};

use artifacts::{copy_input_json, create_run_dir_with_dataset, write_result_json};
use frames::{read_frame_file, FramesFile};
use memory::read_proc_self_status_kb;
use metrics::summarize_latencies_ns;
use querries::{read_query_file, QueryWorkloadFile};
use serde_json::json;
use tf2_rs::{BufferCore, LookupTime, Tf2Error, TransformStamped};

#[derive(Clone)]
struct QuerySpec {
    target: String,
    source: String,
    when: LookupTime,
}

fn lookup_time_from_ns(stamp_ns: i64) -> LookupTime {
    if stamp_ns <= 0 {
        return LookupTime::Latest;
    }
    let sec_i64 = stamp_ns.div_euclid(1_000_000_000);
    let nsec_i64 = stamp_ns.rem_euclid(1_000_000_000);
    let sec = i32::try_from(sec_i64).unwrap_or(i32::MAX);
    let nanosec = u32::try_from(nsec_i64).unwrap_or(999_999_999);
    LookupTime::Time { sec, nanosec }
}

fn build_queries(workload: &QueryWorkloadFile) -> Result<Vec<QuerySpec>, Box<dyn std::error::Error>> {
    if workload.queries.is_empty() {
        return Err(std::io::Error::other("query workload is empty").into());
    }

    Ok(workload
        .queries
        .iter()
        .map(|q| QuerySpec {
            target: q.target_frame.clone(),
            source: q.source_frame.clone(),
            when: lookup_time_from_ns(q.stamp_ns),
        })
        .collect())
}

fn split_ns(stamp_ns: i64) -> (i32, u32) {
    let sec_i64 = stamp_ns.div_euclid(1_000_000_000);
    let nsec_i64 = stamp_ns.rem_euclid(1_000_000_000);
    let sec = i32::try_from(sec_i64).unwrap_or(i32::MAX);
    let nanosec = u32::try_from(nsec_i64).unwrap_or(0);
    (sec, nanosec)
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
        buffer.set_transform(&tf, "offline_preload", true)?;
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
        buffer.set_transform(&tf, "offline_preload", false)?;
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
            "usage: expected <dataset_dir> [warmup_queries] or <queries.json> <frames.json> [warmup_queries]",
        )
        .into());
    }

    let first = Path::new(&args[0]);
    if first.is_dir() {
        let (workload_path, frame_path) = resolve_paths_from_dataset_dir(first)?;
        let warmup_queries = args
            .get(1)
            .map(|s| s.parse::<usize>())
            .transpose()?
            .unwrap_or(5_000);
        return Ok((workload_path, frame_path, warmup_queries));
    }

    let workload_path = args[0].clone();
    let frame_path = args
        .get(1)
        .cloned()
        .ok_or_else(|| std::io::Error::other("expected <frames.json> after <queries.json>"))?;
    let warmup_queries = args
        .get(2)
        .map(|s| s.parse::<usize>())
        .transpose()?
        .unwrap_or(5_000);

    Ok((workload_path, frame_path, warmup_queries))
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
    println!("optimization_check: profile={} optimized={} debug_assertions={}", profile, optimized, cfg!(debug_assertions));
    if !optimized {
        println!("optimization_warning: Rust binary appears non-release; for strict release use colcon --cmake-args -DCMAKE_BUILD_TYPE=Release and cargo --release");
    }
}

fn rss_delta_kb(before: Option<u64>, after: Option<u64>) -> Option<i64> {
    match (before, after) {
        (Some(a), Some(b)) => Some(b as i64 - a as i64),
        _ => None,
    }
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

fn write_latency_samples_csv(run_dir: &Path, samples: &[u64]) -> Result<String, Box<dyn std::error::Error>> {
    let file_name = "latency_samples_success_ns.csv".to_string();
    let out_path = run_dir.join(&file_name);
    let mut writer = BufWriter::new(File::create(&out_path)?);
    writer.write_all(b"seq,latency_ns\n")?;
    for (i, v) in samples.iter().enumerate() {
        writeln!(writer, "{},{}", i, v)?;
    }
    Ok(file_name)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (workload_path, frame_path, warmup_queries) = parse_cli_args()?;
    let dataset_name = infer_dataset_name(&frame_path);
    print_optimization_check();
    let mem_startup = read_proc_self_status_kb().ok();

    let workload = read_query_file(&workload_path)?;
    let queries = build_queries(&workload)?;
    let frames = read_frame_file(&frame_path)?;
    let mem_after_load = read_proc_self_status_kb().ok();

    let mut buffer = BufferCore::new(Duration::from_secs(60));
    let (static_count, dynamic_count) = preload_all_tf(&mut buffer, &frames)?;
    let mem_after_preload = read_proc_self_status_kb().ok();
    println!(
        "offline one-pass (rust): preloaded {} static + {} dynamic transforms, running {} timed queries",
        static_count,
        dynamic_count,
        queries.len()
    );

    let warmup_start = Instant::now();
    if !queries.is_empty() {
        for i in 0..warmup_queries {
            let q = &queries[i % queries.len()];
            let _ = buffer.lookup_transform(&q.target, &q.source, q.when);
        }
    }
    let warmup_elapsed = warmup_start.elapsed();
    let mem_after_warmup = read_proc_self_status_kb().ok();

    let mut success = 0u64;
    let mut errors = 0u64;
    let mut error_counts = BTreeMap::<String, u64>::new();
    let mut success_latencies_ns = Vec::<u64>::with_capacity(queries.len());

    let timed_start = Instant::now();
    for q in &queries {
        let t0 = Instant::now();
        let result = buffer.lookup_transform(&q.target, &q.source, q.when);
        let dt = t0.elapsed().as_nanos() as u64;
        match result {
            Ok(_) => {
                success += 1;
                success_latencies_ns.push(dt);
            }
            Err(err) => {
                errors += 1;
                let kind = classify_lookup_error(&err);
                *error_counts.entry(kind.to_string()).or_insert(0) += 1;
            }
        }
    }
    let timed_elapsed = timed_start.elapsed();
    let mem_after_timed = read_proc_self_status_kb().ok();

    let latency = summarize_latencies_ns(success_latencies_ns.clone());
    let attempts = queries.len() as u64;
    let elapsed_s = timed_elapsed.as_secs_f64();
    let attempts_qps = if elapsed_s > 0.0 {
        attempts as f64 / elapsed_s
    } else {
        0.0
    };
    let success_qps = if elapsed_s > 0.0 {
        success as f64 / elapsed_s
    } else {
        0.0
    };

    println!("=== offline_onepass summary ===");
    println!("implementation: tf2_rs");
    println!("dataset_name: {}", dataset_name);
    println!("attempts: {}", attempts);
    println!("successes: {}", success);
    println!("errors: {}", errors);
    println!("elapsed_s: {:.9}", elapsed_s);
    println!("attempts_qps: {:.3}", attempts_qps);
    println!("success_qps: {:.3}", success_qps);
    if !error_counts.is_empty() {
        println!("error_counts_by_type:");
        for (kind, count) in &error_counts {
            println!("  {}: {}", kind, count);
        }
    }
    println!(
        "memory_rss_deltas_kb: load={} preload={} timed={}",
        rss_delta_kb(
            mem_startup.as_ref().and_then(|m| m.vm_rss_kb),
            mem_after_load.as_ref().and_then(|m| m.vm_rss_kb)
        ).map_or("n/a".to_string(), |v| v.to_string()),
        rss_delta_kb(
            mem_after_load.as_ref().and_then(|m| m.vm_rss_kb),
            mem_after_preload.as_ref().and_then(|m| m.vm_rss_kb)
        ).map_or("n/a".to_string(), |v| v.to_string()),
        rss_delta_kb(
            mem_after_preload.as_ref().and_then(|m| m.vm_rss_kb),
            mem_after_timed.as_ref().and_then(|m| m.vm_rss_kb)
        ).map_or("n/a".to_string(), |v| v.to_string()),
    );
    if let Some(v) = latency.p50_ns {
        println!("p50_us: {:.3}", v as f64 / 1_000.0);
    }
    if let Some(v) = latency.p95_ns {
        println!("p95_us: {:.3}", v as f64 / 1_000.0);
    }
    if let Some(v) = latency.p99_ns {
        println!("p99_us: {:.3}", v as f64 / 1_000.0);
    }
    if let Some(v) = latency.mean_ns {
        println!("mean_us: {:.3}", v / 1_000.0);
    }
    if let Some(v) = latency.stddev_ns {
        println!("stddev_us: {:.3}", v / 1_000.0);
    }

    let run_dir = create_run_dir_with_dataset("tf2_bench_rs_offline_onepass", &dataset_name)?;
    copy_input_json(&run_dir, "queries", Path::new(&workload_path))?;
    copy_input_json(&run_dir, "frames", Path::new(&frame_path))?;
    let latency_samples_file = write_latency_samples_csv(&run_dir, &success_latencies_ns)?;

    let mem_before_rss = mem_after_warmup.as_ref().and_then(|m| m.vm_rss_kb);
    let mem_after_rss = mem_after_timed.as_ref().and_then(|m| m.vm_rss_kb);
    let delta_rss_kb = rss_delta_kb(mem_before_rss, mem_after_rss);

    let result = json!({
        "schema_version": "tf2_bench_result_v1",
        "benchmark": {
            "name": "offline_onepass",
            "mode": "offline",
            "timing_scope": "lookup_only",
            "latency_sample": "success_only"
        },
        "implementation": {
            "name": "tf2_rs",
            "language": "rust"
        },
        "inputs": {
            "dataset_name": dataset_name,
            "queries_path": workload_path,
            "frames_path": frame_path,
            "query_file_version": workload.version,
            "frame_file_version": frames.version,
            "query_count": queries.len(),
            "frame_count": frames.frames.len(),
            "query_window": workload.query_window.as_ref().map(|w| json!({
                "start_ns": w.start_ns,
                "end_ns_exclusive": w.end_ns_exclusive,
                "rate_hz": w.rate_hz
            }))
        },
        "workload_timing": {
            "start_ns": workload.timing.start_ns,
            "duration_ns": workload.timing.duration_ns,
            "end_ns_exclusive": workload.timing.end_ns_exclusive
        },
        "preload": {
            "static_transform_count": static_count,
            "dynamic_transform_count": dynamic_count,
            "total_transform_count": static_count + dynamic_count
        },
        "warmup": {
            "warmup_queries": warmup_queries,
            "warmup_elapsed_ns": warmup_elapsed.as_nanos() as u64
        },
        "lookup": {
            "attempts": attempts,
            "successes": success,
            "errors": errors,
            "error_counts": error_counts,
            "attempts_qps": attempts_qps,
            "success_qps": success_qps,
            "timed_elapsed_ns": timed_elapsed.as_nanos() as u64,
            "timed_elapsed_s": timed_elapsed.as_secs_f64(),
            "latency_ns": {
                "count": latency.count,
                "min": latency.min_ns,
                "max": latency.max_ns,
                "mean": latency.mean_ns,
                "stddev": latency.stddev_ns,
                "p50": latency.p50_ns,
                "p95": latency.p95_ns,
                "p99": latency.p99_ns
            },
            "latency_samples": {
                "stored": true,
                "scope": "success_only",
                "unit": "ns",
                "format": "csv",
                "path": latency_samples_file
            }
        },
        "memory_kb": {
            "before": {
                "vm_rss_kb": mem_after_warmup.as_ref().and_then(|m| m.vm_rss_kb),
                "vm_hwm_kb": mem_after_warmup.as_ref().and_then(|m| m.vm_hwm_kb),
                "vm_size_kb": mem_after_warmup.as_ref().and_then(|m| m.vm_size_kb)
            },
            "after": {
                "vm_rss_kb": mem_after_timed.as_ref().and_then(|m| m.vm_rss_kb),
                "vm_hwm_kb": mem_after_timed.as_ref().and_then(|m| m.vm_hwm_kb),
                "vm_size_kb": mem_after_timed.as_ref().and_then(|m| m.vm_size_kb)
            },
            "delta_rss_kb": delta_rss_kb,
            "peak_rss_kb": mem_after_timed.as_ref().and_then(|m| m.vm_hwm_kb),
            "stages": {
                "startup": {
                    "vm_rss_kb": mem_startup.as_ref().and_then(|m| m.vm_rss_kb),
                    "vm_hwm_kb": mem_startup.as_ref().and_then(|m| m.vm_hwm_kb),
                    "vm_size_kb": mem_startup.as_ref().and_then(|m| m.vm_size_kb)
                },
                "after_load": {
                    "vm_rss_kb": mem_after_load.as_ref().and_then(|m| m.vm_rss_kb),
                    "vm_hwm_kb": mem_after_load.as_ref().and_then(|m| m.vm_hwm_kb),
                    "vm_size_kb": mem_after_load.as_ref().and_then(|m| m.vm_size_kb)
                },
                "after_preload": {
                    "vm_rss_kb": mem_after_preload.as_ref().and_then(|m| m.vm_rss_kb),
                    "vm_hwm_kb": mem_after_preload.as_ref().and_then(|m| m.vm_hwm_kb),
                    "vm_size_kb": mem_after_preload.as_ref().and_then(|m| m.vm_size_kb)
                },
                "after_warmup": {
                    "vm_rss_kb": mem_after_warmup.as_ref().and_then(|m| m.vm_rss_kb),
                    "vm_hwm_kb": mem_after_warmup.as_ref().and_then(|m| m.vm_hwm_kb),
                    "vm_size_kb": mem_after_warmup.as_ref().and_then(|m| m.vm_size_kb)
                },
                "after_timed": {
                    "vm_rss_kb": mem_after_timed.as_ref().and_then(|m| m.vm_rss_kb),
                    "vm_hwm_kb": mem_after_timed.as_ref().and_then(|m| m.vm_hwm_kb),
                    "vm_size_kb": mem_after_timed.as_ref().and_then(|m| m.vm_size_kb)
                }
            },
            "derived_deltas_kb": {
                "load_rss_delta_kb": rss_delta_kb(
                    mem_startup.as_ref().and_then(|m| m.vm_rss_kb),
                    mem_after_load.as_ref().and_then(|m| m.vm_rss_kb)
                ),
                "preload_rss_delta_kb": rss_delta_kb(
                    mem_after_load.as_ref().and_then(|m| m.vm_rss_kb),
                    mem_after_preload.as_ref().and_then(|m| m.vm_rss_kb)
                ),
                "warmup_rss_delta_kb": rss_delta_kb(
                    mem_after_preload.as_ref().and_then(|m| m.vm_rss_kb),
                    mem_after_warmup.as_ref().and_then(|m| m.vm_rss_kb)
                ),
                "timed_rss_delta_kb": rss_delta_kb(
                    mem_after_warmup.as_ref().and_then(|m| m.vm_rss_kb),
                    mem_after_timed.as_ref().and_then(|m| m.vm_rss_kb)
                ),
                "total_rss_delta_kb": rss_delta_kb(
                    mem_startup.as_ref().and_then(|m| m.vm_rss_kb),
                    mem_after_timed.as_ref().and_then(|m| m.vm_rss_kb)
                )
            }
        },
        "cpu": {
            "measured": false,
            "note": "CPU counters not collected in this runner"
        }
    });
    write_result_json(&run_dir, &result)?;
    println!("saved benchmark artifacts to {}", run_dir.display());

    Ok(())
}
