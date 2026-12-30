#pragma once

/// @file
/// testing::McapReplay: replay a recorded MCAP file into the inputs of a cycle through a
/// testing::StepHarness, step by step, and read a topic of the file as golden outputs.
///
///     hypha::testing::StepHarness harness{node};
///     hypha::testing::McapReplay  replay{"fixture.mcap", hypha::Hz(20.0)};
///     replay.feed(node.position);
///     while (replay.stepDue()) {
///         const hypha::CycleTime time = replay.next(harness);
///         harness.step(node, time);
///     }
///
/// A triggered node has no rate: `McapReplay replay{"fixture.mcap"}`, and after the feeds
/// `replay.setTrigger(node.scan)` for each port the node's setup() gives to setTrigger().
///
/// Link hypha::testing_mcap beside hypha::sdk. The file holds ROS 1 messages.
///
/// Timing rules, for both kinds:
/// - A sample's send time is its MCAP log time. `now` and `stamp` are the time of the step,
///   `missed` is 0, `dt` is empty in the first step and the time since the last one after.
/// - endAt() adds the silent tail.
///
/// With a rate:
/// - The deadlines are whole multiples of the period since the epoch; the first is the
///   first multiple strictly after the earliest fed sample.
/// - next() delivers every fed sample sent strictly before the deadline, in log-time order:
///   a sample sent exactly at a deadline belongs to the next step.
///
/// Without a rate, as a started cycle under simulated time (execution-model.md §6.6):
/// - One step per trigger sample, at its time; at one time the ports go in the order of their
///   construction. A `newestOnly` trigger steps once on the samples of one time.
/// - A step at the instant the node asked for (setDeadline()), and a fallback step after the
///   shortest `silence_ms` of the triggers without a step, counted from the earliest fed
///   sample at the start. Both run through the last fed sample or endAt().
/// - next() delivers the samples of the other ports sent up to and including the step.
/// - One difference: a trigger sample exactly at the instant of the deadline is one step, with
///   the sample and CycleTime::atDeadline. A started cycle runs two, the sample's first.

#include "hypha/backend/ros1_codec.h"
#include "hypha/backend/session.h"
#include "hypha/cycle.h"
#include "hypha/cycle_arrivals.h"
#include "hypha/cycle_input.h"
#include "hypha/cycle_latest.h"
#include "hypha/message_stamp.h"
#include "hypha/testing.h"
#include "hypha/testing/mcap_feed.h"
#include "hypha/testing/mcap_file.h"
#include "hypha/testing/mcap_triggers.h"
#include "hypha_base/time.h"
#include <hypha/testing/mcap_reader.h>

#include <algorithm>
#include <cstddef>
#include <cstdint>
#include <expected>
#include <limits>
#include <memory>
#include <optional>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

namespace hypha::testing {

/// @brief One recorded message of a topic, decoded, with its MCAP times.
template <typename M>
struct Recorded
{
    M    message;
    Time logTime;
    Time publishTime;
};

/// @brief Replays the fed topics of one MCAP file into a StepHarness, one step per deadline
///        or per trigger sample, and reads any topic of the file as golden outputs.
///
/// Throws std::runtime_error for a fault of the file, std::logic_error for a call out of order.
class McapReplay final
{
  public:
    /// @brief Open the file at @p path for a replay at @p rate, the rate of the cycle.
    /// @throws std::invalid_argument when @p rate gives no period of 1 ns or more.
    /// @throws std::runtime_error when the file does not open (the reader's text).
    McapReplay(const std::string& path, Hz rate)
        : path_(path), periodNanos_(McapReplay::periodOf(path, rate)), file_(path)
    {
    }

    /// @brief Open the file at @p path to replay a triggered cycle, whose triggers setTrigger()
    ///        names, or for read() alone.
    /// @throws std::runtime_error when the file does not open (the reader's text).
    explicit McapReplay(const std::string& path) : path_(path), periodNanos_(0), file_(path)
    {
    }

    McapReplay(const McapReplay&) = delete;
    McapReplay& operator=(const McapReplay&) = delete;
    McapReplay(McapReplay&&) = delete;
    McapReplay& operator=(McapReplay&&) = delete;

    ~McapReplay() = default;

    /// @brief Replay the topic of @p port into it, the topic start() would read. A disabled
    ///        optional port is never fed.
    /// @throws std::logic_error when the port was fed already, the replay has started
    ///         (stepDue() or next() was called), or a table topic finds no Node.
    /// @throws std::runtime_error when the topic does not resolve, the file holds no such
    ///         topic, or a channel of it is not ROS 1 or was recorded as another type
    ///         name or MD5 than @p M has.
    template <typename M>
    void feed(Latest<M>& port)
    {
        static_cast<void>(this->addFeed<detail::McapLatestFeed<M>>(port, true));
    }

