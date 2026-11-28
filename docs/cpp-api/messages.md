# C++ API: Messages

Part of the [C++ API guide](../cpp-api.md) (sections 1.1). Section numbers are those of the whole guide; the [index](../cpp-api.md#parts) says which file holds each.

### 1.1 Messages

Include paths: standard ROS packages install at their ROS 1 path, `<package>/<Name>.h`
(`#include <sensor_msgs/Imu.h>`). hypha's own messages and `ros_time.h` are in `hypha_msgs/`.
The SDK owns the directory of each standard package it ships; an application owns those of
the packages it declares, and declaring a standard package again from its own directory stops
the configure. A process cannot mix hypha messages with a ROS installation's message headers:
both define `std_msgs::Header` and the `ros::serialization` templates.

Up to release 0.2.0 the headers had a `hypha_msgs/` prefix (`<hypha_msgs/sensor_msgs/Imu.h>`).
It is gone, with no forwarding header: drop `hypha_msgs/` from each include
(`<hypha_msgs/hypha_msgs/NodeState.h>` becomes `<hypha_msgs/NodeState.h>`) and remove any
include directory added to reach the short path.

`sensor_msgs` companions: the SDK installs the header-only helpers ROS 1 ships beside the
messages, at the same paths:

- `<sensor_msgs/point_cloud2_iterator.h>`: `PointCloud2Modifier`, `PointCloud2Iterator<T>`,
  `PointCloud2ConstIterator<T>`;
- `<sensor_msgs/point_field_conversion.h>`: `readPointCloud2BufferValue`,
  `writePointCloud2BufferValue`, `pointFieldTypeAsType`, `typeAsPointFieldType` (include
  `<sensor_msgs/PointField.h>` or `PointCloud2.h` first, as upstream);
- `<sensor_msgs/image_encodings.h>`: the encoding names, `bitDepth`, `numChannels`, `isColor`,
  `isMono`, `isBayer`, `hasAlpha`;
- `<sensor_msgs/distortion_models.h>`.

They are ROS 1 `ros/common_msgs` tag 1.13.2 (BSD 3-Clause) in
`crates/hypha-cxx/upstream/common_msgs`, unchanged except for edits marked `hypha port:` (the
iterators take a view and access a field with `std::memcpy`). `vendor.toml` holds each file's
SHA-256; `python3 -I examples/autoware/tools/port.py verify` (run by `./check.sh`) checks them.

`*it` and `it[i]` of a `PointCloud2ConstIterator<T>` give a `T`. Of a `PointCloud2Iterator<T>`
they give a `hypha::UnalignedRef<T>` (`hypha/unaligned.h`), which converts to `T` and takes
`=`, `+=`, `++` and the like, so `*it = 1.0F`, `float x = *it`, `it[1]`, `++it` and
`it != it.end()` work as in ROS, at any alignment. What does not: a `T&` or `T*` to an element
(`float& r = *it`, `&*it`); `std::max(*it, 1.0F)` on a mutable iterator (write
`std::max<float>`); `printf("%f", *it)` (read into a `float` first). `auto v = *it` on a mutable
iterator is the reference, not a copy.

Left out: `fill_image.h`, and `point_cloud_conversion.h` (it needs the deprecated
`sensor_msgs/PointCloud`). There is no `camera_info_manager` (it needs a `NodeHandle`, a
service and a URL scheme): `hypha::readCameraInfo()` and `hypha::writeCameraInfo()` read and
write the calibration in TOML (section 9, *Camera calibration*).
`crates/hypha-cxx/test/test_sensor_msgs_companions.cpp` tests the companions.

Your own messages: one `hypha_generate_messages()` call per package generates its `.msg`
and `.srv` files into an INTERFACE library of the package's name; linking it brings the
include path and build order (`examples/mrs/CMakeLists.txt`):

```cmake
find_package(hypha CONFIG REQUIRED)
hypha_generate_messages(PACKAGE app_msgs MSG_DIR "${CMAKE_CURRENT_SOURCE_DIR}/msg"
                        DEPENDS std_msgs)
target_link_libraries(app PRIVATE hypha::sdk app_msgs)
```

`DEPENDS` names a standard package or one an earlier call declared. Never copy or regenerate a
standard package.

Adding to an SDK package. A call that names an SDK package and gives definitions of its own
adds to that package. It reads what the SDK ships, so a `.srv` can use `sensor_msgs/CameraInfo`
without `DEPENDS`, and emits only the new definitions:

```cmake
hypha_generate_messages(PACKAGE sensor_msgs
                        SRV_DIR "${CMAKE_CURRENT_SOURCE_DIR}/srv/sensor_msgs")   # SetFocusRegion.srv
target_link_libraries(app PRIVATE hypha::sdk sensor_msgs_additions)
```

- Headers land at `<OUT_DIR>/sensor_msgs/SetFocusRegion.h`, beside the SDK's, not among them;
  the install lists `HYPHA_GENERATED_HEADERS` of the target.
- The target is `<package>_additions`; `<package>` is the SDK's.
- A name the package already has (a message, a service, or a half of one such as
  `SetCameraInfoRequest`) is refused by name: ROS definitions are not redefined.
- `PACKAGE` in its own `DEPENDS` is refused. One call adds to a package. A later `DEPENDS` on
  the package names the SDK's definitions only; `hypha_generate_ros2_headers()` covers both.
- `test/package_consumer` adds to `sensor_msgs` from an installed prefix.

What a message type gives. Every message `M` has the pointer typedefs of both ROS
generations (`M::Ptr`, `M::ConstPtr`, `M::SharedPtr`, `M::ConstSharedPtr`, `M::UniquePtr`) and
`M_<Allocator>` as in ROS 2. Each field `f` has `M::_f_type` and ROS 2's setter
`M& set__f(const M::_f_type&)`. `==` compares field by field, `time` and `duration` included.
Types, constants and the wire format follow ROS 1; engineering-traps.md lists the surprises
(`byte` is signed, an out-of-range constant fails generation, no big-endian target).

ROS 2 names: code written for ROS 2 includes `<sensor_msgs/msg/point_cloud2.hpp>` and names
`sensor_msgs::msg::PointCloud2`. One call generates those names for the packages you use;
hypha-cxx installs none:

```cmake
hypha_generate_ros2_headers(app_ros2_headers PACKAGES std_msgs sensor_msgs app_msgs)
target_link_libraries(app PRIVATE hypha::sdk app_msgs app_ros2_headers)
```

- Each message gets `<package>/msg/<name>.hpp` and each service `<package>/srv/<name>.hpp`,
  spelled as rosidl does (`Vector3Stamped` is `vector3_stamped.hpp`).
- The header includes `<package/Name.h>` and declares `package::msg` (and `package::srv`) as
  names of `package`, for its own package and every package its fields reach. A service adds
  `Name_Request` and `Name_Response`. A type that reaches `time` or `duration` also names
  `builtin_interfaces::msg::Time` and `Duration`.
- The type is still the ROS 1 type: fields keep ROS 1 names (`header.seq`, `stamp.secs`, not
  `stamp.sec`), so code that reads a ROS 2 field name fails to compile rather than read another
  value. `test/package_consumer/ros2_style.cpp` compiles against these names alone.
- hypha-cxx installs the ROS 2 spellings of the companions (`<sensor_msgs/point_cloud2_iterator.hpp>`,
  `point_field_conversion.hpp`, `image_encodings.hpp`, `distortion_models.hpp`). Each includes
  the `.h`, and the first two also `<sensor_msgs/msg/point_cloud2.hpp>` and `point_field.hpp`
  when generated. The classes stay in `sensor_msgs` as in both ROS generations
  (`sensor_msgs::PointCloud2Iterator<float>`), so ROS 2 code compiles unchanged
  (`test_sensor_msgs_ros2_names.cpp`).
