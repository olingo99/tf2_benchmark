#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE_EOF'
Usage:
  scripts/run_online_one_isolated.sh [options] --language <rust|cpp|python> <dataset_dir>

Options:
  --release-build                Build required packages in Release first
  --language LANG                One of: rust, cpp, python
  --run-id ID                    Group outputs under bench_runs/<ID>/<dataset>/<runner>
  --cpu-set LIST                 Pin both consumer and publisher (taskset format, e.g. 2-5)
  --numa-node N                  Bind both processes to NUMA node N (numactl)
  --nice N                       Nice level for both processes (default: 0)
  --warmup-queries N             Warmup queries for consumer (default: 0)
  --dispatch-lag-ms MS           Query dispatch lag after query stamp (default: 6.0)
  --startup-timeout-sec S        Startup wait timeout in consumer (default: 20.0)
  --query-stamp-offset-ns NS     Added to each query stamp (default: 0)
  --consumer-headstart-sec S     Sleep after consumer start before publisher start (default: 2.0)
  --publisher-start-delay-sec S  tfbench_player start_delay_sec (default: 0.5)
  --publisher-tick-hz HZ         tfbench_player tick_hz; 500 => ~2ms batches (default: 500)
  --publisher-start-offset-sec S tfbench_player start_offset_sec (default: 0.0)
  --clock-topic TOPIC            Clock topic (default: /clock)
  --no-verify                    Do not print CPU/NUMA verification
  -h, --help                     Show this help
USAGE_EOF
}

language=""
do_release_build=0
verify_runtime=1
cpu_set=""
numa_node=""
nice_level=0
run_group_id=""

warmup_queries=0
dispatch_lag_ms="6.0"
startup_timeout_sec="20.0"
query_stamp_offset_ns="0"
consumer_headstart_sec="2.0"
publisher_start_delay_sec="0.5"
publisher_tick_hz="500.0"
publisher_start_offset_sec="0.0"
clock_topic="/clock"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --release-build)
      do_release_build=1
      shift
      ;;
    --language)
      language="${2:-}"
      if [[ -z "${language}" ]]; then
        echo "error: --language requires a value" >&2
        exit 2
      fi
      shift 2
      ;;
    --run-id)
      run_group_id="${2:-}"
      if [[ -z "${run_group_id}" ]]; then
        echo "error: --run-id requires a value" >&2
        exit 2
      fi
      shift 2
      ;;
    --cpu-set)
      cpu_set="${2:-}"
      if [[ -z "${cpu_set}" ]]; then
        echo "error: --cpu-set requires a value" >&2
        exit 2
      fi
      shift 2
      ;;
    --numa-node)
      numa_node="${2:-}"
      if [[ -z "${numa_node}" ]]; then
        echo "error: --numa-node requires a value" >&2
        exit 2
      fi
      shift 2
      ;;
    --nice)
      nice_level="${2:-}"
      if [[ -z "${nice_level}" ]]; then
        echo "error: --nice requires a value" >&2
        exit 2
      fi
      shift 2
      ;;
    --warmup-queries)
      warmup_queries="${2:-}"
      shift 2
      ;;
    --dispatch-lag-ms)
      dispatch_lag_ms="${2:-}"
      shift 2
      ;;
    --startup-timeout-sec)
      startup_timeout_sec="${2:-}"
      shift 2
      ;;
    --query-stamp-offset-ns)
      query_stamp_offset_ns="${2:-}"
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
    --publisher-tick-hz)
      publisher_tick_hz="${2:-}"
      shift 2
      ;;
    --publisher-start-offset-sec)
      publisher_start_offset_sec="${2:-}"
      shift 2
      ;;
    --clock-topic)
      clock_topic="${2:-}"
      shift 2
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
    -* )
      echo "error: unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
    *)
      break
      ;;
  esac
done

if [[ -z "${language}" ]]; then
  echo "error: --language is required" >&2
  usage >&2
  exit 2
fi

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

if [[ -z "${run_group_id}" ]]; then
  run_group_id="run_$(date +%s%N)"
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
WS_DIR="${ROOT_DIR}/ws"
SETUP_BASH="${WS_DIR}/install/setup.bash"

if [[ -n "${cpu_set}" ]] && ! command -v taskset >/dev/null 2>&1; then
  echo "error: taskset not found but --cpu-set was provided" >&2
  exit 1
