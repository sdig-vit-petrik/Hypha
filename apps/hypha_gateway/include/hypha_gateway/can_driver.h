#pragma once

/// @file
/// The interface a CANopen stack implements for bus_can_bridge: Object Dictionary access
/// by index and subindex. It names no vendor type: an adapter outside this repository
/// wraps a stack behind it and defines createCanOdDriver(). Installed with the SDK; built
/// in with HYPHA_GATEWAY_CANOPEN_ADAPTER.

#include <cstdint>
#include <expected>
#include <memory>
#include <span>
#include <string>

namespace hypha::gateway::canopen {

/// @brief The state of the CAN bus as the stack sees it.
enum class BusState : uint8_t {
    Operational,
    Fault,  ///< Bus-off, a lost node, a stopped stack: no entry is trusted.
};

/// @brief A CANopen stack. Every function is safe to call from any thread.
class ICanOdDriver
{
  public:
    virtual ~ICanOdDriver() = default;

    /// Open the Object Dictionary of @p nodeId.
    [[nodiscard]] virtual std::expected<void, std::string> open(uint8_t nodeId) = 0;

    /// Close the Object Dictionary of @p nodeId.
    virtual void close(uint8_t nodeId) = 0;

    /// Read the entry @p index : @p subindex of @p nodeId into @p value, all its bytes.
    [[nodiscard]] virtual std::expected<void, std::string>
    read(uint8_t nodeId, uint16_t index, uint8_t subindex, std::span<uint8_t> value) = 0;

    /// Write @p value, little-endian as CANopen stores it, to the entry of @p nodeId.
    [[nodiscard]] virtual std::expected<void, std::string>
    write(uint8_t nodeId, uint16_t index, uint8_t subindex, std::span<const uint8_t> value) = 0;

    /// The bus state now.
    virtual BusState state() = 0;
};

/// @brief Defined by the adapter that HYPHA_GATEWAY_CANOPEN_ADAPTER names.
std::expected<std::unique_ptr<ICanOdDriver>, std::string> createCanOdDriver();

}  // namespace hypha::gateway::canopen
