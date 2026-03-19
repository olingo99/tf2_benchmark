mod artifacts;
mod frames;
mod memory;
mod metrics;
mod querries;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use artifacts::{copy_input_json, create_run_dir_with_dataset, write_result_json};
use frames::{read_frame_file, FramesFile};
use memory::read_proc_self_status_kb;
use metrics::summarize_latencies_ns;
use querries::{read_query_file, QueryWorkloadFile};
use rclrs::*;
use rosgraph_msgs::msg::Clock;
use serde_json::json;
use tf2_msgs::msg::TFMessage;
use tf2_rs::{BufferCore, LookupTime, Tf2Error, TransformListener};

#[derive(Clone)]
struct QuerySpec {
    seq: u64,
    target: String,
    source: String,
    stamp_ns: i64,
}

#[derive(Clone, Default)]
struct StartupState {
    saw_clock: bool,
    saw_tf: bool,
    first_tf_stamp_ns: Option<i64>,
    last_clock_ns: Option<i64>,
}

fn split_ns(stamp_ns: i64) -> (i32, u32) {
    let sec_i64 = stamp_ns.div_euclid(1_000_000_000);
    let nsec_i64 = stamp_ns.rem_euclid(1_000_000_000);
    let sec = i32::try_from(sec_i64).unwrap_or(i32::MAX);
    let nanosec = u32::try_from(nsec_i64).unwrap_or(0);
    (sec, nanosec)
}

fn stamp_ns_from_parts(sec: i32, nanosec: u32) -> i64 {
    i64::from(sec)
        .saturating_mul(1_000_000_000)
        .saturating_add(i64::from(nanosec))
}

fn lookup_time_from_ns(stamp_ns: i64) -> LookupTime {
    if stamp_ns <= 0 {
        return LookupTime::Latest;
    }
    let (sec, nanosec) = split_ns(stamp_ns);
    LookupTime::Time { sec, nanosec }
}

