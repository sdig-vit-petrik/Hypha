#pragma once

/// @file
/// The interface a TRDP process-data stack implements for bus_trdp_bridge. It names no
/// vendor type: an adapter outside this repository wraps a stack behind it and defines
/// createTrdpDriver(). Installed with the SDK; built in with HYPHA_GATEWAY_TRDP_ADAPTER.

#include <cstddef>
#include <cstdint>
#include <expected>
#include <memory>
#include <span>
#include <string>
#include <vector>

namespace hypha::gateway::trdp {

/// @brief A dataset element type, as IEC 61375-2-3 numbers it.
enum class ElementType : uint8_t {
    Bool8 = 1,
    Char8 = 2,
    Int8 = 4,
    Int16 = 5,
    Int32 = 6,
    Int64 = 7,
    UInt8 = 8,
    UInt16 = 9,
    UInt32 = 10,
    UInt64 = 11,
    Real32 = 12,
    Real64 = 13,
};

/// @brief One element of a dataset: @p count values of @p type in a row.
struct DataSetElement
{
    ElementType type{ElementType::UInt8};
    uint32_t    count{1};

    bool operator==(const DataSetElement&) const = default;
};

/// @brief A dataset, built at run time from a route's layout: each field's container in
///        offset order, and the bytes between them (padding, a CRC) as UInt8 arrays.
struct DataSet
{
    uint32_t                    id{0};  ///< The route's ComId.
    std::vector<DataSetElement> elements;
    size_t                      size{0};  ///< The bytes of the dataset.
};

/// @brief One PD port: the ComId, its address and its cycle.
struct PdPort
{
    uint32_t    comId{0};
    std::string ip;  ///< Destination of a source, source or group of a sink; may be empty.
    uint32_t    periodMs{0};  ///< Send cycle of a source; receive timeout of a sink.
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

    /// Subscribe to @p port with the layout @p dataset.
    [[nodiscard]] virtual std::expected<void, std::string>
    openSink(const PdPort& port, const DataSet& dataset) = 0;

    /// Publish @p port with the layout @p dataset. It sends nothing before the first put().
    [[nodiscard]] virtual std::expected<void, std::string>
    openSource(const PdPort& port, const DataSet& dataset) = 0;

    /// Close the sink or source of @p comId.
    virtual void close(uint32_t comId) = 0;

    /// Copy the newest telegram's dataset of the sink @p comId into @p buffer.
    /// When PdReceive::size exceeds @p buffer, no byte past it is written.
    virtual PdReceive get(uint32_t comId, std::span<uint8_t> buffer) = 0;

    /// Set the dataset the source @p comId sends each period from now on.
    [[nodiscard]] virtual std::expected<void, std::string>
    put(uint32_t comId, std::span<const uint8_t> dataset) = 0;

    /// Stop the source @p comId sending until the next put(): its peers' timeouts fire.
    virtual void stop(uint32_t comId) = 0;

    /// Let the stack do its work for one bridge cycle: receive, send, time out.
    virtual void process() = 0;
};

/// @brief Defined by the adapter that HYPHA_GATEWAY_TRDP_ADAPTER names.
std::expected<std::unique_ptr<ITrdpDriver>, std::string> createTrdpDriver();

}  // namespace hypha::gateway::trdp
