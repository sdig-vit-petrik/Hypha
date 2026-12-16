#pragma once

/// @file
/// Text readers over the C ABI. Each returns the text the C function wrote, or the
/// status it returned.

#include "hypha/hypha_ffi.h"
#include "hypha/status.h"
#include "hypha_base/bridge.h"

#include <cstddef>
#include <cstdint>
#include <expected>
#include <string>
#include <string_view>
#include <utility>

namespace hypha::backend {

/// A size query that is followed by a copy may see the value grow; retry this often.
inline constexpr int READ_ATTEMPTS = 2;

/// A length the buffer cannot hold is a backend fault.
inline std::expected<std::string, hypha::Status> textOfLength(std::string& buffer, size_t length)
{
    const bool fits = length <= buffer.size();
    if (!fits) {
        return std::unexpected(hypha::Status(hypha::Status::Backend));
    }
    buffer.resize(length);
    return std::move(buffer);
}

/// Asks for the size, then copies. @p call takes the leading arguments, then an output
/// buffer, its capacity and the length slot.
template <typename Call, typename... Leading>
inline std::expected<std::string, hypha::Status> readSizedText(Call call, Leading... leading)
{
    std::string buffer;
    for (int attempt = 0; attempt < READ_ATTEMPTS; ++attempt) {
        size_t              length = 0;
        const ::HyphaStatus sized = call(leading..., nullptr, 0, &length);
        const bool          sizeKnown = sized == HYPHA_STATUS_OK || sized == HYPHA_STATUS_TOO_LARGE;
        if (!sizeKnown) {
            return std::unexpected(hypha::Status(sized));
        }
        buffer.assign(length, '\0');
        const ::HyphaStatus copied = call(leading..., buffer.data(), buffer.size(), &length);
        if (copied == HYPHA_STATUS_OK) {
            return textOfLength(buffer, length);
        }
        if (copied != HYPHA_STATUS_TOO_LARGE) {
            return std::unexpected(hypha::Status(copied));
        }
    }
    return std::unexpected(hypha::Status(hypha::Status::TooLarge));
}

/// Starts with @p capacity bytes and retries once with the length the C ABI reports.
template <typename Call, typename... Leading>
inline std::expected<std::string, hypha::Status>
readGrownText(Call call, size_t capacity, Leading... leading)
{
    std::string   buffer(capacity, '\0');
    size_t        length = 0;
    ::HyphaStatus status = call(leading..., buffer.data(), buffer.size(), &length);
    const bool    needsMoreRoom = status == HYPHA_STATUS_TOO_LARGE;
    if (needsMoreRoom) {
        buffer.resize(length);
        status = call(leading..., buffer.data(), buffer.size(), &length);
    }
    if (status != HYPHA_STATUS_OK) {
        return std::unexpected(hypha::Status(status));
    }
    return textOfLength(buffer, length);
}

/// The text of a bridged call that returns `Text`, or its status.
inline std::expected<std::string, hypha::Status> textOf(const bridge::Text& result)
{
    if (result.status.code != HYPHA_STATUS_OK) {
        return std::unexpected(hypha::Status(bridge::code(result.status)));
    }
    return static_cast<std::string>(result.text);
}

/// The reason of the last refusal on this thread, or an empty string.
std::string lastError();

/// The newline-separated unread keys under @p prefix of @p config.
std::expected<std::string, hypha::Status>
readUnreadKeys(const bridge::Config& config, std::string_view prefix);

/// Where @p key, which @p config does not set, is set instead; empty for nowhere.
std::expected<std::string, hypha::Status>
readKeyHint(const bridge::Config& config, std::string_view key);

/// The topic of the port @p name of @p node. A refusal also writes its reason to @p reason when
/// that is not null.
std::expected<std::string, hypha::Status> readParamTopic(
    const bridge::Node&   node,
    bridge::PortDirection direction,
    std::string_view      name,
    bridge::TopicRule     rule,
    std::string*          reason = nullptr
);

#if defined(HYPHA_FEATURE_TESTING)
std::expected<std::string, hypha::Status> readSubscriberTopic(const HyphaSubscriber* subscriber);
#endif

}  // namespace hypha::backend