    /// @brief Replay the topic of @p port into it; the rules of feed(Latest&).
    template <typename M>
    void feed(Arrivals<M>& port)
    {
        static_cast<void>(this->addFeed<detail::McapArrivalsFeed<M>>(port, true));
    }

    /// @brief feed(), but a topic that the file does not hold leaves the port unfed.
    /// @return True when the port is fed; false when the file holds no such topic or the
    ///         port is disabled.
    /// @throws as feed(), except for a topic the file does not hold.
    template <typename M>
    [[nodiscard]] bool feedIfPresent(Latest<M>& port)
    {
        return this->addFeed<detail::McapLatestFeed<M>>(port, false);
    }

    /// @brief feedIfPresent(Latest&) for an Arrivals port.
    template <typename M>
    [[nodiscard]] bool feedIfPresent(Arrivals<M>& port)
    {
        return this->addFeed<detail::McapArrivalsFeed<M>>(port, false);
    }

    /// @brief Step on @p port, fed already, as Cycle::setTrigger() does: call it for each trigger
    ///        of the node, in any order; a repeat adds nothing. A trigger that feedIfPresent()
    ///        left unfed counts for the fallback.
    /// @throws std::logic_error for a replay with a rate, a port that was not fed, or a replay
    ///         that has started.
    template <typename M>
    void setTrigger(Arrivals<M>& port)
    {
        const Input<M>& input = port;
        this->addTrigger(input, input.index_, input.supervision_, input.settings_.newestOnly);
    }

    /// @brief Step on after the last fed sample, through the last step at or before @p end, so
    ///        the fed ports go stale by their `silence_ms`.
    void endAt(Time end)
    {
        this->end_ = end.nanos();
    }

    /// @brief True while a step is due: with a rate, while a fed sample remains that no next()
    ///        has delivered or a deadline at or before endAt(); without one, while a trigger
    ///        sample remains, or a deadline or fallback at or before the last fed sample or
    ///        endAt(). The first call starts the replay; feed() after it is refused.
    /// @throws std::runtime_error when the file holds no message on any fed topic.
    /// @throws std::logic_error for a replay with neither a rate nor a trigger, or a trigger
    ///         whose cycle has no StepHarness yet.
    bool stepDue()
    {
        this->start();
        return this->due();
    }

    /// @brief Deliver to @p harness the samples of the next step, then return the CycleTime of
    ///        that step, for harness.step(). Without a rate, stepDue() then reads the deadline
    ///        of @p harness, so give one harness and keep it while the replay runs.
    /// @throws std::logic_error when no step is due (stepDue() is false).
    /// @throws std::runtime_error when a payload does not decode, or a time does not fit
    ///         framework time.
    CycleTime next(StepHarness& harness)
    {
        this->start();
        this->harness_ = &harness;
        if (!this->due()) {
            throw std::logic_error(
                "hypha: McapReplay '" + this->path_
                + "': next() with no step due: every fed sample was delivered"
            );
        }
        const std::optional<detail::TriggerPlan::Step> planned = this->plannedStep();
        const int64_t now = planned.has_value() ? this->deliverToTrigger(harness, *planned)
                                                : this->deliverToDeadline(harness);
        CycleTime     time;
        time.now = Time::fromNanos(now);
        time.stamp = toRosTime(time.now);
        if (this->previousStep_.has_value()) {
            time.dt = Duration::fromNanos(now - *this->previousStep_);
        }
        time.missed = 0;
        this->previousStep_ = now;
        return time;
    }

    /// @brief Every message of @p topic, decoded, in log-time order. Does not move the replay.
    /// @throws std::runtime_error as feed() for the topic and its channels, and when a
    ///         payload does not decode or a time does not fit framework time.
    template <typename M>
    std::vector<Recorded<M>> read(const std::string& topic) const
    {
        detail::McapFile file(this->path_);
        file.requireTopic(topic, codec::dataType<M>(), codec::md5Sum<M>());
        file.select(topic);
        std::vector<Recorded<M>> recorded;
        HyphaMcapMessage         message{};
        while (file.next(message)) {
            Recorded<M> item{};
            const bool  decoded =
                codec::decode(message.payload.data, message.payload.len, item.message);
            if (!decoded) {
                this->throwUndecodable(topic, message, codec::dataType<M>());
            }
            item.logTime = Time::fromNanos(this->nanosOf(message.log_time_ns));
            item.publishTime = Time::fromNanos(this->nanosOf(message.publish_time_ns));
            recorded.push_back(std::move(item));
        }
        return recorded;
    }

