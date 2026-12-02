#pragma once

/// @file
/// Small callback result constructors for WaitSet callbacks.

#include "hypha/hypha_ffi.h"

#include <cstdint>

namespace hypha::backend::ffi {

/// What a callback returns when it wants the run to continue.
inline HyphaCallbackResult continueRun() noexcept
{
    HyphaCallbackResult result{};
    result.action = HYPHA_ACTION_CONTINUE;
    result.status = 0;
    return result;
}

/// What a callback returns when the run must fail with @p status.
inline HyphaCallbackResult failRun(::HyphaStatus status) noexcept
{
    HyphaCallbackResult result{};
    result.action = HYPHA_ACTION_FAIL;
    result.status = static_cast<int32_t>(status);
    return result;
}

}  // namespace hypha::backend::ffi
