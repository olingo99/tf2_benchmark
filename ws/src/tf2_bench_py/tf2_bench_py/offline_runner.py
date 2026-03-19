import csv
import json
import math
import os
import shutil
import time
import sys
from collections import Counter
from pathlib import Path
from typing import Any

from geometry_msgs.msg import TransformStamped
from rclpy.duration import Duration
from rclpy.time import Time
from tf2_py import BufferCore


def split_ns(stamp_ns: int) -> tuple[int, int]:
    sec = stamp_ns // 1_000_000_000
    nsec = stamp_ns % 1_000_000_000
    return int(sec), int(nsec)


def lookup_time_from_ns(stamp_ns: int) -> Time:
    if stamp_ns <= 0:
        return Time()
    return Time(nanoseconds=stamp_ns)


def resolve_paths_from_dataset_dir(dataset_dir: Path) -> tuple[str, str]:
    dataset_name = dataset_dir.name
    frame_path = dataset_dir / f"{dataset_name}.json"
    query_querries = dataset_dir / f"{dataset_name}_querries.json"
    query_queries = dataset_dir / f"{dataset_name}_queries.json"
    query_path = query_querries if query_querries.exists() else query_queries
    return str(query_path), str(frame_path)


def parse_cli_args(argv: list[str]) -> tuple[str, str, int]:
    if len(argv) <= 1:
        raise SystemExit(
            "usage: expected <dataset_dir> [warmup_queries] or <queries.json> <frames.json> [warmup_queries]"
        )

    first = Path(argv[1])
    if first.is_dir():
        queries_path, frames_path = resolve_paths_from_dataset_dir(first)
        warmup_queries = int(argv[2]) if len(argv) > 2 else 5000
        return queries_path, frames_path, warmup_queries

    if len(argv) <= 2:
        raise SystemExit("expected <frames.json> after <queries.json>")

    queries_path = argv[1]
    frames_path = argv[2]
    warmup_queries = int(argv[3]) if len(argv) > 3 else 5000
    return queries_path, frames_path, warmup_queries


def infer_dataset_name(frames_path: str) -> str:
    return Path(frames_path).stem


def print_optimization_check() -> None:
    optimized = sys.flags.optimize > 0
    print(f"optimization_check: optimize_flag={sys.flags.optimize} __debug__={__debug__} optimized={optimized}")
    if not optimized:
        print("optimization_warning: Python not running with -O; use PYTHONOPTIMIZE=1 or python -O for optimized bytecode")

def read_proc_self_status_kb() -> dict[str, int | None]:
    out = {
        "vm_rss_kb": None,
        "vm_hwm_kb": None,
        "vm_size_kb": None,
    }
    try:
        with open("/proc/self/status", "r", encoding="utf-8") as f:
            for line in f:
                if out["vm_rss_kb"] is None and line.startswith("VmRSS:"):
                    out["vm_rss_kb"] = int(line.split()[1])
                elif out["vm_hwm_kb"] is None and line.startswith("VmHWM:"):
                    out["vm_hwm_kb"] = int(line.split()[1])
                elif out["vm_size_kb"] is None and line.startswith("VmSize:"):
                    out["vm_size_kb"] = int(line.split()[1])
    except OSError:
        pass
    return out


def make_tf(tf_json: dict[str, Any], stamp_ns: int) -> TransformStamped:
    tf = TransformStamped()
    tf.header.frame_id = tf_json["parent"]
    tf.child_frame_id = tf_json["child"]
    sec, nsec = split_ns(stamp_ns)
    tf.header.stamp.sec = sec
    tf.header.stamp.nanosec = nsec

    tx, ty, tz = tf_json["translation"]
    qx, qy, qz, qw = tf_json["rotation_xyzw"]

    tf.transform.translation.x = float(tx)
    tf.transform.translation.y = float(ty)
    tf.transform.translation.z = float(tz)
    tf.transform.rotation.x = float(qx)
    tf.transform.rotation.y = float(qy)
    tf.transform.rotation.z = float(qz)
    tf.transform.rotation.w = float(qw)
    return tf


def percentile_nearest_rank(sorted_values: list[int], p: float) -> int | None:
    if not sorted_values:
        return None
    p = min(1.0, max(0.0, p))
    if p <= 0.0:
        return sorted_values[0]
    if p >= 1.0:
        return sorted_values[-1]
    rank = math.ceil(p * len(sorted_values))
    idx = min(len(sorted_values) - 1, max(0, rank - 1))
    return sorted_values[idx]


def summarize_latencies_ns(samples: list[int]) -> dict[str, Any]:
    if not samples:
        return {
            "count": 0,
            "min": None,
            "max": None,
            "mean": None,
            "stddev": None,
            "p50": None,
            "p95": None,
            "p99": None,
        }

    samples = sorted(samples)
    count = len(samples)
    mean = sum(samples) / count
    var = sum((x - mean) ** 2 for x in samples) / count

    return {
        "count": count,
        "min": samples[0],
        "max": samples[-1],
        "mean": mean,
        "stddev": math.sqrt(var),
        "p50": percentile_nearest_rank(samples, 0.50),
        "p95": percentile_nearest_rank(samples, 0.95),
        "p99": percentile_nearest_rank(samples, 0.99),
    }


