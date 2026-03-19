#!/usr/bin/env python3
import argparse
import csv
import json
import struct
from pathlib import Path
from typing import Any

COMPONENTS = ["tx", "ty", "tz", "qx", "qy", "qz", "qw"]
BIT_COLUMNS = {component: f"{component}_bits" for component in COMPONENTS}


def load_rows(path: Path) -> dict[int, dict[str, str]]:
    out: dict[int, dict[str, str]] = {}
    with path.open("r", encoding="utf-8", newline="") as f:
        reader = csv.DictReader(f)
        for row in reader:
            out[int(row["seq"])] = row
    return out


def as_float(row: dict[str, str], key: str) -> float:
    return float(row[key])


def bits_hex(value: float) -> str:
    return f"{struct.unpack('>Q', struct.pack('>d', float(value)))[0]:016x}"


def compare(pre_rows: dict[int, dict[str, str]], post_rows: dict[int, dict[str, str]], abs_tol: float) -> dict[str, Any]:
    all_seqs = sorted(set(pre_rows) | set(post_rows))
    missing_rows = []
    metadata_mismatch = []
    bitwise_mismatch = []
    numeric_mismatch = []
    max_abs_diff = {k: 0.0 for k in COMPONENTS}

    for seq in all_seqs:
        pre = pre_rows.get(seq)
        post = post_rows.get(seq)
        if pre is None or post is None:
            missing_rows.append(
                {
                    "seq": seq,
                    "present": {
                        "pre": pre is not None,
                        "post": post is not None,
                    },
                }
            )
            continue

        metadata_checks = {
            "parent_frame": (pre["parent_frame"], post["parent_frame"]),
            "child_frame": (pre["child_frame"], post["child_frame"]),
            "stamp_ns": (pre["stamp_ns"], post["stamp_ns"]),
        }
        for field, values in metadata_checks.items():
            if values[0] != values[1]:
                metadata_mismatch.append(
                    {
                        "seq": seq,
                        "field": field,
                        "pre": values[0],
                        "post": values[1],
                    }
                )

        if post.get("status", "") != "ok":
            metadata_mismatch.append(
                {
                    "seq": seq,
                    "field": "status",
                    "pre": "ok",
                    "post": post.get("status", ""),
                    "error_type": post.get("error_type", ""),
                }
            )
            continue

        pre_q = [as_float(pre, k) for k in ("qx", "qy", "qz", "qw")]
        post_q = [as_float(post, k) for k in ("qx", "qy", "qz", "qw")]
        direct_q_err = sum(abs(a - b) for a, b in zip(pre_q, post_q))
        negated_q_err = sum(abs(a + b) for a, b in zip(pre_q, post_q))
        quat_sign = -1.0 if negated_q_err < direct_q_err else 1.0

        for comp in COMPONENTS:
            post_value = as_float(post, comp)
            aligned_post_value = quat_sign * post_value if comp.startswith("q") else post_value
            diff = abs(as_float(pre, comp) - as_float(post, comp))
            aligned_diff = abs(as_float(pre, comp) - aligned_post_value)
            if aligned_diff > max_abs_diff[comp]:
                max_abs_diff[comp] = aligned_diff
            aligned_post_bits = bits_hex(aligned_post_value) if comp.startswith("q") else post[BIT_COLUMNS[comp]].lower()
            if pre[BIT_COLUMNS[comp]].lower() != aligned_post_bits:
                bitwise_mismatch.append(
                    {
                        "seq": seq,
                        "component": comp,
                        "pre_bits": pre[BIT_COLUMNS[comp]].lower(),
                        "post_bits": post[BIT_COLUMNS[comp]].lower(),
                        "aligned_post_bits": aligned_post_bits,
                        "pre": as_float(pre, comp),
                        "post": post_value,
                        "aligned_post": aligned_post_value,
                        "abs_diff": aligned_diff,
                        "quaternion_sign_flip": quat_sign < 0.0,
                    }
                )
            if aligned_diff > abs_tol:
                numeric_mismatch.append(
                    {
                        "seq": seq,
                        "component": comp,
                        "pre": as_float(pre, comp),
                        "post": post_value,
                        "aligned_post": aligned_post_value,
                        "abs_diff": aligned_diff,
                        "quaternion_sign_flip": quat_sign < 0.0,
                    }
                )

    return {
        "total_compared": len(all_seqs),
        "missing_rows": missing_rows,
        "metadata_mismatch": metadata_mismatch,
        "bitwise_mismatch": bitwise_mismatch,
        "numeric_mismatch": numeric_mismatch,
        "max_abs_diff_pre_vs_post": max_abs_diff,
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="Compare pre-ingest and post-lookup exact-edge values")
    ap.add_argument("--pre-csv", required=True, type=Path)
    ap.add_argument("--post-csv", required=True, type=Path)
    ap.add_argument("--impl-name", required=True)
    ap.add_argument("--abs-tol", type=float, default=0.0)
    ap.add_argument("--out-json", type=Path, default=None)
    ap.add_argument("--allow-mismatch", action="store_true")
    args = ap.parse_args()

    report = compare(load_rows(args.pre_csv), load_rows(args.post_csv), args.abs_tol)
    mismatch_count = (
        len(report["missing_rows"])
        + len(report["metadata_mismatch"])
        + len(report["bitwise_mismatch"])
        + len(report["numeric_mismatch"])
    )

    print("=== pre_post_roundtrip summary ===")
    print(f"implementation: {args.impl_name}")
    print(f"total_compared: {report['total_compared']}")
    print(f"missing_rows: {len(report['missing_rows'])}")
    print(f"metadata_mismatch: {len(report['metadata_mismatch'])}")
    print(f"bitwise_mismatch: {len(report['bitwise_mismatch'])}")
    print(f"numeric_mismatch: {len(report['numeric_mismatch'])}")
    print(f"abs_tol: {args.abs_tol}")
    flat = " ".join(f"{k}={v:.3e}" for k, v in report["max_abs_diff_pre_vs_post"].items())
    print(f"max_abs_diff_pre_vs_post: {flat}")

    if args.out_json:
        args.out_json.parent.mkdir(parents=True, exist_ok=True)
        with args.out_json.open("w", encoding="utf-8") as f:
            json.dump(report, f, indent=2)
            f.write("\n")
        print(f"wrote report: {args.out_json}")

    if mismatch_count > 0 and not args.allow_mismatch:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
