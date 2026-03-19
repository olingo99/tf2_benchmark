#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE_EOF'
Usage:
  scripts/run_topic_static_lookup_compare.sh [options] <dataset_dir>

Options:
  --release-build                Build required packages in Release first
  --run-id ID                    Group outputs under bench_runs/<ID>/<dataset>/<runner>
  --cpu-set LIST                 Pin both consumer and publisher (taskset format, e.g. 2-5)
  --numa-node N                  Bind both processes to NUMA node N (numactl)
  --nice N                       Nice level for both processes (default: 0)
  --startup-timeout-sec S        Consumer startup wait timeout (default: 20.0)
  --consumer-headstart-sec S     Sleep after consumer start before publisher start (default: 1.0)
  --publisher-start-delay-sec S  tfbench_player start_delay_sec (default: 0.2)
  --allow-mismatch               Exit 0 even when the compare report contains mismatches
  --no-verify                    Do not print CPU/NUMA verification
  -h, --help                     Show this help
USAGE_EOF
}

do_release_build=0
verify_runtime=1
allow_mismatch=0
cpu_set=""
numa_node=""
nice_level=0
run_group_id=""
startup_timeout_sec="20.0"
consumer_headstart_sec="1.0"
publisher_start_delay_sec="0.2"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --release-build)
      do_release_build=1
      shift
      ;;
    --run-id)
      run_group_id="${2:-}"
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
    --startup-timeout-sec)
      startup_timeout_sec="${2:-}"
      shift 2
      ;;
    --consumer-headstart-sec)
      consumer_headstart_sec="${2:-}"
      shift 2
      ;;
    --publisher-start-delay-sec)
      publisher_start_delay_sec="${2:-}"
      shift 2
      ;;
    --allow-mismatch)
      allow_mismatch=1
      shift
      ;;
    --no-verify)
      verify_runtime=0
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    --)
      shift
      break
      ;;
    -*)
      echo "error: unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
    *)
      break
      ;;
  esac
done

