#pragma once

/// @file
/// The typed publish/subscribe surface built over the C ABI raw endpoints.

#include "hypha/backend/endpoint_factory.h"
#include "hypha/backend/ros1_codec.h"
#include "hypha/detail/report.h"
#include "hypha/loan.h"
#include "hypha/options.h"
#include "hypha/status.h"
#include "hypha/view.h"

#include <atomic>
#include <cstddef>
#include <cstdint>
#include <expected>
#include <functional>
#include <memory>
#include <optional>
#include <string>

namespace hypha::backend {

template <typename M>
struct MessageTraits
{
    using ConstPtr = std::shared_ptr<const M>;
};

/// A subscriber of views receives ViewPtr<M>, which reads the sample in place.
template <typename M>
struct MessageTraits<View<M>>
{
    using ConstPtr = ViewPtr<M>;
};

/// @brief The options of a typed publisher that holds @p loanedSamples loans at once (zero:
///        the library's default). Without a maxPayloadDynamic() option it is growable.
inline HyphaPublisherOptions
typedPublisherOptions(const hypha::detail::EndpointSettings& settings, uint32_t loanedSamples)
{
    HyphaPublisherOptions options =
        publisherOptions(settings.latch, settings.maxPayloadDynamic.value_or(0));
    options.loaned_samples = loanedSamples;
    return options;
}

/// @brief Typed publisher that encodes into shared transport memory. A node publishes through
///        an Output port; this handle opens the endpoint the port binds, and sends the node's
///        own `~/state` report.
template <typename M>
class PublisherHandle
{
  public:
    PublisherHandle() = default;

    PublisherHandle(const std::string& topic, const HyphaPublisherOptions& options)
        : raw(hypha::backend::publishRaw(
              topic, codec::dataType<M>(), codec::md5Sum<M>(), codec::definition<M>(), options
          ))
    {
    }

    /// @brief Encode and send. A message with `header.seq` gets the next sequence number
    ///        of this endpoint, shared by every Publisher copy that holds it.
    [[nodiscard]] Status publish(const M& message)
    {
        const size_t                        length = codec::encodedLength(message);
        std::expected<LoanedBuffer, Status> loaned = this->raw.loan(length);
        if (!loaned.has_value()) {
            return loaned.error();
        }
        // The unchecked encode needs a loan of exactly the length just taken.
        if (loaned->size() != length
            || !codec::detail::encodeWithSeq(message, loaned->data(), length, this->seq_++)) {
            return HYPHA_STATUS_INVALID_SCHEMA;
        }
        return this->raw.publishLoan(std::move(*loaned));
    }

#if defined(HYPHA_FEATURE_TESTING)
    /// @brief Reserve a slot for @p head with @p capacity bytes in its loaned field, which
    ///        must be empty. A refusal takes no sequence. See testing::Publisher<M>::loan().
    [[nodiscard]] std::expected<Loan<M>, Status> loan(M head, size_t capacity)
    {
        using Element = typename Loan<M>::Element;
        const auto& field = head.*message_traits::LoanedField<M>::member;
        const bool  refused = !field.empty() || capacity % sizeof(Element) != 0
                           || capacity / sizeof(Element) > UINT32_MAX;
        if (refused) {
            return std::unexpected(Status(HYPHA_STATUS_INVALID_ARGUMENT));
        }
        detail::GapStream<detail::LoanedFieldType<M>> measured(
            nullptr, static_cast<size_t>(-1), &field, 0, capacity
        );
        ros::serialization::serialize(measured, head);
        if (!measured.complete()) {
            return std::unexpected(Status(HYPHA_STATUS_INVALID_SCHEMA));
        }
        std::expected<LoanedBuffer, Status> reserved = this->raw.reserve(measured.length());
        if (!reserved.has_value()) {
            return std::unexpected(reserved.error());
        }
        return Loan<M>(
            std::move(head),
            std::move(*reserved),
            this,
            measured.gapOffset(),
            capacity,
            measured.length() - capacity
        );
    }

    /// @brief Encode the small fields around the first @p used bytes of the loaned field and
    ///        send them, in one pass over the head. See Publisher<M>::publish(Loan<M>&&, size_t).
    [[nodiscard]] Status publish(Loan<M>&& loan, size_t used)
    {
        if (loan.owner_ != this) {
            return HYPHA_STATUS_INVALID_ARGUMENT;
        }
        // The sequence is taken only once nothing can refuse the frame but the send.
        const std::expected<size_t, Status> total = loan.seal(used, [this] {
            return this->seq_++;
        });
        if (!total.has_value()) {
            return total.error();
        }
        if (*total < loan.buffer_.size()) {
            const Status shrunk = loan.buffer_.shrink(*total);
            if (shrunk != HYPHA_STATUS_OK) {
                return shrunk;
            }
        }
        return this->raw.publishLoan(std::move(loan.buffer_));
    }
#endif

    std::optional<size_t> subscriberCount() const
    {
        return this->raw.subscriberCount();
    }

    bool isValid() const
    {
        return this->raw.isValid();
    }

    Status creationStatus() const
    {
        return this->raw.creationStatus();
    }

    const std::string& topic() const
    {
        return this->raw.topic();
    }

    HyphaPublisher* transfer()
    {
        return this->raw.transfer();
    }

  private:
    RawPublisherHandle    raw;
    std::atomic<uint32_t> seq_{0};
};

}  // namespace hypha::backend
