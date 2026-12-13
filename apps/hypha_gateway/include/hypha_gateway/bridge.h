#pragma once

/// @file
/// The C++ face of the gateway's plugin interface (`plugin.h`, docs/gateway.md): a custom
/// bridge as a class, and `runGateway()`. It holds no SDK type. A process that includes
/// it links `hypha::gateway` and must not load the C++ SDK.
///
/// The gateway calls a bridge from one thread. No exception crosses to the gateway: one
/// that escapes a bridge or a driver faults it (`guarded.h`, docs/gateway.md).

#include "hypha_gateway/guarded.h"
#include "hypha_gateway/plugin.h"

#include <cstddef>
#include <cstdint>
#include <expected>
#include <functional>
#include <memory>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace hypha::gateway {

using RouteId = uint64_t;

/// The statuses of `plugin.h`.
enum class Status : int32_t {
    Ok = HYPHA_GATEWAY_OK,
    Config = HYPHA_GATEWAY_CONFIG,  ///< The manifest or the route is wrong.
    NotReady = HYPHA_GATEWAY_NOT_READY,  ///< No live stream on the topic yet. The route waits.
    Backend = HYPHA_GATEWAY_BACKEND,  ///< The bus, the OS or the stack refused.
    InvalidArgument = HYPHA_GATEWAY_INVALID_ARGUMENT,
    Refused = HYPHA_GATEWAY_REFUSED,  ///< publish: the plan refused the dataset.
    Waiting = HYPHA_GATEWAY_WAITING,  ///< output: no accepted bus message yet.
    Stale = HYPHA_GATEWAY_STALE,  ///< output: the bus input is silent.
    Stagnant = HYPHA_GATEWAY_STAGNANT,  ///< output: the alive field stands.
};

/// Why a bridge or a route was refused. An empty reason means the gateway already holds
/// it: `EndpointParams::finish()` and `Endpoints::add()` return such an error.
struct Error
{
    Status      status{Status::Backend};
    std::string reason;
};

enum class HealthLevel : uint8_t {
    Ok = HYPHA_GATEWAY_LEVEL_OK,
    Warn = HYPHA_GATEWAY_LEVEL_WARN,
    Error = HYPHA_GATEWAY_LEVEL_ERROR,
    Stale = HYPHA_GATEWAY_LEVEL_STALE,
};

/// One row of the node's health. An empty name reads as `bridge/<kind>`.
struct HealthCheck
{
    std::string name;
    HealthLevel level{HealthLevel::Error};
    std::string message;
};

inline HealthCheck makeHealthCheck(std::string name, HealthLevel level, std::string message)
{
    return HealthCheck{.name = std::move(name), .level = level, .message = std::move(message)};
}

enum class Direction : uint8_t {
    In = HYPHA_GATEWAY_DIRECTION_IN,  ///< Fieldbus to bus.
    Out = HYPHA_GATEWAY_DIRECTION_OUT,  ///< Bus to fieldbus.
};

/// One field of a route.
struct Field
{
    std::string                msg;  ///< The message field's path.
    std::optional<std::string> address;  ///< The field's `address`, when the manifest has one.
    size_t                     offset{0};  ///< The first byte of the container in the dataset.
    size_t                     size{0};  ///< The container's bytes.
    uint32_t                   bit{0};  ///< The first bit of a bit field.
    uint32_t                   bits{0};  ///< The width of a bit field; 0 for the container.
};

/// A copy of one route of the manifest. `handle` and `reason` are valid only inside the
/// `Bridge::add()` call that received the route.
struct Route
{
    std::string              name;
    std::string              topic;
    std::string              kind;  ///< `endpoint.kind`
    Direction                direction{Direction::In};
    bool                     bigEndian{false};
    size_t                   datasetSize{0};  ///< 0 when the plan packs the message.
    size_t                   minLen{0};  ///< 0 for exactly `datasetSize`.
    std::vector<Field>       fields;
    const HyphaGatewayRoute* handle{nullptr};
    HyphaGatewayReason*      reason{nullptr};
};

using RouteCounters = HyphaGatewayCounters;