def classify_lookup_error(exc: Exception) -> str:
    return type(exc).__name__

def rss_delta_kb(before: int | None, after: int | None) -> int | None:
    if before is None or after is None:
        return None
    return int(after) - int(before)


def create_run_dir(bench_name: str, dataset_name: str) -> Path:
    run_id = os.environ.get("TF2_BENCH_RUN_ID", "").strip()
    if not run_id:
        run_id = f"run_{time.time_ns()}_{os.getpid()}"
    run_dir = Path("bench_runs") / run_id / dataset_name / bench_name
    run_dir.mkdir(parents=True, exist_ok=True)
    return run_dir


def write_latency_samples_csv(run_dir: Path, samples: list[int]) -> str:
    file_name = "latency_samples_success_ns.csv"
    out_path = run_dir / file_name
    with open(out_path, "w", newline="", encoding="utf-8") as f:
        writer = csv.writer(f)
        writer.writerow(["seq", "latency_ns"])
        for idx, val in enumerate(samples):
            writer.writerow([idx, int(val)])
    return file_name


def main() -> int:
    import sys

    queries_path, frames_path, warmup_queries = parse_cli_args(sys.argv)
    dataset_name = infer_dataset_name(frames_path)
    print_optimization_check()
    mem_startup = read_proc_self_status_kb()

    with open(queries_path, "r", encoding="utf-8") as f:
        query_file = json.load(f)
    with open(frames_path, "r", encoding="utf-8") as f:
        frame_file = json.load(f)

    queries = query_file.get("queries", [])
    if not queries:
        raise RuntimeError("query file contains zero queries")
    mem_after_load = read_proc_self_status_kb()

    timing_start_ns = int(frame_file["timing"]["start_ns"])

    buffer = BufferCore(Duration(seconds=60))

    static_count = 0
    for st in frame_file.get("static_transforms", []):
        tf = make_tf(st, timing_start_ns)
        buffer.set_transform_static(tf, "offline_preload")
        static_count += 1

    dynamic_count = 0
    for dt in frame_file.get("dynamic_transforms", []):
        tf = make_tf(dt, int(dt["stamp_ns"]))
        buffer.set_transform(tf, "offline_preload")
        dynamic_count += 1
    mem_after_preload = read_proc_self_status_kb()

    print(
        f"offline one-pass (python): preloaded {static_count} static + {dynamic_count} dynamic transforms, "
        f"running {len(queries)} timed queries"
    )

    warmup_start = time.perf_counter_ns()
    for i in range(warmup_queries):
        q = queries[i % len(queries)]
        try:
            buffer.lookup_transform_core(
                q["target_frame"],
                q["source_frame"],
                lookup_time_from_ns(int(q["stamp_ns"])),
            )
        except Exception:
            pass
    warmup_elapsed_ns = time.perf_counter_ns() - warmup_start
    mem_after_warmup = read_proc_self_status_kb()

    successes = 0
    errors = 0
    error_counts: Counter[str] = Counter()
    success_latencies_ns: list[int] = []

    timed_start = time.perf_counter_ns()
    for q in queries:
        t0 = time.perf_counter_ns()
        try:
            buffer.lookup_transform_core(
                q["target_frame"],
                q["source_frame"],
                lookup_time_from_ns(int(q["stamp_ns"])),
            )
            successes += 1
            success_latencies_ns.append(time.perf_counter_ns() - t0)
        except Exception as exc:
            errors += 1
            error_counts[classify_lookup_error(exc)] += 1
    timed_elapsed_ns = time.perf_counter_ns() - timed_start

    mem_after_timed = read_proc_self_status_kb()

    attempts = len(queries)
    elapsed_s = timed_elapsed_ns / 1e9 if timed_elapsed_ns > 0 else 0.0
    attempts_qps = attempts / elapsed_s if elapsed_s > 0 else 0.0
    success_qps = successes / elapsed_s if elapsed_s > 0 else 0.0

    latency = summarize_latencies_ns(success_latencies_ns)
    error_counts_dict = dict(sorted(error_counts.items()))

    run_dir = create_run_dir("tf2_bench_py_offline", dataset_name)
    shutil.copy2(queries_path, run_dir / f"queries__{Path(queries_path).name}")
    shutil.copy2(frames_path, run_dir / f"frames__{Path(frames_path).name}")
    latency_samples_file = write_latency_samples_csv(run_dir, success_latencies_ns)

    before_rss = mem_after_warmup.get("vm_rss_kb")
    after_rss = mem_after_timed.get("vm_rss_kb")
    delta_rss = rss_delta_kb(before_rss, after_rss)
    load_rss_delta = rss_delta_kb(mem_startup.get("vm_rss_kb"), mem_after_load.get("vm_rss_kb"))
    preload_rss_delta = rss_delta_kb(mem_after_load.get("vm_rss_kb"), mem_after_preload.get("vm_rss_kb"))
    warmup_rss_delta = rss_delta_kb(mem_after_preload.get("vm_rss_kb"), mem_after_warmup.get("vm_rss_kb"))
    timed_rss_delta = rss_delta_kb(mem_after_warmup.get("vm_rss_kb"), mem_after_timed.get("vm_rss_kb"))
    total_rss_delta = rss_delta_kb(mem_startup.get("vm_rss_kb"), mem_after_timed.get("vm_rss_kb"))

    result = {
        "schema_version": "tf2_bench_result_v1",
        "benchmark": {
            "name": "offline_onepass",
            "mode": "offline",
            "timing_scope": "lookup_only",
            "latency_sample": "success_only",
        },
        "implementation": {
            "name": "tf2_py",
            "language": "python",
        },
        "inputs": {
            "dataset_name": dataset_name,
            "queries_path": queries_path,
            "frames_path": frames_path,
            "query_file_version": query_file.get("version"),
            "frame_file_version": frame_file.get("version"),
            "query_count": len(queries),
            "frame_count": len(frame_file.get("frames", [])),
            "query_window": query_file.get("query_window"),
        },
        "workload_timing": query_file.get("timing", {}),
        "preload": {
            "static_transform_count": static_count,
            "dynamic_transform_count": dynamic_count,
            "total_transform_count": static_count + dynamic_count,
        },
        "warmup": {
            "warmup_queries": warmup_queries,
            "warmup_elapsed_ns": warmup_elapsed_ns,
        },
        "lookup": {
            "attempts": attempts,
            "successes": successes,
            "errors": errors,
            "error_counts": error_counts_dict,
            "attempts_qps": attempts_qps,
            "success_qps": success_qps,
            "timed_elapsed_ns": timed_elapsed_ns,
            "timed_elapsed_s": elapsed_s,
            "latency_ns": latency,
            "latency_samples": {
                "stored": True,
                "scope": "success_only",
                "unit": "ns",
                "format": "csv",
                "path": latency_samples_file,
            },
        },
        "memory_kb": {
            "before": mem_after_warmup,
            "after": mem_after_timed,
            "delta_rss_kb": delta_rss,
            "peak_rss_kb": mem_after_timed.get("vm_hwm_kb"),
            "stages": {
                "startup": mem_startup,
                "after_load": mem_after_load,
                "after_preload": mem_after_preload,
                "after_warmup": mem_after_warmup,
                "after_timed": mem_after_timed,
            },
            "derived_deltas_kb": {
                "load_rss_delta_kb": load_rss_delta,
                "preload_rss_delta_kb": preload_rss_delta,
                "warmup_rss_delta_kb": warmup_rss_delta,
                "timed_rss_delta_kb": timed_rss_delta,
                "total_rss_delta_kb": total_rss_delta,
            },
        },
        "cpu": {
            "measured": False,
            "note": "CPU counters not collected in this runner",
        },
    }

    result_path = run_dir / "result.json"
    with open(result_path, "w", encoding="utf-8") as f:
        json.dump(result, f, indent=2)
        f.write("\n")

    print("=== offline_onepass summary ===")
    print("implementation: tf2_py")
    print(f"dataset_name: {dataset_name}")
    print(f"attempts: {attempts}")
    print(f"successes: {successes}")
    print(f"errors: {errors}")
    print(f"elapsed_s: {elapsed_s:.9f}")
    print(f"attempts_qps: {attempts_qps:.3f}")
    print(f"success_qps: {success_qps:.3f}")
    if error_counts_dict:
        print("error_counts_by_type:")
        for name, count in error_counts_dict.items():
            print(f"  {name}: {count}")
    print(
        f"memory_rss_deltas_kb: load={load_rss_delta if load_rss_delta is not None else 'n/a'} "
        f"preload={preload_rss_delta if preload_rss_delta is not None else 'n/a'} "
        f"timed={timed_rss_delta if timed_rss_delta is not None else 'n/a'}"
    )
    if latency["p50"] is not None:
        print(f"p50_us: {latency['p50'] / 1_000.0:.3f}")
    if latency["p95"] is not None:
        print(f"p95_us: {latency['p95'] / 1_000.0:.3f}")
    if latency["p99"] is not None:
        print(f"p99_us: {latency['p99'] / 1_000.0:.3f}")
    if latency["mean"] is not None:
        print(f"mean_us: {latency['mean'] / 1_000.0:.3f}")
    if latency["stddev"] is not None:
        print(f"stddev_us: {latency['stddev'] / 1_000.0:.3f}")
    print(f"saved benchmark artifacts to {run_dir}")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