fn build_queries(workload: &QueryWorkloadFile) -> Result<Vec<QuerySpec>, Box<dyn std::error::Error>> {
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
    Ok(out)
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

fn parse_cli_args() -> Result<(String, String, usize, f64, f64, i64), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.is_empty() {
        return Err(std::io::Error::other(
            "usage: expected <dataset_dir> [warmup_queries] [dispatch_lag_ms] [startup_timeout_sec] [query_stamp_offset_ns] or <queries.json> <frames.json> [warmup_queries] [dispatch_lag_ms] [startup_timeout_sec] [query_stamp_offset_ns]",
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
            .unwrap_or(0);
        let dispatch_lag_ms = args
            .get(2)
            .map(|s| s.parse::<f64>())
            .transpose()?
            .unwrap_or(6.0);
        let startup_timeout_sec = args
            .get(3)
            .map(|s| s.parse::<f64>())
            .transpose()?
            .unwrap_or(20.0);
        let query_stamp_offset_ns = args
            .get(4)
            .map(|s| s.parse::<i64>())
            .transpose()?
            .unwrap_or(0);
        return Ok((
            workload_path,
            frame_path,
            warmup_queries,
            dispatch_lag_ms,
            startup_timeout_sec,
            query_stamp_offset_ns,
        ));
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
        .unwrap_or(0);
    let dispatch_lag_ms = args
        .get(3)
        .map(|s| s.parse::<f64>())
        .transpose()?
        .unwrap_or(6.0);
    let startup_timeout_sec = args
        .get(4)
        .map(|s| s.parse::<f64>())
        .transpose()?
        .unwrap_or(20.0);
    let query_stamp_offset_ns = args
        .get(5)
        .map(|s| s.parse::<i64>())
        .transpose()?
        .unwrap_or(0);

    Ok((
        workload_path,
        frame_path,
        warmup_queries,
        dispatch_lag_ms,
        startup_timeout_sec,
        query_stamp_offset_ns,
    ))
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
    if !optimized {
        println!(
            "optimization_warning: Rust binary appears non-release; for strict release use colcon --cmake-args -DCMAKE_BUILD_TYPE=Release and cargo --release"
        );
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

fn write_latency_samples_csv(
    run_dir: &Path,
    samples: &[u64],
) -> Result<String, Box<dyn std::error::Error>> {
    let file_name = "latency_samples_success_ns.csv".to_string();
    let out_path = run_dir.join(&file_name);
    let mut writer = BufWriter::new(File::create(&out_path)?);
    writer.write_all(b"seq,latency_ns\n")?;
    for (i, v) in samples.iter().enumerate() {
        writeln!(writer, "{},{}", i, v)?;
    }
    Ok(file_name)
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

fn spin_once_ignore_timeout(
    executor: &mut Executor,
    timeout: Duration,
) -> Result<(), Box<dyn std::error::Error>> {
    let spin_res = executor.spin(SpinOptions::spin_once().timeout(timeout));
    if let Err(e) = spin_res.first_error() {
        if !format!("{e:?}").contains("Timeout") {
            return Err(Box::new(e));
        }
    }
    Ok(())
}

fn nonnegative_f64_to_u64_saturating(v: f64) -> u64 {
    if !v.is_finite() || v <= 0.0 {
        0
    } else if v >= u64::MAX as f64 {
        u64::MAX
    } else {
        v.round() as u64
    }
}

fn run_warmup(buffer: &BufferCore, queries: &[QuerySpec], warmup_queries: usize, query_stamp_offset_ns: i64) {
    if queries.is_empty() || warmup_queries == 0 {
        return;
    }

    for i in 0..warmup_queries {
        let q = &queries[i % queries.len()];
        let lookup_stamp_ns = q.stamp_ns.saturating_add(query_stamp_offset_ns);
        let _ = buffer.lookup_transform(&q.target, &q.source, lookup_time_from_ns(lookup_stamp_ns));
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (workload_path, frame_path, warmup_queries, dispatch_lag_ms, startup_timeout_sec, query_stamp_offset_ns) =
        parse_cli_args()?;
    let dataset_name = infer_dataset_name(&frame_path);

    print_optimization_check();
    if dispatch_lag_ms < 0.0 {
        return Err(std::io::Error::other("dispatch_lag_ms must be >= 0").into());
    }

    let mem_startup = read_proc_self_status_kb().ok();
    let workload: QueryWorkloadFile = read_query_file(&workload_path)?;
    let queries = build_queries(&workload)?;
    let frames: FramesFile = read_frame_file(&frame_path)?;
    let mem_after_load = read_proc_self_status_kb().ok();

    let static_count = frames.static_transforms.len();
    let dynamic_count = frames.dynamic_transforms.len();
    let require_tf_stream = dynamic_count > 0;
    let readiness_desc = if require_tf_stream { "/clock and /tf" } else { "/clock" };
    let max_due_sim_ns = workload.timing.end_ns_exclusive.saturating_sub(1);
    println!(
        "online compare (rust): finished loading queries and frames: queries={} static={} dynamic={}",
        queries.len(),
        static_count,
        dynamic_count
    );

    let context = Context::default_from_env()?;
    let mut executor = context.create_basic_executor();
    let node = executor.create_node("tf2_bench_online")?;

    let buffer = BufferCore::new(Duration::from_secs(60));
    let _listener = TransformListener::new(&node, buffer.clone())?;

    let startup_state = Arc::new(Mutex::new(StartupState::default()));
    let startup_state_clock = startup_state.clone();
    let _clock_sub = node.create_subscription(
        "/clock".keep_last(1).best_effort(),
        move |msg: Clock| {
            let mut st = startup_state_clock.lock().expect("startup_state lock poisoned");
            st.saw_clock = true;
            st.last_clock_ns = Some(stamp_ns_from_parts(msg.clock.sec, msg.clock.nanosec));
        },
    )?;

    let startup_state_tf = startup_state.clone();
    let _tf_sub = node.create_subscription(
        "/tf".keep_last(100).reliable(),
        move |msg: TFMessage| {
            if msg.transforms.is_empty() {
                return;
            }
            let mut st = startup_state_tf.lock().expect("startup_state lock poisoned");
            st.saw_tf = true;
            if st.first_tf_stamp_ns.is_none() {
                let tf = &msg.transforms[0];
                st.first_tf_stamp_ns = Some(stamp_ns_from_parts(tf.header.stamp.sec, tf.header.stamp.nanosec));
            }
        },
    )?;

    println!(
        "online compare (rust): waiting for {}, then running {} scheduled queries (dispatch_lag_ms={:.3})",
        readiness_desc,
        queries.len(),
        dispatch_lag_ms,
    );

    let startup_timeout = Duration::from_nanos(nonnegative_f64_to_u64_saturating(startup_timeout_sec * 1e9));
    let startup_deadline = Instant::now() + startup_timeout;

    loop {
        spin_once_ignore_timeout(&mut executor, Duration::from_millis(2))?;

        let ready = {
            let st = startup_state.lock().expect("startup_state lock poisoned");
            st.saw_clock && (!require_tf_stream || st.saw_tf)
        };
        if ready {
            break;
        }

        if Instant::now() >= startup_deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("timeout waiting for startup conditions ({readiness_desc})"),
            )
            .into());
        }
    }

    let mem_after_listener_ready = read_proc_self_status_kb().ok();

    let warmup_start = Instant::now();
    run_warmup(&buffer, &queries, warmup_queries, query_stamp_offset_ns);
    let warmup_elapsed = warmup_start.elapsed();
    let mem_after_warmup = read_proc_self_status_kb().ok();

    let dispatch_lag_ns = nonnegative_f64_to_u64_saturating(dispatch_lag_ms * 1e6) as i64;

    let mut success = 0u64;
    let mut errors = 0u64;
    let mut error_counts = BTreeMap::<String, u64>::new();
    let mut success_latencies_ns = Vec::<u64>::with_capacity(queries.len());
    let mut lookup_rows = Vec::<Vec<String>>::with_capacity(queries.len());

    let timed_start = Instant::now();
    for q in &queries {
        let lookup_stamp_ns = q.stamp_ns.saturating_add(query_stamp_offset_ns);
        let due_sim_ns = lookup_stamp_ns
            .saturating_add(dispatch_lag_ns)
            .min(max_due_sim_ns);

        loop {
            let now_sim_ns_opt = {
                let st = startup_state.lock().expect("startup_state lock poisoned");
                st.last_clock_ns
            };
            if now_sim_ns_opt.is_some_and(|t| t >= due_sim_ns) {
                break;
            }
            spin_once_ignore_timeout(&mut executor, Duration::from_millis(1))?;
        }

        spin_once_ignore_timeout(&mut executor, Duration::from_millis(0))?;

        let t0 = Instant::now();
        let result = buffer.lookup_transform(&q.target, &q.source, lookup_time_from_ns(lookup_stamp_ns));
        let dt = t0.elapsed().as_nanos() as u64;
        match result {
            Ok(tf) => {
                success += 1;
                success_latencies_ns.push(dt);
                lookup_rows.push(vec![
                    q.seq.to_string(),
                    q.target.clone(),
                    q.source.clone(),
                    lookup_stamp_ns.to_string(),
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
                let kind = classify_lookup_error(&err);
                *error_counts.entry(kind.to_string()).or_insert(0) += 1;
                lookup_rows.push(vec![
                    q.seq.to_string(),
                    q.target.clone(),
                    q.source.clone(),
                    lookup_stamp_ns.to_string(),
                    "error".to_string(),
                    kind.to_string(),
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

    println!("=== online_compare summary ===");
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
        "memory_rss_deltas_kb: load={} listener_ready={} timed={}",
        rss_delta_kb(
            mem_startup.as_ref().and_then(|m| m.vm_rss_kb),
            mem_after_load.as_ref().and_then(|m| m.vm_rss_kb)
        )
        .map_or("n/a".to_string(), |v| v.to_string()),
        rss_delta_kb(
            mem_after_load.as_ref().and_then(|m| m.vm_rss_kb),
            mem_after_listener_ready.as_ref().and_then(|m| m.vm_rss_kb)
        )
        .map_or("n/a".to_string(), |v| v.to_string()),
        rss_delta_kb(
            mem_after_warmup.as_ref().and_then(|m| m.vm_rss_kb),
            mem_after_timed.as_ref().and_then(|m| m.vm_rss_kb)
        )
        .map_or("n/a".to_string(), |v| v.to_string()),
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

    let run_dir = create_run_dir_with_dataset("tf2_bench_rs_online_compare", &dataset_name)?;
    copy_input_json(&run_dir, "queries", Path::new(&workload_path))?;
    copy_input_json(&run_dir, "frames", Path::new(&frame_path))?;
    let latency_samples_file = write_latency_samples_csv(&run_dir, &success_latencies_ns)?;
    let lookup_results_file = write_lookup_results_csv(&run_dir, &lookup_rows)?;

    let mem_before_rss = mem_after_warmup.as_ref().and_then(|m| m.vm_rss_kb);
    let mem_after_rss = mem_after_timed.as_ref().and_then(|m| m.vm_rss_kb);
    let delta_rss_kb = rss_delta_kb(mem_before_rss, mem_after_rss);

    let startup_snapshot = startup_state.lock().expect("startup_state lock poisoned").clone();

    let result = json!({
        "schema_version": "tf2_bench_result_v1",
        "benchmark": {
            "name": "online_lookup_compare",
            "mode": "online_compare",
            "timing_scope": "scheduled_lookup_only",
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
        "schedule": {
            "use_sim_time": true,
            "dispatch_lag_ns": dispatch_lag_ns,
            "query_stamp_offset_ns": query_stamp_offset_ns,
            "startup_timeout_ns": startup_timeout.as_nanos() as u64,
            "first_tf_stamp_ns": startup_snapshot.first_tf_stamp_ns,
            "last_clock_ns": startup_snapshot.last_clock_ns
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
            },
            "lookup_results": {
                "stored": true,
                "format": "csv",
                "path": lookup_results_file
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
                "after_listener_ready": {
                    "vm_rss_kb": mem_after_listener_ready.as_ref().and_then(|m| m.vm_rss_kb),
                    "vm_hwm_kb": mem_after_listener_ready.as_ref().and_then(|m| m.vm_hwm_kb),
                    "vm_size_kb": mem_after_listener_ready.as_ref().and_then(|m| m.vm_size_kb)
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
                "listener_ready_rss_delta_kb": rss_delta_kb(
                    mem_after_load.as_ref().and_then(|m| m.vm_rss_kb),
                    mem_after_listener_ready.as_ref().and_then(|m| m.vm_rss_kb)
                ),
                "warmup_rss_delta_kb": rss_delta_kb(
                    mem_after_listener_ready.as_ref().and_then(|m| m.vm_rss_kb),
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
