#pragma once

/// @file
/// What the TF companion's lookups answer and the check every transform passes. A
/// TransformBuffer, a Transforms port and both broadcasters apply transformRefusal(); a
/// cycle that sends TF on an Output applies it too. Not part of hypha/hypha.h.
///
///     for (const geometry_msgs::TransformStamped& item : poses) {
///         if (const std::optional<std::string> why = hypha::transformRefusal(item, false)) {
///             log(*why);  // "'base' in 'map': transform rejected: ..."
///         }
///     }

#include "hypha_base/time.h"

#include <geometry_msgs/TransformStamped.h>

#include <array>
#include <charconv>
#include <cmath>
#include <cstdint>
#include <optional>
#include <string>
#include <string_view>

namespace hypha {

/// @brief Why a lookup found no transform.
enum class TransformError {
    /// A frame name is empty or only `/`.
    InvalidFrame,
    /// No transform names one of the frames.
    UnknownFrame,
    /// Both frames are known, but no chain of transforms connects them.
    NotConnected,
    /// The time is older than a transform on the chain still holds.
    BeforeBuffer,
    /// The time is newer than the newest sample of a transform on the chain.
    AfterBuffer,
    /// The lookup failed on a frame whose newest transform the buffer refused (not
    /// finite, not a unit quaternion, a stamp that is no time, a second parent): its
    /// producer is broken, not late. The buffer's error log line names the reason.
    Refused,
};

/// @brief The name of @p error, such as "UnknownFrame"; "Unknown" for any other value.
constexpr std::string_view name(TransformError error)
{
    switch (error) {
        case TransformError::InvalidFrame:
            return "InvalidFrame";
        case TransformError::UnknownFrame:
            return "UnknownFrame";
        case TransformError::NotConnected:
            return "NotConnected";
        case TransformError::BeforeBuffer:
            return "BeforeBuffer";
        case TransformError::AfterBuffer:
            return "AfterBuffer";
        case TransformError::Refused:
            return "Refused";
    }
    return "Unknown";
}

/// @brief The topics a TF reader subscribes: a Transforms port or a TransformBuffer.
struct TransformTopics
{
    /// The dynamic transforms; empty to read none.
    std::string tf{"/tf"};
    std::string tfStatic{"/tf_static"};

    /// @brief `/tf_static` only, for a node whose lookups need no dynamic transform (#404).
    ///        It reads no `/tf`, so it takes no part in the `/tf` of other nodes: two nodes
    ///        that each broadcast `/tf` and read only static transforms do not hold each
    ///        other in a replay lockstep.
    static TransformTopics staticOnly()
    {
        return {"", "/tf_static"};
    }
};

namespace tf {

/// @brief The dynamic history a buffer keeps per frame unless told otherwise: 10 s.
inline constexpr Duration DEFAULT_CACHE = Duration::fromNanos(10'000'000'000);

/// @brief A unit quaternion may be this far from norm 1.
inline constexpr double UNIT_NORM_TOLERANCE = 1e-6;

namespace detail {

/// @brief @p name without its one leading `/`.
constexpr std::string_view frameKey(std::string_view name)
{
    if (!name.empty() && name.front() == '/') {
        name.remove_prefix(1);
    }
    return name;
}

/// @brief The nanoseconds of a header stamp, or nothing when `nsecs` reaches one second.
constexpr std::optional<int64_t> stampNanos(const hypha_msgs::RosTime& stamp)
{
    constexpr uint32_t NANOS_PER_SECOND = 1'000'000'000;
    if (stamp.nsecs >= NANOS_PER_SECOND) {
        return std::nullopt;
    }
    return static_cast<int64_t>(stamp.secs) * NANOS_PER_SECOND + stamp.nsecs;
}

/// @brief @p value in its shortest form that reads back the same.
inline std::string shortest(double value)
{
    std::array<char, 32>       text{};
    const std::to_chars_result written =
        std::to_chars(text.data(), text.data() + text.size(), value);
    return std::string(text.data(), written.ptr);
}

/// @brief Why the numbers of @p transform make no rigid transform, or nothing.
inline std::optional<std::string> numericRefusal(const geometry_msgs::Transform& transform)
{
    const geometry_msgs::Vector3&    t = transform.translation;
    const geometry_msgs::Quaternion& q = transform.rotation;
    const std::array<double, 7>      values{t.x, t.y, t.z, q.w, q.x, q.y, q.z};
    for (const double value : values) {
        if (!std::isfinite(value)) {
            return "transform contains non-finite values";
        }
    }
    const double norm = std::sqrt(q.w * q.w + q.x * q.x + q.y * q.y + q.z * q.z);
    if (std::fabs(norm - 1.0) > UNIT_NORM_TOLERANCE) {
        return "rotation is not a unit quaternion (norm: " + shortest(norm) + ")";
    }
    return std::nullopt;
}

/// @brief "'<child>' in '<parent>': <reason>", the frames as @p transform names them.
inline std::string named(const geometry_msgs::TransformStamped& transform, std::string_view reason)
{
    return "'" + transform.child_frame_id + "' in '" + transform.header.frame_id
         + "': " + std::string(reason);
}

}  // namespace detail

}  // namespace tf

/// @brief Why every TF buffer would refuse @p transform, naming both frames, or nothing
///        when it passes. The rule: both frame names non-empty after one leading `/`, a
///        header stamp whose `nsecs` is below one second (not read when @p isStatic), seven
///        finite numbers and a rotation within 1e-6 of a unit quaternion. A second parent,
///        a parent equal to the child, a cycle and a frame both static and dynamic need the
///        other transforms, so only a buffer refuses those.
inline std::optional<std::string>
transformRefusal(const geometry_msgs::TransformStamped& transform, bool isStatic)
{
    for (const std::string* frame : {&transform.header.frame_id, &transform.child_frame_id}) {
        if (tf::detail::frameKey(*frame).empty()) {
            return tf::detail::named(transform, "invalid frame name '" + *frame + "'");
        }
    }
    const hypha_msgs::RosTime& stamp = transform.header.stamp;
    if (!isStatic && !tf::detail::stampNanos(stamp).has_value()) {
        return tf::detail::named(
            transform,
            "invalid stamp " + std::to_string(stamp.secs) + "." + std::to_string(stamp.nsecs) + " s"
        );
    }
    if (const std::optional<std::string> numeric =
            tf::detail::numericRefusal(transform.transform)) {
        return tf::detail::named(transform, "transform rejected: " + *numeric);
    }
    return std::nullopt;
}

}  // namespace hypha
