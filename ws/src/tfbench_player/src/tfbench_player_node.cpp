#include <rclcpp/rclcpp.hpp>

#include <tf2_ros/static_transform_broadcaster.h>
#include <tf2_ros/transform_broadcaster.h>

#include <geometry_msgs/msg/transform_stamped.hpp>
#include <rosgraph_msgs/msg/clock.hpp>

#include <nlohmann/json.hpp>

#include <algorithm>
#include <chrono>
#include <cstdint>
#include <fstream>
#include <string>
#include <vector>

using json = nlohmann::json;

struct TfEvent
{
  int64_t rel_ns;     // stamp_ns - timing.start_ns
  int64_t stamp_ns;   // original dataset stamp
  geometry_msgs::msg::TransformStamped tf;  // stamp filled at publish time
};

static std::string require_string(const json & j, const char * key)
{
  if (!j.contains(key) || !j.at(key).is_string()) {
    throw std::runtime_error(std::string("Missing/invalid string key: ") + key);
  }
  return j.at(key).get<std::string>();
}

static int64_t require_i64(const json & j, const char * key)
{
  if (!j.contains(key) || !j.at(key).is_number_integer()) {
    throw std::runtime_error(std::string("Missing/invalid integer key: ") + key);
  }
  return j.at(key).get<int64_t>();
}

static std::vector<double> require_vec3(const json & j, const char * key)
{
  if (!j.contains(key) || !j.at(key).is_array() || j.at(key).size() != 3) {
    throw std::runtime_error(std::string("Missing/invalid vec3 key: ") + key);
  }
  std::vector<double> v;
  v.reserve(3);
  for (size_t i = 0; i < 3; ++i) {
    if (!j.at(key).at(i).is_number()) {
      throw std::runtime_error(std::string("Invalid number in vec3: ") + key);
    }
    v.push_back(j.at(key).at(i).get<double>());
  }
  return v;
}

static std::vector<double> require_quat_xyzw(const json & j, const char * key)
{
  if (!j.contains(key) || !j.at(key).is_array() || j.at(key).size() != 4) {
    throw std::runtime_error(std::string("Missing/invalid quat key: ") + key);
  }
  std::vector<double> q;
  q.reserve(4);
  for (size_t i = 0; i < 4; ++i) {
    if (!j.at(key).at(i).is_number()) {
      throw std::runtime_error(std::string("Invalid number in quat: ") + key);
    }
    q.push_back(j.at(key).at(i).get<double>());
  }
  return q;
}

static geometry_msgs::msg::TransformStamped make_tf_no_stamp(
  const std::string & parent,
  const std::string & child,
  const std::vector<double> & t_xyz,
  const std::vector<double> & q_xyzw)
{
  geometry_msgs::msg::TransformStamped tf;
  tf.header.frame_id = parent;
  tf.child_frame_id = child;

  tf.transform.translation.x = t_xyz[0];
  tf.transform.translation.y = t_xyz[1];
  tf.transform.translation.z = t_xyz[2];

  tf.transform.rotation.x = q_xyzw[0];
  tf.transform.rotation.y = q_xyzw[1];
  tf.transform.rotation.z = q_xyzw[2];
  tf.transform.rotation.w = q_xyzw[3];

  return tf;
}

