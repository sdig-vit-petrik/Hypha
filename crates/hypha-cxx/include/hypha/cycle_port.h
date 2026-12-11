#pragma once

/// @file
/// Port, the base of every cycle port, and the runner that drives the ports and the step.

#include "hypha/backend/text_readers.h"
#include "hypha/cycle.h"
#include "hypha/detail/owner_ref.h"
#include "hypha/detail/report.h"
#include "hypha/options.h"
#include "hypha/topic.h"

#include <cstdint>
#include <exception>
#include <expected>
#include <memory>
#include <new>
#include <optional>
#include <string>
#include <utility>
#include <vector>

namespace hypha {

class Cycle;
class Port;

namespace testing {
class StepHarness;
class McapReplay;
}  // namespace testing

namespace detail {

template <typename Step>
class CycleRunner;
struct StepLeave;
struct StepEmission;

/// @brief A failure of the step with the status the run reports. An output throws it
///        when a send is refused before the message reaches the library.
struct StepFailure : std::runtime_error
{
    StepFailure(::HyphaStatus code, const std::string& what)
        : std::runtime_error(what), status(code)
    {
    }

    ::HyphaStatus status;
};

}  // namespace detail

/// @brief The base of every cycle port: Latest, Arrivals, Output and a port an application
///        builds from them.
///
/// A port registers with its cycle by address, so it is neither copied nor moved.
class Port
{
  public:
    Port(const Port&) = delete;
    Port& operator=(const Port&) = delete;
    Port(Port&&) = delete;
    Port& operator=(Port&&) = delete;
    virtual ~Port();

    /// @brief The name of the cycle that owns the port; empty before a CycleNode starts.
    const std::string& cycleName() const;

  protected:
    explicit Port(Cycle& owner);

    virtual ::HyphaStatus bind(HyphaCycle* cycle) = 0;
    virtual ::HyphaStatus capture(HyphaStep image) = 0;
    virtual void          endStep() = 0;

    /// @brief Called once after each step, also when the step throws. Default: nothing.
    virtual void leaveStep()
    {
    }

    virtual std::string describeFailure() const = 0;

    /// @brief True when the last bind() was refused by the port's table or tags.
    ///        Default: false.
    virtual bool bindRefusedByConfiguration() const
    {
        return false;
    }

    /// @brief The topic this port reads or publishes; nullptr for a port that has none.
    virtual const detail::TopicSource* topicSource() const
    {
        return nullptr;
    }

    /// @brief Bind this port to a headless step cycle (testing::StepHarness). Default: no-op.
    virtual void bindHeadless(HyphaStepCycle*)
    {
    }

    /// @brief Release any headless step cycle binding. Default: no-op.
    virtual void unbindHeadless() noexcept
    {
    }

    /// @brief The binding index of a port that can trigger its cycle, once bound.
    ///        Default: none.
    virtual std::optional<uint32_t> triggerIndex() const
    {
        return std::nullopt;
    }

    /// @brief A trigger port's name, samples of this step and perStep. Default: none.
    virtual std::optional<detail::StepSamples> stepSamples() const
    {
        return std::nullopt;
    }

    /// @brief Fail the step of an output past perStep(@p bound), naming the busiest trigger.
    [[noreturn]] void failPerStep(const std::string& output, uint32_t bound);

    ::HyphaStatus bindInputSource(
        HyphaCycle*                  cycle,
        HyphaInputSource*            source,
        bool                         queued,
        const detail::InputSettings& settings,
        uint32_t&                    index
    ) const;

    /// @brief The cycle handle while the owner is live, else nullptr.
    HyphaCycle* liveCycle() const;

    /// @brief The current step, or zero outside the user step.
    HyphaStep liveEmission() const
    {
        return this->emission_;
    }

    /// @brief Record @p status as this step's failure and throw it. The failure stands
    ///        also when the step catches the exception.
    [[noreturn]] void failStep(::HyphaStatus status, const std::string& what);

    /// @brief Refuse a configuration call once the cycle has started.
    void refuseAfterStart(const char* call) const;

    /// @brief True once the owning cycle has started.
    bool started() const;

  private:
    friend class Cycle;
    template <typename Step>
    friend class detail::CycleRunner;
    friend struct detail::StepLeave;
    friend struct detail::StepEmission;
    friend class testing::StepHarness;

    void setEmission(HyphaStep emission)
    {
        this->emission_ = emission;
    }

    std::optional<::HyphaStatus> takeStepFailure()
    {
        return std::exchange(this->stepFailure_, std::nullopt);
    }

