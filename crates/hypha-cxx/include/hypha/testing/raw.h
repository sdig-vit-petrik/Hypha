#pragma once

/// @file
/// The type-erased message shape of the raw endpoints of testing::Bus.

#include "hypha/hypha_ffi.h"

#if !defined(HYPHA_FEATURE_TESTING)
#    error "hypha/testing/raw.h: a vehicle build (HYPHA_VEHICLE) has no testing::Bus"
#endif

#include "hypha/status.h"
#include "hypha_base/clock.h"

#include <cstddef>
#include <cstdint>
#include <span>
#include <string>
#include <string_view>

namespace hypha::testing {

/// @brief One bus message with its topic, schema hash, transport timing, and
///        exact wire payload. `bytes` is never re-serialized.
struct RawSample
{
    /// The topic of the sample. Valid only for the duration of the callback, as `bytes`.
    std::string_view topic;

    /// The wire payload, not copied. Valid only for the duration of the callback.
    std::span<const uint8_t> bytes;

    Time transportSent;

    /// Framework time at which the publisher sent the frame.
    Time frameworkSent;

    /// Time between the send and this delivery, on the host monotonic clock.
    Duration transportAge;

    /// 64-bit schema hash prefix derived from the message definition's MD5.
    uint64_t schemaHash{0};
};

}  // namespace hypha::testing
