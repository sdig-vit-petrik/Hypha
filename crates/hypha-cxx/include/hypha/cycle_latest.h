#pragma once

/// @file
/// Latest: an input that holds the newest value of its topic.

#include "hypha/backend/cycle.h"
#include "hypha/backend/session.h"
#include "hypha/cycle_input.h"

#include <cstdint>
#include <expected>
#include <optional>
#include <stdexcept>
#include <string>
#include <utility>

namespace hypha {

/// @brief An input that holds the newest value of its topic.
///
/// `*port` and `port->field` read the value while it is usable in this step, and throw
/// InputNotUsable when the input is stale or has no sample yet; lastKnown() reads the
/// newest value that was ever usable.
///
/// `Latest<View<M>>` reads the value in place (hypha/view.h): `*port` is a View<M> of the
/// bytes the step's input holds, valid in the step.
template <typename M>
class Latest final : public Input<M>
{
    using Base = Input<M>;
    using Sample = typename detail::SampleOf<M>::type;

  public:
    /// @brief A port that reads `[ports.inputs.<name>]`: its topic and its limit keys.
    template <LatestOption... Options>
    Latest(detail::OwnerRef owner, const std::string& name, Options... options)
        : Latest(owner, name, detail::settingsOf<detail::InputSettings>(options...))
    {
    }

    /// @brief A port on a topic that code fixes. It has no table, so no limit keys.
    template <LatestOption... Options>
        requires(detail::FixedTopicOption<Options> && ...)
    Latest(detail::OwnerRef owner, Topic topic, Options... options)
        : Base(
              owner,
              detail::TopicSource::ofLiteral(std::move(topic)),
              std::string{},
              detail::settingsOf<detail::InputSettings>(options...)
          )
    {
    }

    /// @brief A port on a topic that code fixes, with its limit keys in `[ports.inputs.<name>]`.
    template <LatestOption... Options>
        requires(detail::FixedTopicOption<Options> && ...)
    Latest(detail::OwnerRef owner, std::string name, Topic topic, Options... options)
        : Base(
              owner,
              detail::TopicSource::ofLiteral(std::move(topic)),
              std::move(name),
              detail::settingsOf<detail::InputSettings>(options...)
          )
    {
    }

    /// @brief True once a usable value was captured, also when the input is stale now: the
    ///        guard of lastKnown(). The guard of `*port` is usable().
    bool hasLastKnown() const
    {
        return this->hasHeld_;
    }

    /// @brief The value, usable in this step. @throws InputNotUsable unless usable().
    const M& operator*() const
    {
        if (!this->usable()) {
            this->throwNotUsable();
        }
        return this->heldValue();
    }

    /// @throws InputNotUsable unless usable().
    const M* operator->() const
    {
        return &**this;
    }

    /// @brief The newest value that was usable since the start, also when the input is
    ///        stale now.
    /// @throws std::logic_error unless hasLastKnown().
    const M& lastKnown() const
    {
        if (!this->hasHeld_) {
            throw std::logic_error("hypha: the input has no value yet");
        }
        return this->heldValue();
    }

    /// @brief The value when usable() in this step, else @p fallback. @p fallback is an
    ///        object that outlives the use of the result, never a temporary.
    const M& valueOr(const M& fallback) const
    {
        return this->usable() ? this->heldValue() : fallback;
    }

    const M& valueOr(M&&) const = delete;

    /// @brief True when the value is new in this step. It implies hasLastKnown().
    bool fresh() const
    {
        return this->fresh_;
    }

    /// @brief When the held value was sent, on the host monotonic clock; no value unless
    ///        hasLastKnown().
    std::optional<Time> sentAt() const
    {
        if (!this->hasHeld_) {
            return std::nullopt;
        }
        return Time::fromNanos(static_cast<int64_t>(this->heldStamp_.sentNanos));
    }

    /// @brief The send sequence its publisher gave the held value; no value unless
    ///        hasLastKnown(). Each publisher counts its own, and it wraps.
    std::optional<uint64_t> sequence() const
    {
        if (!this->hasHeld_) {
            return std::nullopt;
        }
        return this->heldStamp_.publisherSequence;
    }

    /// @brief The publisher instance that sent the held value; no value unless
    ///        hasLastKnown(). It changes when a publisher restarts.
    std::optional<uint64_t> publisherId() const
    {
        if (!this->hasHeld_) {
            return std::nullopt;
        }
        return this->heldStamp_.publisherId;
    }

  private:
    friend class testing::StepHarness;

    /// The held value; a view of one is read only in the step that captured it.
    const M& heldValue() const
    {
        if constexpr (detail::IsView<M>::value) {
            if (!this->held_) {
                throw std::logic_error("hypha: a view of an input is read in its step only");
            }
        }
        return detail::valueOf(this->held_);
    }

    /// The step's view gives up its bytes; one the step kept gets a copy of them.
    void leaveStep() override
    {
        Base::leaveStep();
        if (detail::leaveSample(this->held_)) {
            this->viewCopies_.noteWarning(
                "a view of " + this->portText()
                + " outlived its step; its bytes were copied (hold one on purpose with "
                  "hypha::keep(view))"
            );
        }
    }