class TfbenchOnlinePublisher : public rclcpp::Node
{
public:
  explicit TfbenchOnlinePublisher(const rclcpp::NodeOptions & options)
  : Node("tfbench_tf_publisher", options)
  {
    // Parameters
    this->declare_parameter<std::string>("json_path", "");
    this->declare_parameter<bool>("loop", false);
    this->declare_parameter<double>("start_delay_sec", 0.5);     // give subscribers time
    this->declare_parameter<double>("start_offset_sec", 0.0);    // shift dataset time if desired
    this->declare_parameter<double>("tick_hz", 1000.0);          // batching granularity
    this->declare_parameter<bool>("publish_clock", true);
    this->declare_parameter<std::string>("clock_topic", "/clock");

    json_path_ = this->get_parameter("json_path").as_string();
    loop_ = this->get_parameter("loop").as_bool();
    start_delay_sec_ = this->get_parameter("start_delay_sec").as_double();
    start_offset_sec_ = this->get_parameter("start_offset_sec").as_double();
    tick_hz_ = this->get_parameter("tick_hz").as_double();
    publish_clock_ = this->get_parameter("publish_clock").as_bool();
    clock_topic_ = this->get_parameter("clock_topic").as_string();

    if (json_path_.empty()) {
      throw std::runtime_error("Parameter 'json_path' is required.");
    }
    if (tick_hz_ <= 0.0) {
      throw std::runtime_error("Parameter 'tick_hz' must be > 0.");
    }

    static_broadcaster_ = std::make_unique<tf2_ros::StaticTransformBroadcaster>(this);
    dyn_broadcaster_ = std::make_unique<tf2_ros::TransformBroadcaster>(this);

    if (publish_clock_) {
      // ClockQoS is the conventional QoS for /clock
      clock_pub_ = this->create_publisher<rosgraph_msgs::msg::Clock>(clock_topic_, rclcpp::ClockQoS());
      RCLCPP_INFO(this->get_logger(), "Publishing %s. Consumers should set use_sim_time:=true.", clock_topic_.c_str());
    }

    load_dataset(json_path_);
    publish_static_once();
    start_playback();
    start_tick_timer();
  }

private:
  void load_dataset(const std::string & path)
  {
    std::ifstream f(path);
    if (!f.is_open()) {
      throw std::runtime_error("Failed to open JSON file: " + path);
    }

    json root;
    f >> root;

    if (!root.contains("timing") || !root.at("timing").is_object()) {
      throw std::runtime_error("JSON missing 'timing' object");
    }
    const auto & timing = root.at("timing");
    timing_start_ns_ = require_i64(timing, "start_ns");
    timing_duration_ns_ = require_i64(timing, "duration_ns");

    static_tfs_.clear();
    if (root.contains("static_transforms")) {
      if (!root.at("static_transforms").is_array()) {
        throw std::runtime_error("'static_transforms' must be an array");
      }
      for (const auto & st : root.at("static_transforms")) {
        const auto parent = require_string(st, "parent");
        const auto child = require_string(st, "child");
        const auto t = require_vec3(st, "translation");
        const auto q = require_quat_xyzw(st, "rotation_xyzw");
        static_tfs_.push_back(make_tf_no_stamp(parent, child, t, q));
      }
    }

    if (!root.contains("dynamic_transforms") || !root.at("dynamic_transforms").is_array()) {
      throw std::runtime_error("JSON missing 'dynamic_transforms' array");
    }

    events_.clear();
    events_.reserve(root.at("dynamic_transforms").size());

    for (const auto & dt : root.at("dynamic_transforms")) {
      const auto stamp_ns = require_i64(dt, "stamp_ns");
      const auto parent = require_string(dt, "parent");
      const auto child = require_string(dt, "child");
      const auto t = require_vec3(dt, "translation");
      const auto q = require_quat_xyzw(dt, "rotation_xyzw");

      TfEvent ev;
      ev.rel_ns = stamp_ns - timing_start_ns_;
      if (ev.rel_ns < 0) {
        throw std::runtime_error("Found dynamic transform with stamp_ns < timing.start_ns");
      }
      ev.stamp_ns = stamp_ns;
      ev.tf = make_tf_no_stamp(parent, child, t, q);
      events_.push_back(std::move(ev));
    }

    std::sort(events_.begin(), events_.end(),
      [](const TfEvent & a, const TfEvent & b) {
        if (a.rel_ns == b.rel_ns) return a.stamp_ns < b.stamp_ns;
        return a.rel_ns < b.rel_ns;
      });

    RCLCPP_INFO(
      this->get_logger(),
      "Loaded: %zu static, %zu dynamic (start_ns=%ld, duration_ns=%ld).",
      static_tfs_.size(), events_.size(),
      static_cast<long>(timing_start_ns_),
      static_cast<long>(timing_duration_ns_));
  }

  void publish_static_once()
  {
    if (static_tfs_.empty()) return;

    const int64_t offset_ns = static_cast<int64_t>(start_offset_sec_ * 1e9);
    const int64_t static_stamp_ns = timing_start_ns_ + offset_ns;

    const rclcpp::Time stamp(static_stamp_ns, RCL_ROS_TIME);

    std::vector<geometry_msgs::msg::TransformStamped> out;
    out.reserve(static_tfs_.size());
    for (auto tf : static_tfs_) {
      tf.header.stamp = stamp;
      out.push_back(std::move(tf));
    }

    static_broadcaster_->sendTransform(out);
    RCLCPP_INFO(this->get_logger(), "Published %zu transforms to /tf_static.", out.size());
  }

  void start_playback()
  {
    index_ = 0;
    // Even static-only datasets (no dynamic events) must advance /clock over duration
    // so online consumers can schedule and execute timed queries.
    finished_ = false;
    dynamic_stream_started_ = false;

    const int64_t delay_ns = static_cast<int64_t>(start_delay_sec_ * 1e9);
    steady_start_ = std::chrono::steady_clock::now() + std::chrono::nanoseconds(delay_ns);

    last_clock_rel_ns_ = 0;
  }

  void start_tick_timer()
  {
    const int64_t period_ns = static_cast<int64_t>(1e9 / tick_hz_);
    const auto period = std::chrono::nanoseconds(std::max<int64_t>(1, period_ns));

    timer_ = this->create_wall_timer(period, [this]() { on_tick(); });
  }

