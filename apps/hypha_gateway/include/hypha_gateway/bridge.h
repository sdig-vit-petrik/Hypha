#pragma once

/// @file
/// What the three bridges share: the Bridge interface over one fieldbus and the main loop
/// that loads a manifest, adds the bridge's routes and runs its cycle at `rate_hz`.

#include "hypha_gateway/endpoint_manager.h"

#include <expected>
#include <memory>

namespace hypha::gateway {

/// @brief The fieldbus side of one bridge.
class Bridge
{
  public:
    virtual ~Bridge() = default;

    /// The endpoint kind this bridge carries. main() skips the manifest's other routes.
    virtual fieldbus::EndpointKind kind() const = 0;

    /// Open the fieldbus side of @p route and add it to the endpoint manager.
    [[nodiscard]] virtual std::expected<RouteId, fieldbus::Error>
    add(const fieldbus::Route& route) = 0;

    /// Close the fieldbus side of a route and remove it. False for an unknown id.
    virtual bool remove(RouteId id) = 0;

    /// One cycle: fieldbus input to the bus, then bus input to the fieldbus.
    virtual void cycle() = 0;
};

/// @brief Builds a bridge on the endpoint manager.
using BridgeFactory =
    std::expected<std::unique_ptr<Bridge>, fieldbus::Error> (*)(EndpointManager& endpoints);

/// @brief The main of a bridge: `<name> <manifest.toml> [node name]`.
///        Joins the bus, adds every route of the bridge's kind, runs one cycle per
///        1 / rate_hz on the framework clock until the node stops.
/// @return 0 after a normal stop, 1 after a refused manifest or route or a failed run,
///         2 for wrong arguments.
int runBridge(int argc, char** argv, const char* name, BridgeFactory factory);

}  // namespace hypha::gateway
