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

from geometry_msgs.msg import TransformStamped
from rclpy.duration import Duration
from rclpy.time import Time
from tf2_py import BufferCore

@dataclass(frozen=True)
class QuerySpec:
    seq: int
    stamp_ns: int
    target_frame: str
    source_frame: str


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
            "usage: expected <dataset_dir> [max_queries] or <queries.json> <frames.json> [max_queries]"
        )

    first = Path(argv[1])
    if first.is_dir():
        queries_path, frames_path = resolve_paths_from_dataset_dir(first)
        max_queries = int(argv[2]) if len(argv) > 2 else 500
        return queries_path, frames_path, max_queries

    if len(argv) <= 2:
        raise SystemExit("expected <frames.json> after <queries.json>")

    queries_path = argv[1]
    frames_path = argv[2]
    max_queries = int(argv[3]) if len(argv) > 3 else 500
    return queries_path, frames_path, max_queries


def infer_dataset_name(frames_path: str) -> str:
    return Path(frames_path).stem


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


def build_queries(query_file: dict[str, Any], max_queries: int) -> list[QuerySpec]:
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
    if max_queries > 0:
        items = items[:max_queries]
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


def main() -> int:
    queries_path, frames_path, max_queries = parse_cli_args(sys.argv)
    dataset_name = infer_dataset_name(frames_path)
    print_optimization_check()

    with open(queries_path, "r", encoding="utf-8") as f:
        query_file = json.load(f)
    with open(frames_path, "r", encoding="utf-8") as f:
        frame_file = json.load(f)

    queries = build_queries(query_file, max_queries)

    timing_start_ns = int(frame_file["timing"]["start_ns"])
    static_tfs = frame_file.get("static_transforms", [])
    dynamic_tfs = frame_file.get("dynamic_transforms", [])
    buffer = BufferCore(Duration(seconds=60))
    for st in static_tfs:
        tf = make_tf(st, timing_start_ns)
        buffer.set_transform_static(tf, "correctness_preload")

    for dt in dynamic_tfs:
        tf = make_tf(dt, int(dt["stamp_ns"]))
        buffer.set_transform(tf, "correctness_preload")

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

    run_dir = create_run_dir("tf2_bench_py_static_compare", dataset_name)
    shutil.copy2(queries_path, run_dir / f"queries__{Path(queries_path).name}")
    shutil.copy2(frames_path, run_dir / f"frames__{Path(frames_path).name}")
    csv_name = write_lookup_results_csv(run_dir, rows)

    summary = {
        "schema_version": "tf2_bench_result_v1",
        "benchmark": {
            "name": "static_lookup_compare",
            "mode": "offline_correctness",
        },
        "implementation": {"name": "tf2_py", "language": "python"},
        "inputs": {
            "dataset_name": dataset_name,
            "queries_path": queries_path,
            "frames_path": frames_path,
            "query_count": len(queries),
            "static_transform_count": len(static_tfs),
            "dynamic_transform_count": len(dynamic_tfs),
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

    print("=== static_lookup_compare summary ===")
    print("implementation: tf2_py")
    print(f"dataset_name: {dataset_name}")
    print(f"attempts: {len(queries)}")
    print(f"successes: {successes}")
    print(f"errors: {errors}")
    if error_counts:
        print("error_counts_by_type:")
        for k, v in sorted(error_counts.items()):
            print(f"  {k}: {v}")
    print(f"saved lookup results to {run_dir / csv_name}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