namespace detail {

inline std::string copy(HyphaGatewayText text)
{
    return text.data == nullptr ? std::string{} : std::string{text.data, text.size};
}

inline int32_t refuse(HyphaGatewayReason* reason, const Error& error)
{
    if (!error.reason.empty()) {
        hypha_gateway_reason_set(reason, error.reason.data(), error.reason.size());
    }
    return error.status == Status::Ok ? HYPHA_GATEWAY_BACKEND : static_cast<int32_t>(error.status);
}

inline int32_t refuse(HyphaGatewayReason* reason, Status status, std::string_view said)
{
    hypha_gateway_reason_set(reason, said.data(), said.size());
    return static_cast<int32_t>(status);
}

inline Route readRoute(const HyphaGatewayRoute* handle, HyphaGatewayReason* reason)
{
    Route route;
    route.handle = handle;
    route.reason = reason;
    HyphaGatewayRouteInfo info{};
    if (!hypha_gateway_route_info(handle, &info)) {
        return route;
    }
    route.name = copy(info.name);
    route.topic = copy(info.topic);
    route.kind = copy(info.kind);
    route.direction = static_cast<Direction>(info.direction);
    route.bigEndian = info.big_endian;
    route.datasetSize = info.dataset_size;
    route.minLen = info.min_len;
    route.fields.reserve(info.field_count);
    for (size_t index = 0; index < info.field_count; ++index) {
        HyphaGatewayFieldInfo field{};
        if (!hypha_gateway_route_field(handle, index, &field)) {
            break;
        }
        route.fields.push_back(
            Field{
                .msg = copy(field.msg),
                .address = field.address.data == nullptr ? std::nullopt
                                                         : std::optional{copy(field.address)},
                .offset = field.offset,
                .size = field.size,
                .bit = field.bit,
                .bits = field.bits,
            }
        );
    }
    return route;
}

}  // namespace detail

/// The strict reader of a route's `[routes.endpoint]` parameters. It keeps the first
/// refusal: read no value as valid before `finish()` returned a value. Use it only inside
/// `Bridge::add()`.
class EndpointParams
{
  public:
    EndpointParams(const Route& route, std::string_view kind)
        : reason(route.reason)
        , params(hypha_gateway_params_open(route.handle, kind.data(), kind.size()))
    {
    }

    EndpointParams(const EndpointParams&) = delete;
    EndpointParams& operator=(const EndpointParams&) = delete;

    ~EndpointParams()
    {
        if (this->params != nullptr) {
            static_cast<void>(hypha_gateway_params_finish(this->params, nullptr));
        }
    }

    std::string requiredString(std::string_view key)
    {
        return this->string(key, true).value_or(std::string{});
    }

    int64_t requiredInt(std::string_view key, int64_t min, int64_t max)
    {
        return this->integer(key, min, max, true).value_or(0);
    }

    std::optional<std::string> optionalString(std::string_view key)
    {
        return this->string(key, false);
    }

    std::optional<int64_t> optionalInt(std::string_view key, int64_t min, int64_t max)
    {
        return this->integer(key, min, max, false);
    }

    /// An integer is a number too.
    std::optional<double> optionalFloat(std::string_view key)
    {
        double     value = 0.0;
        const bool found = hypha_gateway_params_float(this->params, key.data(), key.size(), &value);
        return found ? std::optional{value} : std::nullopt;
    }

    std::optional<bool> optionalBool(std::string_view key)
    {
        bool       value = false;
        const bool found = hypha_gateway_params_bool(this->params, key.data(), key.size(), &value);
        return found ? std::optional{value} : std::nullopt;
    }

    /// The first refusal, or an unread key. Call it once, after the last read.
    [[nodiscard]] std::expected<void, Error> finish()
    {
        const int32_t status = hypha_gateway_params_finish(this->params, this->reason);
        this->params = nullptr;
        if (status != HYPHA_GATEWAY_OK) {
            return std::unexpected(Error{.status = static_cast<Status>(status), .reason = {}});
        }
        return {};
    }

  private:
    std::optional<std::string> string(std::string_view key, bool required)
    {
        HyphaGatewayText value{};
        const bool       found =
            hypha_gateway_params_string(this->params, key.data(), key.size(), required, &value);
        return found ? std::optional{detail::copy(value)} : std::nullopt;
    }

    std::optional<int64_t> integer(std::string_view key, int64_t min, int64_t max, bool required)
    {
        int64_t    value = 0;
        const bool found = hypha_gateway_params_int(
            this->params, key.data(), key.size(), min, max, required, &value
        );
        return found ? std::optional{value} : std::nullopt;
    }

    HyphaGatewayReason* reason;
    HyphaGatewayParams* params;
};

