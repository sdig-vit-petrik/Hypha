#pragma once

/// @file
/// testing::McapReplay: replay a recorded MCAP file into the inputs of a cycle through a
/// testing::StepHarness, one step per deadline, and read a topic of the file as golden outputs.
///
///     hypha::testing::StepHarness harness{node};
///     hypha::testing::McapReplay  replay{"fixture.mcap", hypha::Hz(20.0)};
///     replay.feed(node.position);
///     while (replay.stepDue()) {
///         const hypha::CycleTime time = replay.next(harness);
///         harness.step(node, time);
///     }
///
/// Link hypha::testing_mcap beside hypha::sdk. The file holds ROS 1 messages.
///
/// Timing rules:
/// - A sample's send time is its MCAP log time.
/// - The deadlines are whole multiples of the period since the epoch; the first is the
///   first multiple strictly after the earliest fed sample.
/// - next() delivers every fed sample sent strictly before the deadline, in log-time order:
///   a sample sent exactly at a deadline belongs to the next step. `now` and `stamp` are the
///   deadline, `missed` is 0, `dt` is empty in the first step and one period after.
/// - stepDue() is true while a fed sample remains undelivered; endAt() adds the silent tail.

#include "hypha/backend/ros1_codec.h"
#include "hypha/backend/session.h"
#include "hypha/cycle.h"
#include "hypha/cycle_arrivals.h"
#include "hypha/cycle_input.h"
#include "hypha/cycle_latest.h"
#include "hypha/message_stamp.h"
#include "hypha/testing.h"
#include "hypha/testing/mcap_file.h"
#include "hypha_base/time.h"
#include <hypha/testing/mcap_reader.h>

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

