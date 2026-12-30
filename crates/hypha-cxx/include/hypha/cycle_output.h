#pragma once

/// @file
/// Output: a port that registers a bounded number of messages per step.

#include "hypha/backend/cycle.h"
#include "hypha/backend/session.h"
#include "hypha/backend/typed.h"
#include "hypha/cycle.h"
#include "hypha/cycle_port.h"
#include "hypha/cycle_runtime.h"
#include "hypha/cycle_supervision.h"
#include "hypha/loan.h"
#include "hypha/options.h"

#include <cstdint>
#include <cstring>
#include <expected>
#include <memory>
#include <new>
#include <optional>
#include <stdexcept>
#include <string>
#include <type_traits>
#include <utility>
#include <vector>

namespace hypha {

/// @brief An output: send() registers a message of the step, which goes out when the
///        step returns.
template <typename M>
class Output final : public Port
{
  public:
    /// @brief An output that reads its topic from `[ports.outputs.<name>]`.
    template <OutputOption... Options>
    Output(detail::OwnerRef owner, std::string name, Options... options)
        : Output(owner, std::move(name), detail::settingsOf<detail::EndpointSettings>(options...))
    {
    }

    /// @brief Register @p message for this step. The sent bytes, not @p message, carry
    ///        the next `header.seq`. A step sends at most perStep() messages (default 1). A
    ///        step holds one sample of its trigger, so an output that sends once for each
    ///        keeps the default.
    /// @throws std::logic_error outside a step. A send past perStep() throws a
    ///         std::runtime_error and fails the step, also when the step catches it.
    void send(const M& message)
    {
        HyphaStep emission = this->liveEmission();
        if (emission == 0) {
            throw std::logic_error(
                "hypha: output '" + this->topic_.paramName + "': send() outside a step"
            );
        }
        const bool disabledOutputExceeded =
            !this->enabled_ && this->messagesSentThisStep_ >= this->settings_.perStep;
        if (disabledOutputExceeded) {
            this->failPerStep(this->topic_.paramName, this->settings_.perStep);
        }
        if (this->enabled_) {
            this->stage(emission, message);
        }
        if (!this->enabled_) {
            this->messagesSentThisStep_ += 1;
        }
    }

    /// @brief Reserve, in this step, a slot for @p head whose loaned field the step writes in
    ///        place (data(), @p capacityBytes), as Publisher<M>::loan() does. send(Loan&&)
    ///        registers it, shrunk, in the order of the step's sends, sent after a successful
    ///        step. It counts against perStep() until sent or dropped; dropped, or kept past
    ///        the step, it returns its slot. Several loans may be held beside send(const M&).
    /// @return The loan, or the refusal, which loses no message and does not fail the step:
    ///         PoolExhausted, LoanLimit, ResourceLimit past perStep(), TooLarge,
    ///         InvalidArgument for a filled loaned field, NotAvailable when disabled.
    /// @throws std::logic_error outside a step.
    [[nodiscard]] std::expected<Loan<M>, Status> loan(M head, size_t capacityBytes)
        requires LoanableMessage<M>;

    /// @brief Write one message in place with one path: loan a slot for @p head (as loan()),
    ///        call @p fill with the loan, and send the first bytes it returns, as
    ///        send(Loan&&, used) does. A slot that is not free (PoolExhausted, LoanLimit,
    ///        ResourceLimit, TooLarge) is no failure yet: @p fill writes memory of its own of the
    ///        same shape, and the same bytes go out through send(const M&). There a message past
    ///        the payload bound or perStep() fails the step, and one with no slot free fails the
    ///        run at the dispatch; loan() refuses without failing either. @p fill sees a Loan<M>
    ///        either way: write data(), set the numbers of `loan.message()`, return the bytes used
    ///        (at most capacity(), whole elements), or std::nullopt to send nothing (a
    ///        refused input). @p fill runs once and, on a disabled output, still runs. The
    ///        lengths of @p head's strings and arrays are fixed.
    /// @return True when the bytes were written in the slot, false when in memory of its own.
    /// @throws std::logic_error outside a step; a step failure for the errors of
    ///         send(Loan&&, used), and for a @p head whose loaned field is filled.
    template <typename Fill>
        requires LoanableMessage<M> && std::is_invocable_r_v<std::optional<size_t>, Fill&, Loan<M>&>
    bool sendInPlace(const M& head, size_t capacityBytes, Fill&& fill);

    /// @brief Register @p loan for this step with all capacity() bytes of its loaned field.
    void send(Loan<M>&& loan)
        requires LoanableMessage<M>
    {
        const size_t capacity = loan.capacity();
        this->send(std::move(loan), capacity);
    }

