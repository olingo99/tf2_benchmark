#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE_EOF'
Usage:
  scripts/run_online_all_isolated.sh [options] [dataset_name ...]

If no dataset names are provided, datasets are auto-discovered under --dataset-root.

Options:
  --release-build                Build benchmark + player packages in Release first
  --run-id ID                    Group outputs under bench_runs/<ID>/<dataset>/<runner>
  --repeat N                     Repeat the full benchmark sequence N times (default: 1)
  --randomize-language-order     Randomize language order for each repeat
  --random-seed N                Seed for randomized language order (default: unseeded)
  --dataset-root PATH            Root directory containing dataset subfolders
  --languages CSV                Comma-separated list from: rust,cpp,python (default: rust,cpp,python)
  --cpu-set LIST                 Pin processes (taskset format)
  --numa-node N                  Bind CPU+memory to NUMA node N
  --nice N                       Nice level (default: 0)
  --warmup-queries N             Warmup queries for consumers (default: 0)
  --dispatch-lag-ms MS           Query dispatch lag (default: 6.0)
  --startup-timeout-sec S        Consumer startup timeout (default: 20.0)
  --query-stamp-offset-ns NS     Added to query stamps (default: 0)
  --consumer-headstart-sec S     Delay between consumer and publisher launch (default: 2.0)
  --publisher-start-delay-sec S  tfbench_player start_delay_sec (default: 0.5)
  --publisher-tick-hz HZ         tfbench_player tick_hz (default: 500)
  --publisher-start-offset-sec S tfbench_player start_offset_sec (default: 0.0)
  --clock-topic TOPIC            Clock topic (default: /clock)
  --no-verify                    Disable runtime CPU/NUMA verification in child script
  -h, --help                     Show this help
USAGE_EOF
}

DATASET_ROOT_DEFAULT=""

do_release_build=0
run_group_id=""
base_run_group_id=""
dataset_root="${DATASET_ROOT_DEFAULT}"
languages_csv="rust,cpp,python"
repeat_count=1
randomize_language_order=0
random_seed=""
language_order=()

cpu_set=""
numa_node=""
nice_level=0
verify_runtime=1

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
    --run-id)
      run_group_id="${2:-}"
      if [[ -z "${run_group_id}" ]]; then
        echo "error: --run-id requires a value" >&2
        exit 2
      fi
      shift 2
      ;;
    --repeat)
      repeat_count="${2:-}"
      if [[ -z "${repeat_count}" ]]; then
        echo "error: --repeat requires a value" >&2
        exit 2
      fi
      shift 2
      ;;
    --randomize-language-order)
      randomize_language_order=1
      shift
      ;;
    --random-seed)
      random_seed="${2:-}"
      if [[ -z "${random_seed}" ]]; then
        echo "error: --random-seed requires a value" >&2
        exit 2
      fi
      shift 2
      ;;
    --dataset-root)
      dataset_root="${2:-}"
      shift 2
      ;;
    --languages)
      languages_csv="${2:-}"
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

is_positive_int() {
  [[ "$1" =~ ^[1-9][0-9]*$ ]]
}

if ! is_positive_int "${repeat_count}"; then
  echo "error: --repeat must be a positive integer (got: ${repeat_count})" >&2
  exit 2
fi
if [[ -n "${random_seed}" ]] && ! [[ "${random_seed}" =~ ^-?[0-9]+$ ]]; then
  echo "error: --random-seed must be an integer (got: ${random_seed})" >&2
  exit 2
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
DEFAULT_TREE_GENERATOR_ROOT="${TF2_TREE_GENERATOR_ROOT:-$(cd "${ROOT_DIR}/../tf2_tree_generator" 2>/dev/null && pwd || printf '%s' "${ROOT_DIR}/../tf2_tree_generator")}"
DATASET_ROOT_DEFAULT="${DEFAULT_TREE_GENERATOR_ROOT}/datasets"
if [[ -z "${dataset_root}" ]]; then
  dataset_root="${DATASET_ROOT_DEFAULT}"
fi
WS_DIR="${ROOT_DIR}/ws"
SETUP_BASH="${WS_DIR}/install/setup.bash"
SINGLE_RUNNER="${SCRIPT_DIR}/run_online_one_isolated.sh"

if [[ ! -x "${SINGLE_RUNNER}" ]]; then
  echo "error: missing executable helper script: ${SINGLE_RUNNER}" >&2
  exit 1
fi

if [[ ${do_release_build} -eq 1 ]]; then
  echo "==> Release build for tfbench_player + all benchmark packages"
  (
    cd "${WS_DIR}"
    colcon build --packages-select tfbench_player tf2_bench_rs tf2_bench_cpp tf2_bench_py --cmake-args -DCMAKE_BUILD_TYPE=Release
  )
fi

if [[ ! -f "${SETUP_BASH}" ]]; then
  echo "error: setup file not found: ${SETUP_BASH}" >&2
  echo "hint: build workspace first (or use --release-build)." >&2
  exit 1
fi

if [[ -z "${run_group_id}" ]]; then
  run_group_id="run_$(date +%s%N)"
fi
base_run_group_id="${run_group_id}"

