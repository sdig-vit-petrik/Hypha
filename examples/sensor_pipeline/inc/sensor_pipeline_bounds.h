#pragma once

/// @file The payload bounds of the sensor topics. The source and the processor include this
///       header; either one may start first.

#include <cstdint>

namespace sensor_pipeline {

/// The largest IMU sample a publisher sends, in serialized bytes: a sample is 312 bytes and
/// its frame name, so 512 bytes bound it.
inline constexpr uint64_t IMU_MAX_BYTES = 512;

/// The largest point cloud a publisher sends, in serialized bytes: 16 rings x 1024 columns
/// x 16 bytes per point is 262144 bytes of data, plus the header and the field table.
inline constexpr uint64_t CLOUD_MAX_BYTES = 270'000;

/// The largest transform message a publisher sends: 16 KiB, about 140 transforms whose two
/// frame names have 20 bytes each.
inline constexpr uint64_t TF_MAX_BYTES = 16'384;

}  // namespace sensor_pipeline
