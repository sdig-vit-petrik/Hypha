#pragma once

/// @file
/// The interface of a CANopen stack, and the gateway's CANopen bridge over it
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

namespace hypha::gateway::canopen {

enum class BusState : uint8_t {
    Operational = HYPHA_GATEWAY_CAN_OPERATIONAL,
    Fault = HYPHA_GATEWAY_CAN_FAULT,  ///< Bus-off, a lost node, a stopped stack.
};

/// A CANopen stack: Object Dictionary access by index and subindex. One thread calls it.
/// An exception that escapes a function faults the driver (`guarded.h`): each later open,
/// read and write is refused with its text, and the bus reads as faulted.
class ICanOdDriver
{
  public:
    virtual ~ICanOdDriver() = default;

    [[nodiscard]] virtual std::expected<void, std::string> open(uint8_t nodeId) = 0;

    virtual void close(uint8_t nodeId) = 0;

    /// Read all the bytes of the entry into `value`.
    [[nodiscard]] virtual std::expected<void, std::string>
    read(uint8_t nodeId, uint16_t index, uint8_t subindex, std::span<uint8_t> value) = 0;

    /// Write the value, little-endian as CANopen stores it.
    [[nodiscard]] virtual std::expected<void, std::string>
    write(uint8_t nodeId, uint16_t index, uint8_t subindex, std::span<const uint8_t> value) = 0;

    virtual BusState state() = 0;
};

using DriverCreate = std::function<std::expected<std::unique_ptr<ICanOdDriver>, std::string>()>;

namespace detail {

inline gateway::detail::Guarded<ICanOdDriver>& guarded(void* self)
{
    return *static_cast<gateway::detail::Guarded<ICanOdDriver>*>(self);
}

inline int32_t done(const std::expected<void, std::string>& result, HyphaGatewayReason* reason)
{
    if (result.has_value()) {
        return HYPHA_GATEWAY_OK;
    }
    return gateway::detail::refuse(reason, Status::Backend, result.error());
}

inline int32_t open(void* self, uint8_t nodeId, HyphaGatewayReason* why) noexcept
{
    return guarded(self).status("ICanOdDriver::open", why, [&](ICanOdDriver& driver) {
        return done(driver.open(nodeId), why);
    });
}

inline void close(void* self, uint8_t nodeId) noexcept
{
    static_cast<void>(guarded(self).run("ICanOdDriver::close", false, [&](ICanOdDriver& driver) {
        driver.close(nodeId);
        return true;
    }));
}

inline int32_t read(
    void*               self,
    uint8_t             nodeId,
    uint16_t            index,
    uint8_t             subindex,
    uint8_t*            value,
    size_t              size,
    HyphaGatewayReason* why
) noexcept
{
    return guarded(self).status("ICanOdDriver::read", why, [&](ICanOdDriver& driver) {
        return done(driver.read(nodeId, index, subindex, std::span<uint8_t>{value, size}), why);
    });
}

inline int32_t write(
    void*               self,
    uint8_t             nodeId,
    uint16_t            index,
    uint8_t             subindex,
    const uint8_t*      value,
    size_t              size,
    HyphaGatewayReason* why
) noexcept
{
    return guarded(self).status("ICanOdDriver::write", why, [&](ICanOdDriver& driver) {
        const std::span<const uint8_t> bytes{value, size};
        return done(driver.write(nodeId, index, subindex, bytes), why);
    });
}

inline uint8_t state(void* self) noexcept
{
    const uint8_t failed = HYPHA_GATEWAY_CAN_FAULT;
    return guarded(self).run("ICanOdDriver::state", failed, [](ICanOdDriver& driver) {
        return static_cast<uint8_t>(driver.state());
    });
}

inline void destroy(void* self) noexcept
{
    delete static_cast<gateway::detail::Guarded<ICanOdDriver>*>(self);
}

inline int32_t
create(void* context, HyphaGatewayCanDriver* table, HyphaGatewayReason* reason) noexcept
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
        *table = HyphaGatewayCanDriver{
            .self = new gateway::detail::Guarded<ICanOdDriver>(std::move(*created)),
            .open = open,
            .close = close,
            .read = read,
            .write = write,
            .state = state,
            .destroy = destroy,
        };
    } catch (...) {
        const std::string said = gateway::detail::thrown("the CANopen driver factory");
        return gateway::detail::refuse(reason, Status::Backend, said);
    }
    return HYPHA_GATEWAY_OK;
}

}  // namespace detail
}  // namespace hypha::gateway::canopen

namespace hypha::gateway {

/// The built-in CANopen bridge, `endpoint.kind = "canopen"`, over the stack `create`
/// makes. The gateway calls `create` once per life: again after simulated time went back.
inline BridgeFactory canBridge(canopen::DriverCreate create)
{
    auto          state = std::make_shared<canopen::DriverCreate>(std::move(create));
    BridgeFactory factory;
    factory.table.revision = HYPHA_GATEWAY_PLUGIN_REVISION;
    factory.table.type = HYPHA_GATEWAY_BRIDGE_CANOPEN;
    factory.table.context = state.get();
    factory.table.create_canopen = canopen::detail::create;
    factory.state = std::move(state);
    return factory;
}

}  // namespace hypha::gateway
