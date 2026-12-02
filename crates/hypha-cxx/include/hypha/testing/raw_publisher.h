#pragma once

/// @file
/// hypha::testing::RawPublisher: the peer side of a test or a benchmark, which publishes raw
/// bytes under an explicit type identity. An application publishes with Publisher<M>.

#include "hypha/backend/endpoint_factory.h"
#include "hypha/backend/raw_publisher.h"
#include "hypha/options.h"
#include "hypha/qos.h"
#include "hypha/raw_api.h"
#include "hypha/status.h"

#include <cstdint>
#include <cstring>
#include <expected>
#include <memory>
#include <optional>
#include <string>
#include <utility>
#include <vector>

namespace hypha::testing {

/// @brief Publishes raw bytes under an explicit type identity. A default-constructed one
///        reports InvalidState on each loan() and publish().
class RawPublisher
{
  public:
    RawPublisher() = default;

    explicit RawPublisher(hypha::backend::RawPublisherHandle handle)
        : held(std::make_shared<hypha::backend::RawPublisherHandle>(std::move(handle)))
    {
    }

    /// Send @p bytes as one frame.
    /// @return The status of the send; InvalidState for a publisher never created.
    [[nodiscard]] Status publish(const std::vector<uint8_t>& bytes) const
    {
        const bool usable = this->held && this->held->isValid();
        if (!usable) {
            return HYPHA_STATUS_INVALID_STATE;
        }
        return this->held->publish(bytes);
    }

    /// @return A writable shared-memory loan that holds zeros, never an earlier frame's
    ///         bytes, or TooLarge above the payload limit, or the refusing status when no
    ///         buffer is free. Never blocks.
    [[nodiscard]] std::expected<hypha::backend::LoanedBuffer, Status> loan(size_t size) const
    {
        const bool usable = this->held && this->held->isValid();
        if (!usable) {
            return std::unexpected(Status::InvalidState);
        }
        std::expected<hypha::backend::LoanedBuffer, Status> loaned = this->held->loan(size);
        // The C ABI loan is unwritten (the encode path fills it whole); an application's
        // loan keeps the zero guarantee.
        if (loaned.has_value() && loaned->size() != 0) {
            std::memset(loaned->data(), 0, loaned->size());
        }
        return loaned;
    }

    /// Send @p loaned, which it consumes: a second call with the same buffer returns
    /// InvalidArgument. A pointer copied out of data() is not valid after the send.
    [[nodiscard]] Status publishLoan(hypha::backend::LoanedBuffer&& loaned) const
    {
        const bool usable = this->held && this->held->isValid();
        if (!usable) {
            return HYPHA_STATUS_INVALID_STATE;
        }
        return this->held->publishLoan(std::move(loaned));
    }

    bool isValid() const
    {
        return this->held && this->held->isValid();
    }

    std::string topic() const
    {
        return this->held ? this->held->topic() : std::string();
    }

    /// @return The connected subscribers, or no value when the count is unavailable.
    std::optional<size_t> subscriberCount() const
    {
        return this->held ? this->held->subscriberCount() : std::nullopt;
    }

    /// @brief The status the library gave when it created the publisher.
    Status creationStatus() const
    {
        return this->held ? Status(this->held->creationStatus()) : Status(Status::InvalidState);
    }

  private:
    std::shared_ptr<hypha::backend::RawPublisherHandle> held;
};

/// @brief A writable buffer in shared transport memory.
using LoanedBuffer = hypha::backend::LoanedBuffer;

/// @brief A publisher of raw bytes under the identity @p type. Options: latched,
///        maxPayloadDynamic(), a Qos.
///
/// Without a Qos it adopts the topic's service, or creates it with the `default` policy.
/// The maxPayloadDynamic of a Qos is not read here.
/// @return The publisher, or the status the library gave when it refused it.
template <PublisherOption... Options>
    requires(hypha::detail::FixedTopicOption<Options> && ...)
[[nodiscard]] std::expected<RawPublisher, Status>
rawPublisher(const std::string& topic, const RawType& type, Options... options)
{
    const hypha::detail::EndpointSettings settings =
        hypha::detail::settingsOf<hypha::detail::EndpointSettings>(options...);
    const uint64_t        payloadBound = settings.maxPayloadDynamic.value_or(0);
    HyphaPublisherOptions raw = hypha::backend::defaultPublisherQos(settings.latch, payloadBound);
    if (settings.qos.has_value()) {
        raw.qos = hypha::detail::declaredQos(*settings.qos, payloadBound);
    }
    RawPublisher created(
        hypha::backend::publishRawWithQos(topic, type.dataType, type.md5, type.definition, raw)
    );
    const Status creation = created.creationStatus();
    if (creation != Status::Ok) {
        return std::unexpected(creation);
    }
    return created;
}

}  // namespace hypha::testing
