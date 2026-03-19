from setuptools import setup

package_name = 'tf2_bench_py'

setup(
    name=package_name,
    version='0.1.0',
    packages=[package_name],
    data_files=[
        ('share/ament_index/resource_index/packages', ['resource/' + package_name]),
        ('share/' + package_name, ['package.xml']),
    ],
    install_requires=['setuptools'],
    zip_safe=True,
    maintainer='user',
    maintainer_email='user@todo.todo',
    description='TF2 benchmark runners in Python (offline and online) with shared result schema.',
    license='Apache-2.0',
    tests_require=['pytest'],
    entry_points={
        'console_scripts': [
            'tf2_bench_py_offline = tf2_bench_py.offline_runner:main',
            'tf2_bench_py_online = tf2_bench_py.online_runner:main',
            'tf2_bench_py_online_compare = tf2_bench_py.online_compare_runner:main',
            'tf2_bench_py_topic_static_compare = tf2_bench_py.topic_static_compare_runner:main',
            'tf2_bench_py_static_compare = tf2_bench_py.static_compare_runner:main',
            'tf2_bench_py_ingest_compare = tf2_bench_py.ingest_compare_runner:main',
        ],
    },
)