  private:
    /// One trigger. The index and the limit are the port's own, set when its harness is made.
    struct Trigger
    {
        detail::McapFeed*               feed;
        const uint32_t*                 index;
        const detail::InputSupervision* supervision;
        bool                            newestOnly;
    };

    /// Whether the replay steps on a rate; else on triggers.
    bool rated() const
    {
        return this->periodNanos_ > 0;
    }

    // Defined below the class.
    static int64_t periodOf(const std::string& path, Hz rate);
    template <typename FeedOf, typename P>
    bool addFeed(P& port, bool mustBePresent);
    void addTrigger(
        const Port&                     port,
        const uint32_t&                 index,
        const detail::InputSupervision& supervision,
        bool                            newestOnly
    );
    bool due() const;
    void refuseStarted(const char* call) const;
    template <typename M>
    std::string topicOf(const Input<M>& port) const;
    void        start();
    void        startOnGrid();
    void        startOnTriggers();
    int64_t     deliverToDeadline(StepHarness& harness);
    int64_t     deliverToTrigger(StepHarness& harness, const detail::TriggerPlan::Step& step);
    void        advance();
    std::string pendingTopic() const;

    std::optional<detail::TriggerPlan::Step> plannedStep() const;

    void              deliverPending(StepHarness& harness);
    int64_t           nanosOf(uint64_t nanos) const;
    [[noreturn]] void throwUndecodable(
        const std::string& topic, const HyphaMcapMessage& message, const char* typeName
    ) const;