    /// @brief Register @p loan with the first @p usedBytes of its loaned field: the bytes of
    ///        send(const M&) for the same message, the next `header.seq`. It is consumed.
    /// @throws std::logic_error for a loan of another output or step. A size past capacity()
    ///         or of part of an element, or a head changed in length, fails the step.
    void send(Loan<M>&& loan, size_t usedBytes)
        requires LoanableMessage<M>
    {
        Loan<M>    consumed = std::move(loan);
        const bool ours = consumed.owner_ == this;
        const bool live = consumed.liveInStep();
        if (!ours || !live) {
            throw std::logic_error(
                "hypha: output '" + this->topic_.paramName
                + "': send() of a loan of another output or of an earlier step"
            );
        }
        const std::expected<size_t, Status> total = consumed.seal(usedBytes, [this] {
            return this->seq_++;
        });
        if (!total.has_value()) {
            this->failStep(
                static_cast<::HyphaStatus>(total.error()),
                "hypha: output '" + this->topic_.paramName
                    + "': a loan sent with a size or a head it was not cut for"
            );
        }
        consumed.link_.reset();
        const ::HyphaStatus sent =
            hypha_cycle_emission_send(this->liveEmission(), consumed.token_, *total);
        if (sent != HYPHA_STATUS_OK) {
            this->failStep(sent, "hypha: output send of a loan failed");
        }
    }

    /// @brief True when start() bound a publisher or a testing::StepHarness enabled it.
    bool enabled() const
    {
        return this->enabled_;
    }

    /// Current connected subscriber count after start(); empty for a disabled output or
    /// when the transport cannot count.
    std::optional<size_t> subscriberCount() const
    {
        const bool live = this->liveCycle() != nullptr && this->enabled_;
        const bool unbound = !live || this->endpoint_ == nullptr;
        if (unbound) {
            return std::nullopt;
        }
        return backend::publisherSubscriberCount(this->endpoint_);
    }

    /// @brief True when the output is enabled and may have a subscriber. Use it to skip
    ///        building a message nobody reads.
    bool hasSubscribers() const
    {
        return this->enabled() && this->subscriberCount().value_or(1U) > 0U;
    }

  private:
    friend class testing::StepHarness;

    /// A loan of @p head with a slot of the step's emission; without an @p emission, in
    /// memory of its own.
    std::expected<Loan<M>, Status> cut(M head, size_t capacityBytes, HyphaStep emission)
        requires LoanableMessage<M>;

#if defined(HYPHA_FEATURE_TESTING)
    void bindHeadless(HyphaStepCycle* cycle, detail::HeadlessBinder binder) override
    {
        HyphaStepOutputSpec spec{};
        spec.max_messages_per_step = this->settings_.perStep;
        spec.port_name = this->topic_.paramName.data();
        spec.port_name_len = this->topic_.paramName.size();
        spec.from_param = this->topic_.fromParam() ? 1 : 0;
        spec.optional_topic = this->topic_.paramOptional ? 1 : 0;
        uint8_t             enabled = 0;
        const ::HyphaStatus status = binder.bindOutput(cycle, &spec, &this->index_, &enabled);
        if (status != HYPHA_STATUS_OK) {
            binder.throwConfigError(status, "hypha: output bind failed");
        }
        *binder.outputCount = this->index_ + 1U;
        this->enabled_ = enabled != 0;
        this->seq_ = 0;
    }

    void unbindHeadless() noexcept override
    {
        this->enabled_ = false;
        this->seq_ = 0;
    }
#endif

    Output(Cycle& owner, std::string name, detail::EndpointSettings settings)
        : Port(owner)
        , topic_(detail::TopicSource::ofPort(std::move(name), true, settings.optionalTopic))
        , settings_(settings)
    {
    }

    ::HyphaStatus bind(HyphaCycle* cycle) override
    {
        this->tableRefused_ = false;
        const std::expected<std::string, Status> resolved = this->topic_.resolve();
        if (!resolved) {
            this->tableRefused_ = true;
            return static_cast<::HyphaStatus>(resolved.error());
        }
        if (resolved->empty()) {
            this->enabled_ = false;
            return HYPHA_STATUS_OK;
        }
        const Status topicStatus = validateTopicName(*resolved);
        if (topicStatus != Status::Ok) {
            this->tableRefused_ = true;
            return static_cast<::HyphaStatus>(topicStatus);
        }
        // One loan per message of a step: each is held until the step ends.
        const HyphaPublisherOptions options =
            backend::typedPublisherOptions(this->settings_, this->settings_.perStep);
        backend::PublisherHandle<M> publisher(*resolved, options);
        const Status                created = publisher.creationStatus();
        if (created != Status::Ok) {
            return static_cast<::HyphaStatus>(created);
        }
        HyphaPublisher* endpoint = publisher.transfer();
        if (endpoint == nullptr) {
            return HYPHA_STATUS_INVALID_STATE;
        }
        // The bind takes the endpoint whatever it returns.
        const ::HyphaStatus bound =
            hypha_cycle_bind_output(cycle, endpoint, this->settings_.perStep, &this->index_);
        if (bound != HYPHA_STATUS_OK) {
            return bound;
        }
        this->endpoint_ = endpoint;
        this->boundTopic_ = *resolved;
        this->payloadBound_ = options.max_payload;
        this->enabled_ = true;
        return HYPHA_STATUS_OK;
    }

