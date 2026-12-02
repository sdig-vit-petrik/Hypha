#pragma once

/// @file
/// Thin member definitions of testing::StepHarness over HyphaStepCycle. Included by
/// hypha/testing.h.

#include "hypha/testing.h"

namespace hypha::testing {

/// @brief One message an output sent in a StepHarness step, and the time of that step.
template <typename M>
struct SentMessage
{
    Time step;
    M    message;
};

template <typename M>
void StepHarness::requireEnabled(const Input<M>& port, const char* call)
{
    if (port.enabled()) {
        return;
    }
    const std::string table = port.slot_.topic.describe();
    throw std::logic_error(
        "hypha: " + std::string(call) + " on input " + table
        + ", which is disabled: the parameter file gives [" + table
        + "] no non-empty `topic`, so a started cycle would give it no sample; set `topic` "
          "there, in the file that a Node or a ConfigContext holds before the harness is built"
    );
}

template <typename M>
void StepHarness::applyView(Input<M>& port, const HyphaCycleBindingView& view)
{
    port.facts_ = view;
    const auto mapped = detail::verdictFromRaw(view.health.capture.verdict);
    if (mapped.has_value()) {
        port.verdict_ = *mapped;
    }
}

template <typename M>
void StepHarness::deliver(Latest<M>& port, detail::MessageOf<M> value, Time sentAt)
{
    StepHarness::requireEnabled(port, "deliver()");
    const std::vector<uint8_t> encoded = codec::encode(value);
    const HyphaStepPayload     payload{encoded.data(), encoded.size()};
    int64_t                    silenceNanos = 0;
    const ::HyphaStatus        status = hypha_step_cycle_deliver_input(
        this->stepCycle(), port.index_, &payload, 1, sentAt.nanos(), &silenceNanos
    );
    if (status != HYPHA_STATUS_OK) {
        StepHarness::throwDeliverError(status, "hypha: deliver() failed");
    }
    port.supervision_.silenceNanos_ = silenceNanos;
}

template <typename M>
void StepHarness::deliver(
    Arrivals<M>& port, std::vector<detail::MessageOf<M>> samples, Time newestSentAt
)
{
    StepHarness::requireEnabled(port, "deliver()");
    std::vector<std::vector<uint8_t>> encoded;
    std::vector<HyphaStepPayload>     payloads;
    encoded.reserve(samples.size());
    payloads.reserve(samples.size());
    for (const auto& msg : samples) {
        encoded.push_back(codec::encode(msg));
        const auto& bytes = encoded.back();
        payloads.push_back(HyphaStepPayload{bytes.data(), bytes.size()});
    }
    int64_t             silenceNanos = 0;
    const ::HyphaStatus status = hypha_step_cycle_deliver_input(
        this->stepCycle(),
        port.index_,
        payloads.empty() ? nullptr : payloads.data(),
        payloads.size(),
        newestSentAt.nanos(),
        &silenceNanos
    );
    if (status != HYPHA_STATUS_OK) {
        StepHarness::throwDeliverError(status, "hypha: deliver() failed");
    }
    port.supervision_.silenceNanos_ = silenceNanos;
    // Keep the staged batch visible to helpers (e.g. hypha::testing::deliver(Transforms)) that
    // accumulate multiple deliveries before step().
    port.sampleCount_ = samples.size();
    port.samples_ = detail::samplesOf<M>(std::move(samples));
}

template <typename M>
void StepHarness::set(Latest<M>& port, detail::MessageOf<M> value)
{
    StepHarness::requireEnabled(port, "set()");
    const std::vector<uint8_t> encoded = codec::encode(value);
    const HyphaStepPayload     payload{encoded.data(), encoded.size()};
    HyphaCycleBindingView      view{};
    const ::HyphaStatus        status = hypha_step_cycle_set_input(
        this->stepCycle(), port.index_, HYPHA_STEP_SET_USABLE, &payload, 1, &view
    );
    hypha::require(Status(status), "StepHarness::set()");
    port.held_ = detail::sampleOf<M>(std::move(value));
    port.heldStamp_ = detail::SampleStamp{};
    port.hasHeld_ = true;
    port.decodedHeld_ = false;
    port.ageNanos_ = 0;
    port.supervision_.silenceNanos_ = 0;
    StepHarness::applyView(port, view);
}

template <typename M>
void StepHarness::setStale(Latest<M>& port)
{
    StepHarness::requireEnabled(port, "setStale()");
    HyphaCycleBindingView view{};
    const ::HyphaStatus   status = hypha_step_cycle_set_input(
        this->stepCycle(), port.index_, HYPHA_STEP_SET_STALE, nullptr, 0, &view
    );
    hypha::require(Status(status), "StepHarness::setStale()");
    port.fresh_ = false;
    StepHarness::applyView(port, view);
}

template <typename M>
void StepHarness::setNeverArrived(Latest<M>& port)
{
    HyphaCycleBindingView view{};
    const ::HyphaStatus   status = hypha_step_cycle_set_input(
        this->stepCycle(), port.index_, HYPHA_STEP_SET_NEVER_ARRIVED, nullptr, 0, &view
    );
    hypha::require(Status(status), "StepHarness::setNeverArrived()");
    port.hasHeld_ = false;
    port.decodedHeld_ = false;
    port.fresh_ = false;
    port.heldReport_ = view.held;
    port.supervision_.silenceNanos_ = 0;
    StepHarness::applyView(port, view);
}

template <typename M>
void StepHarness::set(Arrivals<M>& port, std::vector<detail::MessageOf<M>> samples)
{
    StepHarness::requireEnabled(port, "set()");
    std::vector<std::vector<uint8_t>> encoded;
    std::vector<HyphaStepPayload>     payloads;
    encoded.reserve(samples.size());
    payloads.reserve(samples.size());
    for (const auto& msg : samples) {
        encoded.push_back(codec::encode(msg));
        const auto& bytes = encoded.back();
        payloads.push_back(HyphaStepPayload{bytes.data(), bytes.size()});
    }
    HyphaCycleBindingView view{};
    const ::HyphaStatus   status = hypha_step_cycle_set_input(
        this->stepCycle(),
        port.index_,
        HYPHA_STEP_SET_USABLE,
        payloads.empty() ? nullptr : payloads.data(),
        payloads.size(),
        &view
    );
    hypha::require(Status(status), "StepHarness::set()");
    port.sampleCount_ = samples.size();
    port.samples_ = detail::samplesOf<M>(std::move(samples));
    port.supervision_.silenceNanos_ = 0;
    StepHarness::applyView(port, view);
}

template <typename M>
void StepHarness::setStale(Arrivals<M>& port)
{
    StepHarness::requireEnabled(port, "setStale()");
    HyphaCycleBindingView view{};
    const ::HyphaStatus   status = hypha_step_cycle_set_input(
        this->stepCycle(), port.index_, HYPHA_STEP_SET_STALE, nullptr, 0, &view
    );
    hypha::require(Status(status), "StepHarness::setStale()");
    port.sampleCount_ = 0;
    StepHarness::applyView(port, view);
}

template <typename M>
void StepHarness::setNeverArrived(Arrivals<M>& port)
{
    HyphaCycleBindingView view{};
    const ::HyphaStatus   status = hypha_step_cycle_set_input(
        this->stepCycle(), port.index_, HYPHA_STEP_SET_NEVER_ARRIVED, nullptr, 0, &view
    );
    hypha::require(Status(status), "StepHarness::setNeverArrived()");
    port.sampleCount_ = 0;
    port.heldReport_ = view.held;
    port.supervision_.silenceNanos_ = 0;
    StepHarness::applyView(port, view);
}

template <typename M>
void StepHarness::setStagnant(Input<M>& port, bool stagnant)
{
    StepHarness::requireEnabled(port, "setStagnant()");
    HyphaCycleBindingView view{};
    const uint32_t        action = stagnant ? HYPHA_STEP_SET_STAGNANT : HYPHA_STEP_SET_NOT_STAGNANT;
    const ::HyphaStatus   status =
        hypha_step_cycle_set_input(this->stepCycle(), port.index_, action, nullptr, 0, &view);
    hypha::require(Status(status), "StepHarness::setStagnant()");
    StepHarness::applyView(port, view);
}

template <typename Step>
uint8_t StepHarness::RunContext<Step>::run(
    const HyphaCycleImage* image, HyphaCycleEmission* emission, uint8_t atDeadline, void* raw
)
{
    auto*                   ctx = static_cast<RunContext*>(raw);
    const detail::StepLeave leave{ctx->cycle->ports_};
    for (Port* port : ctx->cycle->ports_) {
        port->endStep();
        static_cast<void>(port->takeStepFailure());
    }
    for (Port* port : ctx->cycle->ports_) {
        const ::HyphaStatus status = port->capture(image);
        if (status != HYPHA_STATUS_OK) {
            ctx->captureError = status;
            return 0;
        }
    }
    if (atDeadline != 0) {
        ctx->time.atDeadline = true;
    }
    uint8_t succeeded = 1;
    try {
        const detail::StepEmission emissionScope{*ctx->cycle->link_, emission};
        (*ctx->step)(ctx->time);
    } catch (...) {
        ctx->error = std::current_exception();
        succeeded = 0;
    }
    return succeeded;
}

template <typename Step>
    requires(!std::is_base_of_v<CycleNode, std::remove_cvref_t<Step>>)
void StepHarness::step(Step&& step, CycleTime time)
{
    this->clearDecodedCache();
    using Fn = std::remove_reference_t<Step>;
    RunContext<Fn>      ctx{&this->cycle_, &step, time, nullptr, HYPHA_STATUS_OK};
    const ::HyphaStatus status =
        hypha_step_cycle_step(this->stepCycle(), time.now.nanos(), &RunContext<Fn>::run, &ctx);
    this->collectOutputs(time.now);
    if (ctx.captureError != HYPHA_STATUS_OK) {
        hypha::require(Status(ctx.captureError), "StepHarness capture");
    }
    if (ctx.error) {
        std::rethrow_exception(ctx.error);
    }
    for (Port* port : this->cycle_.ports_) {
        if (const std::optional<::HyphaStatus> failure = port->takeStepFailure()) {
            throw detail::StepFailure(
                *failure,
                "hypha: the step latched a failure: " + std::string(Status(*failure).name())
            );
        }
    }
    if (status != HYPHA_STATUS_OK) {
        throw detail::StepFailure(
            status, "hypha: the step latched a failure: " + std::string(Status(status).name())
        );
    }
}

inline void StepHarness::collectOutputs(Time stepTime)
{
    this->lastSentRaw_.clear();

    struct Collector
    {
        std::vector<std::vector<uint8_t>>* last;
        std::vector<RawMessage>*           history;
        Time                               step;

        static void onMessage(const uint8_t* bytes, size_t len, void* context)
        {
            auto*                c = static_cast<Collector*>(context);
            std::vector<uint8_t> copy(bytes, bytes + len);
            c->last->push_back(copy);
            c->history->push_back(RawMessage{c->step, std::move(copy)});
        }
    };

    for (uint32_t idx = 0;; ++idx) {
        std::vector<std::vector<uint8_t>> last;
        if (this->historyRaw_.size() <= idx) {
            this->historyRaw_.resize(static_cast<size_t>(idx) + 1U);
        }
        Collector           collector{&last, &this->historyRaw_[idx], stepTime};
        const ::HyphaStatus status = hypha_step_cycle_sent_outputs(
            this->stepCycle(), idx, &Collector::onMessage, &collector
        );
        if (status != HYPHA_STATUS_OK) {
            break;
        }
        this->lastSentRaw_.push_back(std::move(last));
    }
}

template <typename M>
const std::vector<M>& StepHarness::sent(const Output<M>& port) const
{
    for (const DecodedCache& entry : this->decodedCache_) {
        if (entry.port == &port) {
            return *static_cast<const std::vector<M>*>(entry.decoded);
        }
    }
    auto* decoded = new std::vector<M>();
    if (port.index_ < this->lastSentRaw_.size()) {
        decoded->reserve(this->lastSentRaw_[port.index_].size());
        for (const std::vector<uint8_t>& raw : this->lastSentRaw_[port.index_]) {
            M message{};
            if (!codec::decode(raw.data(), raw.size(), message)) {
                delete decoded;
                throw std::logic_error("hypha: StepHarness::sent() failed to decode output");
            }
            decoded->push_back(std::move(message));
        }
    }
    this->decodedCache_.push_back(DecodedCache{&port, decoded, [](void* ptr) {
                                                   delete static_cast<std::vector<M>*>(ptr);
                                               }});
    return *decoded;
}

template <typename M>
std::vector<SentMessage<M>> StepHarness::allSent(const Output<M>& port) const
{
    std::vector<SentMessage<M>> all;
    if (port.index_ >= this->historyRaw_.size()) {
        return all;
    }
    all.reserve(this->historyRaw_[port.index_].size());
    for (const RawMessage& raw : this->historyRaw_[port.index_]) {
        M message{};
        if (!codec::decode(raw.bytes.data(), raw.bytes.size(), message)) {
            throw std::logic_error("hypha: StepHarness::allSent() failed to decode output");
        }
        all.push_back(SentMessage<M>{raw.step, std::move(message)});
    }
    return all;
}

inline void StepHarness::clearDecodedCache() const noexcept
{
    for (const DecodedCache& entry : this->decodedCache_) {
        entry.destroy(entry.decoded);
    }
    this->decodedCache_.clear();
}

inline void StepHarness::clearSent() noexcept
{
    this->clearDecodedCache();
    this->lastSentRaw_.clear();
    this->historyRaw_.clear();
}

inline std::optional<Time> StepHarness::deadline() const noexcept
{
    uint8_t             armed = 0;
    int64_t             nanos = 0;
    const ::HyphaStatus status = hypha_step_cycle_deadline(this->stepCycle(), &armed, &nanos);
    if (status != HYPHA_STATUS_OK || armed == 0) {
        return std::nullopt;
    }
    return Time::fromNanos(nanos);
}

}  // namespace hypha::testing
