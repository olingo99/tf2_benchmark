#!/usr/bin/env python3
import argparse
import csv
import json
from pathlib import Path
from typing import Any

COMPONENTS = ["tx", "ty", "tz", "qx", "qy", "qz", "qw"]
BIT_COLUMNS = {component: f"{component}_bits" for component in COMPONENTS}


def load_rows(path: Path) -> dict[int, dict[str, str]]:
    out: dict[int, dict[str, str]] = {}
    with path.open("r", encoding="utf-8", newline="") as f:
        reader = csv.DictReader(f)
        for row in reader:
            seq = int(row["seq"])
            out[seq] = row
    return out


def as_float(row: dict[str, str], key: str) -> float:
    v = row.get(key, "")
    if v == "":
        return float("nan")
    return float(v)


def as_text(row: dict[str, str], key: str) -> str:
    return row.get(key, "")


def compare(cpp_rows: dict[int, dict[str, str]], rust_rows: dict[int, dict[str, str]], py_rows: dict[int, dict[str, str]], abs_tol: float) -> dict[str, Any]:
    all_seqs = sorted(set(cpp_rows) | set(rust_rows) | set(py_rows))

    missing = []
    status_mismatch = []
    error_type_mismatch = []
    frame_mismatch = []
    numeric_mismatch = []
    bitwise_mismatch = []

    max_abs_diff = {
        "rust": {k: 0.0 for k in COMPONENTS},
        "python": {k: 0.0 for k in COMPONENTS},
    }

    for seq in all_seqs:
        c = cpp_rows.get(seq)
        r = rust_rows.get(seq)
        p = py_rows.get(seq)

        if c is None or r is None or p is None:
            missing.append(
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

        statuses = {"cpp": c["status"], "rust": r["status"], "python": p["status"]}
        if len(set(statuses.values())) != 1:
            status_mismatch.append({"seq": seq, "status": statuses})
            continue

        status = c["status"]
        if status == "error":
            errs = {"cpp": c["error_type"], "rust": r["error_type"], "python": p["error_type"]}
            if len(set(errs.values())) != 1:
                error_type_mismatch.append({"seq": seq, "error_type": errs})
            continue

        frames = {
            "cpp": (c["parent_frame"], c["child_frame"]),
            "rust": (r["parent_frame"], r["child_frame"]),
            "python": (p["parent_frame"], p["child_frame"]),
        }
        if len(set(frames.values())) != 1:
            frame_mismatch.append({"seq": seq, "frames": frames})

        for impl, row in (("rust", r), ("python", p)):
            for comp in COMPONENTS:
                d = abs(as_float(c, comp) - as_float(row, comp))
                if d > max_abs_diff[impl][comp]:
                    max_abs_diff[impl][comp] = d
                cpp_bits = as_text(c, BIT_COLUMNS[comp]).lower()
                impl_bits = as_text(row, BIT_COLUMNS[comp]).lower()
                if cpp_bits != impl_bits:
                    bitwise_mismatch.append(
                        {
                            "seq": seq,
                            "impl": impl,
                            "component": comp,
                            "cpp_bits": cpp_bits,
                            f"{impl}_bits": impl_bits,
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
        "missing_rows": missing,
        "status_mismatch": status_mismatch,
        "error_type_mismatch": error_type_mismatch,
        "frame_mismatch": frame_mismatch,
        "bitwise_mismatch": bitwise_mismatch,
        "numeric_mismatch": numeric_mismatch,
        "max_abs_diff_vs_cpp": max_abs_diff,
    }


def main() -> int:
    ap = argparse.ArgumentParser(description="Compare static lookup results across C++/Rust/Python")
    ap.add_argument("--cpp-csv", required=True, type=Path)
    ap.add_argument("--rust-csv", required=True, type=Path)
    ap.add_argument("--python-csv", required=True, type=Path)
    ap.add_argument("--abs-tol", type=float, default=1e-9)
    ap.add_argument("--out-json", type=Path, default=None)
    ap.add_argument("--allow-mismatch", action="store_true")
    args = ap.parse_args()

    cpp_rows = load_rows(args.cpp_csv)
    rust_rows = load_rows(args.rust_csv)
    py_rows = load_rows(args.python_csv)

    report = compare(cpp_rows, rust_rows, py_rows, args.abs_tol)

    mismatch_count = (
        len(report["missing_rows"])
        + len(report["status_mismatch"])
        + len(report["error_type_mismatch"])
        + len(report["frame_mismatch"])
        + len(report["bitwise_mismatch"])
        + len(report["numeric_mismatch"])
    )

    print("=== static_lookup_compare diff summary ===")
    print(f"total_compared: {report['total_compared']}")
    print(f"missing_rows: {len(report['missing_rows'])}")
    print(f"status_mismatch: {len(report['status_mismatch'])}")
    print(f"error_type_mismatch: {len(report['error_type_mismatch'])}")
    print(f"frame_mismatch: {len(report['frame_mismatch'])}")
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
