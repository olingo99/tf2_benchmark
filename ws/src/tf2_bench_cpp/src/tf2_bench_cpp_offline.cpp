#include <builtin_interfaces/msg/time.hpp>
#include <geometry_msgs/msg/transform_stamped.hpp>
#include <nlohmann/json.hpp>
#include <tf2/buffer_core.h>
#include <tf2/exceptions.hpp>
#include <tf2/time.hpp>

#include <algorithm>
#include <chrono>
#include <cmath>
#include <cstdlib>
#include <cstring>
#include <cstdint>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <optional>
#include <sstream>
#include <unistd.h>
#include <string>
#include <stdexcept>
#include <vector>
#include <tuple>
#include <map>

using json = nlohmann::json;

struct QuerySpec
{
  std::string target;
  std::string source;
  int64_t stamp_ns;
};

struct ProcMemStatusKb
{
  std::optional<uint64_t> vm_rss_kb;
  std::optional<uint64_t> vm_hwm_kb;
  std::optional<uint64_t> vm_size_kb;
};

struct LatencySummary
{
  uint64_t count{0};
  std::optional<uint64_t> min_ns;
  std::optional<uint64_t> max_ns;
  std::optional<double> mean_ns;
  std::optional<double> stddev_ns;
  std::optional<uint64_t> p50_ns;
  std::optional<uint64_t> p95_ns;
  std::optional<uint64_t> p99_ns;
};

static json read_json_file(const std::string & path)
{
  std::ifstream in(path);
  if (!in.is_open()) {
    throw std::runtime_error("failed to open json file: " + path);
  }
  json j;
  in >> j;
  return j;
}

static std::string require_string(const json & j, const char * key)
{
  if (!j.contains(key) || !j.at(key).is_string()) {
    throw std::runtime_error(std::string("missing/invalid string key: ") + key);
  }
  return j.at(key).get<std::string>();
}

static int64_t require_i64(const json & j, const char * key)
{
  if (!j.contains(key) || !j.at(key).is_number_integer()) {
    throw std::runtime_error(std::string("missing/invalid integer key: ") + key);
  }
  return j.at(key).get<int64_t>();
}

static geometry_msgs::msg::TransformStamped tf_from_json(
  const json & j, int64_t stamp_ns)
{
  geometry_msgs::msg::TransformStamped tf;
  tf.header.frame_id = require_string(j, "parent");
  tf.child_frame_id = require_string(j, "child");

  if (!j.contains("translation") || !j.at("translation").is_array() ||
    j.at("translation").size() != 3)
  {
    throw std::runtime_error("missing/invalid translation");
  }
  if (!j.contains("rotation_xyzw") || !j.at("rotation_xyzw").is_array() ||
    j.at("rotation_xyzw").size() != 4)
  {
    throw std::runtime_error("missing/invalid rotation_xyzw");
  }

  tf.transform.translation.x = j.at("translation").at(0).get<double>();
  tf.transform.translation.y = j.at("translation").at(1).get<double>();
  tf.transform.translation.z = j.at("translation").at(2).get<double>();

  tf.transform.rotation.x = j.at("rotation_xyzw").at(0).get<double>();
  tf.transform.rotation.y = j.at("rotation_xyzw").at(1).get<double>();
  tf.transform.rotation.z = j.at("rotation_xyzw").at(2).get<double>();
  tf.transform.rotation.w = j.at("rotation_xyzw").at(3).get<double>();

  const int64_t sec_i64 = stamp_ns / 1'000'000'000LL;
  const int64_t nsec_i64 = stamp_ns % 1'000'000'000LL;
  tf.header.stamp.sec = static_cast<int32_t>(sec_i64);
  tf.header.stamp.nanosec = static_cast<uint32_t>(nsec_i64 < 0 ? 0 : nsec_i64);

  return tf;
}

static tf2::TimePoint lookup_time_from_ns(int64_t stamp_ns)
{
  if (stamp_ns <= 0) {
    return tf2::TimePointZero;
  }
  return tf2::TimePoint(tf2::Duration(stamp_ns));
}

static std::optional<uint64_t> parse_kb_value(const std::string & line, const std::string & key)
{
  if (line.rfind(key, 0) != 0) {
    return std::nullopt;
  }
  std::string rest = line.substr(key.size());
  std::stringstream ss(rest);
  uint64_t v{0};
  ss >> v;
  if (ss.fail()) {
    return std::nullopt;
  }
  return v;
}

