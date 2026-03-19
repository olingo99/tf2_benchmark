#include <geometry_msgs/msg/transform_stamped.hpp>
#include <nlohmann/json.hpp>
#include <rclcpp/rclcpp.hpp>
#include <tf2/buffer_core.h>
#include <tf2/exceptions.hpp>
#include <tf2/time.hpp>
#include <tf2_msgs/msg/tf_message.hpp>
#include <tf2_ros/transform_listener.h>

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
#include <mutex>
#include <sstream>
#include <stdexcept>
#include <string>
#include <tuple>
#include <thread>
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

struct StartupState
{
  size_t received_static_transforms{0};
  size_t tf_static_messages{0};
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

static tf2::TimePoint lookup_time_from_ns(int64_t stamp_ns)
{
  if (stamp_ns <= 0) {
    return tf2::TimePointZero;
  }
  return tf2::TimePoint(tf2::Duration(stamp_ns));
}

static std::string resolve_query_path_from_dataset_dir(const std::filesystem::path & dataset_dir)
{
  const std::string dataset_name = dataset_dir.filename().string();
  const std::filesystem::path queries_querries = dataset_dir / (dataset_name + "_querries.json");
  const std::filesystem::path queries_queries = dataset_dir / (dataset_name + "_queries.json");
  const std::filesystem::path query_path = std::filesystem::exists(queries_querries) ? queries_querries : queries_queries;
  return query_path.string();
}

static std::tuple<std::string, size_t, double> parse_cli_args(int argc, char ** argv)
{
  if (argc <= 1) {
    throw std::runtime_error(
      "usage: expected <dataset_dir|queries.json> [expected_static_transforms] [startup_timeout_sec]");
  }

  const std::filesystem::path first(argv[1]);
  const std::string queries_path = std::filesystem::is_directory(first) ? resolve_query_path_from_dataset_dir(first) : std::string(argv[1]);
  const size_t expected_static_transforms = (argc > 2) ? static_cast<size_t>(std::stoull(argv[2])) : 0ULL;
  const double startup_timeout_sec = (argc > 3) ? std::stod(argv[3]) : 20.0;
  return {queries_path, expected_static_transforms, startup_timeout_sec};
}

static bool has_suffix(const std::string & value, const std::string & suffix)
{
  return value.size() >= suffix.size() &&
    value.compare(value.size() - suffix.size(), suffix.size(), suffix) == 0;
}

static std::string infer_dataset_name(const std::string & queries_path)
{
  std::string stem = std::filesystem::path(queries_path).stem().string();
  const std::string queries_suffix = "_queries";
  const std::string querries_suffix = "_querries";
  if (stem.size() > queries_suffix.size() && has_suffix(stem, queries_suffix)) {
    stem.resize(stem.size() - queries_suffix.size());
  } else if (stem.size() > querries_suffix.size() && has_suffix(stem, querries_suffix)) {
    stem.resize(stem.size() - querries_suffix.size());
  }
  return stem;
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

static void copy_input_json(const std::filesystem::path & run_dir, const std::string & label, const std::filesystem::path & src)
{
  const std::string file_name = src.filename().string();
  std::filesystem::copy_file(src, run_dir / (label + "__" + file_name), std::filesystem::copy_options::overwrite_existing);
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

static bool probe_ready(tf2::BufferCore & buffer, const QuerySpec & q)
{
  try {
    (void)buffer.lookupTransform(q.target, q.source, lookup_time_from_ns(q.stamp_ns));
    return true;
  } catch (const tf2::TransformException &) {
    return false;
  }
}

int main(int argc, char ** argv)
{
  try {
    auto [queries_path, expected_static_transforms, startup_timeout_sec] = parse_cli_args(argc, argv);
    const std::string dataset_name = infer_dataset_name(queries_path);
    print_optimization_check();

    const json query_file = read_json_file(queries_path);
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
    const QuerySpec probe_query = queries.front();

    rclcpp::init(argc, argv);
    auto node = std::make_shared<rclcpp::Node>("tf2_bench_cpp_topic_static_compare");
    rclcpp::executors::SingleThreadedExecutor executor;
    executor.add_node(node);

    tf2::BufferCore buffer(tf2::durationFromSec(60.0));
    tf2_ros::TransformListener listener(buffer, node, false);

    StartupState startup_state;
    std::mutex startup_mutex;

    auto tf_static_sub = node->create_subscription<tf2_msgs::msg::TFMessage>(
      "/tf_static",
      rclcpp::QoS(rclcpp::KeepLast(100)).reliable().transient_local(),
      [&](const tf2_msgs::msg::TFMessage::SharedPtr msg) {
        if (!msg || msg->transforms.empty()) {
          return;
        }
        std::lock_guard<std::mutex> lock(startup_mutex);
        startup_state.tf_static_messages += 1;
        startup_state.received_static_transforms += msg->transforms.size();
      });
    (void)tf_static_sub;

    std::cout << "topic static compare (cpp): waiting for /tf_static ingestion: expected_static_transforms="
              << expected_static_transforms << " startup_timeout_sec=" << startup_timeout_sec << std::endl;

    const auto startup_deadline = std::chrono::steady_clock::now() +
      std::chrono::nanoseconds(static_cast<uint64_t>(std::max(0.0, startup_timeout_sec * 1e9)));
    const auto wait_start = std::chrono::steady_clock::now();

    while (std::chrono::steady_clock::now() < startup_deadline) {
      executor.spin_some();
      bool ready = false;
      {
        std::lock_guard<std::mutex> lock(startup_mutex);
        ready = startup_state.received_static_transforms >= expected_static_transforms && probe_ready(buffer, probe_query);
      }
      if (ready) {
        break;
      }
      std::this_thread::sleep_for(std::chrono::milliseconds(2));
    }

    size_t received_static_transforms = 0;
    size_t tf_static_messages = 0;
    {
      std::lock_guard<std::mutex> lock(startup_mutex);
      received_static_transforms = startup_state.received_static_transforms;
      tf_static_messages = startup_state.tf_static_messages;
    }
    if (received_static_transforms < expected_static_transforms || !probe_ready(buffer, probe_query)) {
      throw std::runtime_error(
        "timeout waiting for static topic ingestion (received " + std::to_string(received_static_transforms) +
        " / expected " + std::to_string(expected_static_transforms) + " transforms)");
    }

    const uint64_t startup_wait_ns = std::chrono::duration_cast<std::chrono::nanoseconds>(
      std::chrono::steady_clock::now() - wait_start).count();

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

    const std::filesystem::path run_dir = create_run_dir_with_dataset("tf2_bench_cpp_topic_static_compare", dataset_name);
    copy_input_json(run_dir, "queries", queries_path);
    const std::string csv_name = write_lookup_results_csv(run_dir, rows);

    json result = {
      {"schema_version", "tf2_bench_result_v1"},
      {"benchmark", {
         {"name", "topic_static_lookup_compare"},
         {"mode", "topic_ingest_static_correctness"}
       }},
      {"implementation", {
         {"name", "tf2_cpp"},
         {"language", "cpp"}
       }},
      {"inputs", {
         {"dataset_name", dataset_name},
         {"queries_path", queries_path},
         {"query_count", queries.size()},
         {"expected_static_transform_count", expected_static_transforms}
       }},
      {"ingest", {
         {"received_static_transform_count", received_static_transforms},
         {"tf_static_message_count", tf_static_messages},
         {"startup_wait_ns", startup_wait_ns},
         {"probe_seq", probe_query.seq},
         {"probe_target", probe_query.target},
         {"probe_source", probe_query.source},
         {"probe_stamp_ns", probe_query.stamp_ns}
       }},
      {"lookup", {
         {"attempts", queries.size()},
         {"successes", success},
         {"errors", errors},
         {"error_counts", error_counts},
         {"results_csv", csv_name}
       }}
    };

    std::ofstream out(run_dir / "result.json");
    out << std::setw(2) << result << std::endl;

    std::cout << "=== topic_static_lookup_compare summary ===" << std::endl;
    std::cout << "implementation: tf2_cpp" << std::endl;
    std::cout << "dataset_name: " << dataset_name << std::endl;
    std::cout << "expected_static_transforms: " << expected_static_transforms << std::endl;
    std::cout << "received_static_transforms: " << received_static_transforms << std::endl;
    std::cout << "tf_static_messages: " << tf_static_messages << std::endl;
    std::cout << "attempts: " << queries.size() << std::endl;
    std::cout << "successes: " << success << std::endl;
    std::cout << "errors: " << errors << std::endl;
    if (!error_counts.empty()) {
      std::cout << "error_counts_by_type:" << std::endl;
      for (const auto & [k, v] : error_counts) {
        std::cout << "  " << k << ": " << v << std::endl;
      }
    }
    std::cout << "saved lookup results to " << (run_dir / csv_name) << std::endl;

    rclcpp::shutdown();
    return 0;
  } catch (const std::exception & e) {
    std::cerr << "tf2_bench_cpp_topic_static_compare error: " << e.what() << std::endl;
    rclcpp::shutdown();
    return 1;
  }
}
