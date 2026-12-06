#pragma once

/// @file
/// What every gateway node shares: the transport-agnostic Bridge interface, EndpointParams
/// for validating bridge-specific manifest parameters, and runGateway(), which loads a
/// manifest, wires the configured bridges and runs their cycle at `rate_hz`.

#include "hypha_gateway/endpoint_manager.h"

#include <cstdint>
#include <expected>
#include <functional>
#include <memory>
#include <optional>
#include <set>
#include <string>
#include <string_view>
#include <vector>

namespace hypha::gateway {

/// @brief Strict reader for a route's `[routes.endpoint]` parameters: checks types,
///        ranges and unknown keys so every bridge (built-in or custom) validates its own
///        endpoint table consistently.
class EndpointParams
{
  public:
    explicit EndpointParams(const fieldbus::Route& target) : route(target)
    {
    }

    [[nodiscard]] std::expected<std::string, fieldbus::Error> requiredString(std::string_view key);

    [[nodiscard]] std::expected<int64_t, fieldbus::Error>
    requiredInt(std::string_view key, int64_t min, int64_t max);

    [[nodiscard]] std::expected<std::optional<std::string>, fieldbus::Error>
    optionalString(std::string_view key);

    [[nodiscard]] std::expected<std::optional<int64_t>, fieldbus::Error>
    optionalInt(std::string_view key, int64_t min, int64_t max);

    [[nodiscard]] std::expected<std::optional<double>, fieldbus::Error>
    optionalFloat(std::string_view key);

    [[nodiscard]] std::expected<std::optional<bool>, fieldbus::Error>
    optionalBool(std::string_view key);

    /// Refuses any key in `route.endpoint.params` that was not read.
    [[nodiscard]] std::expected<void, fieldbus::Error> finish() const;

  private:
    fieldbus::Error fail(const std::string& reason) const;

    const fieldbus::Route& route;
    std::set<std::string>  taken;
};

/// @brief The fieldbus side of one bridge. Implement this class for any custom transport
///        (MVB, EtherCAT, Modbus, proprietary serial, ...) and register it in runGateway().
class Bridge
{
  public:
    virtual ~Bridge() = default;

    /// The `endpoint.kind` string this bridge handles (e.g. "udp", "trdp", "canopen", "mvb").
    /// runGateway() dispatches matching routes here.
    virtual std::string_view kind() const = 0;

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
///        route whose `endpoint.kind` matches a bridge, and runs one cycle per `1 / rate_hz`
///        on the framework clock until the node stops.
/// @return 0 after a normal stop, 1 after a refused manifest, bridge, route or run,
///         2 for wrong arguments.
int runGateway(
    int argc, char** argv, const char* name, const std::vector<BridgeFactory>& factories
);

/// @brief Single-bridge form of runGateway().
int runGateway(int argc, char** argv, const char* name, BridgeFactory factory);

}  // namespace hypha::gateway
