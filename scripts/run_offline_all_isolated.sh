#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE_EOF'
Usage:
  scripts/run_offline_all_isolated.sh [options] [<dataset_dir> [warmup_queries]]
  scripts/run_offline_all_isolated.sh [options] <queries.json> <frames.json> [warmup_queries]
  scripts/run_offline_all_isolated.sh [options] --all-datasets

Options:
  --release-build        Build tf2_bench_rs/tf2_bench_cpp/tf2_bench_py in Release first
  --cpu-set LIST         Pin each benchmark process to CPUs (taskset format, e.g. 2-5 or 2,3,4,5)
  --numa-node N          Bind CPU+memory to NUMA node N (uses numactl --cpunodebind/--membind)
  --nice N               Run each benchmark with nice level N (default: 0)
  --run-id ID            Group outputs under bench_runs/<ID>/<dataset>/<runner>
  --repeat N             Repeat the full benchmark sequence N times (default: 1)
  --randomize-language-order
                         Randomize Rust/C++/Python order for each repeat
  --random-seed N        Seed for randomized language order (default: unseeded)
  --all-datasets         Auto-discover dataset subfolders in --dataset-root
                         (same behavior as omitting positional args)
  --dataset-root PATH    Root directory containing dataset subfolders
  --warmup-queries N     Warmup queries for auto-discovery mode (default: 5000)
  --no-verify            Do not print affinity/NUMA verification from /proc and taskset
  -h, --help             Show this help

Examples:
  scripts/run_offline_all_isolated.sh --cpu-set 2-5 --nice 0 "$TF2_TREE_GENERATOR_ROOT/datasets/matrix/h1_dynamic_cold" 5000
  scripts/run_offline_all_isolated.sh --cpu-set 2-5 --numa-node 0 q.json f.json 5000
  scripts/run_offline_all_isolated.sh --release-build --cpu-set 2-5 "$TF2_TREE_GENERATOR_ROOT/datasets/matrix/h1_dynamic_cold" 5000
  scripts/run_offline_all_isolated.sh --all-datasets --dataset-root "$TF2_TREE_GENERATOR_ROOT/datasets" --warmup-queries 5000
  scripts/run_offline_all_isolated.sh --run-id icra_main --repeat 5 --randomize-language-order --random-seed 42 --dataset-root "$TF2_TREE_GENERATOR_ROOT/datasets/matrix"

What it does:
  - Runs Rust/C++/Python sequentially (optionally randomized per repeat).
  - Passes identical benchmark args to all 3.
  - Applies the same scheduling/affinity constraints to each run.
  - Exports TF2_BENCH_RUN_ID and TF2_BENCH_DATASET to group artifacts under one run.
USAGE_EOF
}

DATASET_ROOT_DEFAULT=""

do_release_build=0
verify_runtime=1
cpu_set=""
numa_node=""
nice_level=0
all_datasets_mode=0
dataset_root="${DATASET_ROOT_DEFAULT}"
warmup_queries_all=5000
run_group_id=""
repeat_count=1
randomize_language_order=0
random_seed=""
base_run_group_id=""
language_order=()

while [[ $# -gt 0 ]]; do
  case "$1" in
    --release-build)
      do_release_build=1
      shift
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
    --all-datasets)
      all_datasets_mode=1
      shift
      ;;
    --dataset-root)
      dataset_root="${2:-}"
      if [[ -z "${dataset_root}" ]]; then
        echo "error: --dataset-root requires a value" >&2
        exit 2
      fi
      shift 2
      ;;
    --warmup-queries)
      warmup_queries_all="${2:-}"
      if [[ -z "${warmup_queries_all}" ]]; then
        echo "error: --warmup-queries requires a value" >&2
        exit 2
      fi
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

is_positive_int() {
  [[ "$1" =~ ^[1-9][0-9]*$ ]]
}