IFS=',' read -r -a languages <<< "${languages_csv}"
if [[ ${#languages[@]} -eq 0 ]]; then
  echo "error: --languages resolved to empty list" >&2
  exit 2
fi

for lang in "${languages[@]}"; do
  case "${lang}" in
    rust|cpp|python) ;;
    *)
      echo "error: invalid language '${lang}' in --languages (allowed: rust,cpp,python)" >&2
      exit 2
      ;;
  esac
done

shuffle_languages_in_place() {
  local -n arr_ref=$1
  local i j tmp
  for ((i=${#arr_ref[@]} - 1; i > 0; i--)); do
    j=$((RANDOM % (i + 1)))
    tmp="${arr_ref[i]}"
    arr_ref[i]="${arr_ref[j]}"
    arr_ref[j]="${tmp}"
  done
}

select_language_order() {
  local repeat_idx="$1"
  local -a ordered=("${languages[@]}")
  if [[ ${randomize_language_order} -eq 1 ]]; then
    if [[ -n "${random_seed}" ]]; then
      RANDOM=$((random_seed + repeat_idx))
    fi
    shuffle_languages_in_place ordered
  fi
  printf '%s\n' "${ordered[@]}"
}

discover_dataset_names() {
  local root="$1"
  local ds
  while IFS= read -r ds; do
    local frames_json="${root}/${ds}/${ds}.json"
    local queries_json="${root}/${ds}/${ds}_queries.json"
    if [[ -f "${frames_json}" && -f "${queries_json}" ]]; then
      echo "${ds}"
    fi
  done < <(find "${root}" -mindepth 1 -maxdepth 1 -type d -printf '%f\n' | sort)
}

if [[ $# -gt 0 ]]; then
  datasets=("$@")
else
  if [[ ! -d "${dataset_root}" ]]; then
    echo "error: dataset root does not exist: ${dataset_root}" >&2
    exit 2
  fi
  mapfile -t datasets < <(discover_dataset_names "${dataset_root}")
fi

if [[ ${#datasets[@]} -eq 0 ]]; then
  echo "error: no valid dataset directories found under: ${dataset_root}" >&2
  echo "hint: expected each dataset folder to contain '<name>.json' and '<name>_queries.json'." >&2
  exit 2
fi

echo "==> base_run_id: ${base_run_group_id}"
echo "    repeats: ${repeat_count}"
echo "    dataset_root: ${dataset_root}"
echo "    languages: ${languages[*]}"
echo "    datasets: ${datasets[*]}"

for ((repeat_idx = 1; repeat_idx <= repeat_count; repeat_idx++)); do
  if [[ ${repeat_count} -gt 1 ]]; then
    run_group_id="${base_run_group_id}_${repeat_idx}"
  else
    run_group_id="${base_run_group_id}"
  fi

  mapfile -t language_order < <(select_language_order "${repeat_idx}")
  if [[ ${#language_order[@]} -eq 0 ]]; then
    echo "error: failed to select language order" >&2
    exit 1
  fi

  echo
  echo "==> Repeat ${repeat_idx}/${repeat_count}"
  echo "    run_id: ${run_group_id}"
  echo "    output_root: ${ROOT_DIR}/bench_runs/${run_group_id}"
  echo "    language_order: ${language_order[*]}"

  for ds in "${datasets[@]}"; do
    dataset_dir="${dataset_root}/${ds}"
    if [[ ! -d "${dataset_dir}" ]]; then
      echo "error: dataset directory not found: ${dataset_dir}" >&2
      exit 1
    fi

    echo
    echo "==== Dataset: ${ds} ===="
    for lang in "${language_order[@]}"; do
      echo
      echo "---- Language: ${lang} ----"
      cmd=(
        "${SINGLE_RUNNER}"
        --language "${lang}"
        --run-id "${run_group_id}"
        --warmup-queries "${warmup_queries}"
        --dispatch-lag-ms "${dispatch_lag_ms}"
        --startup-timeout-sec "${startup_timeout_sec}"
        --query-stamp-offset-ns "${query_stamp_offset_ns}"
        --consumer-headstart-sec "${consumer_headstart_sec}"
        --publisher-start-delay-sec "${publisher_start_delay_sec}"
        --publisher-tick-hz "${publisher_tick_hz}"
        --publisher-start-offset-sec "${publisher_start_offset_sec}"
        --clock-topic "${clock_topic}"
      )

      if [[ -n "${cpu_set}" ]]; then
        cmd+=(--cpu-set "${cpu_set}")
      fi
      if [[ -n "${numa_node}" ]]; then
        cmd+=(--numa-node "${numa_node}")
      fi
      cmd+=(--nice "${nice_level}")
      if [[ ${verify_runtime} -eq 0 ]]; then
        cmd+=(--no-verify)
      fi

      cmd+=("${dataset_dir}")

      printf "    command: "
      printf "%q " "${cmd[@]}"
      echo
      "${cmd[@]}"
    done
  done
done

echo
echo "All online runs completed."
if [[ ${repeat_count} -gt 1 ]]; then
  echo "Artifacts grouped under: ${ROOT_DIR}/bench_runs/${base_run_group_id}_<repeat_index>"
else
  echo "Artifacts grouped at: ${ROOT_DIR}/bench_runs/${run_group_id}"
fi
