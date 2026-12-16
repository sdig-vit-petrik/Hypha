#pragma once

#include "hypha/backend/handles.h"
#include "hypha/hypha_ffi.h"
#include "hypha/status.h"
#include "hypha_base/time.h"

#include <cstddef>
#include <cstdint>
#include <expected>
#include <optional>
#include <string>
#include <vector>

namespace hypha::backend {

/// @return The number of subscribers of @p publisher, or no value when the transport
///         cannot count them.
std::optional<size_t> publisherSubscriberCount(const HyphaPublisher* publisher);

class LoanedBuffer
{
  public:
    LoanedBuffer() = default;
    LoanedBuffer(const LoanedBuffer&) = delete;
    LoanedBuffer& operator=(const LoanedBuffer&) = delete;

    LoanedBuffer(LoanedBuffer&& other) noexcept;
    LoanedBuffer& operator=(LoanedBuffer&& other) noexcept;
    ~LoanedBuffer() = default;

    uint8_t* data()
    {
        return this->writable;
    }

    size_t size() const
    {
        return this->length;
    }

    /// @brief Stamp the frame with framework time @p sent instead of the framework clock.
    [[nodiscard]] Status setFrameworkSent(hypha::Time sent);

#if defined(HYPHA_FEATURE_TESTING)
    /// @brief Send only the first @p size bytes, for a message that came out shorter than
    ///        the buffer.
    [[nodiscard]] Status shrink(size_t size);
#endif

  private:
    friend class RawPublisherHandle;

    LoanedBuffer(HyphaLoan* handle, uint8_t* bytes, size_t size);
    HyphaLoan* release();

    UniqueLoan loan;
    uint8_t*   writable{nullptr};
    size_t     length{0};
    int64_t    frameworkSentNanos{-1};
};

/// The options of a publisher. A zero @p maxPayloadBytes is growable.
inline HyphaPublisherOptions publisherOptions(bool latch, uint64_t maxPayloadBytes = 0)
{
    HyphaPublisherOptions options{};
    options.size = sizeof(HyphaPublisherOptions);
    options.latch = latch ? 1 : 0;
    options.max_payload = maxPayloadBytes;
    return options;
}

/// The delay before a subscriber with no publisher warns. Zero disables the warning.
inline constexpr int64_t DEFAULT_NO_PUBLISHER_WARNING_NANOS =
    static_cast<int64_t>(HYPHA_DEFAULT_NO_PUBLISHER_WARNING_NANOS);

/// The options of a subscriber with a queue of @p queueSize samples. Zero is the library's
/// default depth; a depth the library does not admit is InvalidArgument when it opens.
inline HyphaSubscriberOptions subscriberOptions(size_t queueSize)
{
    HyphaSubscriberOptions options{};
    options.size = sizeof(HyphaSubscriberOptions);
    options.depth = queueSize;
    options.no_publisher_warning_after_nanos =
        static_cast<uint64_t>(DEFAULT_NO_PUBLISHER_WARNING_NANOS);
    return options;
}

class RawPublisherHandle
{
  public:
    RawPublisherHandle() = default;

    RawPublisherHandle(
        std::string                  topic,
        std::string                  dataType,
        std::string                  md5,
        const std::string&           definition,
        const HyphaPublisherOptions& options
    );

    RawPublisherHandle(const RawPublisherHandle&) = delete;
    RawPublisherHandle& operator=(const RawPublisherHandle&) = delete;

    RawPublisherHandle(RawPublisherHandle&& other) noexcept;
    RawPublisherHandle& operator=(RawPublisherHandle&& other) noexcept;
    ~RawPublisherHandle() = default;

    [[nodiscard]] Status publish(const std::vector<uint8_t>& bytes) const;
    [[nodiscard]] std::expected<LoanedBuffer, Status> loan(size_t size) const;
#if defined(HYPHA_FEATURE_TESTING)
    [[nodiscard]] std::expected<LoanedBuffer, Status> reserve(size_t size) const;
#endif
    [[nodiscard]] Status  publishLoan(LoanedBuffer&& loaned) const;
    std::optional<size_t> subscriberCount() const;

    bool isValid() const
    {
        return this->valid;
    }

    Status creationStatus() const
    {
        return this->creation;
    }

    /// Transfer endpoint ownership to an exclusively bound cycle output.
    HyphaPublisher* transfer();

    const std::string& topic() const
    {
        return this->topicName;
    }

  private:
    void take(RawPublisherHandle&& other);

    std::string     topicName;
    std::string     dataTypeName;
    std::string     md5Sum;
    UniquePublisher publisher;
    bool            valid{false};
    Status          creation{HYPHA_STATUS_INVALID_STATE};
};

}  // namespace hypha::backend
