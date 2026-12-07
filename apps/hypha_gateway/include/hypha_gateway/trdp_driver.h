#pragma once

/// @file
/// The interface a TRDP process-data stack implements for TrdpBridge. It names no vendor
/// type: an application links hypha::gateway against the installed SDK, wraps its stack
/// behind ITrdpDriver, and passes its factory to trdpBridge() in runGateway().

#include <cstddef>
#include <cstdint>
#include <expected>
#include <memory>
#include <span>
#include <string>

namespace hypha::gateway::trdp {

/// @brief One PD port: the ComId, its address, its cycle and the bytes of its dataset.
///        The dataset is opaque to the stack: the bridge's plan writes and reads every
///        field in the route's byte order, so the driver must not marshal it.
struct PdPort
{
    uint32_t    comId{0};
    std::string ip;  ///< Destination of a source, source or group of a sink; may be empty.
    uint32_t    periodMs{0};  ///< Send cycle of a source; receive timeout of a sink.
    size_t      datasetSize{0};  ///< The bytes of the dataset.
};

/// @brief What a sink holds.
enum class PdState : uint8_t {
    Fresh,  ///< A telegram arrived within the sink's timeout.
    NoData,  ///< No telegram arrived since the sink opened.
    TimedOut,  ///< The last telegram is older than the sink's timeout.
    Corrupt,  ///< The stack refused the last telegram (header FCS, version, length).
};

/// @brief The outcome of PD get().
struct PdReceive
{
    PdState  state{PdState::NoData};
    size_t   size{0};  ///< The dataset bytes of the telegram, also past the buffer's end.
    uint32_t sequence{0};  ///< The telegram's sequence counter.
};

/// @brief A TRDP PD stack. The bridge calls it from one thread.
class ITrdpDriver
{
  public:
    virtual ~ITrdpDriver() = default;

    /// Subscribe to @p port.
    [[nodiscard]] virtual std::expected<void, std::string> openSink(const PdPort& port) = 0;

    /// Publish @p port. It sends nothing before the first put().
    [[nodiscard]] virtual std::expected<void, std::string> openSource(const PdPort& port) = 0;

    /// Close the sink or source of @p comId.
    virtual void close(uint32_t comId) = 0;

    /// Copy the newest telegram's dataset of the sink @p comId into @p buffer.
    /// When PdReceive::size exceeds @p buffer, no byte past it is written.
    virtual PdReceive get(uint32_t comId, std::span<uint8_t> buffer) = 0;

    /// Set the dataset the source @p comId sends each period from now on, byte for byte.
    [[nodiscard]] virtual std::expected<void, std::string>
    put(uint32_t comId, std::span<const uint8_t> dataset) = 0;

    /// Stop the source @p comId sending until the next put(): its peers' timeouts fire.
    virtual void stop(uint32_t comId) = 0;

    /// Let the stack do its work for one bridge cycle: receive, send, time out.
    virtual void process() = 0;
};

}  // namespace hypha::gateway::trdp
