# common_msgs sensor_msgs companion headers (vendored)

From https://github.com/ros/common_msgs, tag `1.13.2` (the last ROS 1 Noetic release of
`sensor_msgs`), commit `1230f39a7068d1d73d1039eb0eb970c922b6bcf7`:

- `sensor_msgs/include/sensor_msgs/point_cloud2_iterator.h` and its
  `impl/point_cloud2_iterator.h`: `PointCloud2Modifier`, `PointCloud2Iterator`,
  `PointCloud2ConstIterator`;
- `point_field_conversion.h`: `readPointCloud2BufferValue`, `writePointCloud2BufferValue` and
  the datatype to type maps;
- `image_encodings.h`, `distortion_models.h`: the constants and small functions every ROS 1
  camera node includes.

They are the header-only files that ROS 1 installs beside the `sensor_msgs` messages. The
SDK installs them into the include directory of `sensor_msgs` (`crates/hypha-cxx/CMakeLists.txt`),
beside the headers generated from `crates/hypha_msgs/msg/sensor_msgs`. Issues #242 and #265.

Licence: BSD 3-Clause, in the header of each file (Willow Garage, Inc.; Open Source
Robotics Foundation, Inc.; listed in `NOTICE`). Upstream has no separate licence file.

The files are unchanged but for edits marked `hypha port:`, all in `point_cloud2_iterator.h`
and its `impl/`:

- They take a `hypha::View<sensor_msgs::PointCloud2>` too, a received cloud read in place
  (`hypha/view.h`, #255), in a constructor of `PointCloud2ConstIterator` and its base, and
  `set_field` reads the fields of either.
- `PointCloud2Iterator` and its base take a `hypha::Loan<sensor_msgs::PointCloud2>` (`hypha/loan.h`,
  #464): a cloud written in place. The fields and `point_step` are those of `loan.message()`; the
  data are the loan's `capacity()` bytes.
- A field is read and written with `std::memcpy`, not through a `T&` on a cast pointer (#291).
  The array of a view starts at any byte (the ROS 1 encoding has no padding) and a field may
  sit at an odd offset of a point, where a cast pointer is undefined behaviour, which UBSan
  reports. The base keeps no `T*`, only the byte pointers; `operator*` and `operator[]` of a
  `PointCloud2ConstIterator` return the value `T`, of a `PointCloud2Iterator` a
  `hypha::UnalignedRef<T>` (`hypha/unaligned.h`, ours) that converts to `T` and assigns from
  it. Not source compatible: `float& r = *it`, `&*it` (and `printf("%f", *it)` or
  `std::max(*it, 1.0F)` on a mutable iterator).

A fresh `scripts/vendor.py vendor` drops the edits: apply them again.
`vendor.toml` holds their SHA-256 (of the files as edited), and `python3 -I
scripts/vendor.py verify` (run by `./check.sh`) checks them. To fetch them
again: `python3 -I scripts/vendor.py vendor common_msgs`.

Not vendored: `fill_image.h` (no port uses it) and `point_cloud_conversion.h` (it needs
`sensor_msgs/PointCloud`, which the SDK does not ship).