/// @brief Replays the fed topics of one MCAP file into a StepHarness, one step per
///        deadline, and reads any topic of the file as golden outputs.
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

    McapReplay(const McapReplay&) = delete;
    McapReplay& operator=(const McapReplay&) = delete;
    McapReplay(McapReplay&&) = delete;
    McapReplay& operator=(McapReplay&&) = delete;

    ~McapReplay()
    {
        for (Feed& feed : this->feeds_) {
            feed.destroy(feed.window);
        }
    }

    /// @brief Replay the topic of @p port into it, the topic start() would read. A disabled
    ///        optional port is never fed.
    /// @throws std::logic_error when the port was fed already, the replay has started
    ///         (stepDue() or next() was called), or a table topic finds no session.
    /// @throws std::runtime_error when the topic does not resolve, the file holds no such
    ///         topic, or a channel of it is not ROS 1 or was recorded as another type
    ///         name or MD5 than @p M has.
    template <typename M>
    void feed(Latest<M>& port)
    {
        static_cast<void>(
            this->addFeed(port, nullptr, &McapReplay::takeLatest<M>, &McapReplay::keep, true)
        );
    }

    /// @brief Replay the topic of @p port into it; the rules of feed(Latest&).
    template <typename M>
    void feed(Arrivals<M>& port)
    {
        auto window = std::make_unique<Window<detail::MessageOf<M>>>();
        static_cast<void>(this->addFeed(
            port, window.get(), &McapReplay::takeArrival<M>, &McapReplay::flushArrivals<M>, true
        ));
        static_cast<void>(window.release());
    }

    /// @brief feed(), but a topic that the file does not hold leaves the port unfed.
    /// @return True when the port is fed; false when the file holds no such topic or the
    ///         port is disabled.
    /// @throws as feed(), except for a topic the file does not hold.
    template <typename M>
    [[nodiscard]] bool feedIfPresent(Latest<M>& port)
    {
        return this->addFeed(port, nullptr, &McapReplay::takeLatest<M>, &McapReplay::keep, false);
    }

    /// @brief feedIfPresent(Latest&) for an Arrivals port.
    template <typename M>
    [[nodiscard]] bool feedIfPresent(Arrivals<M>& port)
    {
        auto       window = std::make_unique<Window<detail::MessageOf<M>>>();
        const bool fed = this->addFeed(
            port, window.get(), &McapReplay::takeArrival<M>, &McapReplay::flushArrivals<M>, false
        );
        static_cast<void>(window.release());
        return fed;
    }

    /// @brief Step on after the last fed sample, through the last deadline at or before
    ///        @p end, so the fed ports go stale by their `silence_ms`.
    void endAt(Time end)
    {
        this->end_ = end.nanos();
    }

    /// @brief True while a fed sample remains that no next() has delivered, or a deadline
    ///        at or before endAt() remains. The first call starts the replay; feed() after it
    ///        is refused.
    /// @throws std::runtime_error when the file holds no message on any fed topic.
    bool stepDue()
    {
        this->start();
        return this->due();
    }

    /// @brief Deliver to @p harness every fed sample sent strictly before the next
    ///        deadline, then return the CycleTime of that deadline, for harness.step().
    /// @throws std::logic_error when no step is due (stepDue() is false).
    /// @throws std::runtime_error when a payload does not decode, or a time does not fit
    ///         framework time.
    CycleTime next(StepHarness& harness)
    {
        this->start();
        if (!this->due()) {
            throw std::logic_error(
                "hypha: McapReplay '" + this->path_
                + "': next() with no step due: every fed sample was delivered"
            );
        }
        const int64_t deadline = this->nextDeadline_;
        while (this->hasPending_) {
            const bool sentBeforeDeadline = this->pendingNanos_ < deadline;
            if (!sentBeforeDeadline) {
                break;
            }
            this->deliverPending(harness);
            this->advance();
        }
        for (Feed& feed : this->feeds_) {
            feed.flush(feed, harness);
        }
        CycleTime time;
        time.now = Time::fromNanos(deadline);
        time.stamp = toRosTime(time.now);
        if (this->previousDeadline_.has_value()) {
            time.dt = Duration::fromNanos(deadline - *this->previousDeadline_);
        }
        time.missed = 0;
        this->previousDeadline_ = deadline;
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
        return time;
    }

    /// @brief Every message of @p topic, decoded, in log-time order. Does not move the replay.
    /// @throws std::runtime_error as feed() for the topic and its channels, and when a
    ///         payload does not decode or a time does not fit framework time.
    template <typename M>
    std::vector<Recorded<M>> read(const std::string& topic) const
    {
        detail::McapFile file(this->path_);
        McapReplay::checkChannels<M>(file, this->path_, topic);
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
    template <typename M>
    struct Window
    {
        std::vector<M> samples;
        Time           newestSentAt;
    };

    /// One fed port. `window` (owned through `destroy`) is null for a Latest port. A
    /// disabled port has an empty topic.
    struct Feed
    {
        Port*       port;
        std::string topic;
        void*       window;
        bool (*take)(Feed&, StepHarness&, const HyphaMcapMessage&, Time);
        void (*flush)(Feed&, StepHarness&);
        void (*destroy)(void*);
        const char* typeName;
    };

    using Take = bool (*)(Feed&, StepHarness&, const HyphaMcapMessage&, Time);
    using Flush = void (*)(Feed&, StepHarness&);

    // Defined below the class.
    static int64_t periodOf(const std::string& path, Hz rate);
    template <typename M>
    bool        addFeed(Input<M>& port, void* window, Take take, Flush flush, bool mustBePresent);
    static bool holdsTopic(const detail::McapFile& file, const std::string& topic);
    bool        due() const;
    void        refuseFeed(const Port& port) const;
    template <typename M>
    std::string topicOf(const Input<M>& port) const;
    template <typename M>
    static void
    checkChannels(const detail::McapFile& file, const std::string& path, const std::string& topic);
    void              start();
    void              advance();
    void              deliverPending(StepHarness& harness);
    int64_t           nanosOf(uint64_t nanos) const;
    [[noreturn]] void throwUndecodable(
        const std::string& topic, const HyphaMcapMessage& message, const char* typeName
    ) const;
    template <typename M>
    static bool
    takeLatest(Feed& feed, StepHarness& harness, const HyphaMcapMessage& message, Time sentAt);
    template <typename M>
    static bool takeArrival(Feed& feed, StepHarness&, const HyphaMcapMessage& message, Time sentAt);
    template <typename M>
    static void flushArrivals(Feed& feed, StepHarness& harness);
    static void keep(Feed&, StepHarness&);
    template <typename M>
    static void destroyWindow(void* window);

    std::string            path_;
    int64_t                periodNanos_;
    detail::McapFile       file_;
    std::vector<Feed>      feeds_;
    bool                   started_{false};
    bool                   hasPending_{false};
    bool                   lastDeadlineReached_{false};
    std::optional<int64_t> end_;
    HyphaMcapMessage       pending_{};
    int64_t                pendingNanos_{0};
    int64_t                nextDeadline_{0};
    std::optional<int64_t> previousDeadline_;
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
template <typename M>
bool McapReplay::addFeed(Input<M>& port, void* window, Take take, Flush flush, bool mustBePresent)
{
    this->refuseFeed(port);
    std::string topic = this->topicOf(port);
    const bool  absentAndAllowed =
        !topic.empty() && !mustBePresent && !McapReplay::holdsTopic(this->file_, topic);
    if (absentAndAllowed) {
        topic.clear();
    }
    const bool fed = !topic.empty();
    if (fed) {
        McapReplay::checkChannels<detail::MessageOf<M>>(this->file_, this->path_, topic);
        this->file_.select(topic);
    }
    this->feeds_.push_back(
        Feed{
            &port,
            topic,
            window,
            take,
            flush,
            &McapReplay::destroyWindow<detail::MessageOf<M>>,
            codec::dataType<detail::MessageOf<M>>()
        }
    );
    return fed;
}

inline bool McapReplay::holdsTopic(const detail::McapFile& file, const std::string& topic)
{
    const size_t count = file.channelCount();
    for (size_t index = 0; index < count; ++index) {
        if (detail::mcapText(file.channel(index).topic) == topic) {
            return true;
        }
    }
    return false;
}

inline bool McapReplay::due() const
{
    if (this->hasPending_) {
        return true;
    }
    const bool hasTail = this->end_.has_value() && !this->lastDeadlineReached_;
    return hasTail && this->nextDeadline_ <= *this->end_;
}

inline void McapReplay::refuseFeed(const Port& port) const
{
    if (this->started_) {
        throw std::logic_error(
            "hypha: McapReplay '" + this->path_
            + "': feed() after the replay started (stepDue() or next())"
        );
    }
    for (const Feed& feed : this->feeds_) {
        if (feed.port == &port) {
            throw std::logic_error(
                "hypha: McapReplay '" + this->path_ + "': the port of topic '" + feed.topic
                + "' is fed already"
            );
        }
    }
}

template <typename M>
std::string McapReplay::topicOf(const Input<M>& port) const
{
    const hypha::detail::TopicSource&        source = port.slot_.topic;
    const std::expected<std::string, Status> resolved = source.resolve();
    if (resolved.has_value()) {
        return *resolved;
    }
    const bool noNode = source.fromParam() && backend::nodeHandle() == nullptr;
    if (noNode) {
        throw std::logic_error(
            "hypha: McapReplay '" + this->path_ + "': feed() of " + source.describe()
            + " reads its topic and needs a session that holds the parameter file"
        );
    }
    throw std::runtime_error(
        "hypha: McapReplay '" + this->path_ + "': the topic of " + source.describe()
        + " does not resolve: " + std::string(resolved.error().name())
    );
}

/// @brief Refuse a topic the file does not hold, and each channel of it that is not
///        ROS 1 or was recorded as another type name or MD5 than @p M has.
template <typename M>
void McapReplay::checkChannels(
    const detail::McapFile& file, const std::string& path, const std::string& topic
)
{
    const std::string prefix = "hypha: McapReplay '" + path + "': topic '" + topic + "': ";
    const std::string typeName = codec::dataType<M>();
    const std::string md5 = codec::md5Sum<M>();
    size_t            channels = 0;
    const size_t      count = file.channelCount();
    for (size_t index = 0; index < count; ++index) {
        const HyphaMcapChannel channel = file.channel(index);
        if (detail::mcapText(channel.topic) != topic) {
            continue;
        }
        ++channels;
        const std::string schemaEncoding = detail::mcapText(channel.schema_encoding);
        if (schemaEncoding != "ros1msg") {
            throw std::runtime_error(
                prefix + "its schema encoding is '" + schemaEncoding
                + "', not 'ros1msg': the replay decodes ROS 1 messages only"
            );
        }
        const std::string messageEncoding = detail::mcapText(channel.message_encoding);
        if (messageEncoding != "ros1") {
            throw std::runtime_error(
                prefix + "its message encoding is '" + messageEncoding + "', not 'ros1'"
            );
        }
        const std::string recordedType = detail::mcapText(channel.type_name);
        if (recordedType != typeName) {
            throw std::runtime_error(
                prefix + "recorded as " + recordedType + ", but the port reads " + typeName
            );
        }
        const std::string recordedMd5 = detail::mcapText(channel.md5);
        const bool        otherMd5 = !recordedMd5.empty() && recordedMd5 != md5;
        if (otherMd5) {
            throw std::runtime_error(
                prefix + "recorded as " + recordedType + " with MD5 " + recordedMd5
                + ", but the port's " + typeName + " has MD5 " + md5
            );
        }
    }
    if (channels == 0) {
        throw std::runtime_error(
            "hypha: McapReplay '" + path + "': the file holds no topic '" + topic + "'"
        );
    }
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
        for (const Feed& feed : this->feeds_) {
            const bool listed = !feed.topic.empty();
            if (listed) {
                topics += (topics.empty() ? "'" : ", '") + feed.topic + "'";
            }
        }
        throw std::runtime_error(
            "hypha: McapReplay '" + this->path_
            + "': the file holds no message on any fed "
              "topic ("
            + (topics.empty() ? std::string("none fed") : topics) + ")"
        );
    }
    // The first whole multiple of the period strictly after the earliest fed sample.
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

inline void McapReplay::advance()
{
    this->hasPending_ = this->file_.next(this->pending_);
    if (this->hasPending_) {
        this->pendingNanos_ = this->nanosOf(this->pending_.log_time_ns);
    }
}

inline void McapReplay::deliverPending(StepHarness& harness)
{
    const HyphaMcapChannel channel = this->file_.channel(this->pending_.channel_index);
    const std::string      topic = detail::mcapText(channel.topic);
    const Time             sentAt = Time::fromNanos(this->pendingNanos_);
    for (Feed& feed : this->feeds_) {
        if (feed.topic != topic) {
            continue;
        }
        const bool decoded = feed.take(feed, harness, this->pending_, sentAt);
        if (!decoded) {
            this->throwUndecodable(topic, this->pending_, feed.typeName);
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

template <typename M>
bool McapReplay::takeLatest(
    Feed& feed, StepHarness& harness, const HyphaMcapMessage& message, Time sentAt
)
{
    // A view port (`Latest<View<M>>`) is fed its plain message, as the harness delivers it.
    detail::MessageOf<M> value{};
    const bool           decoded = codec::decode(message.payload.data, message.payload.len, value);
    if (!decoded) {
        return false;
    }
    harness.deliver(*static_cast<Latest<M>*>(feed.port), std::move(value), sentAt);
    return true;
}

template <typename M>
bool McapReplay::takeArrival(Feed& feed, StepHarness&, const HyphaMcapMessage& message, Time sentAt)
{
    detail::MessageOf<M> value{};
    const bool           decoded = codec::decode(message.payload.data, message.payload.len, value);
    if (!decoded) {
        return false;
    }
    Window<detail::MessageOf<M>>& window = *static_cast<Window<detail::MessageOf<M>>*>(feed.window);
    window.samples.push_back(std::move(value));
    window.newestSentAt = sentAt;
    return true;
}

template <typename M>
void McapReplay::flushArrivals(Feed& feed, StepHarness& harness)
{
    Window<detail::MessageOf<M>>& window = *static_cast<Window<detail::MessageOf<M>>*>(feed.window);
    if (window.samples.empty()) {
        return;
    }
    harness.deliver(
        *static_cast<Arrivals<M>*>(feed.port), std::move(window.samples), window.newestSentAt
    );
    window.samples.clear();
}

inline void McapReplay::keep(Feed&, StepHarness&)
{
}

template <typename M>
void McapReplay::destroyWindow(void* window)
{
    delete static_cast<Window<M>*>(window);
}

}  // namespace hypha::testing
