import csv
import json
import os
import shutil
import struct
import sys
import time
from collections import Counter
from dataclasses import dataclass
from pathlib import Path
from typing import Any

import rclpy
from rclpy.executors import SingleThreadedExecutor
from rclpy.qos import DurabilityPolicy, QoSProfile, ReliabilityPolicy
from rclpy.time import Time
from tf2_msgs.msg import TFMessage
from tf2_ros import Buffer, TransformListener
from rclpy.duration import Duration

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


def resolve_query_path_from_dataset_dir(dataset_dir: Path) -> str:
    dataset_name = dataset_dir.name
    query_querries = dataset_dir / f"{dataset_name}_querries.json"
    query_queries = dataset_dir / f"{dataset_name}_queries.json"
    query_path = query_querries if query_querries.exists() else query_queries
    return str(query_path)


def parse_cli_args(argv: list[str]) -> tuple[str, int, float]:
    if len(argv) <= 1:
        raise SystemExit(
            "usage: expected <dataset_dir|queries.json> [expected_static_transforms] [startup_timeout_sec]"
        )

    first = Path(argv[1])
    query_path = resolve_query_path_from_dataset_dir(first) if first.is_dir() else argv[1]
    expected_static_transforms = int(argv[2]) if len(argv) > 2 else 0
    startup_timeout_sec = float(argv[3]) if len(argv) > 3 else 20.0
    return query_path, expected_static_transforms, startup_timeout_sec


def infer_dataset_name(query_path: str) -> str:
    stem = Path(query_path).stem
    if stem.endswith("_queries"):
        return stem[: -len("_queries")]
    if stem.endswith("_querries"):
        return stem[: -len("_querries")]
    return stem


def print_optimization_check() -> None:
    optimized = sys.flags.optimize > 0
    print(f"optimization_check: optimize_flag={sys.flags.optimize} __debug__={__debug__} optimized={optimized}")


def create_run_dir(bench_name: str, dataset_name: str) -> Path:
    run_id = os.environ.get("TF2_BENCH_RUN_ID", "").strip()
    if not run_id:
        run_id = f"run_{time.time_ns()}_{os.getpid()}"
    run_dir = Path("bench_runs") / run_id / dataset_name / bench_name
    run_dir.mkdir(parents=True, exist_ok=True)
    return run_dir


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


def classify_lookup_error(exc: Exception) -> str:
    return type(exc).__name__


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
    bits = struct.unpack(">Q", struct.pack(">d", float(value)))[0]
    return f"{bits:016x}"


def probe_ready(buffer: Buffer, q: QuerySpec) -> bool:
    try:
        buffer.lookup_transform_core(q.target_frame, q.source_frame, lookup_time_from_ns(q.stamp_ns))
        return True
    except Exception:
        return False


