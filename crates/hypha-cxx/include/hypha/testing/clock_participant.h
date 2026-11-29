#pragma once

/// @file
/// @brief hypha::testing::ClockParticipant: a participant of a clock driver's lockstep, for
///        a test that runs the driver in its own process (#343).

#include "hypha/backend/ros1_codec.h"
#include "hypha/node.h"
#include "hypha/publisher.h"
#include "hypha/raw_api.h"
#include "hypha_base/time.h"
#include <hypha_msgs/ReplayProgress.h>

#include <rosgraph_msgs/Clock.h>

#include <cstdint>
#include <functional>
#include <limits>
#include <memory>
#include <optional>
#include <string>
#include <utility>
#include <vector>

namespace hypha::testing {

/// @brief Answers every `/clock` sample on `/clock_progress` under @p name, as a node's
///        runtime does once it has run the sample's deadlines (replay-flow-control.md 4.1,
///        4.5). A driver that lists @p name in `ClockDriverOptions::participants` steps
///        once the participant has seen each value.
///
/// The process that drives `/clock` is on simulated time, so it cannot host a cycle that
/// follows the clock; this participant stands in for one. It answers from the callbacks of
/// the node's `WaitSet`, so the test runs the node (`runFor`) as for any subscriber. Each
/// report names the transport send time of the sample it answers (`clock_sent_nanos`), so
/// the driver matches it to that sample and not to an older one.
///
/// @p onClock, when given, runs before the answer with the clock value just read, once per
/// value: a test that sends an input for the value publishes it there, and the driver reads
/// it in the step one period later. `clocks()` holds each value once. Create it before the
/// driver starts: a driver waits for an expected name up to 30 s, then fails the run
/// (`participant '<name>' did not acknowledge`).
class ClockParticipant
{
  public:
    using OnClock = std::function<void(Time)>;

    explicit ClockParticipant(std::string name, OnClock onClock = {})
        : state_(std::make_unique<State>(std::move(name), std::move(onClock)))
    {
        const RawType clockType{
            .dataType = codec::dataType<rosgraph_msgs::Clock>(),
            .md5 = codec::md5Sum<rosgraph_msgs::Clock>(),
        };
        State* state = this->state_.get();
        auto subscribed = subscribeRawOfType("/clock", clockType, [state](const RawSample& sample) {
            state->answer(sample);
        });
        if (subscribed.has_value()) {
            this->clock_.emplace(std::move(*subscribed));
        }
    }

    /// @brief True when the `/clock` subscription exists. The `/clock_progress` publisher
    ///        is made by `advertise`, which throws when it is refused.
    [[nodiscard]] bool ok() const
    {
        return this->clock_.has_value();
    }

    /// @brief Every clock value answered, in order; the driver's start value first.
    [[nodiscard]] const std::vector<Time>& clocks() const
    {
        return this->state_->clocks;
    }

    /// @brief `/clock` samples that did not decode as `rosgraph_msgs/Clock`; none answered.
    [[nodiscard]] uint64_t undecodable() const
    {
        return this->state_->undecodable;
    }

  private:
    /// Owned apart, so the callback's pointer stays valid when the participant moves.
    struct State
    {
        State(std::string participantName, OnClock callback)
            : name(std::move(participantName))
            , onClock(std::move(callback))
            , progress(Node().advertise<hypha_msgs::ReplayProgress>(Topic{"/clock_progress"}))
        {
        }

        void answer(const RawSample& sample)
        {
            rosgraph_msgs::Clock message;
            if (!codec::decode(sample.bytes.data(), sample.bytes.size(), message)) {
                ++this->undecodable;
                return;
            }
            const Time value = Time::fromNanos(
                static_cast<int64_t>(message.clock.secs) * 1'000'000'000
                + static_cast<int64_t>(message.clock.nsecs)
            );
            // A driver sends one value several times: once per round, and again while a
            // participant has not answered. The callback runs for the first sample of a value.
            const bool newValue = this->clocks.empty() || this->clocks.back() != value;
            if (newValue) {
                this->clocks.push_back(value);
            }
            const bool called = newValue && static_cast<bool>(this->onClock);
            if (called) {
                this->onClock(value);
            }
            hypha_msgs::ReplayProgress report;
            report.node = this->name;
            report.clock_nanos = static_cast<uint64_t>(value.nanos());
            report.clock_sent_nanos = static_cast<uint64_t>(sample.transportSent.nanos());
            // This participant runs no cycle, so it knows of no event. Its callback may have
            // published: it reports one sample sent, and the driver settles the value in the
            // next round, when every node has read what the callback sent.
            report.next_nanos = std::numeric_limits<uint64_t>::max();
            report.sent = called ? 1U : 0U;
            static_cast<void>(this->progress.publish(report));
        }

        std::string                           name;
        OnClock                               onClock;
        Publisher<hypha_msgs::ReplayProgress> progress;
        std::vector<Time>                     clocks;
        uint64_t                              undecodable{0};
    };

    std::unique_ptr<State>       state_;
    std::optional<RawSubscriber> clock_;
};

}  // namespace hypha::testing
