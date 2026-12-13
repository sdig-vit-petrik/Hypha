#pragma once

/// @file
/// The interface of a TRDP process-data stack, and the gateway's TRDP bridge over it
/// (docs/gateway.md). The bridge itself is in the gateway's static library.

#include "hypha_gateway/bridge.h"

#include <cstddef>
#include <cstdint>
#include <expected>
#include <functional>
#include <memory>
#include <span>
#include <string>
#include <utility>

namespace hypha::gateway::trdp {

/// One PD port. The dataset is opaque to the stack: it must not marshal it.
struct PdPort
{
    uint32_t    comId{0};
    std::string ip;  ///< Destination of a source, source or group of a sink; may be empty.
    uint32_t    periodMs{0};  ///< Send cycle of a source; receive timeout of a sink.
    size_t      datasetSize{0};  ///< The bytes of the dataset.
};

enum class PdState : uint8_t {
    Fresh = HYPHA_GATEWAY_PD_FRESH,  ///< A telegram arrived within the sink's timeout.
    NoData = HYPHA_GATEWAY_PD_NO_DATA,  ///< No telegram arrived since the sink opened.
    TimedOut = HYPHA_GATEWAY_PD_TIMED_OUT,  ///< The last telegram is older than the timeout.
    Corrupt = HYPHA_GATEWAY_PD_CORRUPT,  ///< The stack refused the last telegram.
};

struct PdReceive
{
    PdState  state{PdState::NoData};
    size_t   size{0};  ///< The dataset bytes of the telegram, also past the buffer's end.
    uint32_t sequence{0};  ///< The telegram's sequence counter.
};

/// A TRDP process-data stack. One thread calls it. A function that lets an exception
/// escape ends the process.
class ITrdpDriver
{
  public:
    virtual ~ITrdpDriver() = default;

    [[nodiscard]] virtual std::expected<void, std::string> openSink(const PdPort& port) = 0;

    /// A source sends nothing before the first `put()`.
    [[nodiscard]] virtual std::expected<void, std::string> openSource(const PdPort& port) = 0;

    virtual void close(uint32_t comId) = 0;

    /// Copy the newest telegram's dataset into the buffer; write no byte past its end.
    virtual PdReceive get(uint32_t comId, std::span<uint8_t> buffer) = 0;

    /// Set the dataset the source sends each period from now on.
    [[nodiscard]] virtual std::expected<void, std::string>
    put(uint32_t comId, std::span<const uint8_t> dataset) = 0;

    /// Stop the source sending until the next `put()`: its peers' timeouts fire.
    virtual void stop(uint32_t comId) = 0;

    /// The stack's work for one bridge cycle: receive, send, time out.
    virtual void process() = 0;
};

using DriverCreate = std::function<std::expected<std::unique_ptr<ITrdpDriver>, std::string>()>;

namespace detail {

inline ITrdpDriver& driver(void* self)
{
    return *static_cast<ITrdpDriver*>(self);
}

inline int32_t done(const std::expected<void, std::string>& result, HyphaGatewayReason* reason)
{
    if (result.has_value()) {
        return HYPHA_GATEWAY_OK;
    }
    return gateway::detail::refuse(reason, Status::Backend, result.error());
}

inline PdPort port(const HyphaGatewayPdPort* from)
{
    return PdPort{
        .comId = from->com_id,
        .ip = gateway::detail::copy(from->ip),
        .periodMs = from->period_ms,
        .datasetSize = from->dataset_size,
    };
}

inline int32_t
create(void* context, HyphaGatewayTrdpDriver* table, HyphaGatewayReason* reason) noexcept
{
    const auto* make = static_cast<const DriverCreate*>(context);
    if (!*make) {
        return gateway::detail::refuse(reason, Status::Config, "driver factory is empty");
    }
    auto created = (*make)();
    if (!created.has_value()) {
        return gateway::detail::refuse(reason, Status::Backend, created.error());
    }
    if (*created == nullptr) {
        return gateway::detail::refuse(reason, Status::Backend, "driver factory returned null");
    }
    *table = HyphaGatewayTrdpDriver{
        .self = created->release(),
        .open_sink =
            [](void* self, const HyphaGatewayPdPort* from, HyphaGatewayReason* why) noexcept {
                return done(driver(self).openSink(port(from)), why);
            },
        .open_source =
            [](void* self, const HyphaGatewayPdPort* from, HyphaGatewayReason* why) noexcept {
                return done(driver(self).openSource(port(from)), why);
            },
        .close =
            [](void* self, uint32_t comId) noexcept {
                driver(self).close(comId);
            },
        .get =
            [](void* self, uint32_t comId, uint8_t* buffer, size_t size) noexcept {
                const PdReceive got = driver(self).get(comId, std::span<uint8_t>{buffer, size});
                return HyphaGatewayPdReceive{
                    .state = static_cast<uint8_t>(got.state),
                    .size = got.size,
                    .sequence = got.sequence,
                };
            },
        .put =
            [](void*               self,
               uint32_t            comId,
               const uint8_t*      dataset,
               size_t              size,
               HyphaGatewayReason* why) noexcept {
                return done(driver(self).put(comId, std::span<const uint8_t>{dataset, size}), why);
            },
        .stop =
            [](void* self, uint32_t comId) noexcept {
                driver(self).stop(comId);
            },
        .process =
            [](void* self) noexcept {
                driver(self).process();
            },
        .destroy =
            [](void* self) noexcept {
                delete static_cast<ITrdpDriver*>(self);
            },
    };
    return HYPHA_GATEWAY_OK;
}

}  // namespace detail
}  // namespace hypha::gateway::trdp

namespace hypha::gateway {

/// The built-in TRDP bridge, `endpoint.kind = "trdp"`, over the stack `create` makes. The
/// gateway calls `create` once per life: again after simulated time went back.
inline BridgeFactory trdpBridge(trdp::DriverCreate create)
{
    auto          state = std::make_shared<trdp::DriverCreate>(std::move(create));
    BridgeFactory factory;
    factory.table.revision = HYPHA_GATEWAY_PLUGIN_REVISION;
    factory.table.type = HYPHA_GATEWAY_BRIDGE_TRDP;
    factory.table.context = state.get();
    factory.table.create_trdp = trdp::detail::create;
    factory.state = std::move(state);
    return factory;
}

}  // namespace hypha::gateway