    bool bindRefusedByConfiguration() const override
    {
        return this->tableRefused_;
    }

    const detail::TopicSource* topicSource() const override
    {
        return &this->topic_;
    }

    ::HyphaStatus capture(HyphaStep) override
    {
        return HYPHA_STATUS_OK;
    }

    void endStep() override
    {
        this->messagesSentThisStep_ = 0;
    }

    /// The step's loans are over: one kept past it finds another generation.
    void leaveStep() override
    {
        this->link_->emission = 0;
        this->link_->generation += 1;
    }

    std::string describeFailure() const override
    {
        return detail::describePort("output", this->topic_);
    }

    /// @brief Serialize the message into the step's buffer, reserved at its exact length.
    void stage(HyphaStep emission, const M& message)
    {
        try {
            const size_t        length = codec::encodedLength(message);
            uint8_t*            payload = nullptr;
            const ::HyphaStatus reserved =
                hypha_cycle_emission_reserve(emission, this->index_, length, &payload);
            if (reserved == HYPHA_STATUS_RESOURCE_LIMIT) {
                this->failPerStep(this->topic_.paramName, this->settings_.perStep);
            }
            if (reserved == HYPHA_STATUS_TOO_LARGE) {
                this->failStep(
                    reserved,
                    detail::tooLargeText(
                        this->topic_.paramName, this->boundTopic_, length, this->payloadBound_
                    )
                );
            }
            if (reserved == HYPHA_STATUS_POOL_EXHAUSTED) {
                // No loan was free: the message is dropped and the run fails at dispatch.
                return;
            }
            if (reserved != HYPHA_STATUS_OK) {
                this->failStep(
                    reserved,
                    detail::currentFailureText(
                        "output '" + this->topic_.paramName + "' send", Status(reserved)
                    )
                );
            }
            if (!codec::detail::encodeWithSeq(message, payload, length, this->seq_++)) {
                this->failStep(
                    HYPHA_STATUS_INVALID_SCHEMA,
                    "hypha: output message did not serialize to its length"
                );
            }
            const ::HyphaStatus committed = hypha_cycle_emission_commit(emission);
            if (committed != HYPHA_STATUS_OK) {
                this->failStep(
                    committed,
                    detail::currentFailureText(
                        "output '" + this->topic_.paramName + "' commit", Status(committed)
                    )
                );
            }
        } catch (const detail::StepFailure&) {
            throw;
        } catch (const std::bad_alloc&) {
            this->failStep(HYPHA_STATUS_RESOURCE_LIMIT, "hypha: output allocation failed");
        } catch (const std::exception& error) {
            this->failStep(HYPHA_STATUS_PANIC, std::string("hypha: ") + error.what());
        }
    }

    detail::TopicSource      topic_;
    detail::EndpointSettings settings_;
    uint32_t                 index_{0};
    /// The topic and payload bound the output was bound with, named when a sample is too large.
    std::string                       boundTopic_;
    uint64_t                          payloadBound_{0};
    HyphaPublisher*                   endpoint_{nullptr};
    bool                              enabled_{false};
    bool                              tableRefused_{false};
    uint32_t                          seq_{0};
    uint32_t                          messagesSentThisStep_{0};
    std::shared_ptr<detail::LentLink> link_ = std::make_shared<detail::LentLink>();
};

}  // namespace hypha

namespace hypha {

template <typename M>
std::expected<Loan<M>, Status> Output<M>::loan(M head, size_t capacityBytes)
    requires LoanableMessage<M>
{
    HyphaStep emission = this->liveEmission();
    if (emission == 0) {
        throw std::logic_error(
            "hypha: output '" + this->topic_.paramName + "': loan() outside a step"
        );
    }
    if (!this->enabled()) {
        return std::unexpected(Status(HYPHA_STATUS_NOT_AVAILABLE));
    }
    return this->cut(std::move(head), capacityBytes, emission);
}

template <typename M>
std::expected<Loan<M>, Status> Output<M>::cut(M head, size_t capacityBytes, HyphaStep emission)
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
    if (emission != 0) {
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
    std::expected<Loan<M>, Status> local = this->cut(head, capacityBytes, 0);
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
