#include <geometry_msgs/msg/transform_stamped.hpp>
#include <nlohmann/json.hpp>
#include <tf2/buffer_core.h>
#include <tf2/exceptions.hpp>
#include <tf2/time.hpp>

#include <algorithm>
#include <chrono>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <map>
#include <optional>
#include <sstream>
#include <stdexcept>
#include <string>
#include <tuple>
#include <unistd.h>
#include <vector>

using json = nlohmann::json;

struct QuerySpec
{
  uint64_t seq;
  std::string target;
  std::string source;
  int64_t stamp_ns;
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

static geometry_msgs::msg::TransformStamped tf_from_json(const json & j, int64_t stamp_ns)
{
  geometry_msgs::msg::TransformStamped tf;
  tf.header.frame_id = require_string(j, "parent");
  tf.child_frame_id = require_string(j, "child");

  if (!j.contains("translation") || !j.at("translation").is_array() || j.at("translation").size() != 3) {
    throw std::runtime_error("missing/invalid translation");
  }
  if (!j.contains("rotation_xyzw") || !j.at("rotation_xyzw").is_array() || j.at("rotation_xyzw").size() != 4) {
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

static std::pair<std::string, std::string> resolve_paths_from_dataset_dir(const std::filesystem::path & dataset_dir)
{
  const std::string dataset_name = dataset_dir.filename().string();
  const std::filesystem::path frame_path = dataset_dir / (dataset_name + ".json");
  const std::filesystem::path queries_querries = dataset_dir / (dataset_name + "_querries.json");
  const std::filesystem::path queries_queries = dataset_dir / (dataset_name + "_queries.json");
  const std::filesystem::path query_path = std::filesystem::exists(queries_querries) ? queries_querries : queries_queries;
  return {query_path.string(), frame_path.string()};
}

static std::tuple<std::string, std::string, size_t> parse_cli_args(int argc, char ** argv)
{
  if (argc <= 1) {
    throw std::runtime_error(
      "usage: expected <dataset_dir> [max_queries] or <queries.json> <frames.json> [max_queries]");
  }

  const std::filesystem::path first(argv[1]);
  if (std::filesystem::is_directory(first)) {
    auto [queries_path, frames_path] = resolve_paths_from_dataset_dir(first);
    const size_t max_queries = (argc > 2) ? static_cast<size_t>(std::stoull(argv[2])) : 500ULL;
    return {queries_path, frames_path, max_queries};
  }

  if (argc <= 2) {
    throw std::runtime_error("expected <frames.json> after <queries.json>");
  }

  const std::string queries_path = argv[1];
  const std::string frames_path = argv[2];
  const size_t max_queries = (argc > 3) ? static_cast<size_t>(std::stoull(argv[3])) : 500ULL;
  return {queries_path, frames_path, max_queries};
}

static std::string infer_dataset_name(const std::string & frames_path)
{
  return std::filesystem::path(frames_path).stem().string();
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

static std::string write_lookup_results_csv(
  const std::filesystem::path & run_dir,
  const std::vector<std::vector<std::string>> & rows)
{
  const std::string file_name = "lookup_results.csv";
  const std::filesystem::path out_path = run_dir / file_name;
  std::ofstream out(out_path);
  if (!out.is_open()) {
    throw std::runtime_error("failed to open lookup result output: " + out_path.string());
  }

  out << "seq,target_frame,source_frame,stamp_ns,status,error_type,parent_frame,child_frame,tx,ty,tz,qx,qy,qz,qw,tx_bits,ty_bits,tz_bits,qx_bits,qy_bits,qz_bits,qw_bits\n";
  for (const auto & row : rows) {
    for (size_t i = 0; i < row.size(); ++i) {
      if (i > 0) {
        out << ",";
      }
      out << row[i];
    }
    out << "\n";
  }

  return file_name;
}

static std::string f64_to_s(double v)
{
  std::ostringstream ss;
  ss << std::setprecision(17) << v;
  return ss.str();
}

static std::string f64_bits_to_s(double v)
{
  std::uint64_t bits = 0;
  std::memcpy(&bits, &v, sizeof(bits));
  std::ostringstream ss;
  ss << std::hex << std::setfill('0') << std::setw(16) << bits;
  return ss.str();
}

int main(int argc, char ** argv)
{
  try {
    auto [queries_path, frames_path, max_queries] = parse_cli_args(argc, argv);
    const std::string dataset_name = infer_dataset_name(frames_path);
    print_optimization_check();

    const json query_file = read_json_file(queries_path);
    const json frame_file = read_json_file(frames_path);

    if (!query_file.contains("queries") || !query_file.at("queries").is_array()) {
      throw std::runtime_error("query file missing 'queries' array");
    }

    std::vector<QuerySpec> queries;
    queries.reserve(query_file.at("queries").size());
    for (size_t idx = 0; idx < query_file.at("queries").size(); ++idx) {
      const auto & q = query_file.at("queries").at(idx);
      QuerySpec spec;
      spec.seq = (q.contains("seq") && q.at("seq").is_number_integer()) ?
        static_cast<uint64_t>(q.at("seq").get<int64_t>()) : static_cast<uint64_t>(idx);
      spec.target = require_string(q, "target_frame");
      spec.source = require_string(q, "source_frame");
      spec.stamp_ns = require_i64(q, "stamp_ns");
      queries.push_back(std::move(spec));
    }
    if (queries.empty()) {
      throw std::runtime_error("query file contains zero queries");
    }
    std::sort(queries.begin(), queries.end(), [](const QuerySpec & a, const QuerySpec & b) {
      return a.seq < b.seq;
    });
    if (max_queries > 0 && queries.size() > max_queries) {
      queries.resize(max_queries);
    }

    const int64_t timing_start_ns = require_i64(frame_file.at("timing"), "start_ns");

    const size_t static_count =
      (frame_file.contains("static_transforms") && frame_file.at("static_transforms").is_array()) ?
      frame_file.at("static_transforms").size() : 0;
    const size_t dynamic_count =
      (frame_file.contains("dynamic_transforms") && frame_file.at("dynamic_transforms").is_array()) ?
      frame_file.at("dynamic_transforms").size() : 0;

    tf2::BufferCore buffer(tf2::durationFromSec(60.0));

    if (frame_file.contains("static_transforms") && frame_file.at("static_transforms").is_array()) {
      for (const auto & st : frame_file.at("static_transforms")) {
        auto tf = tf_from_json(st, timing_start_ns);
        if (!buffer.setTransform(tf, "correctness_preload", true)) {
          throw std::runtime_error("setTransform failed for static transform");
        }
      }
    }

    if (frame_file.contains("dynamic_transforms") && frame_file.at("dynamic_transforms").is_array()) {
      for (const auto & dt : frame_file.at("dynamic_transforms")) {
        const int64_t stamp_ns = require_i64(dt, "stamp_ns");
        auto tf = tf_from_json(dt, stamp_ns);
        if (!buffer.setTransform(tf, "correctness_preload", false)) {
          throw std::runtime_error("setTransform failed for dynamic transform");
        }
      }
    }

    uint64_t success = 0;
    uint64_t errors = 0;
    std::map<std::string, uint64_t> error_counts;
    std::vector<std::vector<std::string>> rows;
    rows.reserve(queries.size());

    for (const auto & q : queries) {
      try {
        auto tf = buffer.lookupTransform(q.target, q.source, lookup_time_from_ns(q.stamp_ns));
        success++;
        rows.push_back({
          std::to_string(q.seq),
          q.target,
          q.source,
          std::to_string(q.stamp_ns),
          "ok",
          "",
          tf.header.frame_id,
          tf.child_frame_id,
          f64_to_s(tf.transform.translation.x),
          f64_to_s(tf.transform.translation.y),
          f64_to_s(tf.transform.translation.z),
          f64_to_s(tf.transform.rotation.x),
          f64_to_s(tf.transform.rotation.y),
          f64_to_s(tf.transform.rotation.z),
          f64_to_s(tf.transform.rotation.w),
          f64_bits_to_s(tf.transform.translation.x),
          f64_bits_to_s(tf.transform.translation.y),
          f64_bits_to_s(tf.transform.translation.z),
          f64_bits_to_s(tf.transform.rotation.x),
          f64_bits_to_s(tf.transform.rotation.y),
          f64_bits_to_s(tf.transform.rotation.z),
          f64_bits_to_s(tf.transform.rotation.w)
        });
      } catch (const tf2::TransformException & e) {
        errors++;
        const std::string kind = classify_lookup_exception(e);
        error_counts[kind]++;
        rows.push_back({
          std::to_string(q.seq),
          q.target,
          q.source,
          std::to_string(q.stamp_ns),
          "error",
          kind,
          "",
          "",
          "",
          "",
          "",
          "",
          "",
          "",
          "",
          "",
          "",
          "",
          "",
          "",
          "",
          ""
        });
      }
    }

    std::filesystem::path run_dir = create_run_dir_with_dataset("tf2_bench_cpp_static_compare", dataset_name);

    std::filesystem::copy_file(
      queries_path,
      run_dir / (std::string("queries__") + std::filesystem::path(queries_path).filename().string()),
      std::filesystem::copy_options::overwrite_existing);
    std::filesystem::copy_file(
      frames_path,
      run_dir / (std::string("frames__") + std::filesystem::path(frames_path).filename().string()),
      std::filesystem::copy_options::overwrite_existing);

    const std::string csv_name = write_lookup_results_csv(run_dir, rows);

    json result = {
      {"schema_version", "tf2_bench_result_v1"},
      {"benchmark", {
         {"name", "static_lookup_compare"},
         {"mode", "offline_correctness"}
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
         {"query_count", queries.size()},
         {"static_transform_count", static_count},
         {"dynamic_transform_count", dynamic_count}
       }
      },
      {"lookup", {
         {"attempts", queries.size()},
         {"successes", success},
         {"errors", errors},
         {"error_counts", error_counts},
         {"results_csv", csv_name}
       }
      }
    };

    const std::filesystem::path result_path = run_dir / "result.json";
    std::ofstream out(result_path);
    if (!out.is_open()) {
      throw std::runtime_error("failed to open output file: " + result_path.string());
    }
    out << result.dump(2) << "\n";

    std::cout << "=== static_lookup_compare summary ===" << std::endl;
    std::cout << "implementation: tf2_cpp" << std::endl;
    std::cout << "dataset_name: " << dataset_name << std::endl;
    std::cout << "attempts: " << queries.size() << std::endl;
    std::cout << "successes: " << success << std::endl;
    std::cout << "errors: " << errors << std::endl;
    if (!error_counts.empty()) {
      std::cout << "error_counts_by_type:" << std::endl;
      for (const auto & kv : error_counts) {
        std::cout << "  " << kv.first << ": " << kv.second << std::endl;
      }
    }
    std::cout << "saved lookup results to " << (run_dir / csv_name) << std::endl;

    return 0;
  } catch (const std::exception & e) {
    std::cerr << "tf2_bench_cpp_static_compare error: " << e.what() << std::endl;
    return 1;
  }
}