/// The bus endpoints of the gateway's routes. Valid only inside the bridge call that
/// received it.
class Endpoints
{
  public:
    explicit Endpoints(HyphaGatewayHost* gateway) : host(gateway)
    {
    }

    /// Compile the route against its topic's live schema and open its bus endpoint. Only
    /// inside `Bridge::add()`: return the error as it is.
    [[nodiscard]] std::expected<RouteId, Error> add(const Route& route)
    {
        uint64_t      id = 0;
        const int32_t status =
            hypha_gateway_endpoint_open(this->host, route.handle, &id, route.reason);
        if (status != HYPHA_GATEWAY_OK) {
            return std::unexpected(Error{.status = static_cast<Status>(status), .reason = {}});
        }
        return id;
    }

    bool remove(RouteId id)
    {
        return hypha_gateway_endpoint_close(this->host, id);
    }

    size_t datasetSize(RouteId id) const
    {
        return hypha_gateway_endpoint_dataset_size(this->host, id);
    }

    /// Incoming route: translate the dataset into one message and publish it.
    [[nodiscard]] Status publish(RouteId id, std::span<const uint8_t> dataset)
    {
        return static_cast<Status>(
            hypha_gateway_endpoint_publish(this->host, id, dataset.data(), dataset.size())
        );
    }

    /// Outgoing route: the dataset of the newest bus message, valid until the next call
    /// on this object; or `Waiting`, `Stale`, `Stagnant` or `InvalidArgument`.
    [[nodiscard]] std::expected<std::span<const uint8_t>, Status> output(RouteId id)
    {
        const uint8_t* dataset = nullptr;
        size_t         size = 0;
        const int32_t  status = hypha_gateway_endpoint_output(this->host, id, &dataset, &size);
        if (status != HYPHA_GATEWAY_OK) {
            return std::unexpected(static_cast<Status>(status));
        }
        return std::span<const uint8_t>{dataset, size};
    }

    /// Outgoing route: drop the cached dataset, so `output()` waits for a new message.
    void invalidate(RouteId id)
    {
        hypha_gateway_endpoint_invalidate(this->host, id);
    }

    void countForwarded(RouteId id)
    {
        hypha_gateway_endpoint_count(this->host, id, HYPHA_GATEWAY_COUNT_FORWARDED);
    }

    void countRefused(RouteId id)
    {
        hypha_gateway_endpoint_count(this->host, id, HYPHA_GATEWAY_COUNT_REFUSED);
    }

    void countStale(RouteId id)
    {
        hypha_gateway_endpoint_count(this->host, id, HYPHA_GATEWAY_COUNT_STALE);
    }

    std::optional<RouteCounters> counters(RouteId id) const
    {
        RouteCounters counters{};
        if (!hypha_gateway_endpoint_counters(this->host, id, &counters)) {
            return std::nullopt;
        }
        return counters;
    }

  private:
    HyphaGatewayHost* host;
};

/// A bridge of a custom transport: the fieldbus side of the routes of one `endpoint.kind`.
class Bridge
{
  public:
    virtual ~Bridge() = default;

    /// Read the route's parameters, open its fieldbus side and `endpoints.add()` it.
    [[nodiscard]] virtual std::expected<RouteId, Error>
    add(Endpoints& endpoints, const Route& route) = 0;

    /// Close the fieldbus side of a route and `endpoints.remove()` it.
    virtual bool remove(Endpoints& endpoints, RouteId id) = 0;

    /// One cycle: fieldbus input to the bus, then bus input to the fieldbus. Never blocks.
    virtual void cycle(Endpoints& endpoints) = 0;

    virtual HealthCheck health() const = 0;
};

/// One bridge of a gateway, for `runGateway()`.
struct BridgeFactory
{
    HyphaGatewayBridgeFactory table{};
    std::shared_ptr<void>     state;  ///< What `table.context` points to.
};

using BridgeCreate = std::function<std::expected<std::unique_ptr<Bridge>, Error>()>;

