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
#include <expected>
#include <optional>
#include <stdexcept>
#include <string>
#include <utility>

namespace hypha {

namespace detail {

#if defined(HYPHA_FEATURE_TESTING)
/// @brief Throw the matching exception for a refused headless port table or silence lookup.
[[noreturn]] void throwHeadlessConfigError(::HyphaStatus status, const char* fallback);
#endif

/// @brief The supervision of one input port. Latest and Arrivals hold one by composition.
class InputSupervision
{
  public:
    /// @p name is the port name, empty for none. @p readsSource marks a port whose table
    /// has no topic key.
    InputSupervision(std::string name, bool readsSource);

    /// @brief The current step, or zero outside it.
    HyphaStep image() const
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

    /// @brief True while a step holds the image that capture() kept.
    bool inStep() const
    {
        return this->image_ != 0;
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

    /// @brief The state of this binding: all of it from this step in step(), as capture() kept
    ///        it, else from the last finished step of @p cycle. InvalidState before
    ///        start() and after the cycle stops.
    std::expected<InputState, Status> state(const HyphaCycle* cycle) const;

    /// @brief Check, read and attach the limits of input @p index in one library call.
    ::HyphaStatus
    bind(HyphaCycle* cycle, uint32_t index, const InputSettings& settings, bool alive);

    /// @brief Keep @p image and @p captured, the view of input @p index after its capture,
    ///        for this step: view() reads it.
    void capture(HyphaStep image, uint32_t index, const HyphaInputState& captured);

    /// @brief The image is valid only inside the step. Called after the step.
    void endStep();

#if defined(HYPHA_FEATURE_TESTING)
    /// @brief Attach this supervision helper to a headless step cycle.
    void bindHeadless(HyphaStepCycle* stepCycle, uint32_t index) noexcept;

    /// @brief Detach from a headless step cycle.
    void unbindHeadless() noexcept;

    /// @brief The silence limit the port has in a headless step cycle, in nanoseconds; zero for
    ///        none, and no value outside a harness. Read from the parameter file (calls Rust).
    std::optional<int64_t> silenceInHarness() const;
#endif

    /// @brief The port text of a start() error, with the failure detail when there is one.
    std::string describe(const TopicSource& topic) const;

  private:
    friend class testing::StepHarness;

    std::string     name_;
    bool            readsSource_{false};
    bool            bound_{false};
    uint32_t        index_{0};
    HyphaStep       image_{0};
    HyphaInputState view_{};
    ::HyphaStatus   viewStatus_{HYPHA_STATUS_OK};
    std::string     detail_;
    int64_t         silenceNanos_{0};
    bool            decided_{false};
    bool            untimed_{false};
#if defined(HYPHA_FEATURE_TESTING)
    HyphaStepCycle* stepCycle_{nullptr};
#endif
};

}  // namespace detail

}  // namespace hypha
