#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE_EOF'
Usage:
  scripts/run_offline_online_3x.sh [options]

Runs:
  1) offline matrix benchmark 3x
  2) online  matrix benchmark 3x

Defaults follow the sibling-repo layout documented in the README.

Options:
  --benchmark-root PATH      Path to tf2_benchmark root (default: README sibling-repo layout)
  --offline-dataset-root P   Offline dataset root (default: <tf2_tree_generator>/datasets/matrix)
  --online-dataset-root P    Online dataset root (default: <tf2_tree_generator>/datasets/matrix_online)
  --offline-repeats N        Offline repeat count (default: 3)
  --online-repeats N         Online repeat count (default: 3)
  --warmup-queries N         Warmup queries (default: 5000)
  --cpu-set LIST             CPU set (default: 2-5)
  --numa-node N              NUMA node (default: 0)
  --nice N                   Nice level (default: 0)
  --log-file PATH            Log file path (default: ./log.txt)
  --offline-run-id ID        Optional fixed offline run-id (default: auto)
  --online-run-id ID         Optional fixed online run-id (default: auto)
  -h, --help                 Show this help

Example:
  scripts/run_offline_online_3x.sh
USAGE_EOF
}

is_positive_int() {
  [[ "$1" =~ ^[1-9][0-9]*$ ]]
}

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
DEFAULT_BENCHMARK_ROOT="${TF2_BENCHMARK_ROOT:-${ROOT_DIR}}"
DEFAULT_TREE_GENERATOR_ROOT="${TF2_TREE_GENERATOR_ROOT:-$(cd "${DEFAULT_BENCHMARK_ROOT}/../tf2_tree_generator" 2>/dev/null && pwd || printf '%s' "${DEFAULT_BENCHMARK_ROOT}/../tf2_tree_generator")}"

benchmark_root="${DEFAULT_BENCHMARK_ROOT}"
offline_dataset_root="${DEFAULT_TREE_GENERATOR_ROOT}/datasets/matrix"
online_dataset_root="${DEFAULT_TREE_GENERATOR_ROOT}/datasets/matrix_online"
offline_repeats=3
online_repeats=3
warmup_queries=5000
cpu_set="2-5"
numa_node="0"
nice_level="0"
log_file="$(pwd)/log.txt"
offline_run_id=""
online_run_id=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --benchmark-root)
      benchmark_root="${2:-}"
      shift 2
      ;;
    --offline-dataset-root)
      offline_dataset_root="${2:-}"
      shift 2
      ;;
    --online-dataset-root)
      online_dataset_root="${2:-}"
      shift 2
      ;;
    --offline-repeats)
      offline_repeats="${2:-}"
      shift 2
      ;;
    --online-repeats)
      online_repeats="${2:-}"
      shift 2
      ;;
    --warmup-queries)
      warmup_queries="${2:-}"
      shift 2
      ;;
    --cpu-set)
      cpu_set="${2:-}"
      shift 2
      ;;
    --numa-node)
      numa_node="${2:-}"
      shift 2
      ;;
    --nice)
      nice_level="${2:-}"
      shift 2
      ;;
    --log-file)
      log_file="${2:-}"
      shift 2
      ;;
    --offline-run-id)
      offline_run_id="${2:-}"
      shift 2
      ;;
    --online-run-id)
      online_run_id="${2:-}"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if ! is_positive_int "${offline_repeats}"; then
  echo "error: --offline-repeats must be a positive integer (got: ${offline_repeats})" >&2
  exit 2
fi
if ! is_positive_int "${online_repeats}"; then
  echo "error: --online-repeats must be a positive integer (got: ${online_repeats})" >&2
  exit 2
fi
if ! is_positive_int "${warmup_queries}"; then
  echo "error: --warmup-queries must be a positive integer (got: ${warmup_queries})" >&2
  exit 2
fi

offline_script="${benchmark_root}/scripts/run_offline_all_isolated.sh"
online_script="${benchmark_root}/scripts/run_online_all_isolated.sh"

if [[ ! -x "${offline_script}" ]]; then
  echo "error: offline runner not executable: ${offline_script}" >&2
  exit 1
fi
if [[ ! -x "${online_script}" ]]; then
  echo "error: online runner not executable: ${online_script}" >&2
  exit 1
fi
if [[ ! -d "${offline_dataset_root}" ]]; then
  echo "error: offline dataset root not found: ${offline_dataset_root}" >&2
  exit 1
fi
if [[ ! -d "${online_dataset_root}" ]]; then
  echo "error: online dataset root not found: ${online_dataset_root}" >&2
  exit 1
fi

mkdir -p "$(dirname "${log_file}")"
: > "${log_file}"
exec > >(tee -a "${log_file}") 2>&1

echo "==> Combined benchmark run started: $(date -Is)"
echo "    log_file: ${log_file}"

ts="$(date +%Y%m%d_%H%M%S)"
if [[ -z "${offline_run_id}" ]]; then
  offline_run_id="batch_${ts}_offline"
fi
if [[ -z "${online_run_id}" ]]; then
  online_run_id="batch_${ts}_online"
fi

echo "    offline_run_id: ${offline_run_id}"
echo "    online_run_id: ${online_run_id}"
echo "    offline_repeats: ${offline_repeats}"
echo "    online_repeats: ${online_repeats}"
echo "    offline_dataset_root: ${offline_dataset_root}"
echo "    online_dataset_root: ${online_dataset_root}"
echo "    dataset selection: auto-discovered by each runner"

echo
echo "==> Phase 1/2: offline benchmarks"
"${offline_script}" \
  --release-build \
  --dataset-root "${offline_dataset_root}" \
  --warmup-queries "${warmup_queries}" \
  --cpu-set "${cpu_set}" \
  --numa-node "${numa_node}" \
  --nice "${nice_level}" \
  --run-id "${offline_run_id}" \
  --repeat "${offline_repeats}"

echo
echo "==> Phase 2/2: online benchmarks"
"${online_script}" \
  --release-build \
  --dataset-root "${online_dataset_root}" \
  --warmup-queries "${warmup_queries}" \
  --cpu-set "${cpu_set}" \
  --numa-node "${numa_node}" \
  --nice "${nice_level}" \
  --run-id "${online_run_id}" \
  --repeat "${online_repeats}"

echo
echo "==> Combined benchmark run finished: $(date -Is)"
echo "    offline artifacts: ${benchmark_root}/bench_runs/${offline_run_id}*"
echo "    online artifacts:  ${benchmark_root}/bench_runs/${online_run_id}*"
echo "    logs: ${log_file}"
