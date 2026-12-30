#include "hypha/backend/session.h"
#include "hypha/backend/text_readers.h"
#include "hypha/cycle_supervision.h"
#include "hypha/testing.h"

#include <cstddef>
#include <cstdint>
#include <memory>
#include <optional>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

namespace hypha::detail {

void throwHeadlessConfigError(::HyphaStatus status, const char* fallback)
{
    const std::string detail = backend::lastError();
    const std::string text = detail.empty() ? std::string(fallback) : "hypha: " + detail;
    if (status == HYPHA_STATUS_INVALID_STATE) {
        throw std::logic_error(text);
    }
    if (status == HYPHA_STATUS_INVALID_SCHEMA || status == HYPHA_STATUS_NOT_AVAILABLE) {
        throw ParameterError(text);
    }
    throw ConfigError(text);
}

std::optional<int64_t> InputSupervision::silenceInHarness() const
{
    if (this->stepCycle_ == nullptr) {
        return std::nullopt;
    }
    int64_t             nanos = 0;
    const ::HyphaStatus status =
        hypha_step_cycle_input_silence(this->stepCycle_, this->index_, &nanos);
    if (status == HYPHA_STATUS_INVALID_ARGUMENT) {
        const std::string detail = backend::lastError();
        throw ParameterError(detail.empty() ? "hypha: invalid silence_ms" : "hypha: " + detail);
    }
    if (status != HYPHA_STATUS_OK) {
        throwHeadlessConfigError(status, "hypha: silence_ms not read");
    }
    return nanos;
}

}  // namespace hypha::detail

namespace hypha::testing {

StepHarness::StepHarness(Cycle& cycle, std::string nodeName) : cycle_(cycle)
{
    const bool taken = cycle.started_ || cycle.harnessLive_;
    if (taken) {
        throw std::logic_error(
            "hypha: cycle '" + cycle.name() + "': a StepHarness needs a cycle that was not started"
        );
    }
    this->namedCycle_ = cycle.name_.empty();
    if (this->namedCycle_) {
        cycle.name_ = std::move(nodeName);
    }
    HyphaStepCycle* created = nullptr;
    const Status    status =
        hypha_step_cycle_create(backend::configHandle(), cycle.rateSet_ ? 0 : 1, &created);
    if (status != Status::Ok) {
        if (this->namedCycle_) {
            cycle.name_.clear();
        }
        hypha::require(status, "StepHarness create");
    }
    this->stepCycle_ = backend::UniqueStepCycle(created);
    const detail::HeadlessBinder binder{
        &hypha_step_cycle_bind_input,
        &hypha_step_cycle_bind_output,
        &detail::throwHeadlessConfigError,
        &this->outputCount_,
    };
    try {
        for (Port* port : cycle.ports_) {
            port->bindHeadless(created, binder);
        }
    } catch (...) {
        this->unbindAll();
        if (this->namedCycle_) {
            cycle.name_.clear();
        }
        throw;
    }
    cycle.link_ =
        std::make_shared<detail::CycleLink>(detail::CycleLink{cycle.name_, cycle.ports_, false, 0});
    cycle.harnessLive_ = true;
}

StepHarness::~StepHarness()
{
    this->clearDecodedCache();
    this->unbindAll();
    this->cycle_.link_.reset();
    this->cycle_.harnessLive_ = false;
    if (this->namedCycle_) {
        this->cycle_.name_.clear();
    }
}

void StepHarness::unbindAll() noexcept
{
    for (Port* port : this->cycle_.ports_) {
        port->unbindHeadless();
    }
}

void StepHarness::throwDeliverError(::HyphaStatus status, const char* fallback)
{
    if (status == HYPHA_STATUS_INVALID_ARGUMENT) {
        const std::string detail = backend::lastError();
        throw ParameterError(detail.empty() ? std::string(fallback) : "hypha: " + detail);
    }
    detail::throwHeadlessConfigError(status, fallback);
}

void StepHarness::collectOutputs(Time stepTime)
{
    this->lastSentRaw_.clear();

    for (uint32_t idx = 0; idx < this->outputCount_; ++idx) {
        size_t              count = 0;
        const ::HyphaStatus counted = hypha_step_cycle_sent_count(this->stepCycle(), idx, &count);
        hypha::require(Status(counted), "StepHarness sent count");
        if (this->historyRaw_.size() <= idx) {
            this->historyRaw_.resize(static_cast<size_t>(idx) + 1U);
        }
        std::vector<std::vector<uint8_t>> last;
        for (size_t at = 0; at < count; ++at) {
            HyphaStepPayload    message{};
            const ::HyphaStatus read =
                hypha_step_cycle_sent_message(this->stepCycle(), idx, at, &message);
            hypha::require(Status(read), "StepHarness sent message");
            std::vector<uint8_t> copy;
            if (message.len != 0) {
                copy.assign(message.data, message.data + message.len);
            }
            last.push_back(copy);
            this->historyRaw_[idx].push_back(RawMessage{stepTime, std::move(copy)});
        }
        this->lastSentRaw_.push_back(std::move(last));
    }
}

void StepHarness::clearDecodedCache() const noexcept
{
    for (const DecodedCache& entry : this->decodedCache_) {
        entry.destroy(entry.decoded);
    }
    this->decodedCache_.clear();
}

std::optional<Time> StepHarness::deadline() const noexcept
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