def main() -> int:
    query_path, expected_static_transforms, startup_timeout_sec = parse_cli_args(sys.argv)
    dataset_name = infer_dataset_name(query_path)
    print_optimization_check()

    with open(query_path, "r", encoding="utf-8") as f:
        query_file = json.load(f)

    queries = build_queries(query_file)
    probe_query = queries[0]

    rclpy.init(args=None)
    node = rclpy.create_node("tf2_bench_py_topic_static_compare")

    executor = SingleThreadedExecutor()
    executor.add_node(node)

    buffer = Buffer(cache_time=Duration(seconds=60), node=node)
    listener = TransformListener(buffer, node, spin_thread=False)
    _ = listener

    state = {
        "received_static_transforms": 0,
        "tf_static_messages": 0,
    }

    def on_tf_static(msg: TFMessage) -> None:
        if not msg.transforms:
            return
        state["tf_static_messages"] += 1
        state["received_static_transforms"] += len(msg.transforms)

    tf_static_qos = QoSProfile(
        depth=100,
        reliability=ReliabilityPolicy.RELIABLE,
        durability=DurabilityPolicy.TRANSIENT_LOCAL,
    )
    tf_static_sub = node.create_subscription(TFMessage, "/tf_static", on_tf_static, tf_static_qos)
    _ = tf_static_sub

    print(
        "topic static compare (python): waiting for /tf_static ingestion: "
        f"expected_static_transforms={expected_static_transforms} startup_timeout_sec={startup_timeout_sec:.3f}"
    )

    deadline_ns = time.perf_counter_ns() + int(round(startup_timeout_sec * 1_000_000_000.0))
    wait_start_ns = time.perf_counter_ns()
    while True:
        executor.spin_once(timeout_sec=0.002)
        if state["received_static_transforms"] >= expected_static_transforms and probe_ready(buffer, probe_query):
            break
        if time.perf_counter_ns() >= deadline_ns:
            raise RuntimeError(
                "timeout waiting for static topic ingestion "
                f"(received {state['received_static_transforms']} / expected {expected_static_transforms} transforms)"
            )

    startup_wait_ns = time.perf_counter_ns() - wait_start_ns

    successes = 0
    errors = 0
    error_counts: Counter[str] = Counter()
    rows: list[list[Any]] = []

    for q in queries:
        try:
            out = buffer.lookup_transform_core(
                q.target_frame,
                q.source_frame,
                lookup_time_from_ns(q.stamp_ns),
            )
            successes += 1
            rows.append(
                [
                    q.seq,
                    q.target_frame,
                    q.source_frame,
                    q.stamp_ns,
                    "ok",
                    "",
                    out.header.frame_id,
                    out.child_frame_id,
                    f"{out.transform.translation.x:.17g}",
                    f"{out.transform.translation.y:.17g}",
                    f"{out.transform.translation.z:.17g}",
                    f"{out.transform.rotation.x:.17g}",
                    f"{out.transform.rotation.y:.17g}",
                    f"{out.transform.rotation.z:.17g}",
                    f"{out.transform.rotation.w:.17g}",
                    f64_bits_to_hex(out.transform.translation.x),
                    f64_bits_to_hex(out.transform.translation.y),
                    f64_bits_to_hex(out.transform.translation.z),
                    f64_bits_to_hex(out.transform.rotation.x),
                    f64_bits_to_hex(out.transform.rotation.y),
                    f64_bits_to_hex(out.transform.rotation.z),
                    f64_bits_to_hex(out.transform.rotation.w),
                ]
            )
        except Exception as exc:
            errors += 1
            kind = classify_lookup_error(exc)
            error_counts[kind] += 1
            rows.append(
                [
                    q.seq,
                    q.target_frame,
                    q.source_frame,
                    q.stamp_ns,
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

    run_dir = create_run_dir("tf2_bench_py_topic_static_compare", dataset_name)
    shutil.copy2(query_path, run_dir / f"queries__{Path(query_path).name}")
    csv_name = write_lookup_results_csv(run_dir, rows)

    summary = {
        "schema_version": "tf2_bench_result_v1",
        "benchmark": {
            "name": "topic_static_lookup_compare",
            "mode": "topic_ingest_static_correctness",
        },
        "implementation": {"name": "tf2_py", "language": "python"},
        "inputs": {
            "dataset_name": dataset_name,
            "queries_path": query_path,
            "query_count": len(queries),
            "expected_static_transform_count": expected_static_transforms,
        },
        "ingest": {
            "received_static_transform_count": state["received_static_transforms"],
            "tf_static_message_count": state["tf_static_messages"],
            "startup_wait_ns": startup_wait_ns,
            "probe_seq": probe_query.seq,
            "probe_target": probe_query.target_frame,
            "probe_source": probe_query.source_frame,
            "probe_stamp_ns": probe_query.stamp_ns,
        },
        "lookup": {
            "attempts": len(queries),
            "successes": successes,
            "errors": errors,
            "error_counts": dict(sorted(error_counts.items())),
            "results_csv": csv_name,
        },
    }

    with open(run_dir / "result.json", "w", encoding="utf-8") as f:
        json.dump(summary, f, indent=2)
        f.write("\n")

    print("=== topic_static_lookup_compare summary ===")
    print("implementation: tf2_py")
    print(f"dataset_name: {dataset_name}")
    print(f"expected_static_transforms: {expected_static_transforms}")
    print(f"received_static_transforms: {state['received_static_transforms']}")
    print(f"tf_static_messages: {state['tf_static_messages']}")
    print(f"attempts: {len(queries)}")
    print(f"successes: {successes}")
    print(f"errors: {errors}")
    if error_counts:
        print("error_counts_by_type:")
        for k, v in sorted(error_counts.items()):
            print(f"  {k}: {v}")
    print(f"saved lookup results to {run_dir / csv_name}")

    executor.remove_node(node)
    node.destroy_node()
    rclpy.shutdown()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
