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
  --run-id <id>          Run id for bench_runs layout (default: roundtrip_compare_<timestamp>)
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
FRAME_PATH="$DATASET_DIR/$DATASET_NAME.json"
if [[ ! -f "$FRAME_PATH" ]]; then
  echo "frame file not found: $FRAME_PATH" >&2
  exit 2
fi

if [[ -z "$RUN_ID" ]]; then
  RUN_ID="roundtrip_compare_$(date +%Y%m%d_%H%M%S)"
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

BASE_DIR="$ROOT_DIR/bench_runs/$RUN_ID/$DATASET_NAME"
mkdir -p "$BASE_DIR"

QUERY_PATH="$BASE_DIR/exact_edge_queries.json"
python3 "$ROOT_DIR/scripts/generate_exact_edge_queries.py" \
  --frames-json "$FRAME_PATH" \
  --out-json "$QUERY_PATH" \
  --max-transforms "$MAX_TRANSFORMS"

echo "==> transform ingest compare"
ros2 run tf2_bench_rs tf2_bench_rs_ingest_compare "$DATASET_DIR" "$MAX_TRANSFORMS"
ros2 run tf2_bench_cpp tf2_bench_cpp_ingest_compare "$DATASET_DIR" "$MAX_TRANSFORMS"
ros2 run tf2_bench_py tf2_bench_py_ingest_compare "$DATASET_DIR" "$MAX_TRANSFORMS"

echo "==> exact-edge lookup compare"
ros2 run tf2_bench_rs tf2_bench_rs_static_compare "$QUERY_PATH" "$FRAME_PATH" "$MAX_TRANSFORMS"
ros2 run tf2_bench_cpp tf2_bench_cpp_static_compare "$QUERY_PATH" "$FRAME_PATH" "$MAX_TRANSFORMS"
ros2 run tf2_bench_py tf2_bench_py_static_compare "$QUERY_PATH" "$FRAME_PATH" "$MAX_TRANSFORMS"

declare -A PRE_CSVS=(
  [rust]="$BASE_DIR/tf2_bench_rs_ingest_compare/ingest_results.csv"
  [cpp]="$BASE_DIR/tf2_bench_cpp_ingest_compare/ingest_results.csv"
  [python]="$BASE_DIR/tf2_bench_py_ingest_compare/ingest_results.csv"
)
declare -A POST_CSVS=(
  [rust]="$BASE_DIR/tf2_bench_rs_static_compare/lookup_results.csv"
  [cpp]="$BASE_DIR/tf2_bench_cpp_static_compare/lookup_results.csv"
  [python]="$BASE_DIR/tf2_bench_py_static_compare/lookup_results.csv"
)

for impl in rust cpp python; do
  if [[ ! -f "${PRE_CSVS[$impl]}" || ! -f "${POST_CSVS[$impl]}" ]]; then
    echo "missing pre/post csv for $impl" >&2
    exit 1
  fi
done

echo "==> comparing pre vs post per implementation"
for impl in rust cpp python; do
  COMPARE_ARGS=(
    "$ROOT_DIR/scripts/compare_pre_post_roundtrip.py"
    --pre-csv "${PRE_CSVS[$impl]}"
    --post-csv "${POST_CSVS[$impl]}"
    --impl-name "$impl"
    --abs-tol "$ABS_TOL"
    --out-json "$BASE_DIR/pre_post_roundtrip_${impl}.json"
  )
  if [[ "$ALLOW_MISMATCH" == "1" ]]; then
    COMPARE_ARGS+=(--allow-mismatch)
  fi
  python3 "${COMPARE_ARGS[@]}"
done

echo "Done."
echo "  run_root: $BASE_DIR"
