#pragma once

/// @file
/// Qos: the service policy of a topic, and QosOf<M>: the policy of a message type.
///
/// The endpoint that opens a topic first creates its service with the policy; every later
/// typed endpoint must declare the same name and limits or it is refused with
/// Status::QosMismatch. Map message types in a header that every node includes:
///
///     namespace my::policies {
///     inline constexpr hypha::Qos camera{
///         .name = "camera", .publishers = 1, .subscribers = 4, .maxDepth = 2,
///         .maxPayloadDynamic = 8'000'000};
///     }
///     template <>
///     struct hypha::QosOf<my_msgs::Image>
///     {
///         static constexpr hypha::Qos value = my::policies::camera;
///     };
///
/// A type without a specialisation has the policy `hypha::defaultQos`. `sensor_msgs::Image`,
/// `sensor_msgs::CompressedImage`, `sensor_msgs::PointCloud2` and `nav_msgs::OccupancyGrid` have
/// `imageQos`, `cloudQos` and `mapQos`, so every node agrees on them without a declaration. An
/// application specialises `QosOf` for its own types only: a second specialisation for one of
/// these types does not compile. `/clock` and `/clock_progress` have fixed limits: a policy
/// declared on one of them is ignored.
///
/// A large message needs a payload bound: the port names it as an option on the endpoint
/// (`Output<sensor_msgs::Image> image{*this, "image", hypha::maxPayloadDynamic(bound)}`). The
/// bound is `hypha::serializedSize`, the pool it reserves `hypha topic pool` (docs/cpp-api.md
/// section 7).

#include "hypha/hypha_ffi.h"

#include <ros/message_traits.h>

#include <cstdint>
#include <string>
#include <string_view>

namespace tf2_msgs {
struct TFMessage;
}  // namespace tf2_msgs

namespace diagnostic_msgs {
struct DiagnosticArray;
}  // namespace diagnostic_msgs

namespace nav_msgs {
struct OccupancyGrid;
}  // namespace nav_msgs

namespace sensor_msgs {
struct CompressedImage;
struct Image;
struct PointCloud2;
}  // namespace sensor_msgs

namespace hypha_msgs {
struct NodeState;
struct NodeIntrospection;
}  // namespace hypha_msgs

