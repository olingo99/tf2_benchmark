mod artifacts;
mod querries;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use artifacts::{copy_input_json, create_run_dir_with_dataset, write_result_json};
use querries::{read_query_file, QueryWorkloadFile};
use rclrs::*;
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

#[derive(Default)]
struct StartupState {
    received_static_transforms: usize,
    tf_static_messages: usize,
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

fn resolve_query_path_from_dataset_dir(dataset_dir: &Path) -> Result<String, Box<dyn std::error::Error>> {
    let dataset_name = dataset_dir
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| std::io::Error::other("dataset directory must have a valid UTF-8 name"))?;

    let queries_querries: PathBuf = dataset_dir.join(format!("{}_querries.json", dataset_name));
    let queries_queries: PathBuf = dataset_dir.join(format!("{}_queries.json", dataset_name));

    let query_path = if queries_querries.exists() {
        queries_querries
    } else {
        queries_queries
    };

    Ok(query_path.to_string_lossy().into_owned())
}

fn parse_cli_args() -> Result<(String, usize, f64), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.is_empty() {
        return Err(std::io::Error::other(
            "usage: expected <dataset_dir|queries.json> [expected_static_transforms] [startup_timeout_sec]",
        )
        .into());
    }

    let first = Path::new(&args[0]);
    let query_path = if first.is_dir() {
        resolve_query_path_from_dataset_dir(first)?
    } else {
        args[0].clone()
    };

    let expected_static_transforms = args
        .get(1)
        .map(|s| s.parse::<usize>())
        .transpose()?
        .unwrap_or(0);
    let startup_timeout_sec = args
        .get(2)
        .map(|s| s.parse::<f64>())
        .transpose()?
        .unwrap_or(20.0);

    Ok((query_path, expected_static_transforms, startup_timeout_sec))
}

fn infer_dataset_name(query_path: &str) -> String {
    let stem = Path::new(query_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown_dataset");
    stem.strip_suffix("_queries")
        .or_else(|| stem.strip_suffix("_querries"))
        .unwrap_or(stem)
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

fn probe_ready(buffer: &BufferCore, query: &QuerySpec) -> bool {
    buffer
        .can_transform(&query.target, &query.source, lookup_time_from_ns(query.stamp_ns))
        .unwrap_or(false)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (query_path, expected_static_transforms, startup_timeout_sec) = parse_cli_args()?;
    let dataset_name = infer_dataset_name(&query_path);
    print_optimization_check();

    let workload: QueryWorkloadFile = read_query_file(&query_path)?;
    let queries = build_queries(&workload)?;
    let probe_query = queries
        .first()
        .cloned()
        .ok_or_else(|| std::io::Error::other("query workload is empty"))?;

    let context = Context::default_from_env()?;
    let mut executor = context.create_basic_executor();
    let node = executor.create_node("tf2_bench_topic_static_compare")?;

    let buffer = BufferCore::new(Duration::from_secs(60));
    let _listener = TransformListener::new(&node, buffer.clone())?;

    let startup_state = Arc::new(Mutex::new(StartupState::default()));
    let startup_state_tf = startup_state.clone();
    let _tf_static_sub = node.create_subscription(
        "/tf_static".keep_last(100).reliable().transient_local(),
        move |msg: TFMessage| {
            if msg.transforms.is_empty() {
                return;
            }
            let mut st = startup_state_tf.lock().expect("startup_state lock poisoned");
            st.tf_static_messages += 1;
            st.received_static_transforms += msg.transforms.len();
        },
    )?;

    println!(
        "topic static compare (rust): waiting for /tf_static ingestion: expected_static_transforms={} startup_timeout_sec={:.3}",
        expected_static_transforms,
        startup_timeout_sec,
    );

    let startup_timeout = Duration::from_nanos(nonnegative_f64_to_u64_saturating(startup_timeout_sec * 1e9));
    let startup_deadline = Instant::now() + startup_timeout;
    let wait_start = Instant::now();

    loop {
        spin_once_ignore_timeout(&mut executor, Duration::from_millis(2))?;

        let ready = {
            let st = startup_state.lock().expect("startup_state lock poisoned");
            st.received_static_transforms >= expected_static_transforms && probe_ready(&buffer, &probe_query)
        };
        if ready {
            break;
        }

        if Instant::now() >= startup_deadline {
            let st = startup_state.lock().expect("startup_state lock poisoned");
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!(
                    "timeout waiting for static topic ingestion (received {} / expected {} transforms)",
                    st.received_static_transforms, expected_static_transforms
                ),
            )
            .into());
        }
    }

    let startup_wait_ns = wait_start.elapsed().as_nanos() as u64;
    let startup_snapshot = {
        let st = startup_state.lock().expect("startup_state lock poisoned");
        (st.received_static_transforms, st.tf_static_messages)
    };

    let mut success = 0u64;
    let mut errors = 0u64;
    let mut error_counts = BTreeMap::<String, u64>::new();
    let mut rows = Vec::<Vec<String>>::with_capacity(queries.len());

    for q in &queries {
        match buffer.lookup_transform(&q.target, &q.source, lookup_time_from_ns(q.stamp_ns)) {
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

    let run_dir = create_run_dir_with_dataset("tf2_bench_rs_topic_static_compare", &dataset_name)?;
    copy_input_json(&run_dir, "queries", Path::new(&query_path))?;
    let csv_name = write_lookup_results_csv(&run_dir, &rows)?;

    let result = json!({
        "schema_version": "tf2_bench_result_v1",
        "benchmark": {
            "name": "topic_static_lookup_compare",
            "mode": "topic_ingest_static_correctness",
        },
        "implementation": {
            "name": "tf2_rs",
            "language": "rust",
        },
        "inputs": {
            "dataset_name": dataset_name,
            "queries_path": query_path,
            "query_count": queries.len(),
            "expected_static_transform_count": expected_static_transforms,
        },
        "ingest": {
            "received_static_transform_count": startup_snapshot.0,
            "tf_static_message_count": startup_snapshot.1,
            "startup_wait_ns": startup_wait_ns,
            "probe_seq": probe_query.seq,
            "probe_target": probe_query.target,
            "probe_source": probe_query.source,
            "probe_stamp_ns": probe_query.stamp_ns,
        },
        "lookup": {
            "attempts": queries.len(),
            "successes": success,
            "errors": errors,
            "error_counts": error_counts,
            "results_csv": csv_name,
        },
    });
    write_result_json(&run_dir, &result)?;

    println!("=== topic_static_lookup_compare summary ===");
    println!("implementation: tf2_rs");
    println!("dataset_name: {}", dataset_name);
    println!("expected_static_transforms: {}", expected_static_transforms);
    println!("received_static_transforms: {}", startup_snapshot.0);
    println!("tf_static_messages: {}", startup_snapshot.1);
    println!("attempts: {}", queries.len());
    println!("successes: {}", success);
    println!("errors: {}", errors);
    if !error_counts.is_empty() {
        println!("error_counts_by_type:");
        for (k, v) in &error_counts {
            println!("  {}: {}", k, v);
        }
    }
    println!("saved lookup results to {}", run_dir.join("lookup_results.csv").display());
    Ok(())
}
