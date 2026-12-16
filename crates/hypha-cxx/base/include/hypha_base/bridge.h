#pragma once

/// @file
/// The generated header of the cxx bridge (`crates/hypha_ffi/src/bridge.rs`), and the one
/// conversion that every bridged call with text or bytes uses. A bridged call never throws:
/// a call that can fail returns a `hypha::bridge::Status`, which holds the code of a
/// `HyphaStatus` and the reason.

#include "hypha/bridge.rs.h"

#include <cstdint>
#include <string_view>

namespace hypha::bridge {

/// @brief The slice that a bridged call takes for @p text. Text crosses as bytes, never as
///        `rust::Str`, which throws on bytes that are not UTF-8. The slice does not own the
///        bytes: it is valid while @p text is.
inline rust::Slice<const std::uint8_t> bytes(std::string_view text) noexcept
{
    return {reinterpret_cast<const std::uint8_t*>(text.data()), text.size()};
}

}  // namespace hypha::bridge
