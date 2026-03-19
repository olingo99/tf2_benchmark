#!/usr/bin/env python3
import argparse
import json
from pathlib import Path
from typing import Any


def load_frame_file(path: Path) -> dict[str, Any]:
    with path.open("r", encoding="utf-8") as f:
        return json.load(f)


def build_queries(frame_file: dict[str, Any], max_transforms: int) -> list[dict[str, Any]]:
    timing = frame_file.get("timing", {})
    start_ns = int(timing.get("start_ns", 0))

    queries: list[dict[str, Any]] = []
    seq = 0

    for tf in frame_file.get("static_transforms", []):
        if max_transforms > 0 and len(queries) >= max_transforms:
            return queries
        queries.append(
            {
                "seq": seq,
                "target_frame": str(tf["parent"]),
                "source_frame": str(tf["child"]),
                "stamp_ns": start_ns,
                "workload_type": "exact_edge_static",
            }
        )
        seq += 1

    for tf in frame_file.get("dynamic_transforms", []):
        if max_transforms > 0 and len(queries) >= max_transforms:
            return queries
        queries.append(
            {
                "seq": seq,
                "target_frame": str(tf["parent"]),
                "source_frame": str(tf["child"]),
                "stamp_ns": int(tf["stamp_ns"]),
                "workload_type": "exact_edge_dynamic",
            }
        )
        seq += 1

    return queries


def main() -> int:
    ap = argparse.ArgumentParser(description="Generate exact-edge TF lookup queries from a frame dataset")
    ap.add_argument("--frames-json", required=True, type=Path)
    ap.add_argument("--out-json", required=True, type=Path)
    ap.add_argument("--max-transforms", type=int, default=0)
    args = ap.parse_args()

    frame_file = load_frame_file(args.frames_json)
    queries = build_queries(frame_file, args.max_transforms)

    dataset_name = args.frames_json.stem
    timing = frame_file.get("timing", {})
    out = {
        "version": "tfbench-query-workload-1",
        "meta": {
            "dataset_name": dataset_name,
            "description": f"Exact-edge roundtrip queries for dataset '{dataset_name}'",
            "generator": "generate_exact_edge_queries.py",
        },
        "timing": {
            "start_ns": int(timing.get("start_ns", 0)),
            "duration_ns": int(timing.get("duration_ns", 0)),
            "end_ns_exclusive": int(timing.get("end_ns_exclusive", 0)),
        },
        "query_window": {
            "start_ns": int(timing.get("start_ns", 0)),
            "end_ns_exclusive": int(timing.get("end_ns_exclusive", 0)),
            "rate_hz": 0.0,
        },
        "queries": queries,
    }

    args.out_json.parent.mkdir(parents=True, exist_ok=True)
    with args.out_json.open("w", encoding="utf-8") as f:
        json.dump(out, f, indent=2)
        f.write("\n")

    print(f"wrote exact-edge query file: {args.out_json}")
    print(f"query_count: {len(queries)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