    /// Null once the cycle is destroyed (~Cycle clears it).
    Cycle*                       owner_;
    HyphaStep                    emission_{0};
    std::optional<::HyphaStatus> stepFailure_;
};

namespace detail {

/// @brief The text of a failed start().
std::string cycleFailure(const std::string& cycleName, const std::string& where, int status);

std::string describePort(const char* kind, const TopicSource& topic);

/// @brief The ports one runner may touch. release() clears it, so no tick reaches a port
///        after the cycle was released, even when the C ABI refuses the destroy.
struct CycleLink
{
    std::string        name;
    std::vector<Port*> ports;
    bool               released{false};
    /// The step that runs now; zero between steps (Cycle::setDeadline).
    HyphaStep emission{0};
};

/// @brief Calls leaveStep() on every port when it goes out of scope.
struct StepLeave
{
    const std::vector<Port*>& ports;

    explicit StepLeave(const std::vector<Port*>& entered) : ports(entered)
    {
    }

    StepLeave(const StepLeave&) = delete;
    StepLeave& operator=(const StepLeave&) = delete;

    ~StepLeave();
};

/// @brief Makes the emission collection available only during the user step.
struct StepEmission
{
    CycleLink& link;

    StepEmission(CycleLink& owner, HyphaStep emission);

    StepEmission(const StepEmission&) = delete;
    StepEmission& operator=(const StepEmission&) = delete;

    ~StepEmission();
};

/// @brief Runs the ports and the step for one registered cycle on every step item.
template <typename Step>
class CycleRunner
{
  public:
    CycleRunner(Step step, std::shared_ptr<CycleLink> link)
        : step_(std::move(step)), link_(std::move(link))
    {
    }

    /// @brief Run the step named by @p step, at @p time. The status is what the item is given
    ///        back with: ok goes on, any other fails the run.
    ::HyphaStatus run(HyphaStep step, const HyphaCycleTime& time) noexcept
    {
        try {
            return this->invoke(step, time);
        } catch (const StepFailure& failure) {
            this->logThrow(failure.what());
            return failure.status;
        } catch (const std::bad_alloc& error) {
            this->logThrow(error.what());
            return HYPHA_STATUS_RESOURCE_LIMIT;
        } catch (const std::exception& error) {
            this->logThrow(error.what());
            return HYPHA_STATUS_PANIC;
        } catch (...) {
            this->logThrow(nullptr);
            return HYPHA_STATUS_PANIC;
        }
    }

    ::HyphaStatus invoke(HyphaStep step, const HyphaCycleTime& rawTime)
    {
        if (this->link_->released) {
            return HYPHA_STATUS_INVALID_STATE;
        }
        const std::expected<CycleTime, ::HyphaStatus> time = cycleTimeFrom(rawTime);
        if (!time) {
            return time.error();
        }
        return this->invokeWith(step, *time);
    }

    /// @brief Run the ports and the step named by @p step, at @p time, the way a started
    ///        cycle does and the testing::StepHarness does. The status is ok, a capture
    ///        failure, or the failure a send the step refused (and caught) latched. An
    ///        exception of the step propagates.
    ::HyphaStatus invokeWith(HyphaStep step, const CycleTime& time)
    {
        const StepLeave leave{this->link_->ports};
        for (Port* port : this->link_->ports) {
            port->endStep();
        }
        for (Port* port : this->link_->ports) {
            const ::HyphaStatus status = port->capture(step);
            if (status != HYPHA_STATUS_OK) {
                return status;
            }
        }
        {
            const StepEmission emissionScope{*this->link_, step};
            this->step_(time);
        }
        // A send the step refused and caught still fails the step.
        for (Port* port : this->link_->ports) {
            if (const std::optional<::HyphaStatus> failure = port->takeStepFailure()) {
                return *failure;
            }
        }
        return HYPHA_STATUS_OK;
    }

  private:
    /// @brief Log that the step threw @p what, or, when null, an exception that is not a
    ///        std::exception. A failure to log is dropped: the run reports the step's failure.
    void logThrow(const char* what) const noexcept
    {
        try {
            const std::string text = what != nullptr
                                       ? std::string("step threw: ") + what
                                       : "step threw an exception that is not a std::exception";
            detail::error("hypha: cycle '" + this->link_->name + "': " + text);
        } catch (...) {
            return;
        }
    }

    Step                       step_;
    std::shared_ptr<CycleLink> link_;
};

}  // namespace detail

}  // namespace hypha
