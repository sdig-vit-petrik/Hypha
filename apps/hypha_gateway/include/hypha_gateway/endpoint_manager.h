#pragma once

/// @file
/// The bus side of a bridge: one raw endpoint and one compiled plan per route. Routes are
/// added before the first runFor() slice or between two slices, never during one.

#include "hypha/fieldbus.h"
#include "hypha/introspection.h"
#include "hypha/raw_api.h"
#include "hypha/raw_publisher.h"
#include "hypha/status.h"

#include <cstddef>
#include <cstdint>
#include <expected>
#include <memory>
#include <optional>
#include <span>
#include <vector>

namespace hypha::gateway {

/// @brief A route's place in an EndpointManager. Never reused.
using RouteId = size_t;

/// @brief The counters of one route. Each only grows.
struct RouteCounters
{
    uint64_t received{0};  ///< Bus messages an outgoing route translated.
    uint64_t forwarded{0};  ///< Messages or datasets translated and passed on.
    uint64_t refused{0};  ///< Inputs refused: size, integrity, range, a fieldbus error.
    uint64_t stale{0};  ///< Cycles a route held back: its input was silent or stagnant.
};

/// @brief The newest bus message of an outgoing route, kept until the bridge's cycle.
struct Inbox
{
    std::vector<uint8_t> bytes;
    bool                 fresh{false};
};

/// @brief The routes of a bridge and their bus endpoints. One thread uses it.
class EndpointManager
{
  public:
    explicit EndpointManager(const fieldbus::Manifest& routes) : manifest(routes)
    {
    }

    EndpointManager(const EndpointManager&) = delete;
    EndpointManager& operator=(const EndpointManager&) = delete;

    /// Compile @p route and open its bus endpoint: a raw publisher for an incoming route,
    /// a raw subscriber of depth qosDepth (or the stream's max depth when 0 or above it) for
    /// an outgoing one. Both adopt the live stream's existing QoS policy.
    [[nodiscard]] std::expected<RouteId, fieldbus::Error> add(const fieldbus::Route& route);

    /// Close the route's endpoint and release its plan. False for an unknown id.
    bool remove(RouteId id);

    size_t size() const
    {
        return this->activeCount;
    }

    /// The route of @p id, or null for an unknown id.
    const fieldbus::Route* route(RouteId id) const;

    /// The bytes of the route's dataset, 0 for an unknown id.
    size_t datasetSize(RouteId id) const;

    /// Incoming route: translate @p dataset into one message and publish it.
    /// @return Ok, InvalidFrame or CorruptPayload for a refused dataset (counted), the
    ///         publisher's status, or InvalidArgument for an unknown or outgoing route.
    [[nodiscard]] Status publish(RouteId id, std::span<const uint8_t> dataset);

    /// Outgoing route: the dataset of the newest bus message, translated once per message.
    /// @return The dataset while the route's bus input is usable (Health::usable());
    ///         otherwise its health (NeverArrived before the first accepted message, after a
    ///         refused message or after invalidate()). A Stale or stagnant cycle is counted as
    ///         stale.
    [[nodiscard]] std::expected<std::span<const uint8_t>, fieldbus::Health> output(RouteId id);

    /// Outgoing route: drop the cached dataset, so output() waits for a new message.
    void invalidate(RouteId id);

    /// Count one outgoing dataset handed to the fieldbus.
    void countForwarded(RouteId id);

    /// Count one refusal of the route's fieldbus side.
    void countRefused(RouteId id);

    /// Count one cycle the route's fieldbus input was silent or timed out.
    void countStale(RouteId id);

    /// The counters of @p id; all zero for an unknown id.
    RouteCounters counters(RouteId id) const;

    /// Aggregated health of all active routes (supervision of outgoing bus inputs and totals).
    hypha::HealthCheck supervisionHealth() const;

  private:
    struct Endpoint
    {
        fieldbus::Route              route;
        fieldbus::Plan               plan;
        std::optional<RawPublisher>  publisher;
        std::optional<RawSubscriber> subscriber;
        std::shared_ptr<Inbox>       inbox;
        std::vector<uint8_t>         dataset;
        std::vector<uint8_t>         scratch;
        bool                         datasetValid{false};
        RouteCounters                counters;
    };

    Endpoint*       find(RouteId id);
    const Endpoint* find(RouteId id) const;

    const fieldbus::Manifest&              manifest;
    std::vector<std::unique_ptr<Endpoint>> endpoints;
    size_t                                 activeCount{0};
};

}  // namespace hypha::gateway