namespace hypha {

/// @brief A service policy: its name and the limits of the topic's service.
///
/// Out-of-range fields are refused with InvalidArgument: `name` is 1 to 32 letters, digits,
/// `_`, `-` or `.`, starting with a letter or digit; `publishers` and `subscribers` are 1
/// to 256; `maxDepth` is 1 to 1024.
struct Qos
{
    /// The policy name. The text must have static storage: an endpoint keeps the view.
    std::string_view name;
    /// Publishers the topic admits.
    uint32_t publishers{0};
    /// Subscribers the topic admits.
    uint32_t subscribers{0};
    /// The deepest queue a subscriber of the topic may ask for.
    uint32_t maxDepth{0};
    /// The largest message of a publisher, in serialized bytes, for a type whose size
    /// varies. Zero is growable. Not part of the policy two endpoints must agree on.
    uint64_t maxPayloadDynamic{0};
    /// The first slot size, in serialized bytes, of a publisher whose type varies in size
    /// and that has no payload bound: a hint, not a bound. Zero is 4096.
    uint64_t initialPayload{0};
};

/// @brief The policy of every message type the application maps to no other; the
///        library's built-in `default` policy.
inline constexpr Qos defaultQos{
    .name = "default", .publishers = 8, .subscribers = 16, .maxDepth = 32
};

/// @brief The policy of `/tf` and `/tf_static`. A message is at most 16 KiB, about 140
///        transforms whose two frame names have 20 bytes each; a larger one is TooLarge,
///        never grown. A publisher's pool is 1193 slots of 16488 bytes, 19.7 MB at most.
inline constexpr Qos tfQos{
    .name = "tf", .publishers = 32, .subscribers = 32, .maxDepth = 32, .maxPayloadDynamic = 16384
};

/// @brief The policy of `/diagnostics`: every node with a status task publishes there, and one
///        aggregator reads the burst of all of them. The message varies in size, so the policy
///        bounds it.
inline constexpr Qos diagnosticsQos{
    .name = "diagnostics",
    .publishers = 64,
    .subscribers = 8,
    .maxDepth = 128,
    .maxPayloadDynamic = 65536
};

/// @brief The policy of a node's own `~/state` and `~/introspection`. A report is at most
///        64 KiB: the 64 checks of `~/state` at their longest take 25 KB, and the rest
///        holds about 200 inputs with 60-byte topic names. A larger report is TooLarge,
///        never grown. A publisher's pool is 18 slots of 65640 bytes, 1.2 MB at most.
inline constexpr Qos reportQos{
    .name = "report", .publishers = 2, .subscribers = 2, .maxDepth = 1, .maxPayloadDynamic = 65536
};

/// @brief The policy of `sensor_msgs::Image`: one publisher, two subscribers, depth 2. With the
///        3 observer slots a publisher's pool holds (2 + 3) x (2 + 2) + 1 + 2 loans = 23
///        messages. A topic of this policy refuses a second publisher and a third subscriber;
///        an application with more endpoints on one image topic declares a policy of its own.
inline constexpr Qos imageQos{.name = "image", .publishers = 1, .subscribers = 2, .maxDepth = 2};

/// @brief The policy of `sensor_msgs::PointCloud2`: as `imageQos` with depth 3, so a pool holds
///        (2 + 3) x (3 + 2) + 1 + 2 loans = 28 messages.
inline constexpr Qos cloudQos{.name = "cloud", .publishers = 1, .subscribers = 2, .maxDepth = 3};

/// @brief The policy of `nav_msgs::OccupancyGrid`: one publisher (a map has one owner), three
///        subscribers (a planner, a viewer and a recorder), depth 2 (a map is latched and a reader
///        wants the newest). A publisher's pool holds (3 + 3) x (2 + 2) + 1 + 2 loans = 27
///        messages: 432 MB for a 4000 x 4000 grid of 16,000,000 bytes, so the port names the bound.
///        A topic of this policy refuses a fourth subscriber.
inline constexpr Qos mapQos{.name = "map", .publishers = 1, .subscribers = 3, .maxDepth = 2};

/// @brief The policy of the message type @p M; the application specialises it.
template <typename M>
struct QosOf
{
    static constexpr Qos value = defaultQos;
};

/// @brief A view (hypha/view.h) has the policy of its message.
template <typename M>
struct QosOf<View<M>> : QosOf<M>
{
};

/// @brief A policy hypha maps itself.
template <>
struct QosOf<tf2_msgs::TFMessage>
{
    static constexpr Qos value = tfQos;
};

/// @brief A policy hypha maps itself.
template <>
struct QosOf<diagnostic_msgs::DiagnosticArray>
{
    static constexpr Qos value = diagnosticsQos;
};

/// @brief A policy hypha maps itself.
template <>
struct QosOf<sensor_msgs::Image>
{
    static constexpr Qos value = imageQos;
};

/// @brief A policy hypha maps itself: a compressed frame is a camera frame.
template <>
struct QosOf<sensor_msgs::CompressedImage>
{
    static constexpr Qos value = imageQos;
};

/// @brief A policy hypha maps itself.
template <>
struct QosOf<nav_msgs::OccupancyGrid>
{
    static constexpr Qos value = mapQos;
};

/// @brief A policy hypha maps itself.
template <>
struct QosOf<sensor_msgs::PointCloud2>
{
    static constexpr Qos value = cloudQos;
};

/// @brief A policy hypha maps itself.
template <>
struct QosOf<hypha_msgs::NodeState>
{
    static constexpr Qos value = reportQos;
};

/// @brief A policy hypha maps itself.
template <>
struct QosOf<hypha_msgs::NodeIntrospection>
{
    static constexpr Qos value = reportQos;
};

namespace detail {

/// @brief @p policy as the C ABI takes it, with the payload bound @p maxPayloadDynamic.
///        The result borrows the name bytes of @p policy.
inline ::HyphaQos declaredQos(const Qos& policy, uint64_t maxPayloadDynamic)
{
    ::HyphaQos raw{};
    raw.name = policy.name.data();
    raw.name_len = policy.name.size();
    raw.max_publishers = policy.publishers;
    raw.max_subscribers = policy.subscribers;
    raw.max_depth = policy.maxDepth;
    raw.max_payload_dynamic = maxPayloadDynamic;
    raw.initial_payload = policy.initialPayload;
    return raw;
}

/// @brief @p policy as text for a message: its name and limits.
inline std::string describeQos(const Qos& policy)
{
    return "'" + std::string(policy.name) + "' (publishers " + std::to_string(policy.publishers)
         + ", subscribers " + std::to_string(policy.subscribers) + ", maxDepth "
         + std::to_string(policy.maxDepth) + ")";
}

}  // namespace detail

}  // namespace hypha