static ProcMemStatusKb read_proc_self_status_kb()
{
  ProcMemStatusKb out;
  std::ifstream in("/proc/self/status");
  if (!in.is_open()) {
    return out;
  }

  std::string line;
  while (std::getline(in, line)) {
    if (!out.vm_rss_kb) {
      out.vm_rss_kb = parse_kb_value(line, "VmRSS:");
    }
    if (!out.vm_hwm_kb) {
      out.vm_hwm_kb = parse_kb_value(line, "VmHWM:");
    }
    if (!out.vm_size_kb) {
      out.vm_size_kb = parse_kb_value(line, "VmSize:");
    }
  }
  return out;
}

static std::optional<uint64_t> percentile_nearest_rank(const std::vector<uint64_t> & sorted, double p)
{
  if (sorted.empty()) {
    return std::nullopt;
  }
  p = std::clamp(p, 0.0, 1.0);
  if (p <= 0.0) {
    return sorted.front();
  }
  if (p >= 1.0) {
    return sorted.back();
  }
  const double n = static_cast<double>(sorted.size());
  const auto rank = static_cast<size_t>(std::ceil(p * n));
  const auto idx = std::min(sorted.size() - 1, rank > 0 ? rank - 1 : 0);
  return sorted[idx];
}

static LatencySummary summarize_latencies_ns(std::vector<uint64_t> samples)
{
  LatencySummary s;
  if (samples.empty()) {
    return s;
  }

  std::sort(samples.begin(), samples.end());
  s.count = samples.size();
  s.min_ns = samples.front();
  s.max_ns = samples.back();

  double sum = 0.0;
  for (auto v : samples) {
    sum += static_cast<double>(v);
  }
  const double mean = sum / static_cast<double>(samples.size());
  double var = 0.0;
  for (auto v : samples) {
    const double d = static_cast<double>(v) - mean;
    var += d * d;
  }
  var /= static_cast<double>(samples.size());

  s.mean_ns = mean;
  s.stddev_ns = std::sqrt(var);
  s.p50_ns = percentile_nearest_rank(samples, 0.50);
  s.p95_ns = percentile_nearest_rank(samples, 0.95);
  s.p99_ns = percentile_nearest_rank(samples, 0.99);
  return s;
}

static json opt_u64(const std::optional<uint64_t> & v)
{
  return v ? json(*v) : json(nullptr);
}

static json opt_f64(const std::optional<double> & v)
{
  return v ? json(*v) : json(nullptr);
}

static std::optional<int64_t> rss_delta_kb(const std::optional<uint64_t> & before, const std::optional<uint64_t> & after)
{
  if (!before || !after) {
    return std::nullopt;
  }
  return static_cast<int64_t>(*after) - static_cast<int64_t>(*before);
}

static json mem_stage_json(const ProcMemStatusKb & mem)
{
  return json{
    {"vm_rss_kb", opt_u64(mem.vm_rss_kb)},
    {"vm_hwm_kb", opt_u64(mem.vm_hwm_kb)},
    {"vm_size_kb", opt_u64(mem.vm_size_kb)}
  };
}

static std::pair<std::string, std::string> resolve_paths_from_dataset_dir(
  const std::filesystem::path & dataset_dir)
{
  const std::string dataset_name = dataset_dir.filename().string();
  const std::filesystem::path frame_path = dataset_dir / (dataset_name + ".json");
  const std::filesystem::path queries_querries = dataset_dir / (dataset_name + "_querries.json");
  const std::filesystem::path queries_queries = dataset_dir / (dataset_name + "_queries.json");
  const std::filesystem::path query_path = std::filesystem::exists(queries_querries) ?
    queries_querries : queries_queries;

  return {query_path.string(), frame_path.string()};
}

