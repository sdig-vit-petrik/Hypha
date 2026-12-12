#pragma once

/// @file The identity of `/large_frames` and the queue of its sinks. Both programs include
///       it; either one may start first.

#include <hypha/raw_api.h>

#include <cstddef>

namespace hypha_bench {

/// A raw identity needs a data type and a 32-digit lower-case hex md5; the md5 names the
/// stream of the topic.
inline const hypha::RawType LARGE_FRAME_TYPE{
    .dataType = "hypha/LargeFrame", .md5 = "0123456789abcdef0123456789abcdef", .definition = ""
};

/// A short queue: a frame is megabytes, and the pool of the source holds a queue of this
/// depth for every sink.
inline constexpr size_t LARGE_FRAME_DEPTH = 4;

}  // namespace hypha_bench
