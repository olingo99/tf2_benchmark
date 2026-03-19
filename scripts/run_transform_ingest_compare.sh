#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WS_DIR="$ROOT_DIR/ws"

cd "$ROOT_DIR"

DATASET_DIR=""
MAX_TRANSFORMS="0"
RUN_ID=""
ABS_TOL="0"
RELEASE_BUILD="0"
ALLOW_MISMATCH="0"

usage() {
  cat <<EOF
Usage: $(basename "$0") --dataset-dir <path> [options]

Options:
  --dataset-dir <path>   Dataset directory containing <name>.json
  --max-transforms <n>   Max number of transforms to compare (default: 0 = all)
  --run-id <id>          Run id for bench_runs layout (default: ingest_compare_<timestamp>)
  --abs-tol <v>          Absolute tolerance for numeric comparison (default: 0)
  --release-build        Build benchmark packages before running
  --allow-mismatch       Return success even when mismatches are found
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --dataset-dir)
      DATASET_DIR="$2"
      shift 2
      ;;
    --max-transforms)
      MAX_TRANSFORMS="$2"
      shift 2
      ;;
    --run-id)
      RUN_ID="$2"
      shift 2
      ;;
    --abs-tol)
      ABS_TOL="$2"
      shift 2
      ;;
    --release-build)
      RELEASE_BUILD="1"
      shift
      ;;
    --allow-mismatch)
      ALLOW_MISMATCH="1"
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [[ -z "$DATASET_DIR" ]]; then
  echo "--dataset-dir is required" >&2
  usage >&2
  exit 2
fi

if [[ ! -d "$DATASET_DIR" ]]; then
  echo "dataset dir not found: $DATASET_DIR" >&2
  exit 2
fi

DATASET_NAME="$(basename "$DATASET_DIR")"
if [[ -z "$RUN_ID" ]]; then
  RUN_ID="ingest_compare_$(date +%Y%m%d_%H%M%S)"
fi

if [[ "$RELEASE_BUILD" == "1" ]]; then
  echo "==> Release build for tf2_bench_rs, tf2_bench_cpp, tf2_bench_py"
  colcon build \
    --base-paths "$WS_DIR/src" \
    --build-base "$WS_DIR/build" \
    --install-base "$WS_DIR/install" \
    --packages-select tf2_bench_rs tf2_bench_cpp tf2_bench_py \
    --cmake-args -DCMAKE_BUILD_TYPE=Release \
    --event-handlers console_direct+
fi

set +u
source "$WS_DIR/install/setup.bash"
set -u

export TF2_BENCH_RUN_ID="$RUN_ID"
export TF2_BENCH_DATASET="$DATASET_NAME"
export PYTHONOPTIMIZE=1

echo "==> transform ingest compare"
echo "    run_id: $RUN_ID"
echo "    dataset: $DATASET_NAME"
echo "    max_transforms: $MAX_TRANSFORMS"

echo "==> Running Rust ingest compare"
ros2 run tf2_bench_rs tf2_bench_rs_ingest_compare "$DATASET_DIR" "$MAX_TRANSFORMS"

echo "==> Running C++ ingest compare"
ros2 run tf2_bench_cpp tf2_bench_cpp_ingest_compare "$DATASET_DIR" "$MAX_TRANSFORMS"

echo "==> Running Python ingest compare"
ros2 run tf2_bench_py tf2_bench_py_ingest_compare "$DATASET_DIR" "$MAX_TRANSFORMS"

BASE_DIR="$ROOT_DIR/bench_runs/$RUN_ID/$DATASET_NAME"
CPP_CSV="$BASE_DIR/tf2_bench_cpp_ingest_compare/ingest_results.csv"
RUST_CSV="$BASE_DIR/tf2_bench_rs_ingest_compare/ingest_results.csv"
PY_CSV="$BASE_DIR/tf2_bench_py_ingest_compare/ingest_results.csv"
REPORT_JSON="$BASE_DIR/transform_ingest_compare_report.json"

if [[ ! -f "$CPP_CSV" || ! -f "$RUST_CSV" || ! -f "$PY_CSV" ]]; then
  echo "missing one or more ingest result CSV files" >&2
  echo "  cpp:  $CPP_CSV" >&2
  echo "  rust: $RUST_CSV" >&2
  echo "  py:   $PY_CSV" >&2
  exit 1
fi

COMPARE_ARGS=(
  "$ROOT_DIR/scripts/compare_ingested_transforms.py"
  --cpp-csv "$CPP_CSV"
  --rust-csv "$RUST_CSV"
  --python-csv "$PY_CSV"
  --abs-tol "$ABS_TOL"
  --out-json "$REPORT_JSON"
)
if [[ "$ALLOW_MISMATCH" == "1" ]]; then
  COMPARE_ARGS+=(--allow-mismatch)
fi

echo "==> Comparing ingested transforms"
python3 "${COMPARE_ARGS[@]}"

echo "Done."
echo "  run_root: $BASE_DIR"
echo "  report:   $REPORT_JSON"