if [[ ${all_datasets_mode} -eq 0 && $# -lt 1 ]]; then
  # No positional args means: auto-discover all dataset folders in dataset_root.
  all_datasets_mode=1
fi
if [[ ${all_datasets_mode} -eq 1 && $# -gt 0 ]]; then
  echo "error: positional args are not used with --all-datasets" >&2
  echo "hint: use either --all-datasets (or no positional args) OR provide one dataset_dir / queries+frames." >&2
  exit 2
fi

if [[ -n "${cpu_set}" ]] && ! command -v taskset >/dev/null 2>&1; then
  echo "error: taskset not found but --cpu-set was provided" >&2
  exit 1
fi
if [[ -n "${numa_node}" ]] && ! command -v numactl >/dev/null 2>&1; then
  echo "error: numactl not found but --numa-node was provided" >&2
  exit 1
fi
if ! is_positive_int "${repeat_count}"; then
  echo "error: --repeat must be a positive integer (got: ${repeat_count})" >&2
  exit 2
fi
if [[ -n "${random_seed}" ]] && ! [[ "${random_seed}" =~ ^-?[0-9]+$ ]]; then
  echo "error: --random-seed must be an integer (got: ${random_seed})" >&2
  exit 2
fi

if [[ -z "${run_group_id}" ]]; then
  run_group_id="run_$(date +%s%N)"
fi
base_run_group_id="${run_group_id}"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
DEFAULT_TREE_GENERATOR_ROOT="${TF2_TREE_GENERATOR_ROOT:-$(cd "${ROOT_DIR}/../tf2_tree_generator" 2>/dev/null && pwd || printf '%s' "${ROOT_DIR}/../tf2_tree_generator")}"
DATASET_ROOT_DEFAULT="${DEFAULT_TREE_GENERATOR_ROOT}/datasets"
if [[ -z "${dataset_root}" ]]; then
  dataset_root="${DATASET_ROOT_DEFAULT}"
fi
WS_DIR="${ROOT_DIR}/ws"
SETUP_BASH="${WS_DIR}/install/setup.bash"

if [[ $do_release_build -eq 1 ]]; then
  echo "==> Release build for tf2_bench_rs, tf2_bench_cpp, tf2_bench_py"
  (
    cd "${WS_DIR}"
    colcon build --packages-select tf2_bench_rs tf2_bench_cpp tf2_bench_py --cmake-args -DCMAKE_BUILD_TYPE=Release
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
  else
    echo "    verify: /proc/${pid}/status unavailable"
  fi

  if command -v taskset >/dev/null 2>&1; then
    local taskset_line
    taskset_line="$(taskset -pc "${pid}" 2>/dev/null || true)"
    if [[ -n "${taskset_line}" ]]; then
      echo "    verify: ${taskset_line}"
    fi
  fi
}

run_one() {
  local pkg="$1"
  local exe="$2"
  local dataset_name="$3"
  shift 3

  local cmd=(env PYTHONOPTIMIZE=1 TF2_BENCH_RUN_ID="${run_group_id}" TF2_BENCH_DATASET="${dataset_name}" ros2 run "${pkg}" "${exe}" "$@")
  if [[ -n "${cpu_set}" ]]; then
    cmd=(taskset -c "${cpu_set}" "${cmd[@]}")
  fi
  if [[ -n "${numa_node}" ]]; then
    cmd=(numactl "--cpunodebind=${numa_node}" "--membind=${numa_node}" "${cmd[@]}")
  fi
  cmd=(nice -n "${nice_level}" "${cmd[@]}")

  echo
  echo "==> Running ${pkg} ${exe}"
  printf "    command: "
  printf "%q " "${cmd[@]}"
  echo

  "${cmd[@]}" &
  local pid=$!

  if [[ ${verify_runtime} -eq 1 ]]; then
    sleep 0.1
    verify_pid "${pid}"
  fi

  wait "${pid}"
}

infer_dataset_name_from_args() {
  local first_arg="$1"
  local second_arg="${2:-}"
  if [[ -d "${first_arg}" ]]; then
    basename "${first_arg}"
    return
  fi
  if [[ -n "${second_arg}" ]]; then
    local second_base
    second_base="$(basename "${second_arg}")"
    echo "${second_base%.json}"
    return
  fi
  echo "dataset_unknown"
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
  local -a langs=(rust cpp python)
  if [[ ${randomize_language_order} -eq 1 ]]; then
    if [[ -n "${random_seed}" ]]; then
      RANDOM=$((random_seed + repeat_idx))
    fi
    shuffle_languages_in_place langs
  fi
  printf '%s\n' "${langs[@]}"
}

run_language_one_dataset() {
  local language="$1"
  local dataset_name="$2"
  shift 2
  local -a benchmark_args=("$@")
  case "${language}" in
    rust)
      run_one tf2_bench_rs tf2_bench_offline_onepass "${dataset_name}" "${benchmark_args[@]}"
      ;;
    cpp)
      run_one tf2_bench_cpp tf2_bench_cpp_offline "${dataset_name}" "${benchmark_args[@]}"
      ;;
    python)
      run_one tf2_bench_py tf2_bench_py_offline "${dataset_name}" "${benchmark_args[@]}"
      ;;
    *)
      echo "error: unsupported language '${language}'" >&2
      exit 2
      ;;
  esac
}

run_selected_languages_one_dataset() {
  local dataset_name="$1"
  shift
  local -a benchmark_args=("$@")
  local lang
  for lang in "${language_order[@]}"; do
    run_language_one_dataset "${lang}" "${dataset_name}" "${benchmark_args[@]}"
  done
}

if [[ ${all_datasets_mode} -eq 1 ]]; then
  if [[ ! -d "${dataset_root}" ]]; then
    echo "error: dataset root does not exist: ${dataset_root}" >&2
    exit 2
  fi

  mapfile -t DATASETS_TO_RUN < <(discover_dataset_names "${dataset_root}")
  if [[ ${#DATASETS_TO_RUN[@]} -eq 0 ]]; then
    echo "error: no valid dataset directories found under: ${dataset_root}" >&2
    echo "hint: expected each dataset folder to contain '<name>.json' and '<name>_queries.json'." >&2
    exit 2
  fi

  echo "==> auto-datasets mode enabled"
  echo "    dataset_root: ${dataset_root}"
  echo "    warmup_queries: ${warmup_queries_all}"
  echo "    datasets: ${DATASETS_TO_RUN[*]}"
fi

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
  echo "    language_order: ${language_order[*]}"
  echo "    output_root: ${ROOT_DIR}/bench_runs/${run_group_id}"

  if [[ ${all_datasets_mode} -eq 1 ]]; then
    for ds_name in "${DATASETS_TO_RUN[@]}"; do
      ds_dir="${dataset_root}/${ds_name}"
      if [[ ! -d "${ds_dir}" ]]; then
        echo "error: dataset directory not found: ${ds_dir}" >&2
        exit 1
      fi
      echo
      echo "==== Dataset: ${ds_name} ===="
      run_selected_languages_one_dataset "${ds_name}" "${ds_dir}" "${warmup_queries_all}"
    done
  else
    dataset_name="$(infer_dataset_name_from_args "$1" "${2:-}")"
    run_selected_languages_one_dataset "${dataset_name}" "$@"
  fi
done

echo
echo "All isolated offline runs completed."
if [[ ${repeat_count} -gt 1 ]]; then
  echo "Artifacts grouped under: ${ROOT_DIR}/bench_runs/${base_run_group_id}_<repeat_index>"
else
  echo "Artifacts grouped at: ${ROOT_DIR}/bench_runs/${run_group_id}"
fi
