#pragma once

/// @file
/// The supervision of one input port: silence and stagnation checks.

#include "hypha/backend/cycle.h"
#include "hypha/backend/session.h"
#include "hypha/config.h"
#include "hypha/cycle.h"
#include "hypha/cycle_port.h"
#include "hypha/options.h"

#include <cstdint>
#include <stdexcept>
#include <string>
#include <utility>

namespace hypha {

namespace detail {

/// @brief Throw the matching exception for a refused headless port table or silence lookup.
[[noreturn]] inline void throwHeadlessConfigError(::HyphaStatus status, const char* fallback)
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

/// @brief The supervision of one input port. Latest and Arrivals hold one by composition.
class InputSupervision
{
  public:
    /// @p name is the port name, empty for none. @p readsSource marks a port whose table
    /// has no topic key.
    InputSupervision(std::string name, bool readsSource)
        : name_(std::move(name)), readsSource_(readsSource)
    {
    }

    /// @brief The image of the current step, or nullptr outside the step.
    const HyphaCycleImage* image() const
    {
        return this->image_;
    }

    bool named() const
    {
        return !this->name_.empty();
    }

    /// @brief The port's table name; empty for a port without one.
    const std::string& name() const
    {
        return this->name_;
    }

    /// @brief The silence limit that attached at start(), in nanoseconds; zero without one.
    int64_t silenceNanos() const
    {
        return this->silenceNanos_;
    }

    bool bound() const
    {
        return this->bound_;
    }

    /// @brief True once start() bound the port: untimed() is then the library's answer.
    bool decided() const
    {
        return this->decided_;
    }

    /// @brief The port runs without a silence limit, as start() decided it.
    bool untimed() const
    {
        return this->untimed_;
    }

    /// @brief The view of this binding: of this step in step(), as capture() kept it, else
    ///        of the last finished step of @p cycle. InvalidState before start() and after
    ///        the cycle stops.
    ::HyphaStatus view(const HyphaCycle* cycle, HyphaCycleBindingView& out) const
    {
        if (this->image_ != nullptr) {
            out = this->view_;
            return this->viewStatus_;
        }
        if (cycle != nullptr) {
            return hypha_cycle_binding(cycle, this->index_, &out);
        }
        return HYPHA_STATUS_INVALID_STATE;
    }

    /// @brief Check, read and attach the limits of input @p index in one library call.
    ::HyphaStatus bind(HyphaCycle* cycle, uint32_t index, const InputSettings& settings, bool alive)
    {
        HyphaNode* node = backend::nodeHandle();
        if (node == nullptr) {
            return HYPHA_STATUS_INVALID_STATE;
        }
        const uint8_t                    unsupervised = settings.unsupervised ? 1 : 0;
        const uint8_t                    stagnationFlag = alive ? 1 : 0;
        const uint8_t                    takesTopic = this->readsSource_ ? 0 : 1;
        backend::InputSupervisionRequest request;
        request.cycle = cycle;
        request.index = index;
        request.node = node;
        request.name = this->name_;
        request.unsupervised = unsupervised;
        request.checkStagnation = stagnationFlag;
        request.takesTopic = takesTopic;
        const backend::InputSupervisionResult result = backend::bindInputSupervision(request);
        this->detail_ = result.detail;
        if (result.status != HYPHA_STATUS_OK) {
            return result.status;
        }
        this->bound_ = result.attached;
        this->silenceNanos_ = result.silenceNanos;
        this->untimed_ = result.silenceNanos == 0;
        this->decided_ = true;
        this->index_ = index;
        return HYPHA_STATUS_OK;
    }

    /// @brief Keep @p image and @p captured, the view of input @p index after its capture,
    ///        for this step: view() reads it, and setIgnored() asks the library again.
    void
    capture(const HyphaCycleImage* image, uint32_t index, const HyphaCycleBindingView& captured)
    {
        this->image_ = image;
        this->index_ = index;
        this->view_ = captured;
        this->viewStatus_ = HYPHA_STATUS_OK;
    }

    /// @brief The image is valid only inside the step. Called after the step.
    void endStep()
    {
        this->image_ = nullptr;
    }

    /// @brief Set the ignore flag of input @p index. @throws std::logic_error outside step().
    void setIgnored(uint32_t index, bool ignore)
    {
        const bool outsideStep = this->image_ == nullptr;
        if (outsideStep) {
            throw std::logic_error("hypha: setIgnored() outside step()");
        }
        const bool unsupervised = !this->bound_;
        if (unsupervised) {
            throw std::logic_error("hypha: setIgnored() needs a supervised port");
        }
        const ::HyphaStatus status = hypha_cycle_image_set_ignored(
            this->image_, index, static_cast<uint8_t>(ignore ? 1 : 0)
        );
        if (status != HYPHA_STATUS_OK) {
            throw std::runtime_error(
                "hypha: setIgnored() failed with status " + std::to_string(static_cast<int>(status))
            );
        }
        // The flag changes the view: the in-step queries read the library's new one.
        this->viewStatus_ = hypha_cycle_image_binding(this->image_, this->index_, &this->view_);
    }

    /// @brief Attach this supervision helper to a headless step cycle.
    void bindHeadless(HyphaStepCycle* stepCycle, uint32_t index) noexcept
    {
        this->stepCycle_ = stepCycle;
        this->index_ = index;
    }

    /// @brief Detach from a headless step cycle.
    void unbindHeadless() noexcept
    {
        this->stepCycle_ = nullptr;
        this->image_ = nullptr;
        this->silenceNanos_ = 0;
    }

    /// @brief Query whether the port is untimed on its headless step cycle (calls Rust).
    bool untimedInHarness() const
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

    /// @brief The port text of a start() error, with the failure detail when there is one.
    std::string describe(const TopicSource& topic) const
    {
        const std::string port =
            this->named() ? "input '" + this->name_ + "'" : describePort("input", topic);
        if (this->detail_.empty()) {
            return port;
        }
        return port + ": " + this->detail_;
    }

  private:
    friend class testing::StepHarness;

    std::string            name_;
    bool                   readsSource_{false};
    bool                   bound_{false};
    uint32_t               index_{0};
    const HyphaCycleImage* image_{nullptr};
    HyphaCycleBindingView  view_{};
    ::HyphaStatus          viewStatus_{HYPHA_STATUS_OK};
    std::string            detail_;
    int64_t                silenceNanos_{0};
    bool                   decided_{false};
    bool                   untimed_{false};
    HyphaStepCycle*        stepCycle_{nullptr};
};

}  // namespace detail

}  // namespace hypha
