from launch import LaunchDescription
from launch.actions import DeclareLaunchArgument
from launch.substitutions import LaunchConfiguration
from launch_ros.actions import Node

def generate_launch_description():
    return LaunchDescription([
        DeclareLaunchArgument("json_path", default_value=""),
        DeclareLaunchArgument("playback_rate", default_value="1.0"),
        DeclareLaunchArgument("loop", default_value="false"),
        DeclareLaunchArgument("start_delay_sec", default_value="0.0"),
        DeclareLaunchArgument("start_offset_sec", default_value="0.0"),
        DeclareLaunchArgument("publish_clock", default_value="false"),
        DeclareLaunchArgument("clock_topic", default_value="/clock"),
        DeclareLaunchArgument("stamp_mode", default_value="dataset"),

        Node(
            package="tfbench_player",
            executable="tfbench_player_node",
            name="tfbench_player",
            output="screen",
            parameters=[{
                "json_path": LaunchConfiguration("json_path"),
                "playback_rate": LaunchConfiguration("playback_rate"),
                "loop": LaunchConfiguration("loop"),
                "start_delay_sec": LaunchConfiguration("start_delay_sec"),
                "start_offset_sec": LaunchConfiguration("start_offset_sec"),
                "publish_clock": LaunchConfiguration("publish_clock"),
                "clock_topic": LaunchConfiguration("clock_topic"),
                "stamp_mode": LaunchConfiguration("stamp_mode"),
            }]
        ),
    ])