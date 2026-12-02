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

bool InputSupervision::untimedInHarness() const
{
    if (this->stepCycle_ == nullptr) {
        return false;
    }
    int64_t             nanos = 0;
    const ::HyphaStatus status =
        hypha_step_cycle_input_silence(this->stepCycle_, this->index_, &nanos);
    if (status == HYPHA_STATUS_INVALID_ARGUMENT) {
        const std::string detail = backend::lastError();
        throw ParameterError(detail.empty() ? "hypha: invalid silence_ms" : "hypha: " + detail);
    }
    if (status != HYPHA_STATUS_OK) {
        throwHeadlessConfigError(status, "hypha: untimed() failed");
    }
    return nanos == 0;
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
    const Status    status = hypha_step_cycle_create(
        backend::configHandle(),
        cycle.name_.data(),
        cycle.name_.size(),
        cycle.rateSet_ ? 0 : 1,
        &created
    );
    if (status != Status::Ok) {
        if (this->namedCycle_) {
            cycle.name_.clear();
        }
        hypha::require(status, "StepHarness create");
    }
    this->stepCycle_ = backend::UniqueStepCycle(created);
    try {
        for (Port* port : cycle.ports_) {
            port->bindHeadless(created);
        }
    } catch (...) {
        this->unbindAll();
        if (this->namedCycle_) {
            cycle.name_.clear();
        }
        throw;
    }
    cycle.link_ = std::make_shared<detail::CycleLink>(
        detail::CycleLink{cycle.name_, cycle.ports_, false, nullptr}
    );
    cycle.harnessLive_ = true;
}

StepHarness::~StepHarness()
{
    this->clearSent();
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

void StepHarness::clearDecodedCache() const noexcept
{
    for (const DecodedCache& entry : this->decodedCache_) {
        entry.destroy(entry.decoded);
    }
    this->decodedCache_.clear();
}

void StepHarness::clearSent() noexcept
{
    this->clearDecodedCache();
    this->lastSentRaw_.clear();
    this->historyRaw_.clear();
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