    [[noreturn]] void throwNotUsable() const
    {
        const std::string&                       table = this->supervision_.name();
        const std::string                        port = table.empty() ? "source" : table;
        const std::expected<std::string, Status> topic = this->topic_.resolve();
        const std::string topicText = topic ? *topic : this->topic_.describe();
        const std::string subject = "hypha: input '" + port + "' (" + topicText + ")";
        const std::string ageMs = std::to_string(this->ageNanos_ / 1'000'000U);
        const bool        stale = this->verdict_ == InputVerdict::Stale;
        if (stale) {
            const std::string limitMs =
                std::to_string(this->supervision_.silenceNanos() / 1'000'000);
            const std::string hint = this->hasHeld_ ? "; read lastKnown() to use the old value"
                                                    : "; it has had no usable value";
            throw InputNotUsable(
                subject + " is stale: its newest sample is " + ageMs
                    + " ms old, silence_ms = " + limitMs + hint,
                InputVerdict::Stale
            );
        }
        throw InputNotUsable(
            subject + " never arrived: no sample for " + ageMs + " ms", InputVerdict::NeverArrived
        );
    }

    Latest(Cycle& owner, const std::string& name, detail::InputSettings settings)
        : Base(owner, Base::portTopic(name, settings), name, settings)
    {
    }

    ::HyphaStatus bind(HyphaCycle* cycle) override
    {
        return this->bindInput(cycle, false);
    }

#if defined(HYPHA_FEATURE_TESTING)
    void bindHeadless(HyphaStepCycle* cycle, detail::HeadlessBinder binder) override
    {
        this->bindInputHeadless(cycle, binder, false);
    }
#endif

    ::HyphaStatus capture(HyphaStep image) override
    {
        HyphaInputState     view = detail::emptyInputState();
        const ::HyphaStatus status = hypha_cycle_image_binding(image, this->index_, &view);
        if (status != HYPHA_STATUS_OK) {
            return status;
        }
        ::HyphaStatus held = this->captureHeld(image, view.capture);
        // Reject undecodable held samples until one decodes or none is held. Each rejection
        // takes a sample the source accepted, and no binding selects it again, so the count
        // the source reports bounds the loop, whatever its queues, schemas or ports.
        const uint64_t rejectionsMax = view.capture.received_total;
        for (uint64_t rejection = 0; rejection < rejectionsMax; ++rejection) {
            const bool undecodable = held == HYPHA_STATUS_INVALID_FRAME;
            if (!undecodable) {
                break;
            }
            const uint64_t      sequence = view.capture.held_sequence;
            const ::HyphaStatus rejected =
                hypha_cycle_image_reject_sample(image, this->index_, sequence, &view);
            if (rejected != HYPHA_STATUS_OK) {
                return rejected;
            }
            const bool heldAgain =
                view.capture.has_held != 0 && view.capture.held_sequence == sequence;
            if (heldAgain) {
                return HYPHA_STATUS_INVALID_STATE;
            }
            held = this->captureHeld(image, view.capture);
        }
        if (held != HYPHA_STATUS_OK) {
            return held;
        }
        const std::expected<InputVerdict, ::HyphaStatus> mapped =
            detail::verdictFromRaw(view.capture.verdict);
        if (!mapped.has_value()) {
            return mapped.error();
        }
        this->verdict_ = *mapped;
        this->ageNanos_ = view.capture.age_nanos;
        // Invariant of a step: usable() implies hasLastKnown(). A usable verdict without a
        // value breaks it, so the capture fails the run before the step reads the port.
        const bool missingUsableSample = this->usable() && !this->hasHeld_;
        if (missingUsableSample) {
            return HYPHA_STATUS_INVALID_STATE;
        }
        const std::optional<uint64_t> alive =
            this->hasHeld_ ? this->aliveOf(detail::valueOf(this->held_)) : std::nullopt;
        return this->captureSupervised(image, alive, view);
    }

    ::HyphaStatus captureHeld(HyphaStep image, const HyphaInputCapture& report)
    {
        this->heldReport_ = report;
        this->fresh_ = false;
        this->hasHeld_ = report.has_held != 0;
        const bool sameHeld = this->decodedHeld_ && report.held_sequence == this->heldSequence_;
        // A view is lent again each step: the library may move the bytes between steps.
        const bool needDecode = this->hasHeld_ && (!sameHeld || detail::IsView<M>::value);
        if (!needDecode) {
            return HYPHA_STATUS_OK;
        }
        HyphaCycleSampleView view{};
        ::HyphaStatus        status = hypha_cycle_image_held(image, this->index_, &view);
        if (status != HYPHA_STATUS_OK) {
            return status;
        }
        // Decode beside the held value: a sample that does not decode leaves it whole.
        status = detail::decodeView(view, this->candidate_);
        if (status != HYPHA_STATUS_OK) {
            return status;
        }
        std::swap(this->held_, this->candidate_);
        this->heldStamp_ = detail::stampOf(view);
        this->heldSequence_ = report.held_sequence;
        this->decodedHeld_ = true;
        this->fresh_ = !sameHeld;
        return HYPHA_STATUS_OK;
    }

    uint64_t               ageNanos_{0};
    Sample                 held_{};
    Sample                 candidate_{};
    bool                   hasHeld_{false};
    bool                   decodedHeld_{false};
    uint64_t               heldSequence_{0};
    bool                   fresh_{false};
    detail::SampleStamp    heldStamp_{};
    detail::RecurringFault viewCopies_;
};

}  // namespace hypha