namespace detail {

struct CustomState
{
    std::string  kind;
    BridgeCreate create;
};

inline Guarded<Bridge>& guarded(void* self)
{
    return *static_cast<Guarded<Bridge>*>(self);
}

inline int32_t bridgeAdd(
    void*                    self,
    HyphaGatewayHost*        host,
    const HyphaGatewayRoute* route,
    uint64_t*                id,
    HyphaGatewayReason*      reason
) noexcept
{
    return guarded(self).status("Bridge::add", reason, [&](Bridge& bridge) -> int32_t {
        Endpoints   endpoints(host);
        const Route copy = readRoute(route, reason);
        const auto  added = bridge.add(endpoints, copy);
        if (!added.has_value()) {
            return refuse(reason, added.error());
        }
        *id = *added;
        return HYPHA_GATEWAY_OK;
    });
}

inline bool bridgeRemove(void* self, HyphaGatewayHost* host, uint64_t id) noexcept
{
    return guarded(self).run("Bridge::remove", false, [&](Bridge& bridge) {
        Endpoints endpoints(host);
        return bridge.remove(endpoints, id);
    });
}

inline void bridgeCycle(void* self, HyphaGatewayHost* host) noexcept
{
    static_cast<void>(guarded(self).run("Bridge::cycle", false, [&](Bridge& bridge) {
        Endpoints endpoints(host);
        bridge.cycle(endpoints);
        return true;
    }));
}

/// A faulted bridge reads as an error with the exception's text.
inline void bridgeHealth(void* self, HyphaGatewayCheck* check) noexcept
{
    Guarded<Bridge>&   held = guarded(self);
    HealthCheck        health = held.run("Bridge::health", HealthCheck{}, [](const Bridge& bridge) {
        return bridge.health();
    });
    const std::string& fault = held.fault();
    const std::string& message = fault.empty() ? health.message : fault;
    hypha_gateway_check_set(
        check,
        static_cast<uint8_t>(fault.empty() ? health.level : HealthLevel::Error),
        health.name.data(),
        health.name.size(),
        message.data(),
        message.size()
    );
}

inline void bridgeDestroy(void* self) noexcept
{
    delete static_cast<Guarded<Bridge>*>(self);
}

inline int32_t
bridgeCreate(void* context, HyphaGatewayBridge* bridge, HyphaGatewayReason* reason) noexcept
{
    const auto* state = static_cast<const CustomState*>(context);
    if (!state->create) {
        return refuse(reason, Status::Config, "bridge factory is empty");
    }
    try {
        auto created = state->create();
        if (!created.has_value()) {
            return refuse(reason, created.error());
        }
        if (*created == nullptr) {
            return refuse(reason, Status::Backend, "bridge factory returned null");
        }
        *bridge = HyphaGatewayBridge{
            .self = new Guarded<Bridge>(std::move(*created)),
            .add = bridgeAdd,
            .remove = bridgeRemove,
            .cycle = bridgeCycle,
            .health = bridgeHealth,
            .destroy = bridgeDestroy,
        };
    } catch (...) {
        return refuse(reason, Status::Backend, thrown("the bridge factory"));
    }
    return HYPHA_GATEWAY_OK;
}

}  // namespace detail

/// The bridge of the routes whose `endpoint.kind` is `kind`. The gateway calls `create`
/// once per life: again after simulated time went back.
inline BridgeFactory customBridge(std::string kind, BridgeCreate create)
{
    auto          state = std::make_shared<detail::CustomState>(std::move(kind), std::move(create));
    BridgeFactory factory;
    factory.table.revision = HYPHA_GATEWAY_PLUGIN_REVISION;
    factory.table.type = HYPHA_GATEWAY_BRIDGE_CUSTOM;
    factory.table.kind = HyphaGatewayText{state->kind.data(), state->kind.size()};
    factory.table.context = state.get();
    factory.table.create_bridge = detail::bridgeCreate;
    factory.state = std::move(state);
    return factory;
}

/// The built-in UDP bridge, `endpoint.kind = "udp"`.
inline BridgeFactory udpBridge()
{
    BridgeFactory factory;
    factory.table.revision = HYPHA_GATEWAY_PLUGIN_REVISION;
    factory.table.type = HYPHA_GATEWAY_BRIDGE_UDP;
    return factory;
}

/// Run a gateway node: `<name> <manifest.toml> [node name]`. Returns the exit code of a
/// node: 0 after a clean stop, 2 for wrong arguments, 78 for a refused manifest, bridge
/// or route, 70 for a failed run.
inline int
runGateway(int argc, char** argv, const char* name, const std::vector<BridgeFactory>& factories)
{
    std::vector<HyphaGatewayBridgeFactory> tables;
    tables.reserve(factories.size());
    for (const BridgeFactory& factory : factories) {
        tables.push_back(factory.table);
    }
    return hypha_gateway_run(argc, argv, name, tables.data(), tables.size());
}

}  // namespace hypha::gateway
