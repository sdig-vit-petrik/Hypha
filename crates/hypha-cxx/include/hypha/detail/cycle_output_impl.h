#pragma once

/// @file
/// Member definitions of hypha::Output for large messages written in place (loan(),
/// sendInPlace()) that keep cycle_output.h within its size; included at the end of that
/// header.

#include "hypha/cycle_output.h"

#include <cstring>
#include <expected>
#include <optional>
#include <string>
#include <utility>

namespace hypha {

template <typename M>
std::expected<Loan<M>, Status> Output<M>::loan(M head, size_t capacityBytes)
    requires LoanableMessage<M>
{
    detail::CaptureStore* harness = this->harnessStore();
    HyphaCycleEmission*   emission = this->liveEmission();
    if (harness == nullptr && emission == nullptr) {
        throw std::logic_error(
            "hypha: output '" + this->topic_.paramName + "': loan() outside a step"
        );
    }
    if (!this->enabled()) {
        return std::unexpected(Status(HYPHA_STATUS_NOT_AVAILABLE));
    }
    // A StepHarness loan is memory of the loan's own.
    return this->cut(std::move(head), capacityBytes, harness == nullptr ? emission : nullptr);
}

template <typename M>
std::expected<Loan<M>, Status>
Output<M>::cut(M head, size_t capacityBytes, HyphaCycleEmission* emission)
    requires LoanableMessage<M>
{
    using Element = typename Loan<M>::Element;
    const auto& field = head.*message_traits::LoanedField<M>::member;
    const bool  refused = !field.empty() || capacityBytes % sizeof(Element) != 0
                       || capacityBytes / sizeof(Element) > UINT32_MAX;
    if (refused) {
        return std::unexpected(Status(HYPHA_STATUS_INVALID_ARGUMENT));
    }
    detail::GapStream<detail::LoanedFieldType<M>> measured(
        nullptr, static_cast<size_t>(-1), &field, 0, capacityBytes
    );
    ros::serialization::serialize(measured, head);
    if (!measured.complete()) {
        return std::unexpected(Status(HYPHA_STATUS_INVALID_SCHEMA));
    }
    const size_t                      length = measured.length();
    uint8_t*                          bytes = nullptr;
    uint64_t                          token = 0;
    std::shared_ptr<detail::LentLink> link;
    if (emission != nullptr) {
        const ::HyphaStatus lent =
            hypha_cycle_emission_lend(emission, this->index_, length, &bytes, &token);
        if (lent != HYPHA_STATUS_OK) {
            return std::unexpected(Status(lent));
        }
        this->link_->emission = emission;
        link = this->link_;
    }
    return Loan<M>(
        std::move(head),
        bytes,
        length,
        std::move(link),
        token,
        this,
        measured.gapOffset(),
        capacityBytes,
        length - capacityBytes
    );
}

template <typename M>
template <typename Fill>
    requires LoanableMessage<M> && std::is_invocable_r_v<std::optional<size_t>, Fill&, Loan<M>&>
bool Output<M>::sendInPlace(const M& head, size_t capacityBytes, Fill&& fill)
{
    using Element = typename Loan<M>::Element;
    std::expected<Loan<M>, Status> loaned = this->loan(head, capacityBytes);
    if (loaned.has_value()) {
        // A loan dropped unsent returns its slot.
        if (const std::optional<size_t> used = fill(*loaned)) {
            this->send(std::move(*loaned), *used);
        }
        return true;
    }
    const Status refusal = loaned.error();
    const bool   resource = refusal == Status::PoolExhausted || refusal == Status::LoanLimit
                         || refusal == Status::ResourceLimit || refusal == Status::TooLarge
                         || refusal == Status::NotAvailable;
    if (!resource) {
        this->failStep(
            static_cast<::HyphaStatus>(refusal),
            "hypha: output '" + this->topic_.paramName + "': sendInPlace() of a head loan() refused"
        );
    }
    // Memory of the loan's own, then the message send(const M&) takes.
    std::expected<Loan<M>, Status> local = this->cut(head, capacityBytes, nullptr);
    if (!local.has_value()) {
        this->failStep(
            static_cast<::HyphaStatus>(local.error()),
            "hypha: output '" + this->topic_.paramName + "': sendInPlace() of a head it cannot cut"
        );
    }
    const std::optional<size_t> filled = fill(*local);
    if (!filled.has_value()) {
        return false;
    }
    const size_t used = *filled;
    if (used > local->capacity() || used % sizeof(Element) != 0) {
        this->failStep(
            HYPHA_STATUS_INVALID_ARGUMENT,
            "hypha: output '" + this->topic_.paramName
                + "': sendInPlace() filled a size past capacity() or of part of an element"
        );
    }
    M     message = std::move(local->message());
    auto& field = message.*message_traits::LoanedField<M>::member;
    field.resize(used / sizeof(Element));
    if (used != 0) {
        std::memcpy(field.data(), local->data().data(), used);
    }
    this->send(message);
    return false;
}

}  // namespace hypha
