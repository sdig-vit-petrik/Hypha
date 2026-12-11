#pragma once

/// @file
/// What every gateway node shares: the transport-agnostic Bridge interface, EndpointParams
/// for validating bridge-specific manifest parameters, and runGateway(), which loads a
/// manifest, wires the configured bridges and runs their cycle at `rate_hz`.

#include "hypha_gateway/endpoint_manager.h"
#include <hypha/introspection.h>

#include <cstdint>
#include <expected>
#include <functional>
#include <memory>
#include <optional>
#include <set>
#include <span>
#include <string>
#include <string_view>
#include <vector>

namespace hypha::gateway {

/// @brief Health check severity matching `diagnostic_msgs/DiagnosticStatus`.
///        Error and Stale mark the gateway node DEGRADED in `~/state`.
enum class HealthLevel : uint8_t {
    Ok = 0,
    Warn = 1,
    Error = 2,
    Stale = 3,
};

/// @brief Build one hypha::HealthCheck from a typed HealthLevel.
inline hypha::HealthCheck makeHealthCheck(std::string name, HealthLevel level, std::string message)
{
    return hypha::HealthCheck{
        .name = std::move(name),
        .level = static_cast<uint8_t>(level),
        .message = std::move(message),
    };
}

/// @brief A refusal of @p route: "route `name`: reason".
fieldbus::Error routeError(const fieldbus::Route& route, Status status, const std::string& reason);

/// @brief Strict reader for a route's `[routes.endpoint]` parameters: checks the kind, types,
///        ranges and unknown keys so every bridge (built-in or custom) validates its own
///        endpoint table consistently. A getter that fails returns an empty value and keeps
///        the first refusal: call finish() before using any value.
class EndpointParams
{
  public:
    /// The parameters of @p target, read by the bridge of @p kind.
    EndpointParams(const fieldbus::Route& target, std::string_view kind);

    std::string                requiredString(std::string_view key);
    int64_t                    requiredInt(std::string_view key, int64_t min, int64_t max);
    std::optional<std::string> optionalString(std::string_view key);
    std::optional<int64_t>     optionalInt(std::string_view key, int64_t min, int64_t max);
    std::optional<double>      optionalFloat(std::string_view key);
    std::optional<bool>        optionalBool(std::string_view key);

    /// The first refusal: a route of another kind, a missing or wrong value, or a key in
    /// `route.endpoint.params` that was not read.
    [[nodiscard]] std::expected<void, fieldbus::Error> finish() const;

  private:
    /// The value of @p key when it holds a T; a refusal when it holds another type.
    template <class T>
    std::optional<T> find(std::string_view key, const char* what);

    void fail(const std::string& reason);

    const fieldbus::Route&         route;
    std::set<std::string>          taken;
    std::optional<fieldbus::Error> refusal;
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

    /// One cycle: fieldbus input to the bus, then bus input to the fieldbus. Must not block;
    /// an adapter wrapping a blocking vendor stack should run its own I/O thread and swap
    /// frames with cycle().
    virtual void cycle() = 0;

    /// Report this bridge's current health (bus link, stack state, recent errors). Called
    /// periodically off the packet hot path by runGateway() and forwarded to `~/state`.
    /// Returning HealthLevel::Error or HealthLevel::Stale marks the gateway node DEGRADED.
    virtual hypha::HealthCheck health() const = 0;
};

/// @brief A route waiting for a peer on the bus to publish its schema before binding.
struct PendingRoute
{
    Bridge*                bridge{nullptr};
    const fieldbus::Route* route{nullptr};
};

/// @brief Try to add each route in @p pending to its bridge. Routes whose schema is not on
///        the bus yet (Status::NotAvailable) remain in @p pending; any other error returns
///        at once. Returns the number of routes newly bound.
[[nodiscard]] std::expected<size_t, fieldbus::Error>
bindPendingRoutes(std::vector<PendingRoute>& pending);

/// @brief Collect the checks runGateway() publishes to `~/state`: aggregated route
///        supervision, cycle overrun status, pending schema waits, and one check per bridge.
///        @p missedCycles is the cycles missed since the last report.
std::vector<hypha::HealthCheck> collectGatewayHealth(
    const EndpointManager&        endpoints,
    std::span<Bridge* const>      bridges,
    uint64_t                      missedCycles,
    std::span<const PendingRoute> pending = {}
);

/// @brief Builds one bridge on the endpoint manager.
using BridgeFactory =
    std::function<std::expected<std::unique_ptr<Bridge>, fieldbus::Error>(EndpointManager&)>;

/// @brief A BridgeFactory for a bridge @p BridgeT over a vendor driver that @p create makes.
///        @p stack names the driver in a refusal.
template <class BridgeT, class DriverT>
BridgeFactory driverBridge(
    std::string stack, std::function<std::expected<std::unique_ptr<DriverT>, std::string>()> create
)
{
    return [stack = std::move(stack), create = std::move(create)](
               EndpointManager& endpoints
           ) -> std::expected<std::unique_ptr<Bridge>, fieldbus::Error> {
        if (!create) {
            return std::unexpected(
                fieldbus::Error{Status::InvalidArgument, stack + " driver factory is empty"}
            );
        }
        std::expected<std::unique_ptr<DriverT>, std::string> driver = create();
        if (!driver.has_value()) {
            return std::unexpected(
                fieldbus::Error{Status::Backend, stack + " driver: " + driver.error()}
            );
        }
        if (*driver == nullptr) {
            return std::unexpected(
                fieldbus::Error{Status::Backend, stack + " driver factory returned null"}
            );
        }
        return std::make_unique<BridgeT>(endpoints, std::move(*driver));
    };
}

/// @brief Run a gateway node: `<name> <manifest.toml> [node name]`.
///        Loads the manifest, joins the bus, creates every bridge in @p factories, binds each
///        route whose `endpoint.kind` matches a bridge (deferring routes whose live schema is
///        not on the bus yet until a peer joins), and runs one cycle per `1 / rate_hz` on the
///        framework clock until the node stops. A route of a kind no bridge handles is
///        skipped with one line on stderr.
///        A backward simulated clock ends the run: the node and the bridges are built again in
///        this process, from the same manifest, as runNode() does.
/// @return The exit code that hypha::endLifecycle() gives, as for runNode(): hypha::kExitClean
/// after
///         a normal stop, hypha::kExitUsage for wrong arguments, hypha::kExitConfiguration for a
///         refused manifest, bridge or route (a supervisor does not restart it) and
///         hypha::kExitRuntime for a failed run, a failed start of the node, or a route that the
///         OS refused (`Status::Backend`; a supervisor restarts it). The reason is logged as
///         `node failed in <phase>: <reason>`.
int runGateway(
    int argc, char** argv, const char* name, const std::vector<BridgeFactory>& factories
);

/// @brief Single-bridge form of runGateway().
int runGateway(int argc, char** argv, const char* name, BridgeFactory factory);

}  // namespace hypha::gateway