    std::string                                    path_;
    int64_t                                        periodNanos_;
    detail::McapFile                               file_;
    std::vector<std::unique_ptr<detail::McapFeed>> feeds_;
    std::vector<Trigger>                           triggers_;
    detail::TriggerPlan                            plan_;
    const StepHarness*                             harness_{nullptr};
    bool                                           started_{false};
    bool                                           hasPending_{false};
    bool                                           lastDeadlineReached_{false};
    std::optional<int64_t>                         end_;
    HyphaMcapMessage                               pending_{};
    int64_t                                        pendingNanos_{0};
    int64_t                                        lastFedNanos_{0};
    int64_t                                        nextDeadline_{0};
    std::optional<int64_t>                         previousStep_;
};

inline int64_t McapReplay::periodOf(const std::string& path, Hz rate)
{
    const Duration period = hypha::detail::periodFromHz(rate);
    const bool     noPeriod = period.nanos() <= 0;
    if (noPeriod) {
        throw std::invalid_argument(
            "hypha: McapReplay '" + path + "': the rate " + std::to_string(rate.value())
            + " Hz gives no period from 1 ns through INT64_MAX ns"
        );
    }
    return period.nanos();
}

/// @return True when the port is fed.
template <typename FeedOf, typename P>
bool McapReplay::addFeed(P& port, bool mustBePresent)
{
    this->refuseStarted("feed()");
    for (const std::unique_ptr<detail::McapFeed>& feed : this->feeds_) {
        if (feed->port == &port) {
            throw std::logic_error(
                "hypha: McapReplay '" + this->path_ + "': the port of topic '" + feed->topic
                + "' is fed already"
            );
        }
    }
    std::string topic = this->topicOf(port);
    const bool  absentAndAllowed =
        !topic.empty() && !mustBePresent && !this->file_.holdsTopic(topic);
    if (absentAndAllowed) {
        topic.clear();
    }
    const bool fed = !topic.empty();
    if (fed) {
        using Message = typename FeedOf::Message;
        this->file_.requireTopic(topic, codec::dataType<Message>(), codec::md5Sum<Message>());
        this->file_.select(topic);
    }
    this->feeds_.push_back(std::make_unique<FeedOf>(port, std::move(topic)));
    return fed;
}

inline void McapReplay::addTrigger(
    const Port&                     port,
    const uint32_t&                 index,
    const detail::InputSupervision& supervision,
    bool                            newestOnly
)
{
    this->refuseStarted("setTrigger()");
    const auto fed = std::ranges::find_if(this->feeds_, [&port](const auto& feed) {
        return feed->port == &port;
    });
    if (this->rated() || fed == this->feeds_.end()) {
        throw std::logic_error(
            "hypha: McapReplay '" + this->path_ + "': setTrigger() "
            + (this->rated() ? "of a replay with a rate: open the file without one"
                             : "of a port that was not fed: call feed() first")
        );
    }
    const bool added = std::ranges::any_of(this->triggers_, [&fed](const Trigger& trigger) {
        return trigger.feed == fed->get();
    });
    if (!added) {
        this->triggers_.push_back(Trigger{fed->get(), &index, &supervision, newestOnly});
    }
}

/// The next step of a triggered cycle, with the deadline its last step asked for; none for a
/// replay with a rate.
inline std::optional<detail::TriggerPlan::Step> McapReplay::plannedStep() const
{
    if (this->rated()) {
        return std::nullopt;
    }
    const std::optional<Time> asked =
        this->harness_ != nullptr ? this->harness_->deadline() : std::nullopt;
    const std::optional<int64_t> deadline = asked.transform(&Time::nanos);
    return this->plan_.next(
        deadline, std::max(this->lastFedNanos_, this->end_.value_or(this->lastFedNanos_))
    );
}

inline bool McapReplay::due() const
{
    if (!this->rated()) {
        return this->plannedStep().has_value();
    }
    if (this->hasPending_) {
        return true;
    }
    const bool hasTail = this->end_.has_value() && !this->lastDeadlineReached_;
    return hasTail && this->nextDeadline_ <= *this->end_;
}

inline void McapReplay::refuseStarted(const char* call) const
{
    if (this->started_) {
        throw std::logic_error(
            "hypha: McapReplay '" + this->path_ + "': " + call
            + " after the replay started (stepDue() or next())"
        );
    }
}

template <typename M>
std::string McapReplay::topicOf(const Input<M>& port) const
{
    const hypha::detail::TopicSource&        source = port.topic_;
    const std::expected<std::string, Status> resolved = source.resolve();
    if (resolved.has_value()) {
        return *resolved;
    }
    const bool noNode = source.fromParam() && backend::nodeHandle() == nullptr;
    if (noNode) {
        throw std::logic_error(
            "hypha: McapReplay '" + this->path_ + "': feed() of " + source.describe()
            + " reads its topic and needs a Node that holds the parameter file"
        );
    }
    throw std::runtime_error(
        "hypha: McapReplay '" + this->path_ + "': the topic of " + source.describe()
        + " does not resolve: " + std::string(resolved.error().name())
    );
}

inline void McapReplay::start()
{
    if (this->started_) {
        return;
    }
    this->started_ = true;
    this->file_.rewind();
    this->advance();
    if (!this->hasPending_) {
        std::string topics;
        for (const std::unique_ptr<detail::McapFeed>& feed : this->feeds_) {
            const bool listed = !feed->topic.empty();
            if (listed) {
                topics += (topics.empty() ? "'" : ", '") + feed->topic + "'";
            }
        }
        throw std::runtime_error(
            "hypha: McapReplay '" + this->path_
            + "': the file holds no message on any fed "
              "topic ("
            + (topics.empty() ? std::string("none fed") : topics) + ")"
        );
    }
    if (this->rated()) {
        this->startOnGrid();
    } else {
        this->startOnTriggers();
    }
}

/// The first deadline: the first whole multiple of the period strictly after the earliest fed
/// sample.
inline void McapReplay::startOnGrid()
{
    const int64_t gridBelow = (this->pendingNanos_ / this->periodNanos_) * this->periodNanos_;
    const int64_t lastStart = std::numeric_limits<int64_t>::max() - this->periodNanos_;
    const bool    overflows = gridBelow > lastStart;
    if (overflows) {
        throw std::runtime_error(
            "hypha: McapReplay '" + this->path_ + "': the first deadline after "
            + std::to_string(this->pendingNanos_) + " ns does not fit framework time"
        );
    }
    this->nextDeadline_ = gridBelow + this->periodNanos_;
}

/// Plan the steps from the times of the trigger samples, which one pass over the file gives.
inline void McapReplay::startOnTriggers()
{
    std::ranges::sort(this->triggers_, {}, [](const Trigger& trigger) {
        return *trigger.index;
    });
    for (const Trigger& trigger : this->triggers_) {
        const std::optional<int64_t> silence = trigger.supervision->silenceInHarness();
        if (!silence.has_value()) {
            throw std::logic_error(
                "hypha: McapReplay '" + this->path_
                + "': make the StepHarness of a triggered cycle before its replay starts"
            );
        }
        this->plan_.addPort(*silence, trigger.newestOnly);
    }
    if (this->triggers_.empty()) {
        throw std::logic_error(
            "hypha: McapReplay '" + this->path_
            + "': neither a rate nor a trigger: open the file with the rate of the cycle, or name "
              "its triggers with setTrigger()"
        );
    }
    const int64_t first = this->pendingNanos_;
    for (; this->hasPending_; this->advance()) {
        const std::string topic = this->pendingTopic();
        for (size_t port = 0; port < this->triggers_.size(); ++port) {
            if (this->triggers_[port].feed->topic == topic) {
                this->plan_.addSample(port, this->pendingNanos_);
            }
        }
        this->lastFedNanos_ = this->pendingNanos_;
    }
    this->plan_.start(first);
    this->file_.rewind();
    this->advance();
}

/// Deliver the samples of the step on the grid, and return its time.
inline int64_t McapReplay::deliverToDeadline(StepHarness& harness)
{
    const int64_t deadline = this->nextDeadline_;
    while (this->hasPending_ && this->pendingNanos_ < deadline) {
        this->deliverPending(harness);
        this->advance();
    }
    for (const std::unique_ptr<detail::McapFeed>& feed : this->feeds_) {
        feed->give(harness, detail::FeedTurn::All);
    }
    const bool deadlineOverflows =
        deadline > std::numeric_limits<int64_t>::max() - this->periodNanos_;
    this->lastDeadlineReached_ = deadlineOverflows;
    const bool moreToCome = this->hasPending_ && deadlineOverflows;
    if (moreToCome) {
        throw std::runtime_error(
            "hypha: McapReplay '" + this->path_ + "': the deadline after "
            + std::to_string(deadline) + " ns does not fit framework time"
        );
    }
    if (!deadlineOverflows) {
        this->nextDeadline_ = deadline + this->periodNanos_;
    }
    return deadline;
}

/// Deliver the samples of the next step of a triggered cycle, and return its time.
inline int64_t
McapReplay::deliverToTrigger(StepHarness& harness, const detail::TriggerPlan::Step& step)
{
    while (this->hasPending_ && this->pendingNanos_ <= step.nanos) {
        this->deliverPending(harness);
        this->advance();
    }
    for (size_t port = 0; port < this->triggers_.size(); ++port) {
        const Trigger&   trigger = this->triggers_[port];
        detail::FeedTurn turn = detail::FeedTurn::Waits;
        if (step.port == port) {
            turn = trigger.newestOnly ? detail::FeedTurn::FiresNewest : detail::FeedTurn::Fires;
        } else if (step.fallback && this->plan_.silent(port, step.nanos)) {
            turn = detail::FeedTurn::IsSilent;
        }
        trigger.feed->give(harness, turn);
    }
    for (const std::unique_ptr<detail::McapFeed>& feed : this->feeds_) {
        const bool triggers = std::ranges::any_of(this->triggers_, [&feed](const Trigger& trigger) {
            return trigger.feed == feed.get();
        });
        if (!triggers) {
            feed->give(harness, detail::FeedTurn::All);
        }
    }
    this->plan_.take(step);
    return step.nanos;
}

inline void McapReplay::advance()
{
    this->hasPending_ = this->file_.next(this->pending_);
    if (this->hasPending_) {
        this->pendingNanos_ = this->nanosOf(this->pending_.log_time_ns);
    }
}

inline std::string McapReplay::pendingTopic() const
{
    return detail::mcapText(this->file_.channel(this->pending_.channel_index).topic);
}

inline void McapReplay::deliverPending(StepHarness& harness)
{
    const std::string topic = this->pendingTopic();
    const Time        sentAt = Time::fromNanos(this->pendingNanos_);
    for (const std::unique_ptr<detail::McapFeed>& feed : this->feeds_) {
        const bool decoded = feed->topic != topic || feed->take(harness, this->pending_, sentAt);
        if (!decoded) {
            this->throwUndecodable(topic, this->pending_, feed->typeName);
        }
    }
}

inline int64_t McapReplay::nanosOf(uint64_t nanos) const
{
    const bool tooLate = nanos > static_cast<uint64_t>(std::numeric_limits<int64_t>::max());
    if (tooLate) {
        throw std::runtime_error(
            "hypha: McapReplay '" + this->path_ + "': the time " + std::to_string(nanos)
            + " ns does not fit framework time"
        );
    }
    return static_cast<int64_t>(nanos);
}

inline void McapReplay::throwUndecodable(
    const std::string& topic, const HyphaMcapMessage& message, const char* typeName
) const
{
    throw std::runtime_error(
        "hypha: McapReplay '" + this->path_ + "': topic '" + topic + "': the message logged at "
        + std::to_string(message.log_time_ns) + " ns does not decode as " + typeName
    );
}

}  // namespace hypha::testing
