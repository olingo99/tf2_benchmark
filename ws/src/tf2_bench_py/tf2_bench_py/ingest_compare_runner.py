import csv
import json
import os
import shutil
import struct
import sys
import time
from pathlib import Path
from typing import Any

from geometry_msgs.msg import TransformStamped

def split_ns(stamp_ns: int) -> tuple[int, int]:
    sec = stamp_ns // 1_000_000_000
    nsec = stamp_ns % 1_000_000_000
    return int(sec), int(nsec)


def resolve_frame_path(input_path: Path) -> str:
    if input_path.is_dir():
        return str(input_path / f"{input_path.name}.json")
    return str(input_path)


def parse_cli_args(argv: list[str]) -> tuple[str, int]:
    if len(argv) <= 1:
        raise SystemExit("usage: expected <dataset_dir|frames.json> [max_transforms]")
    frames_path = resolve_frame_path(Path(argv[1]))
    max_transforms = int(argv[2]) if len(argv) > 2 else 0
    return frames_path, max_transforms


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


def f64_bits_to_hex(value: float) -> str:
    bits = struct.unpack(">Q", struct.pack(">d", float(value)))[0]
    return f"{bits:016x}"


def write_ingest_results_csv(run_dir: Path, rows: list[list[Any]]) -> str:
    file_name = "ingest_results.csv"
    out_path = run_dir / file_name
    with open(out_path, "w", newline="", encoding="utf-8") as f:
        writer = csv.writer(f)
        writer.writerow(
            [
                "seq",
                "transform_kind",
                "stamp_ns",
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


def main() -> int:
    frames_path, max_transforms = parse_cli_args(sys.argv)
    dataset_name = infer_dataset_name(frames_path)
    print_optimization_check()

    with open(frames_path, "r", encoding="utf-8") as f:
        frame_file = json.load(f)

    rows: list[list[Any]] = []
    timing_start_ns = int(frame_file["timing"]["start_ns"])
    static_tfs = frame_file.get("static_transforms", [])
    dynamic_tfs = frame_file.get("dynamic_transforms", [])

    seq = 0
    for st in static_tfs:
        if max_transforms > 0 and len(rows) >= max_transforms:
            break
        tf = make_tf(st, timing_start_ns)
        rows.append(
            [
                seq,
                "static",
                timing_start_ns,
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
        seq += 1

    for dt in dynamic_tfs:
        if max_transforms > 0 and len(rows) >= max_transforms:
            break
        stamp_ns = int(dt["stamp_ns"])
        tf = make_tf(dt, stamp_ns)
        rows.append(
            [
                seq,
                "dynamic",
                stamp_ns,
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
        seq += 1

    run_dir = create_run_dir("tf2_bench_py_ingest_compare", dataset_name)
    shutil.copy2(frames_path, run_dir / f"frames__{Path(frames_path).name}")
    csv_name = write_ingest_results_csv(run_dir, rows)

    summary = {
        "schema_version": "tf2_bench_result_v1",
        "benchmark": {
            "name": "transform_ingest_compare",
            "mode": "offline_ingest_compare",
        },
        "implementation": {"name": "tf2_py", "language": "python"},
        "inputs": {
            "dataset_name": dataset_name,
            "frames_path": frames_path,
            "transform_count": len(rows),
            "static_transform_count": len(static_tfs),
            "dynamic_transform_count": len(dynamic_tfs),
        },
        "ingest": {
            "records_csv": csv_name,
        },
    }

    with open(run_dir / "result.json", "w", encoding="utf-8") as f:
        json.dump(summary, f, indent=2)
        f.write("\n")

    print("=== transform_ingest_compare summary ===")
    print("implementation: tf2_py")
    print(f"dataset_name: {dataset_name}")
    print(f"transform_count: {len(rows)}")
    print(f"saved ingest results to {run_dir / csv_name}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
