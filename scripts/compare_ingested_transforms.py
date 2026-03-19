#!/usr/bin/env python3
import argparse
import csv
import json
from pathlib import Path
from typing import Any

COMPONENTS = ["tx", "ty", "tz", "qx", "qy", "qz", "qw"]
BIT_COLUMNS = {component: f"{component}_bits" for component in COMPONENTS}
META_COLUMNS = ["transform_kind", "stamp_ns", "parent_frame", "child_frame"]


def load_rows(path: Path) -> dict[int, dict[str, str]]:
    out: dict[int, dict[str, str]] = {}
    with path.open("r", encoding="utf-8", newline="") as f:
        reader = csv.DictReader(f)
        for row in reader:
            seq = int(row["seq"])
            out[seq] = row
    return out


def as_float(row: dict[str, str], key: str) -> float:
    return float(row[key])


def compare(
    cpp_rows: dict[int, dict[str, str]],
    rust_rows: dict[int, dict[str, str]],
    py_rows: dict[int, dict[str, str]],
    abs_tol: float,
) -> dict[str, Any]:
    all_seqs = sorted(set(cpp_rows) | set(rust_rows) | set(py_rows))

    missing_rows = []
    metadata_mismatch = []
    bitwise_mismatch = []
    numeric_mismatch = []
    max_abs_diff = {
        "rust": {k: 0.0 for k in COMPONENTS},
        "python": {k: 0.0 for k in COMPONENTS},
    }

    for seq in all_seqs:
        c = cpp_rows.get(seq)
        r = rust_rows.get(seq)
        p = py_rows.get(seq)

        if c is None or r is None or p is None:
            missing_rows.append(
                {
                    "seq": seq,
                    "present": {
                        "cpp": c is not None,
                        "rust": r is not None,
                        "python": p is not None,
                    },
                }
            )
            continue

        for key in META_COLUMNS:
            values = {"cpp": c[key], "rust": r[key], "python": p[key]}
            if len(set(values.values())) != 1:
                metadata_mismatch.append({"seq": seq, "field": key, "values": values})

        for impl, row in (("rust", r), ("python", p)):
            for comp in COMPONENTS:
                d = abs(as_float(c, comp) - as_float(row, comp))
                if d > max_abs_diff[impl][comp]:
                    max_abs_diff[impl][comp] = d
                if c[BIT_COLUMNS[comp]].lower() != row[BIT_COLUMNS[comp]].lower():
                    bitwise_mismatch.append(
                        {
                            "seq": seq,
                            "impl": impl,
                            "component": comp,
                            "cpp_bits": c[BIT_COLUMNS[comp]].lower(),
                            f"{impl}_bits": row[BIT_COLUMNS[comp]].lower(),
                            "cpp": as_float(c, comp),
                            impl: as_float(row, comp),
                            "abs_diff": d,
                        }
                    )
                if d > abs_tol:
                    numeric_mismatch.append(
                        {
                            "seq": seq,
                            "impl": impl,
                            "component": comp,
                            "cpp": as_float(c, comp),
                            impl: as_float(row, comp),
                            "abs_diff": d,
                        }
                    )

    return {
        "total_compared": len(all_seqs),
        "missing_rows": missing_rows,
        "metadata_mismatch": metadata_mismatch,
        "bitwise_mismatch": bitwise_mismatch,
        "numeric_mismatch": numeric_mismatch,
        "max_abs_diff_vs_cpp": max_abs_diff,
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="Compare ingested transforms across C++/Rust/Python")
    ap.add_argument("--cpp-csv", required=True, type=Path)
    ap.add_argument("--rust-csv", required=True, type=Path)
    ap.add_argument("--python-csv", required=True, type=Path)
    ap.add_argument("--abs-tol", type=float, default=0.0)
    ap.add_argument("--out-json", type=Path, default=None)
    ap.add_argument("--allow-mismatch", action="store_true")
    args = ap.parse_args()

    cpp_rows = load_rows(args.cpp_csv)
    rust_rows = load_rows(args.rust_csv)
    py_rows = load_rows(args.python_csv)

    report = compare(cpp_rows, rust_rows, py_rows, args.abs_tol)
    mismatch_count = (
        len(report["missing_rows"])
        + len(report["metadata_mismatch"])
        + len(report["bitwise_mismatch"])
        + len(report["numeric_mismatch"])
    )

    print("=== transform_ingest_compare diff summary ===")
    print(f"total_compared: {report['total_compared']}")
    print(f"missing_rows: {len(report['missing_rows'])}")
    print(f"metadata_mismatch: {len(report['metadata_mismatch'])}")
    print(f"bitwise_mismatch: {len(report['bitwise_mismatch'])}")
    print(f"numeric_mismatch: {len(report['numeric_mismatch'])}")
    print(f"abs_tol: {args.abs_tol}")
    print("max_abs_diff_vs_cpp:")
    for impl in ("rust", "python"):
        vals = report["max_abs_diff_vs_cpp"][impl]
        flat = " ".join(f"{k}={vals[k]:.3e}" for k in COMPONENTS)
        print(f"  {impl}: {flat}")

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