fi
if [[ -n "${numa_node}" ]] && ! command -v numactl >/dev/null 2>&1; then
  echo "error: numactl not found but --numa-node was provided" >&2
  exit 1
fi

case "${language}" in
  rust)
    consumer_pkg="tf2_bench_rs"
    consumer_exe="tf2_bench_online"
    build_pkgs=(tf2_bench_rs tfbench_player)
    ;;
  cpp)
    consumer_pkg="tf2_bench_cpp"
    consumer_exe="tf2_bench_cpp_online"
    build_pkgs=(tf2_bench_cpp tfbench_player)
    ;;
  python)
    consumer_pkg="tf2_bench_py"
    consumer_exe="tf2_bench_py_online"
    build_pkgs=(tf2_bench_py tfbench_player)
    ;;
  *)
    echo "error: invalid --language value '${language}' (expected rust|cpp|python)" >&2
    exit 2
    ;;
esac

if [[ ${do_release_build} -eq 1 ]]; then
  echo "==> Release build for: ${build_pkgs[*]}"
  (
    cd "${WS_DIR}"
    colcon build --packages-select "${build_pkgs[@]}" --cmake-args -DCMAKE_BUILD_TYPE=Release
  )
fi

if [[ ! -f "${SETUP_BASH}" ]]; then
  echo "error: setup file not found: ${SETUP_BASH}" >&2
  echo "hint: build workspace first (or use --release-build)." >&2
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

consumer_args=(
  env
  PYTHONOPTIMIZE=1
  TF2_BENCH_RUN_ID="${run_group_id}"
  TF2_BENCH_DATASET="${dataset_name}"
  ros2 run
  "${consumer_pkg}"
  "${consumer_exe}"
  "${dataset_dir}"
  "${warmup_queries}"
  "${dispatch_lag_ms}"
  "${startup_timeout_sec}"
  "${query_stamp_offset_ns}"
  --ros-args
  -p "use_sim_time:=true"
)

publisher_args=(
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
  -p "publish_clock:=true"
  -p "clock_topic:=${clock_topic}"
  -p "tick_hz:=$(as_float_literal "${publisher_tick_hz}")"
  -p "start_delay_sec:=$(as_float_literal "${publisher_start_delay_sec}")"
  -p "start_offset_sec:=$(as_float_literal "${publisher_start_offset_sec}")"
)

build_wrapped_cmd consumer_cmd "${consumer_args[@]}"
build_wrapped_cmd publisher_cmd "${publisher_args[@]}"

echo "==> run_id: ${run_group_id}"
echo "    language: ${language}"
echo "    dataset: ${dataset_name}"
echo "    output_root: ${ROOT_DIR}/bench_runs/${run_group_id}/${dataset_name}"

echo
echo "==> Starting consumer (${consumer_pkg} ${consumer_exe})"
printf "    command: "
printf "%q " "${consumer_cmd[@]}"
echo
"${consumer_cmd[@]}" &
consumer_pid=$!

if [[ ${verify_runtime} -eq 1 ]]; then
  sleep 0.1
  verify_pid "${consumer_pid}"
fi

sleep "${consumer_headstart_sec}"

echo
echo "==> Starting publisher (tfbench_player_node)"
printf "    command: "
printf "%q " "${publisher_cmd[@]}"
echo
"${publisher_cmd[@]}" &
publisher_pid=$!

if [[ ${verify_runtime} -eq 1 ]]; then
  sleep 0.1
  verify_pid "${publisher_pid}"
fi

set +e
wait "${consumer_pid}"
consumer_status=$?
set -e

if [[ -n "${publisher_pid}" ]] && kill -0 "${publisher_pid}" >/dev/null 2>&1; then
  kill -INT "${publisher_pid}" >/dev/null 2>&1 || true
  sleep 0.2
  kill -TERM "${publisher_pid}" >/dev/null 2>&1 || true
  wait "${publisher_pid}" >/dev/null 2>&1 || true
fi

consumer_pid=""
publisher_pid=""

if [[ ${consumer_status} -ne 0 ]]; then
  echo "error: consumer exited with status ${consumer_status}" >&2
  exit "${consumer_status}"
fi

echo
echo "Online run completed."
echo "Artifacts grouped at: ${ROOT_DIR}/bench_runs/${run_group_id}/${dataset_name}"
