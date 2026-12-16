#pragma once

/// @file
/// Exact client/library check used before SDK session creation: the ABI revision of the C
/// header, and the id of the build of the cxx bridge.

#include "hypha/bridge_id.h"
#include "hypha/hypha_ffi.h"
#include "hypha_base/bridge.h"

#include <cstdint>
#include <format>
#include <string>

namespace hypha::backend {

inline bool abiRevisionMatches(std::uint32_t expected, std::uint32_t actual)
{
    return actual == expected;
}

/// @brief The glue of the bridge and the library come from one build only when their ids are
///        equal (`HYPHA_BRIDGE_ID`, a hash that `build.rs` makes of the generated C++).
inline bool bridgeIdMatches(std::uint64_t expected, std::uint64_t actual)
{
    return actual == expected;
}

/// @brief Compare the revision and the bridge id of this SDK with those of the library.
/// @return true when both match; else false, and @p diagnostic (when not null) names the
///         first that differs with both values.
inline bool checkAbi(
    std::uint32_t expectedRevision,
    std::uint32_t actualRevision,
    std::uint64_t expectedBridgeId,
    std::uint64_t actualBridgeId,
    std::string*  diagnostic
)
{
    if (!abiRevisionMatches(expectedRevision, actualRevision)) {
        if (diagnostic != nullptr) {
            *diagnostic = "hypha ABI revision mismatch: SDK expects "
                        + std::to_string(expectedRevision) + ", library reports "
                        + std::to_string(actualRevision);
        }
        return false;
    }
    if (!bridgeIdMatches(expectedBridgeId, actualBridgeId)) {
        if (diagnostic != nullptr) {
            *diagnostic = std::format(
                "hypha ABI bridge mismatch: SDK expects build id 0x{:016x}, library reports "
                "0x{:016x}",
                expectedBridgeId,
                actualBridgeId
            );
        }
        return false;
    }
    return true;
}

/// @brief Refuse startup unless the loaded library has this SDK's exact ABI and comes from the
///        build of this SDK's bridge glue.
inline bool verifyAbi(std::string* diagnostic = nullptr)
{
    return checkAbi(
        HYPHA_ABI_REVISION, hypha_abi_revision(), HYPHA_BRIDGE_ID, bridge::build_id(), diagnostic
    );
}

}  // namespace hypha::backend
