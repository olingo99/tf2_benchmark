#include <geometry_msgs/msg/transform_stamped.hpp>
#include <nlohmann/json.hpp>

#include <chrono>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <iomanip>
#include <iostream>
#include <stdexcept>
#include <string>
#include <tuple>
#include <unistd.h>
#include <vector>

using json = nlohmann::json;

struct IngestRecord
{
  size_t seq;
  std::string transform_kind;
  int64_t stamp_ns;
  std::string parent_frame;
  std::string child_frame;
  double tx;
  double ty;
  double tz;
  double qx;
  double qy;
  double qz;
  double qw;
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

static std::string resolve_frame_path(const std::filesystem::path & input)
{
  if (std::filesystem::is_directory(input)) {
    const std::string dataset_name = input.filename().string();
    return (input / (dataset_name + ".json")).string();
  }
  return input.string();
}

static std::tuple<std::string, size_t> parse_cli_args(int argc, char ** argv)
{
  if (argc <= 1) {
    throw std::runtime_error("usage: expected <dataset_dir|frames.json> [max_transforms]");
  }

  const std::string frame_path = resolve_frame_path(std::filesystem::path(argv[1]));
  const size_t max_transforms = (argc > 2) ? static_cast<size_t>(std::stoull(argv[2])) : 0ULL;
  return {frame_path, max_transforms};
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

static std::string write_ingest_results_csv(
  const std::filesystem::path & run_dir,
  const std::vector<IngestRecord> & records)
{
  const std::string file_name = "ingest_results.csv";
  const std::filesystem::path out_path = run_dir / file_name;
  std::ofstream out(out_path);
  if (!out.is_open()) {
    throw std::runtime_error("failed to open ingest result output: " + out_path.string());
  }

  out << "seq,transform_kind,stamp_ns,parent_frame,child_frame,tx,ty,tz,qx,qy,qz,qw,tx_bits,ty_bits,tz_bits,qx_bits,qy_bits,qz_bits,qw_bits\n";
  for (const auto & record : records) {
    out << record.seq << ","
        << record.transform_kind << ","
        << record.stamp_ns << ","
        << record.parent_frame << ","
        << record.child_frame << ","
        << f64_to_s(record.tx) << ","
        << f64_to_s(record.ty) << ","
        << f64_to_s(record.tz) << ","
        << f64_to_s(record.qx) << ","
        << f64_to_s(record.qy) << ","
        << f64_to_s(record.qz) << ","
        << f64_to_s(record.qw) << ","
        << f64_bits_to_s(record.tx) << ","
        << f64_bits_to_s(record.ty) << ","
        << f64_bits_to_s(record.tz) << ","
        << f64_bits_to_s(record.qx) << ","
        << f64_bits_to_s(record.qy) << ","
        << f64_bits_to_s(record.qz) << ","
        << f64_bits_to_s(record.qw) << "\n";
  }

  return file_name;
}

int main(int argc, char ** argv)
{
  try {
    auto [frames_path, max_transforms] = parse_cli_args(argc, argv);
    const std::string dataset_name = infer_dataset_name(frames_path);
    print_optimization_check();

    const json frame_file = read_json_file(frames_path);
    const int64_t timing_start_ns = require_i64(frame_file.at("timing"), "start_ns");

    std::vector<IngestRecord> records;
    const size_t static_count =
      (frame_file.contains("static_transforms") && frame_file.at("static_transforms").is_array()) ?
      frame_file.at("static_transforms").size() : 0;
    const size_t dynamic_count =
      (frame_file.contains("dynamic_transforms") && frame_file.at("dynamic_transforms").is_array()) ?
      frame_file.at("dynamic_transforms").size() : 0;
    records.reserve(static_count + dynamic_count);

    size_t seq = 0;
    if (frame_file.contains("static_transforms") && frame_file.at("static_transforms").is_array()) {
      for (const auto & st : frame_file.at("static_transforms")) {
        if (max_transforms > 0 && records.size() >= max_transforms) {
          break;
        }
        auto tf = tf_from_json(st, timing_start_ns);
        records.push_back({
          seq++,
          "static",
          timing_start_ns,
          tf.header.frame_id,
          tf.child_frame_id,
          tf.transform.translation.x,
          tf.transform.translation.y,
          tf.transform.translation.z,
          tf.transform.rotation.x,
          tf.transform.rotation.y,
          tf.transform.rotation.z,
          tf.transform.rotation.w
        });
      }
    }

    if (!(max_transforms > 0 && records.size() >= max_transforms) &&
        frame_file.contains("dynamic_transforms") && frame_file.at("dynamic_transforms").is_array()) {
      for (const auto & dt : frame_file.at("dynamic_transforms")) {
        if (max_transforms > 0 && records.size() >= max_transforms) {
          break;
        }
        const int64_t stamp_ns = require_i64(dt, "stamp_ns");
        auto tf = tf_from_json(dt, stamp_ns);
        records.push_back({
          seq++,
          "dynamic",
          stamp_ns,
          tf.header.frame_id,
          tf.child_frame_id,
          tf.transform.translation.x,
          tf.transform.translation.y,
          tf.transform.translation.z,
          tf.transform.rotation.x,
          tf.transform.rotation.y,
          tf.transform.rotation.z,
          tf.transform.rotation.w
        });
      }
    }

    std::filesystem::path run_dir = create_run_dir_with_dataset("tf2_bench_cpp_ingest_compare", dataset_name);
    std::filesystem::copy_file(
      frames_path,
      run_dir / (std::string("frames__") + std::filesystem::path(frames_path).filename().string()),
      std::filesystem::copy_options::overwrite_existing);
    const std::string csv_name = write_ingest_results_csv(run_dir, records);

    json result = {
      {"schema_version", "tf2_bench_result_v1"},
      {"benchmark", {
         {"name", "transform_ingest_compare"},
         {"mode", "offline_ingest_compare"}
       }
      },
      {"implementation", {
         {"name", "tf2_cpp"},
         {"language", "cpp"}
       }
      },
      {"inputs", {
         {"dataset_name", dataset_name},
         {"frames_path", frames_path},
         {"transform_count", records.size()},
         {"static_transform_count", static_count},
         {"dynamic_transform_count", dynamic_count}
       }
      },
      {"ingest", {
         {"records_csv", csv_name}
       }
      }
    };

    const std::filesystem::path result_path = run_dir / "result.json";
    std::ofstream out(result_path);
    if (!out.is_open()) {
      throw std::runtime_error("failed to open output file: " + result_path.string());
    }
    out << result.dump(2) << "\n";

    std::cout << "=== transform_ingest_compare summary ===" << std::endl;
    std::cout << "implementation: tf2_cpp" << std::endl;
    std::cout << "dataset_name: " << dataset_name << std::endl;
    std::cout << "transform_count: " << records.size() << std::endl;
    std::cout << "saved ingest results to " << (run_dir / csv_name) << std::endl;
    return 0;
  } catch (const std::exception & e) {
    std::cerr << "tf2_bench_cpp_ingest_compare error: " << e.what() << std::endl;
    return 1;
  }
}
