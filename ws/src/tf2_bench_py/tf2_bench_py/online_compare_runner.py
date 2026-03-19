import csv
import json
import math
import os
import shutil
import sys
import time
from collections import Counter
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import rclpy
from rclpy.duration import Duration
from rclpy.executors import SingleThreadedExecutor
from rclpy.parameter import Parameter
from rclpy.qos import QoSProfile, ReliabilityPolicy
from rclpy.time import Time
from rosgraph_msgs.msg import Clock
from tf2_msgs.msg import TFMessage
from tf2_ros import Buffer, TransformListener

@dataclass(frozen=True)
class QuerySpec:
    seq: int
    stamp_ns: int
    target_frame: str
    source_frame: str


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


def parse_cli_args(argv: list[str]) -> tuple[str, str, int, float, float, int]:
    if len(argv) <= 1:
        raise SystemExit(
            "usage: expected <dataset_dir> [warmup_queries] [dispatch_lag_ms] [startup_timeout_sec] [query_stamp_offset_ns] or <queries.json> <frames.json> [warmup_queries] [dispatch_lag_ms] [startup_timeout_sec] [query_stamp_offset_ns]"
        )

    first = Path(argv[1])
    if first.is_dir():
        queries_path, frames_path = resolve_paths_from_dataset_dir(first)
        warmup_queries = int(argv[2]) if len(argv) > 2 else 0
        dispatch_lag_ms = float(argv[3]) if len(argv) > 3 else 6.0
        startup_timeout_sec = float(argv[4]) if len(argv) > 4 else 20.0
        query_stamp_offset_ns = int(argv[5]) if len(argv) > 5 else 0
        return queries_path, frames_path, warmup_queries, dispatch_lag_ms, startup_timeout_sec, query_stamp_offset_ns

    if len(argv) <= 2:
        raise SystemExit("expected <frames.json> after <queries.json>")

    queries_path = argv[1]
    frames_path = argv[2]
    warmup_queries = int(argv[3]) if len(argv) > 3 else 0
    dispatch_lag_ms = float(argv[4]) if len(argv) > 4 else 6.0
    startup_timeout_sec = float(argv[5]) if len(argv) > 5 else 20.0
    query_stamp_offset_ns = int(argv[6]) if len(argv) > 6 else 0
    return queries_path, frames_path, warmup_queries, dispatch_lag_ms, startup_timeout_sec, query_stamp_offset_ns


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


def write_lookup_results_csv(run_dir: Path, rows: list[list[Any]]) -> str:
    file_name = "lookup_results.csv"
    out_path = run_dir / file_name
    with open(out_path, "w", newline="", encoding="utf-8") as f:
        writer = csv.writer(f)
        writer.writerow(
            [
                "seq",
                "target_frame",
                "source_frame",
                "stamp_ns",
                "status",
                "error_type",
                "parent_frame",
                "child_frame",
                "tx",
                "ty",
                "tz",
                "qx",
                "qy",
                "qz",
                "qw",
                "tx_bits",
                "ty_bits",
                "tz_bits",
                "qx_bits",
                "qy_bits",
                "qz_bits",
                "qw_bits",
            ]
        )
        writer.writerows(rows)
    return file_name


def f64_bits_to_hex(value: float) -> str:
    import struct
    bits = struct.unpack(">Q", struct.pack(">d", float(value)))[0]
    return f"{bits:016x}"


def build_queries(query_file: dict[str, Any]) -> list[QuerySpec]:
    raw_queries = query_file.get("queries", [])
    if not raw_queries:
        raise RuntimeError("query file contains zero queries")

    items: list[QuerySpec] = []
    for idx, q in enumerate(raw_queries):
        seq = int(q.get("seq", idx))
        items.append(
            QuerySpec(
                seq=seq,
                stamp_ns=int(q["stamp_ns"]),
                target_frame=str(q["target_frame"]),
                source_frame=str(q["source_frame"]),
            )
        )

    items.sort(key=lambda q: q.seq)
    return items


