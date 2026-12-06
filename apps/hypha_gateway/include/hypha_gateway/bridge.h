#pragma once

/// @file
/// What every gateway node shares: the Bridge interface over one fieldbus and runGateway(),
/// which loads a manifest, wires the configured bridges and runs their cycle at `rate_hz`.

#include "hypha_gateway/endpoint_manager.h"

#include <expected>
#include <functional>
#include <memory>
#include <vector>

namespace hypha::gateway {

/// @brief The fieldbus side of one bridge.
class Bridge
{
  public:
    virtual ~Bridge() = default;

    /// The endpoint kind this bridge carries. runGateway() dispatches matching routes here.
    virtual fieldbus::EndpointKind kind() const = 0;

    /// Open the fieldbus side of @p route and add it to the endpoint manager.
    [[nodiscard]] virtual std::expected<RouteId, fieldbus::Error>
    add(const fieldbus::Route& route) = 0;

    /// Close the fieldbus side of a route and remove it. False for an unknown id.
    virtual bool remove(RouteId id) = 0;

    /// One cycle: fieldbus input to the bus, then bus input to the fieldbus.
    virtual void cycle() = 0;
};

/// @brief Builds one bridge on the endpoint manager.
using BridgeFactory =
    std::function<std::expected<std::unique_ptr<Bridge>, fieldbus::Error>(EndpointManager&)>;

/// @brief Run a gateway node: `<name> <manifest.toml> [node name]`.
///        Loads the manifest, joins the bus, creates every bridge in @p factories, adds each
///        route whose endpoint kind matches a bridge, and runs one cycle per `1 / rate_hz` on
///        the framework clock until the node stops.
/// @return 0 after a normal stop, 1 after a refused manifest, bridge, route or run,
///         2 for wrong arguments.
int runGateway(
    int argc, char** argv, const char* name, const std::vector<BridgeFactory>& factories
);

/// @brief Single-bridge form of runGateway().
int runGateway(int argc, char** argv, const char* name, BridgeFactory factory);

}  // namespace hypha::gateway