if [[ $# -ne 1 ]]; then
  echo "error: expected exactly one dataset directory" >&2
  usage >&2
  exit 2
fi

dataset_dir="$1"
if [[ ! -d "${dataset_dir}" ]]; then
  echo "error: dataset directory not found: ${dataset_dir}" >&2
  exit 1
fi

dataset_name="$(basename "${dataset_dir}")"
frame_json="${dataset_dir}/${dataset_name}.json"
if [[ ! -f "${frame_json}" ]]; then
  echo "error: dataset frame json not found: ${frame_json}" >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
WS_DIR="${ROOT_DIR}/ws"
SETUP_BASH="${WS_DIR}/install/setup.bash"

if [[ -z "${run_group_id}" ]]; then
  run_group_id="topic_static_lookup_compare_$(date +%s%N)"
fi

if [[ -n "${cpu_set}" ]] && ! command -v taskset >/dev/null 2>&1; then
  echo "error: taskset not found but --cpu-set was provided" >&2
  exit 1
fi
if [[ -n "${numa_node}" ]] && ! command -v numactl >/dev/null 2>&1; then
  echo "error: numactl not found but --numa-node was provided" >&2
  exit 1
fi

read -r static_count dynamic_count query_file <<<"$(python3 - "${frame_json}" "${dataset_dir}" <<'PY'
import json, sys
from pathlib import Path
frame_path = Path(sys.argv[1])
dataset_dir = Path(sys.argv[2])
dataset_name = dataset_dir.name
with frame_path.open('r', encoding='utf-8') as f:
    data = json.load(f)
q1 = dataset_dir / f'{dataset_name}_querries.json'
q2 = dataset_dir / f'{dataset_name}_queries.json'
query_path = q1 if q1.exists() else q2
print(len(data.get('static_transforms', [])), len(data.get('dynamic_transforms', [])), str(query_path))
PY
)"

if [[ "${dynamic_count}" != "0" ]]; then
  echo "error: dataset is not static-only; dynamic_transforms=${dynamic_count}" >&2
  exit 1
fi
if [[ "${static_count}" == "0" ]]; then
  echo "error: dataset has zero static transforms" >&2
  exit 1
fi
if [[ ! -f "${query_file}" ]]; then
  echo "error: query file not found: ${query_file}" >&2
  exit 1
fi

if [[ ${do_release_build} -eq 1 ]]; then
  echo "==> Release build for tfbench_player + topic static compare runners"
  (
    cd "${WS_DIR}"
    colcon build \
      --packages-select tf2_bench_rs tf2_bench_cpp tf2_bench_py tfbench_player \
      --cmake-args -DCMAKE_BUILD_TYPE=Release
  )
fi

if [[ ! -f "${SETUP_BASH}" ]]; then
  echo "error: setup file not found: ${SETUP_BASH}" >&2
  exit 1
fi

set +u
source "${SETUP_BASH}"
set -u

verify_pid() {
  local pid="$1"
  echo "    verify: pid=${pid}"
  if [[ -r "/proc/${pid}/status" ]]; then
    local cpus_allowed mems_allowed
    cpus_allowed="$(awk '/^Cpus_allowed_list:/ {print $2}' "/proc/${pid}/status" || true)"
    mems_allowed="$(awk '/^Mems_allowed_list:/ {print $2}' "/proc/${pid}/status" || true)"
    echo "    verify: Cpus_allowed_list=${cpus_allowed:-unknown}"
    echo "    verify: Mems_allowed_list=${mems_allowed:-unknown}"
  fi
}

build_wrapped_cmd() {
  local -n _out_ref=$1
  shift
  local -a base=("$@")
  local -a cmd=("${base[@]}")
  if [[ -n "${cpu_set}" ]]; then
    cmd=(taskset -c "${cpu_set}" "${cmd[@]}")
  fi
  if [[ -n "${numa_node}" ]]; then
    cmd=(numactl "--cpunodebind=${numa_node}" "--membind=${numa_node}" "${cmd[@]}")
  fi
  cmd=(nice -n "${nice_level}" "${cmd[@]}")
  _out_ref=("${cmd[@]}")
}

as_float_literal() {
  local v="$1"
  if [[ "${v}" == *.* ]] || [[ "${v}" == *e* ]] || [[ "${v}" == *E* ]]; then
    printf "%s" "${v}"
  else
    printf "%s.0" "${v}"
  fi
}

consumer_pid=""
publisher_pid=""
cleanup() {
  set +e
  if [[ -n "${consumer_pid}" ]] && kill -0 "${consumer_pid}" >/dev/null 2>&1; then
    kill -INT "${consumer_pid}" >/dev/null 2>&1 || true
    wait "${consumer_pid}" >/dev/null 2>&1 || true
  fi
  if [[ -n "${publisher_pid}" ]] && kill -0 "${publisher_pid}" >/dev/null 2>&1; then
    kill -INT "${publisher_pid}" >/dev/null 2>&1 || true
    sleep 0.2
    kill -TERM "${publisher_pid}" >/dev/null 2>&1 || true
    wait "${publisher_pid}" >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT INT TERM

run_language() {
  local language="$1"
  local consumer_pkg="$2"
  local consumer_exe="$3"

  consumer_pid=""
  publisher_pid=""

  local -a consumer_args=(
    env
    PYTHONOPTIMIZE=1
    TF2_BENCH_RUN_ID="${run_group_id}"
    TF2_BENCH_DATASET="${dataset_name}"
    ros2 run
    "${consumer_pkg}"
    "${consumer_exe}"
    "${dataset_dir}"
    "${static_count}"
    "${startup_timeout_sec}"
  )
  local -a consumer_cmd
  build_wrapped_cmd consumer_cmd "${consumer_args[@]}"

  echo
  echo "==> Starting ${language} topic-static compare consumer (${consumer_pkg} ${consumer_exe})"
  printf '    command:'
  printf ' %q' "${consumer_cmd[@]}"
  printf '\n'

  "${consumer_cmd[@]}" &
  consumer_pid=$!
  sleep 0.1
  if [[ ${verify_runtime} -eq 1 ]]; then
    verify_pid "${consumer_pid}"
  fi

  sleep "${consumer_headstart_sec}"

  local tick_hz_literal
  tick_hz_literal="$(as_float_literal 10.0)"
  local start_delay_literal
  start_delay_literal="$(as_float_literal "${publisher_start_delay_sec}")"

  local -a publisher_args=(
    env
    PYTHONOPTIMIZE=1
    TF2_BENCH_RUN_ID="${run_group_id}"
    TF2_BENCH_DATASET="${dataset_name}"
    ros2 run
    tfbench_player
    tfbench_player_node
    --ros-args
    -p "json_path:=${frame_json}"
    -p "loop:=false"
    -p "publish_clock:=false"
    -p "tick_hz:=${tick_hz_literal}"
    -p "start_delay_sec:=${start_delay_literal}"
    -p "start_offset_sec:=0.0"
  )
  local -a publisher_cmd
  build_wrapped_cmd publisher_cmd "${publisher_args[@]}"

  echo
  echo "==> Starting publisher (tfbench_player_node)"
  printf '    command:'
  printf ' %q' "${publisher_cmd[@]}"
  printf '\n'

  "${publisher_cmd[@]}" &
  publisher_pid=$!
  sleep 0.1
  if [[ ${verify_runtime} -eq 1 ]]; then
    verify_pid "${publisher_pid}"
  fi

  if ! wait "${consumer_pid}"; then
    local consumer_status=$?
    echo "error: ${language} topic-static compare consumer exited with status ${consumer_status}" >&2
    exit ${consumer_status}
  fi
  consumer_pid=""

  if [[ -n "${publisher_pid}" ]] && kill -0 "${publisher_pid}" >/dev/null 2>&1; then
    kill -INT "${publisher_pid}" >/dev/null 2>&1 || true
    sleep 0.2
    kill -TERM "${publisher_pid}" >/dev/null 2>&1 || true
    wait "${publisher_pid}" >/dev/null 2>&1 || true
  fi
  publisher_pid=""
}

echo "==> run_id: ${run_group_id}"
echo "    dataset: ${dataset_name}"
echo "    query_file: ${query_file}"
echo "    static_count: ${static_count}"
echo "    output_root: ${ROOT_DIR}/bench_runs/${run_group_id}/${dataset_name}"

run_language rust tf2_bench_rs tf2_bench_rs_topic_static_compare
run_language cpp tf2_bench_cpp tf2_bench_cpp_topic_static_compare
run_language python tf2_bench_py tf2_bench_py_topic_static_compare

base_dir="${ROOT_DIR}/bench_runs/${run_group_id}/${dataset_name}"
cpp_csv="${base_dir}/tf2_bench_cpp_topic_static_compare/lookup_results.csv"
rust_csv="${base_dir}/tf2_bench_rs_topic_static_compare/lookup_results.csv"
python_csv="${base_dir}/tf2_bench_py_topic_static_compare/lookup_results.csv"
report_json="${base_dir}/topic_static_lookup_compare_report.json"

compare_args=(
  python3
  "${ROOT_DIR}/scripts/compare_static_lookup_results.py"
  --cpp-csv "${cpp_csv}"
  --rust-csv "${rust_csv}"
  --python-csv "${python_csv}"
  --abs-tol 0.0
  --out-json "${report_json}"
)
if [[ ${allow_mismatch} -eq 1 ]]; then
  compare_args+=(--allow-mismatch)
fi

echo
echo "==> Comparing topic-static lookup outputs"
"${compare_args[@]}"

echo
echo "Topic-static compare completed."
echo "Artifacts grouped at: ${base_dir}"