def main() -> int:
    queries_path, frames_path, warmup_queries, dispatch_lag_ms, startup_timeout_sec, query_stamp_offset_ns = parse_cli_args(sys.argv)
    dataset_name = infer_dataset_name(frames_path)
    print_optimization_check()

    if dispatch_lag_ms < 0.0:
        raise RuntimeError("dispatch_lag_ms must be >= 0")

    mem_startup = read_proc_self_status_kb()

    with open(queries_path, "r", encoding="utf-8") as f:
        query_file = json.load(f)
    with open(frames_path, "r", encoding="utf-8") as f:
        frame_file = json.load(f)

    queries = build_queries(query_file)
    static_count = len(frame_file.get("static_transforms", []))
    dynamic_count = len(frame_file.get("dynamic_transforms", []))
    max_due_sim_ns = None
    timing = query_file.get("timing", {})
    end_ns_exclusive = timing.get("end_ns_exclusive")
    if isinstance(end_ns_exclusive, int) and end_ns_exclusive > 0:
        max_due_sim_ns = end_ns_exclusive - 1
    mem_after_load = read_proc_self_status_kb()
    print(
        "online compare (python): finished loading queries and frames: "
        f"queries={len(queries)} static={static_count} dynamic={dynamic_count}"
    )

    dispatch_lag_ns = int(round(dispatch_lag_ms * 1_000_000.0))

    rclpy.init(args=None)
    node = rclpy.create_node("tf2_bench_py_online")
    node.set_parameters([Parameter("use_sim_time", Parameter.Type.BOOL, True)])

    executor = SingleThreadedExecutor()
    executor.add_node(node)

    buffer = Buffer(cache_time=Duration(seconds=60), node=node)
    listener = TransformListener(buffer, node, spin_thread=False)

    state = {
        "saw_clock": False,
        "saw_tf": False,
        "first_tf_stamp_ns": None,
        "last_clock_ns": None,
    }

    def on_clock(msg: Clock) -> None:
        state["saw_clock"] = True
        state["last_clock_ns"] = int(msg.clock.sec) * 1_000_000_000 + int(msg.clock.nanosec)

    def on_tf(msg: TFMessage) -> None:
        if not msg.transforms:
            return
        state["saw_tf"] = True
        if state["first_tf_stamp_ns"] is None:
            t = msg.transforms[0].header.stamp
            state["first_tf_stamp_ns"] = int(t.sec) * 1_000_000_000 + int(t.nanosec)

    clock_qos = QoSProfile(depth=1, reliability=ReliabilityPolicy.BEST_EFFORT)
    clock_sub = node.create_subscription(Clock, "/clock", on_clock, clock_qos)
    tf_qos = QoSProfile(depth=100, reliability=ReliabilityPolicy.RELIABLE)
    tf_sub = node.create_subscription(TFMessage, "/tf", on_tf, tf_qos)

    require_tf_stream = dynamic_count > 0
    readiness_desc = "/clock and /tf" if require_tf_stream else "/clock"
    print(
        "online compare (python): waiting for "
        f"{readiness_desc}, then running {len(queries)} scheduled queries "
        f"(dispatch_lag_ms={dispatch_lag_ms:.3f})"
    )

    startup_deadline_ns = time.perf_counter_ns() + int(round(startup_timeout_sec * 1_000_000_000.0))
    while True:
        startup_ready = state["saw_clock"] and (state["saw_tf"] if require_tf_stream else True)
        if startup_ready:
            break
        if time.perf_counter_ns() >= startup_deadline_ns:
            raise RuntimeError(f"timeout waiting for startup conditions ({readiness_desc})")
        executor.spin_once(timeout_sec=0.002)

    mem_after_listener_ready = read_proc_self_status_kb()

    warmup_start_ns = time.perf_counter_ns()
    if warmup_queries > 0:
        for i in range(warmup_queries):
            q = queries[i % len(queries)]
            lookup_stamp_ns = q.stamp_ns + query_stamp_offset_ns
            try:
                buffer.lookup_transform_core(
                    q.target_frame,
                    q.source_frame,
                    lookup_time_from_ns(lookup_stamp_ns),
                )
            except Exception:
                pass
    warmup_elapsed_ns = time.perf_counter_ns() - warmup_start_ns
    mem_after_warmup = read_proc_self_status_kb()

    successes = 0
    errors = 0
    error_counts: Counter[str] = Counter()
    success_latencies_ns: list[int] = []
    lookup_rows: list[list[Any]] = []

    timed_start_wall_ns = time.perf_counter_ns()

    for q in queries:
        lookup_stamp_ns = q.stamp_ns + query_stamp_offset_ns
        due_sim_ns = lookup_stamp_ns + dispatch_lag_ns
        if max_due_sim_ns is not None:
            due_sim_ns = min(due_sim_ns, max_due_sim_ns)

        while True:
            now_sim_ns = state["last_clock_ns"]
            if now_sim_ns is not None and now_sim_ns >= due_sim_ns:
                break
            executor.spin_once(timeout_sec=0.001)

        executor.spin_once(timeout_sec=0.0)

        t0 = time.perf_counter_ns()
        try:
            tf = buffer.lookup_transform_core(
                q.target_frame,
                q.source_frame,
                lookup_time_from_ns(lookup_stamp_ns),
            )
            successes += 1
            success_latencies_ns.append(time.perf_counter_ns() - t0)
            lookup_rows.append(
                [
                    q.seq,
                    q.target_frame,
                    q.source_frame,
                    lookup_stamp_ns,
                    "ok",
                    "",
                    tf.header.frame_id,
                    tf.child_frame_id,
                    f"{tf.transform.translation.x:.17g}",
                    f"{tf.transform.translation.y:.17g}",
                    f"{tf.transform.translation.z:.17g}",
                    f"{tf.transform.rotation.x:.17g}",
                    f"{tf.transform.rotation.y:.17g}",
                    f"{tf.transform.rotation.z:.17g}",
                    f"{tf.transform.rotation.w:.17g}",
                    f64_bits_to_hex(tf.transform.translation.x),
                    f64_bits_to_hex(tf.transform.translation.y),
                    f64_bits_to_hex(tf.transform.translation.z),
                    f64_bits_to_hex(tf.transform.rotation.x),
                    f64_bits_to_hex(tf.transform.rotation.y),
                    f64_bits_to_hex(tf.transform.rotation.z),
                    f64_bits_to_hex(tf.transform.rotation.w),
                ]
            )
        except Exception as exc:
            errors += 1
            kind = classify_lookup_error(exc)
            error_counts[kind] += 1
            lookup_rows.append(
                [
                    q.seq,
                    q.target_frame,
                    q.source_frame,
                    lookup_stamp_ns,
                    "error",
                    kind,
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                    "",
                ]
            )

    timed_elapsed_ns = time.perf_counter_ns() - timed_start_wall_ns
    mem_after_timed = read_proc_self_status_kb()

    attempts = len(queries)
    elapsed_s = timed_elapsed_ns / 1e9 if timed_elapsed_ns > 0 else 0.0
    attempts_qps = attempts / elapsed_s if elapsed_s > 0 else 0.0
    success_qps = successes / elapsed_s if elapsed_s > 0 else 0.0

    latency = summarize_latencies_ns(success_latencies_ns)
    error_counts_dict = dict(sorted(error_counts.items()))

    run_dir = create_run_dir("tf2_bench_py_online_compare", dataset_name)
    shutil.copy2(queries_path, run_dir / f"queries__{Path(queries_path).name}")
    shutil.copy2(frames_path, run_dir / f"frames__{Path(frames_path).name}")
    latency_samples_file = write_latency_samples_csv(run_dir, success_latencies_ns)
    lookup_results_file = write_lookup_results_csv(run_dir, lookup_rows)

    before_rss = mem_after_warmup.get("vm_rss_kb")
    after_rss = mem_after_timed.get("vm_rss_kb")
    delta_rss = rss_delta_kb(before_rss, after_rss)
    load_rss_delta = rss_delta_kb(mem_startup.get("vm_rss_kb"), mem_after_load.get("vm_rss_kb"))
    listener_ready_rss_delta = rss_delta_kb(mem_after_load.get("vm_rss_kb"), mem_after_listener_ready.get("vm_rss_kb"))
    warmup_rss_delta = rss_delta_kb(mem_after_listener_ready.get("vm_rss_kb"), mem_after_warmup.get("vm_rss_kb"))
    timed_rss_delta = rss_delta_kb(mem_after_warmup.get("vm_rss_kb"), mem_after_timed.get("vm_rss_kb"))
    total_rss_delta = rss_delta_kb(mem_startup.get("vm_rss_kb"), mem_after_timed.get("vm_rss_kb"))

    result = {
        "schema_version": "tf2_bench_result_v1",
        "benchmark": {
            "name": "online_lookup_compare",
            "mode": "online_compare",
            "timing_scope": "scheduled_lookup_only",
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
        "schedule": {
            "use_sim_time": True,
            "dispatch_lag_ns": dispatch_lag_ns,
            "query_stamp_offset_ns": query_stamp_offset_ns,
            "startup_timeout_ns": int(round(startup_timeout_sec * 1_000_000_000.0)),
            "first_tf_stamp_ns": state["first_tf_stamp_ns"],
            "last_clock_ns": state["last_clock_ns"],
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
            "lookup_results": {
                "stored": True,
                "format": "csv",
                "path": lookup_results_file,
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
                "after_listener_ready": mem_after_listener_ready,
                "after_warmup": mem_after_warmup,
                "after_timed": mem_after_timed,
            },
            "derived_deltas_kb": {
                "load_rss_delta_kb": load_rss_delta,
                "listener_ready_rss_delta_kb": listener_ready_rss_delta,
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

    print("=== online_compare summary ===")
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
        f"listener_ready={listener_ready_rss_delta if listener_ready_rss_delta is not None else 'n/a'} "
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

    executor.remove_node(node)
    node.destroy_subscription(tf_sub)
    node.destroy_subscription(clock_sub)
    del listener
    node.destroy_node()
    rclpy.shutdown()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
