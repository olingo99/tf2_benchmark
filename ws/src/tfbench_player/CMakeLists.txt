cmake_minimum_required(VERSION 3.8)
project(tfbench_player)

if(CMAKE_COMPILER_IS_GNUCXX OR CMAKE_CXX_COMPILER_ID MATCHES "Clang")
  add_compile_options(-Wall -Wextra -Wpedantic)
endif()

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

find_package(ament_cmake REQUIRED)
find_package(rclcpp REQUIRED)
find_package(tf2_ros REQUIRED)
find_package(geometry_msgs REQUIRED)
find_package(tf2_msgs REQUIRED)
find_package(rosgraph_msgs REQUIRED)

# Provided by system package nlohmann-json3-dev
find_package(nlohmann_json REQUIRED)

add_executable(tfbench_player_node src/tfbench_player_node.cpp)
ament_target_dependencies(tfbench_player_node
  rclcpp
  tf2_ros
  geometry_msgs
  tf2_msgs
  rosgraph_msgs
)
target_link_libraries(tfbench_player_node nlohmann_json::nlohmann_json)

install(TARGETS tfbench_player_node
  DESTINATION lib/${PROJECT_NAME}
)

install(DIRECTORY launch
  DESTINATION share/${PROJECT_NAME}
)

ament_package()