  // Playback "now" in dataset-relative nanoseconds [0..duration]
  int64_t playback_rel_now_ns() const
  {
    const auto now = std::chrono::steady_clock::now();
    if (now <= steady_start_) return 0;

    const int64_t elapsed =
      std::chrono::duration_cast<std::chrono::nanoseconds>(now - steady_start_).count();

    if (elapsed < 0) return 0;
    if (elapsed > timing_duration_ns_) return timing_duration_ns_;
    return elapsed;
  }

  rclcpp::Time dataset_time_from_rel(int64_t rel_ns) const
  {
    const int64_t offset_ns = static_cast<int64_t>(start_offset_sec_ * 1e9);
    const int64_t t_ns = timing_start_ns_ + offset_ns + rel_ns;
    return rclcpp::Time(t_ns, RCL_ROS_TIME);
  }

  rclcpp::Time stamp_for_event(const TfEvent & ev) const
  {
    const int64_t offset_ns = static_cast<int64_t>(start_offset_sec_ * 1e9);
    return rclcpp::Time(ev.stamp_ns + offset_ns, RCL_ROS_TIME);
  }

  void publish_clock_time(const rclcpp::Time & t)
  {
    if (!publish_clock_ || !clock_pub_) return;
    rosgraph_msgs::msg::Clock c;
    c.clock = t;
    clock_pub_->publish(c);
  }

  void on_tick()
  {
    if (finished_) return;

    const int64_t rel_now = playback_rel_now_ns();

    // Publish all transforms due up to rel_now
    out_buf_.clear();
    while (index_ < events_.size() && events_[index_].rel_ns <= rel_now) {
      auto tf = events_[index_].tf;
      tf.header.stamp = stamp_for_event(events_[index_]);
      out_buf_.push_back(std::move(tf));
      ++index_;
    }

    if (!out_buf_.empty()) {
      if (!dynamic_stream_started_) {
        RCLCPP_INFO(
          this->get_logger(),
          "Starting dynamic /tf stream: first batch size=%zu at rel_ns=%ld",
          out_buf_.size(),
          static_cast<long>(rel_now));
        dynamic_stream_started_ = true;
      }
      dyn_broadcaster_->sendTransform(out_buf_);
    }

    // Publish /clock AFTER publishing due transforms, so consumers never see time advance
    // without corresponding data having been published up to that time.
    const rclcpp::Time clock_time = dataset_time_from_rel(rel_now);
    if (clock_time > last_clock_time_) {
      publish_clock_time(clock_time);
      last_clock_time_ = clock_time;
      last_clock_rel_ns_ = rel_now;
    }

    // Finish / loop
    const bool time_done = (rel_now >= timing_duration_ns_);
    const bool events_done = (index_ >= events_.size());

    if (time_done && events_done) {
      if (loop_) {
        RCLCPP_INFO(this->get_logger(), "Looping dataset.");
        start_playback();
      } else {
        RCLCPP_INFO(this->get_logger(), "Playback finished.");
        finished_ = true;
        if (timer_) timer_->cancel();
      }
    }
  }

private:
  // Params
  std::string json_path_;
  bool loop_{false};
  double start_delay_sec_{0.5};
  double start_offset_sec_{0.0};
  double tick_hz_{1000.0};
  bool publish_clock_{true};
  std::string clock_topic_{"/clock"};

  // Dataset timing
  int64_t timing_start_ns_{0};
  int64_t timing_duration_ns_{0};

  // Data
  std::vector<geometry_msgs::msg::TransformStamped> static_tfs_;
  std::vector<TfEvent> events_;
  size_t index_{0};

  // Playback state
  bool finished_{false};
  bool dynamic_stream_started_{false};
  std::chrono::steady_clock::time_point steady_start_;
  int64_t last_clock_rel_ns_{0};
  rclcpp::Time last_clock_time_{0, 0, RCL_ROS_TIME};

  // Publishers
  std::unique_ptr<tf2_ros::StaticTransformBroadcaster> static_broadcaster_;
  std::unique_ptr<tf2_ros::TransformBroadcaster> dyn_broadcaster_;
  rclcpp::Publisher<rosgraph_msgs::msg::Clock>::SharedPtr clock_pub_;
  rclcpp::TimerBase::SharedPtr timer_;

  // Reused buffer to avoid allocations in the hot loop
  std::vector<geometry_msgs::msg::TransformStamped> out_buf_;
};

int main(int argc, char ** argv)
{
  rclcpp::init(argc, argv);
  try {
    rclcpp::spin(std::make_shared<TfbenchOnlinePublisher>(rclcpp::NodeOptions()));
  } catch (const std::exception & e) {
    RCLCPP_FATAL(rclcpp::get_logger("tfbench_tf_publisher"), "Fatal: %s", e.what());
  }
  rclcpp::shutdown();
  return 0;
}
