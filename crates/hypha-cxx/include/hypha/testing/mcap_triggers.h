#pragma once

/// @file
/// detail::TriggerPlan: when a triggered cycle steps on a recording, for testing::McapReplay.

#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <limits>
#include <optional>
#include <vector>

namespace hypha::detail {

/// @brief The steps of a triggered cycle under simulated time (execution-model.md §6.6), from
///        the times of its trigger samples: one step per sample, and the steps at a deadline
///        and at a fallback between them. Test only; a run takes its steps from the library.
class TriggerPlan final
{
  public:
    /// One step. It fires `port`, or no port at a deadline and at a fallback.
    struct Step
    {
        int64_t               nanos;
        std::optional<size_t> port;
        bool                  fallback;
    };

    /// @brief Add the next trigger port, in binding order, with its silence limit (0: none).
    void addPort(int64_t silenceNanos, bool newestOnly)
    {
        this->ports_.push_back(Port{silenceNanos, newestOnly, std::nullopt, std::nullopt});
        const bool shorter = this->shortest_ == 0 || silenceNanos < this->shortest_;
        if (silenceNanos > 0 && shorter) {
            this->shortest_ = silenceNanos;
        }
    }

    /// @brief Add a sample of @p port sent at @p nanos, in send order. A newest-only port
    ///        steps once on the samples of one time.
    void addSample(size_t port, int64_t nanos)
    {
        Port&      trigger = this->ports_[port];
        const bool passed = trigger.newestOnly && trigger.newest == nanos;
        if (!passed) {
            this->samples_.push_back(Sample{nanos, port});
        }
        trigger.newest = nanos;
    }

    /// @brief Order the samples by time, then by port. The silence counts from @p firstNanos.
    void start(int64_t firstNanos)
    {
        this->ran_ = firstNanos;
        const auto before = [](const Sample& left, const Sample& right) {
            return left.nanos != right.nanos ? left.nanos < right.nanos : left.port < right.port;
        };
        std::stable_sort(this->samples_.begin(), this->samples_.end(), before);
    }

    /// @brief The next step, with @p deadline what the cycle asked for: the earliest of the next
    ///        sample, the deadline and the fallback, in this order at one time. None when no
    ///        sample is left and the other two are after @p endNanos.
    std::optional<Step> next(std::optional<int64_t> deadline, int64_t endNanos) const
    {
        std::optional<Step> step;
        if (this->taken_ < this->samples_.size()) {
            const Sample& sample = this->samples_[this->taken_];
            step = Step{sample.nanos, sample.port, false};
        }
        const auto wake = [&step, endNanos](int64_t nanos, bool fallback) {
            if (nanos <= endNanos && (!step.has_value() || nanos < step->nanos)) {
                step = Step{nanos, std::nullopt, fallback};
            }
        };
        if (deadline.has_value()) {
            wake(std::max(*deadline, this->ran_), false);
        }
        const bool falls = this->shortest_ > 0
                        && this->ran_ <= std::numeric_limits<int64_t>::max() - this->shortest_;
        if (falls) {
            wake(this->ran_ + this->shortest_, true);
        }
        return step;
    }

    /// @brief True when @p port stepped before and is silent for its limit at @p nanos.
    bool silent(size_t port, int64_t nanos) const
    {
        const Port& trigger = this->ports_[port];
        return trigger.silenceNanos > 0 && trigger.stepped.has_value()
            && nanos - *trigger.stepped >= trigger.silenceNanos;
    }

    /// @brief The cycle ran @p step.
    void take(const Step& step)
    {
        this->ran_ = step.nanos;
        if (step.port.has_value()) {
            this->ports_[*step.port].stepped = step.nanos;
            ++this->taken_;
        }
    }

  private:
    struct Port
    {
        int64_t                silenceNanos;
        bool                   newestOnly;
        std::optional<int64_t> newest;
        std::optional<int64_t> stepped;
    };

    struct Sample
    {
        int64_t nanos;
        size_t  port;
    };

    std::vector<Port>   ports_;
    std::vector<Sample> samples_;
    size_t              taken_{0};
    int64_t             shortest_{0};
    int64_t             ran_{0};
};

}  // namespace hypha::detail