static std::tuple<std::string, std::string, size_t> parse_cli_args(int argc, char ** argv)
{
  if (argc <= 1) {
    throw std::runtime_error(
      "usage: expected <dataset_dir> [warmup_queries] or <queries.json> <frames.json> [warmup_queries]");
  }

  const std::filesystem::path first(argv[1]);
  if (std::filesystem::is_directory(first)) {
    auto [queries_path, frames_path] = resolve_paths_from_dataset_dir(first);
    const size_t warmup_queries = (argc > 2) ? static_cast<size_t>(std::stoull(argv[2])) : 5000ULL;
    return {queries_path, frames_path, warmup_queries};
  }

  if (argc <= 2) {
    throw std::runtime_error("expected <frames.json> after <queries.json>");
  }

  const std::string queries_path = argv[1];
  const std::string frames_path = argv[2];
  const size_t warmup_queries = (argc > 3) ? static_cast<size_t>(std::stoull(argv[3])) : 5000ULL;
  return {queries_path, frames_path, warmup_queries};
}

static std::string infer_dataset_name(const std::string & frames_path)
{
  return std::filesystem::path(frames_path).stem().string();
}

static void print_optimization_check()
{
#if defined(__OPTIMIZE__)
  const bool optimized = true;
#else
  const bool optimized = false;
#endif
#ifdef NDEBUG
  const bool ndebug = true;
#else
  const bool ndebug = false;
#endif
  std::cout << "optimization_check: optimized=" << (optimized ? "true" : "false")
            << " ndebug=" << (ndebug ? "true" : "false") << std::endl;
  if (!optimized) {
    std::cout << "optimization_warning: C++ binary appears non-optimized; build with -DCMAKE_BUILD_TYPE=Release" << std::endl;
  }
}

static std::string classify_lookup_exception(const tf2::TransformException & e)
{
  if (dynamic_cast<const tf2::LookupException *>(&e)) {
    return "LookupException";
  }
  if (dynamic_cast<const tf2::ConnectivityException *>(&e)) {
    return "ConnectivityException";
  }
  if (dynamic_cast<const tf2::ExtrapolationException *>(&e)) {
    return "ExtrapolationException";
  }
  if (dynamic_cast<const tf2::InvalidArgumentException *>(&e)) {
    return "InvalidArgumentException";
  }
  if (dynamic_cast<const tf2::TimeoutException *>(&e)) {
    return "TimeoutException";
  }
  return "TransformException";
}

static std::string write_latency_samples_csv(
  const std::filesystem::path & run_dir,
  const std::vector<uint64_t> & samples)
{
  const std::string file_name = "latency_samples_success_ns.csv";
  const std::filesystem::path out_path = run_dir / file_name;
  std::ofstream out(out_path);
  if (!out.is_open()) {
    throw std::runtime_error("failed to open latency sample output: " + out_path.string());
  }
  out << "seq,latency_ns\n";
  for (size_t i = 0; i < samples.size(); ++i) {
    out << i << "," << samples[i] << "\n";
  }
  return file_name;
}

static std::filesystem::path create_run_dir_with_dataset(
  const std::string & bench_name,
  const std::string & dataset_name)
{
  const char * run_id = std::getenv("TF2_BENCH_RUN_ID");
  if (run_id && std::strlen(run_id) > 0) {
    std::filesystem::path dir = std::filesystem::path("bench_runs") / run_id / dataset_name / bench_name;
    std::filesystem::create_directories(dir);
    return dir;
  }

  const auto now_ns = std::chrono::duration_cast<std::chrono::nanoseconds>(
    std::chrono::system_clock::now().time_since_epoch()).count();
  const auto pid = static_cast<uint64_t>(::getpid());

  std::filesystem::path dir = std::filesystem::path("bench_runs") /
    (std::string("run_") + std::to_string(now_ns) + "_" + std::to_string(pid)) /
    dataset_name /
    bench_name;
  std::filesystem::create_directories(dir);
  return dir;
}

