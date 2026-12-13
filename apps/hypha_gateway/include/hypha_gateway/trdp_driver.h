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

/// A TRDP process-data stack. One thread calls it. An exception that escapes a function
/// faults the driver (`guarded.h`): each later open and put is refused with its text, and
/// each sink reads as corrupt.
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

inline gateway::detail::Guarded<ITrdpDriver>& guarded(void* self)
{
    return *static_cast<gateway::detail::Guarded<ITrdpDriver>*>(self);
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
openSink(void* self, const HyphaGatewayPdPort* from, HyphaGatewayReason* why) noexcept
{
    return guarded(self).status("ITrdpDriver::openSink", why, [&](ITrdpDriver& driver) {
        return done(driver.openSink(port(from)), why);
    });
}

inline int32_t
openSource(void* self, const HyphaGatewayPdPort* from, HyphaGatewayReason* why) noexcept
{
    return guarded(self).status("ITrdpDriver::openSource", why, [&](ITrdpDriver& driver) {
        return done(driver.openSource(port(from)), why);
    });
}

inline void close(void* self, uint32_t comId) noexcept
{
    static_cast<void>(guarded(self).run("ITrdpDriver::close", false, [&](ITrdpDriver& driver) {
        driver.close(comId);
        return true;
    }));
}

inline HyphaGatewayPdReceive get(void* self, uint32_t comId, uint8_t* buffer, size_t size) noexcept
{
    const HyphaGatewayPdReceive failed{.state = HYPHA_GATEWAY_PD_CORRUPT, .size = 0, .sequence = 0};
    return guarded(self).run("ITrdpDriver::get", failed, [&](ITrdpDriver& driver) {
        const PdReceive got = driver.get(comId, std::span<uint8_t>{buffer, size});
        return HyphaGatewayPdReceive{
            .state = static_cast<uint8_t>(got.state),
            .size = got.size,
            .sequence = got.sequence,
        };
    });
}

inline int32_t put(
    void* self, uint32_t comId, const uint8_t* dataset, size_t size, HyphaGatewayReason* why
) noexcept
{
    return guarded(self).status("ITrdpDriver::put", why, [&](ITrdpDriver& driver) {
        return done(driver.put(comId, std::span<const uint8_t>{dataset, size}), why);
    });
}

inline void stop(void* self, uint32_t comId) noexcept
{
    static_cast<void>(guarded(self).run("ITrdpDriver::stop", false, [&](ITrdpDriver& driver) {
        driver.stop(comId);
        return true;
    }));
}

inline void process(void* self) noexcept
{
    static_cast<void>(guarded(self).run("ITrdpDriver::process", false, [](ITrdpDriver& driver) {
        driver.process();
        return true;
    }));
}

inline void destroy(void* self) noexcept
{
    delete static_cast<gateway::detail::Guarded<ITrdpDriver>*>(self);
}

inline int32_t
create(void* context, HyphaGatewayTrdpDriver* table, HyphaGatewayReason* reason) noexcept
{
    const auto* make = static_cast<const DriverCreate*>(context);
    if (!*make) {
        return gateway::detail::refuse(reason, Status::Config, "driver factory is empty");
    }
    try {
        auto created = (*make)();
        if (!created.has_value()) {
            return gateway::detail::refuse(reason, Status::Backend, created.error());
        }
        if (*created == nullptr) {
            return gateway::detail::refuse(reason, Status::Backend, "driver factory returned null");
        }
        *table = HyphaGatewayTrdpDriver{
            .self = new gateway::detail::Guarded<ITrdpDriver>(std::move(*created)),
            .open_sink = openSink,
            .open_source = openSource,
            .close = close,
            .get = get,
            .put = put,
            .stop = stop,
            .process = process,
            .destroy = destroy,
        };
    } catch (...) {
        const std::string said = gateway::detail::thrown("the TRDP driver factory");
        return gateway::detail::refuse(reason, Status::Backend, said);
    }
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
