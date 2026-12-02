#pragma once

/// @file
/// The bodies of the smaller members of Cycle, among them setDeadline(); included at the end
/// of hypha/cycle_runtime.h.

#include "hypha/cycle_runtime.h"

#include <stdexcept>
#include <string>

namespace hypha {

inline void Cycle::refuseAfterStart(const char* call) const
{
    if (this->started_) {
        throw std::logic_error("hypha: cycle '" + this->name_ + "': " + call + " after start()");
    }
}

inline void Cycle::addPort(Port* port)
{
    if (this->started_) {
        throw std::logic_error(
            "hypha: cycle '" + this->name_ + "': a port is created after start()"
        );
    }
    this->ports_.push_back(port);
}

inline void Cycle::removePort(Port* port) noexcept
{
    std::erase(this->ports_, port);
    std::erase(this->triggers_, port);
}

inline void Cycle::requestDeadline(const char* call, Time at, bool armed)
{
    // A StepHarness step keeps the request in the harness (StepHarness::deadline()).
    if (this->harnessDeadline_ != nullptr) {
        if (this->rateSet_) {
            throw std::logic_error(
                "hypha: cycle '" + this->name_ + "': " + call + " needs a triggered cycle"
            );
        }
        *this->harnessDeadline_ = armed ? std::optional<Time>(at) : std::nullopt;
        return;
    }
    HyphaCycleEmission* const emission = this->link_ ? this->link_->emission : nullptr;
    if (emission == nullptr) {
        throw std::logic_error("hypha: cycle '" + this->name_ + "': " + call + " outside a step");
    }
    const ::HyphaStatus status =
        hypha_cycle_emission_set_deadline(emission, at.nanos(), armed ? 1 : 0);
    if (status != HYPHA_STATUS_OK) {
        throw std::logic_error(
            "hypha: cycle '" + this->name_ + "': " + call + " needs a triggered cycle"
        );
    }
}

inline void Cycle::setDeadline(Time at)
{
    this->requestDeadline("setDeadline()", at, true);
}

inline void Cycle::clearDeadline()
{
    this->requestDeadline("clearDeadline()", Time{}, false);
}

}  // namespace hypha