int main(int argc, char ** argv)
{
  try {
    auto [queries_path, frames_path, warmup_queries] = parse_cli_args(argc, argv);
    const std::string dataset_name = infer_dataset_name(frames_path);
    print_optimization_check();
    const ProcMemStatusKb mem_startup = read_proc_self_status_kb();

    const json query_file = read_json_file(queries_path);
    const json frame_file = read_json_file(frames_path);

    if (!query_file.contains("queries") || !query_file.at("queries").is_array()) {
      throw std::runtime_error("query file missing 'queries' array");
    }

    std::vector<QuerySpec> queries;
    queries.reserve(query_file.at("queries").size());
    for (const auto & q : query_file.at("queries")) {
      QuerySpec spec;
      spec.target = require_string(q, "target_frame");
      spec.source = require_string(q, "source_frame");
      spec.stamp_ns = require_i64(q, "stamp_ns");
      queries.push_back(std::move(spec));
    }
    if (queries.empty()) {
      throw std::runtime_error("query file contains zero queries");
    }
    const ProcMemStatusKb mem_after_load = read_proc_self_status_kb();

    const int64_t timing_start_ns = require_i64(frame_file.at("timing"), "start_ns");

    tf2::BufferCore buffer(tf2::durationFromSec(60.0));
    size_t static_count = 0;
    size_t dynamic_count = 0;

    if (frame_file.contains("static_transforms") && frame_file.at("static_transforms").is_array()) {
      for (const auto & st : frame_file.at("static_transforms")) {
        auto tf = tf_from_json(st, timing_start_ns);
        if (!buffer.setTransform(tf, "offline_preload", true)) {
          throw std::runtime_error("setTransform failed for static transform");
        }
        static_count++;
      }
    }

    if (frame_file.contains("dynamic_transforms") && frame_file.at("dynamic_transforms").is_array()) {
      for (const auto & dt : frame_file.at("dynamic_transforms")) {
        const int64_t stamp_ns = require_i64(dt, "stamp_ns");
        auto tf = tf_from_json(dt, stamp_ns);
        if (!buffer.setTransform(tf, "offline_preload", false)) {
          throw std::runtime_error("setTransform failed for dynamic transform");
        }
        dynamic_count++;
      }
    }
    const ProcMemStatusKb mem_after_preload = read_proc_self_status_kb();

    std::cout << "offline one-pass (cpp): preloaded " << static_count << " static + " <<
      dynamic_count << " dynamic transforms, running " << queries.size() << " timed queries" << std::endl;

    const auto warmup_start = std::chrono::steady_clock::now();
    for (size_t i = 0; i < warmup_queries; ++i) {
      const auto & q = queries[i % queries.size()];
      try {
        (void)buffer.lookupTransform(q.target, q.source, lookup_time_from_ns(q.stamp_ns));
      } catch (const tf2::TransformException &) {
      }
    }
    const auto warmup_elapsed = std::chrono::steady_clock::now() - warmup_start;
    const ProcMemStatusKb mem_after_warmup = read_proc_self_status_kb();

    uint64_t success = 0;
    uint64_t errors = 0;
    std::map<std::string, uint64_t> error_counts;
    std::vector<uint64_t> success_latencies_ns;
    success_latencies_ns.reserve(queries.size());

    const auto timed_start = std::chrono::steady_clock::now();
    for (const auto & q : queries) {
      const auto t0 = std::chrono::steady_clock::now();
      bool ok = true;
      try {
        (void)buffer.lookupTransform(q.target, q.source, lookup_time_from_ns(q.stamp_ns));
      } catch (const tf2::TransformException & e) {
        ok = false;
        error_counts[classify_lookup_exception(e)]++;
      }
      const auto dt = std::chrono::duration_cast<std::chrono::nanoseconds>(
        std::chrono::steady_clock::now() - t0).count();
      if (ok) {
        success++;
        success_latencies_ns.push_back(static_cast<uint64_t>(dt));
      } else {
        errors++;
      }
    }
    const auto timed_elapsed = std::chrono::steady_clock::now() - timed_start;

    const ProcMemStatusKb mem_after_timed = read_proc_self_status_kb();

    const uint64_t attempts = queries.size();
    const double elapsed_s = std::chrono::duration<double>(timed_elapsed).count();
    const double attempts_qps = elapsed_s > 0.0 ? static_cast<double>(attempts) / elapsed_s : 0.0;
    const double success_qps = elapsed_s > 0.0 ? static_cast<double>(success) / elapsed_s : 0.0;

    const LatencySummary latency = summarize_latencies_ns(success_latencies_ns);

    std::cout << "=== offline_onepass summary ===" << std::endl;
    std::cout << "implementation: tf2_cpp" << std::endl;
    std::cout << "dataset_name: " << dataset_name << std::endl;
    std::cout << "attempts: " << attempts << std::endl;
    std::cout << "successes: " << success << std::endl;
    std::cout << "errors: " << errors << std::endl;
    std::cout << "elapsed_s: " << elapsed_s << std::endl;
    std::cout << "attempts_qps: " << attempts_qps << std::endl;
    std::cout << "success_qps: " << success_qps << std::endl;
    if (!error_counts.empty()) {
      std::cout << "error_counts_by_type:" << std::endl;
      for (const auto & kv : error_counts) {
        std::cout << "  " << kv.first << ": " << kv.second << std::endl;
      }
    }
    {
      const auto load_delta = rss_delta_kb(mem_startup.vm_rss_kb, mem_after_load.vm_rss_kb);
      const auto preload_delta = rss_delta_kb(mem_after_load.vm_rss_kb, mem_after_preload.vm_rss_kb);
      const auto timed_delta = rss_delta_kb(mem_after_preload.vm_rss_kb, mem_after_timed.vm_rss_kb);
      std::cout << "memory_rss_deltas_kb: load=" << (load_delta ? std::to_string(*load_delta) : "n/a")
                << " preload=" << (preload_delta ? std::to_string(*preload_delta) : "n/a")
                << " timed=" << (timed_delta ? std::to_string(*timed_delta) : "n/a") << std::endl;
    }
    if (latency.p50_ns) {
      std::cout << "p50_us: " << (static_cast<double>(*latency.p50_ns) / 1000.0) << std::endl;
    }
    if (latency.p95_ns) {
      std::cout << "p95_us: " << (static_cast<double>(*latency.p95_ns) / 1000.0) << std::endl;
    }
    if (latency.p99_ns) {
      std::cout << "p99_us: " << (static_cast<double>(*latency.p99_ns) / 1000.0) << std::endl;
    }
    if (latency.mean_ns) {
      std::cout << "mean_us: " << (*latency.mean_ns / 1000.0) << std::endl;
    }
    if (latency.stddev_ns) {
      std::cout << "stddev_us: " << (*latency.stddev_ns / 1000.0) << std::endl;
    }

    std::filesystem::path run_dir = create_run_dir_with_dataset("tf2_bench_cpp_offline", dataset_name);

    std::filesystem::copy_file(
      queries_path,
      run_dir / (std::string("queries__") + std::filesystem::path(queries_path).filename().string()),
      std::filesystem::copy_options::overwrite_existing);
    std::filesystem::copy_file(
      frames_path,
      run_dir / (std::string("frames__") + std::filesystem::path(frames_path).filename().string()),
      std::filesystem::copy_options::overwrite_existing);

    const std::string latency_samples_file = write_latency_samples_csv(run_dir, success_latencies_ns);

    const std::optional<int64_t> delta_rss_kb = rss_delta_kb(mem_after_warmup.vm_rss_kb, mem_after_timed.vm_rss_kb);
    const std::optional<int64_t> load_rss_delta_kb = rss_delta_kb(mem_startup.vm_rss_kb, mem_after_load.vm_rss_kb);
    const std::optional<int64_t> preload_rss_delta_kb = rss_delta_kb(mem_after_load.vm_rss_kb, mem_after_preload.vm_rss_kb);
    const std::optional<int64_t> warmup_rss_delta_kb = rss_delta_kb(mem_after_preload.vm_rss_kb, mem_after_warmup.vm_rss_kb);
    const std::optional<int64_t> timed_rss_delta_kb = rss_delta_kb(mem_after_warmup.vm_rss_kb, mem_after_timed.vm_rss_kb);
    const std::optional<int64_t> total_rss_delta_kb = rss_delta_kb(mem_startup.vm_rss_kb, mem_after_timed.vm_rss_kb);

    json result = {
      {"schema_version", "tf2_bench_result_v1"},
      {"benchmark", {
         {"name", "offline_onepass"},
         {"mode", "offline"},
         {"timing_scope", "lookup_only"},
         {"latency_sample", "success_only"}
       }
      },
      {"implementation", {
         {"name", "tf2_cpp"},
         {"language", "cpp"}
       }
      },
      {"inputs", {
         {"dataset_name", dataset_name},
         {"queries_path", queries_path},
         {"frames_path", frames_path},
         {"query_file_version", query_file.value("version", "")},
         {"frame_file_version", frame_file.value("version", "")},
         {"query_count", queries.size()},
         {"frame_count", frame_file.contains("frames") ? frame_file.at("frames").size() : 0},
         {"query_window", query_file.contains("query_window") ? query_file.at("query_window") : json(nullptr)}
       }
      },
      {"workload_timing", {
         {"start_ns", query_file.at("timing").value("start_ns", 0LL)},
         {"duration_ns", query_file.at("timing").value("duration_ns", 0LL)},
         {"end_ns_exclusive", query_file.at("timing").value("end_ns_exclusive", 0LL)}
       }
      },
      {"preload", {
         {"static_transform_count", static_count},
         {"dynamic_transform_count", dynamic_count},
         {"total_transform_count", static_count + dynamic_count}
       }
      },
      {"warmup", {
         {"warmup_queries", warmup_queries},
         {"warmup_elapsed_ns", static_cast<uint64_t>(std::chrono::duration_cast<std::chrono::nanoseconds>(warmup_elapsed).count())}
       }
      },
      {"lookup", {
         {"attempts", attempts},
         {"successes", success},
         {"errors", errors},
         {"error_counts", error_counts},
         {"attempts_qps", attempts_qps},
         {"success_qps", success_qps},
         {"timed_elapsed_ns", static_cast<uint64_t>(std::chrono::duration_cast<std::chrono::nanoseconds>(timed_elapsed).count())},
         {"timed_elapsed_s", elapsed_s},
         {"latency_ns", {
            {"count", latency.count},
            {"min", opt_u64(latency.min_ns)},
            {"max", opt_u64(latency.max_ns)},
            {"mean", opt_f64(latency.mean_ns)},
            {"stddev", opt_f64(latency.stddev_ns)},
            {"p50", opt_u64(latency.p50_ns)},
            {"p95", opt_u64(latency.p95_ns)},
            {"p99", opt_u64(latency.p99_ns)}
          }
         },
         {"latency_samples", {
            {"stored", true},
            {"scope", "success_only"},
            {"unit", "ns"},
            {"format", "csv"},
            {"path", latency_samples_file}
          }
         }
       }
      },
      {"memory_kb", {
         {"before", {
            {"vm_rss_kb", opt_u64(mem_after_warmup.vm_rss_kb)},
            {"vm_hwm_kb", opt_u64(mem_after_warmup.vm_hwm_kb)},
            {"vm_size_kb", opt_u64(mem_after_warmup.vm_size_kb)}
          }
         },
         {"after", {
            {"vm_rss_kb", opt_u64(mem_after_timed.vm_rss_kb)},
            {"vm_hwm_kb", opt_u64(mem_after_timed.vm_hwm_kb)},
            {"vm_size_kb", opt_u64(mem_after_timed.vm_size_kb)}
          }
         },
         {"delta_rss_kb", delta_rss_kb ? json(*delta_rss_kb) : json(nullptr)},
         {"peak_rss_kb", opt_u64(mem_after_timed.vm_hwm_kb)},
         {"stages", {
            {"startup", mem_stage_json(mem_startup)},
            {"after_load", mem_stage_json(mem_after_load)},
            {"after_preload", mem_stage_json(mem_after_preload)},
            {"after_warmup", mem_stage_json(mem_after_warmup)},
            {"after_timed", mem_stage_json(mem_after_timed)}
          }
         },
         {"derived_deltas_kb", {
            {"load_rss_delta_kb", load_rss_delta_kb ? json(*load_rss_delta_kb) : json(nullptr)},
            {"preload_rss_delta_kb", preload_rss_delta_kb ? json(*preload_rss_delta_kb) : json(nullptr)},
            {"warmup_rss_delta_kb", warmup_rss_delta_kb ? json(*warmup_rss_delta_kb) : json(nullptr)},
            {"timed_rss_delta_kb", timed_rss_delta_kb ? json(*timed_rss_delta_kb) : json(nullptr)},
            {"total_rss_delta_kb", total_rss_delta_kb ? json(*total_rss_delta_kb) : json(nullptr)}
          }
         }
       }
      },
      {"cpu", {
         {"measured", false},
         {"note", "CPU counters not collected in this runner"}
       }
      }
    };

    const std::filesystem::path result_path = run_dir / "result.json";
    {
      std::ofstream out(result_path);
      out << result.dump(2) << std::endl;
    }

    std::cout << "saved benchmark artifacts to " << run_dir << std::endl;
    return 0;
  } catch (const std::exception & e) {
    std::cerr << "tf2_bench_cpp_offline error: " << e.what() << std::endl;
    return 1;
  }
}
