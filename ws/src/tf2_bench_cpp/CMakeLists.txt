cmake_minimum_required(VERSION 3.8)
project(tf2_bench_cpp)

if(CMAKE_COMPILER_IS_GNUCXX OR CMAKE_CXX_COMPILER_ID MATCHES "Clang")
  add_compile_options(-Wall -Wextra -Wpedantic)
endif()

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

# Default to optimized builds for benchmarking when no explicit build type is provided
if(NOT CMAKE_BUILD_TYPE AND NOT CMAKE_CONFIGURATION_TYPES)
  set(CMAKE_BUILD_TYPE Release CACHE STRING "Build type" FORCE)
endif()

find_package(ament_cmake REQUIRED)
find_package(rclcpp REQUIRED)
find_package(tf2 REQUIRED)
find_package(tf2_ros REQUIRED)
find_package(tf2_msgs REQUIRED)
find_package(rosgraph_msgs REQUIRED)
find_package(geometry_msgs REQUIRED)
find_package(builtin_interfaces REQUIRED)
find_package(nlohmann_json REQUIRED)

add_executable(tf2_bench_cpp_offline src/tf2_bench_cpp_offline.cpp)
ament_target_dependencies(tf2_bench_cpp_offline
  tf2
  geometry_msgs
  builtin_interfaces
)
target_link_libraries(tf2_bench_cpp_offline nlohmann_json::nlohmann_json)

add_executable(tf2_bench_cpp_online src/tf2_bench_cpp_online.cpp)

add_executable(tf2_bench_cpp_online_compare src/tf2_bench_cpp_online_compare.cpp)

add_executable(tf2_bench_cpp_topic_static_compare src/tf2_bench_cpp_topic_static_compare.cpp)

add_executable(tf2_bench_cpp_static_compare src/tf2_bench_cpp_static_compare.cpp)
ament_target_dependencies(tf2_bench_cpp_static_compare
  tf2
  geometry_msgs
)
target_link_libraries(tf2_bench_cpp_static_compare nlohmann_json::nlohmann_json)

add_executable(tf2_bench_cpp_ingest_compare src/tf2_bench_cpp_ingest_compare.cpp)
ament_target_dependencies(tf2_bench_cpp_ingest_compare
  geometry_msgs
)
target_link_libraries(tf2_bench_cpp_ingest_compare nlohmann_json::nlohmann_json)

ament_target_dependencies(tf2_bench_cpp_online
  rclcpp
  tf2
  tf2_ros
  tf2_msgs
  rosgraph_msgs
  geometry_msgs
  builtin_interfaces
)
target_link_libraries(tf2_bench_cpp_online nlohmann_json::nlohmann_json)

ament_target_dependencies(tf2_bench_cpp_online_compare
  rclcpp
  tf2
  tf2_ros
  tf2_msgs
  rosgraph_msgs
  geometry_msgs
  builtin_interfaces
)
target_link_libraries(tf2_bench_cpp_online_compare nlohmann_json::nlohmann_json)

ament_target_dependencies(tf2_bench_cpp_topic_static_compare
  rclcpp
  tf2
  tf2_ros
  tf2_msgs
  geometry_msgs
)
target_link_libraries(tf2_bench_cpp_topic_static_compare nlohmann_json::nlohmann_json)

install(TARGETS
  tf2_bench_cpp_offline
  tf2_bench_cpp_online
  tf2_bench_cpp_online_compare
  tf2_bench_cpp_topic_static_compare
  tf2_bench_cpp_static_compare
  tf2_bench_cpp_ingest_compare
  DESTINATION lib/${PROJECT_NAME}
)

ament_package()
