#pragma once

#include "hypha/hypha.h"
#include "hypha/raw.h"

#include <gtest/gtest.h>

#include <chrono>
#include <cstddef>
#include <cstdint>
#include <expected>
#include <filesystem>
#include <fstream>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <thread>
#include <utility>
#include <vector>

namespace hypha_test {

struct Reading
{
    int         value{0};
    std::string label;
};

struct Command
{
    double target{0.0};
};

struct Header
{
    uint32_t    seq{0};
    hypha::Time stamp;
    std::string frame_id;
};

struct StampedReading
{
    Header      header;
    int         value{0};
    std::string label;
};

struct ComputeTrajectory
{
    struct Request
    {
        double      max_velocity{0.0};
        std::string goal;
    };

    struct Response
    {
        bool        success{false};
        std::string message;
    };
};

/// @brief Advance simulated time by @p d. The test enabled simulated time in
///        its SetUp, so the advance must succeed.
inline void advance(hypha::Duration d)
{
    EXPECT_TRUE(hypha::advanceSimTime(d));
}

/// @brief Run @p node in short bounded runs until @p done() holds, then return true.
/// A run of one millisecond does not prove that a subscriber or a cycle step has run.
/// wait ends with false after @p limit of host time, or when a run fails.
template <typename Done>
bool runUntil(
    hypha::Node& node, Done&& done, std::chrono::milliseconds limit = std::chrono::seconds(20)
)
{
    const auto deadline = std::chrono::steady_clock::now() + limit;
    while (!done()) {
        if (std::chrono::steady_clock::now() >= deadline) {
            return false;
        }
        if (!node.runFor(hypha::Duration::fromMillis(1)).ok()) {
            return false;
        }
    }
    return true;
}

/// @brief Run @p node in short slices of 10 ms of simulated time until @p done() holds, then
///        return true. Ages are judged on the simulated clock; the real sleep only gives the
///        transport time to deliver. Ends with false as runUntil() does.
template <typename Done>
bool advanceUntil(
    hypha::Node& node, Done&& done, std::chrono::milliseconds limit = std::chrono::seconds(20)
)
{
    const auto deadline = std::chrono::steady_clock::now() + limit;
    while (!done()) {
        if (std::chrono::steady_clock::now() >= deadline) {
            return false;
        }
        advance(hypha::Duration::fromMillis(10));
        if (!node.runFor(hypha::Duration::fromMillis(1)).ok()) {
            return false;
        }
        std::this_thread::sleep_for(std::chrono::milliseconds(1));
    }
    return true;
}

/// @brief advanceUntil(), with @p publish called once in each slice. @p done only observes.
template <typename Publish, typename Done>
bool publishUntil(
    hypha::Node& node, Publish&& publish, Done&& done, std::chrono::milliseconds limit
)
{
    return advanceUntil(
        node,
        [&publish, &done] {
            const bool isDone = done();
            if (!isDone) {
                publish();
            }
            return isDone;
        },
        limit
    );
}

/// @brief A subscriber that keeps the bytes of each frame of type @p M on @p topic.
template <typename M>
hypha::RawSubscriber collectBytes(const std::string& topic, std::vector<std::vector<uint8_t>>& into)
{
    return hypha::subscribeRawOfType(
               topic,
               hypha::RawType{
                   .dataType = hypha::codec::dataType<M>(), .md5 = hypha::codec::md5Sum<M>()
               },
               [&into](const hypha::RawSample& sample) {
                   into.emplace_back(sample.bytes.begin(), sample.bytes.end());
               }
    ).value();
}

/// @brief The time of a step at @p nanos.
inline hypha::CycleTime stepAt(int64_t nanos)
{
    hypha::CycleTime time;
    time.now = hypha::Time::fromNanos(nanos);
    return time;
}

/// @brief The `~/state` record of the session node now; an empty record, and a failed
///        expectation, when the read fails.
inline hypha_msgs::NodeState stateNow()
{
    const std::expected<hypha_msgs::NodeState, hypha::Status> state = hypha::nodeState();
    EXPECT_TRUE(state.has_value());
    return state.value_or(hypha_msgs::NodeState{});
}

/// @brief How many times @p pattern occurs in @p text.
inline size_t occurrences(const std::string& text, const std::string& pattern)
{
    size_t count = 0;
    size_t position = text.find(pattern);
    while (position != std::string::npos) {
        count += 1;
        position = text.find(pattern, position + pattern.size());
    }
    return count;
}

/// @brief What @p write printed to standard error, where the log writes its console lines.
template <typename Write>
std::string stderrOf(Write&& write)
{
    ::testing::internal::CaptureStderr();
    std::forward<Write>(write)();
    return ::testing::internal::GetCapturedStderr();
}

/// @brief How many times @p text occurs in what @p write printed to standard error.
template <typename Write>
size_t printed(const std::string& text, Write&& write)
{
    return occurrences(stderrOf(std::forward<Write>(write)), text);
}

/// @brief What a subscriber's callback received: the newest message and the count. Pass
///        callback() to Node::subscribe(); the record outlives the subscriber.
template <typename M>
class Received
{
    using ConstPtr = typename hypha::Subscriber<M>::ConstPtr;

    struct State
    {
        mutable std::mutex mutex;
        ConstPtr           newest;
        uint64_t           count{0};
    };

    struct Store
    {
        std::shared_ptr<State> state;

        void operator()(const ConstPtr& message) const
        {
            const std::lock_guard<std::mutex> lock(this->state->mutex);
            this->state->newest = message;
            this->state->count += 1U;
        }
    };

    std::shared_ptr<State> state_ = std::make_shared<State>();

  public:
    Store callback() const
    {
        return Store{this->state_};
    }

    /// @brief The newest message, null before one arrives.
    ConstPtr newest() const
    {
        const std::lock_guard<std::mutex> lock(this->state_->mutex);
        return this->state_->newest;
    }

    uint64_t count() const
    {
        const std::lock_guard<std::mutex> lock(this->state_->mutex);
        return this->state_->count;
    }
};

/// @brief A subscriber on @p topic whose callback keeps what it received.
template <typename M>
class Receiver : public Received<M>
{
  public:
    explicit Receiver(const std::string& topic)
        : subscriber_(hypha::Node().subscribe<M>(hypha::Topic{topic}, this->callback()))
    {
    }

    bool enabled() const
    {
        return this->subscriber_.enabled();
    }

  private:
    hypha::Subscriber<M> subscriber_;
};

/// @brief A composed cycle whose step is a method, so a test runs several on one node.
///        A node has one CycleNode, which takes the node's name; this one has its own.
class StepCycle : public hypha::Cycle
{
  public:
    using hypha::Cycle::Cycle;

    virtual hypha::State step(const hypha::CycleTime& time) = 0;

    std::expected<void, std::string> start(hypha::Node& node)
    {
        return hypha::Cycle::start(node, CallStep{this});
    }

  private:
    struct CallStep
    {
        StepCycle* cycle;

        hypha::State operator()(const hypha::CycleTime& time) const
        {
            return this->cycle->step(time);
        }
    };
};

/// @brief The text of the @p E, a std::runtime_error by default, that @p call throws, or an
///        empty text when it throws none. An endpoint that the library refuses names its
///        status there.
template <typename E = std::runtime_error, typename Call>
std::string refusalOf(Call&& call)
{
    try {
        call();
    } catch (const E& error) {
        return error.what();
    }
    return {};
}

/// @brief The text of the ParameterError that @p read throws, or an empty text when it
///        throws none. Any other exception ends the test.
template <typename Read>
std::string refusal(Read read)
{
    try {
        read();
    } catch (const hypha::ParameterError& error) {
        return error.what();
    }
    return {};
}

/// @brief A parameter file in the temporary directory, removed with the object.
class ParameterFile
{
  public:
    ParameterFile(const std::string& name, const std::string& text)
        : path_(std::filesystem::temp_directory_path() / name)
    {
        std::ofstream output(this->path_);
        output << text;
    }

    ParameterFile(const ParameterFile&) = delete;
    ParameterFile& operator=(const ParameterFile&) = delete;

    ~ParameterFile()
    {
        std::error_code ignored;
        std::filesystem::remove(this->path_, ignored);
    }

    std::string path() const
    {
        return this->path_.string();
    }

  private:
    std::filesystem::path path_;
};

/// @brief A topic name unique to the running test.
/// The transport is a real shared-memory segment that outlives one test.
inline std::string testTopic(const std::string& name)
{
    const auto* running = ::testing::UnitTest::GetInstance()->current_test_info();
    if (running == nullptr) {
        return name;
    }
    return std::string("/") + running->test_suite_name() + "/" + running->name() + name;
}

}  // namespace hypha_test

namespace ros::message_traits {

template <>
struct DataType<hypha_test::Reading>
{
    static const char* value()
    {
        return "hypha_test/Reading";
    }

    static const char* value(const hypha_test::Reading&)
    {
        return value();
    }
};

template <>
struct MD5Sum<hypha_test::Reading>
{
    static const char* value()
    {
        return "581e4b1bda6a172aa19e1038a38e01eb";
    }

    static const char* value(const hypha_test::Reading&)
    {
        return value();
    }
};

template <>
struct Definition<hypha_test::Reading>
{
    static const char* value()
    {
        return "int32 value\nstring label\n";
    }

    static const char* value(const hypha_test::Reading&)
    {
        return value();
    }
};

template <>
struct DataType<hypha_test::Command>
{
    static const char* value()
    {
        return "hypha_test/Command";
    }

    static const char* value(const hypha_test::Command&)
    {
        return value();
    }
};

template <>
struct MD5Sum<hypha_test::Command>
{
    static const char* value()
    {
        return "c2f7134c29a3ad4daf56996f7fc77409";
    }

    static const char* value(const hypha_test::Command&)
    {
        return value();
    }
};

template <>
struct Definition<hypha_test::Command>
{
    static const char* value()
    {
        return "float64 target\n";
    }

    static const char* value(const hypha_test::Command&)
    {
        return value();
    }
};

template <>
struct DataType<hypha_test::StampedReading>
{
    static const char* value()
    {
        return "hypha_test/StampedReading";
    }

    static const char* value(const hypha_test::StampedReading&)
    {
        return value();
    }
};

template <>
struct MD5Sum<hypha_test::StampedReading>
{
    static const char* value()
    {
        return "751e804437632a5ebfdb598a79ae8acb";
    }

    static const char* value(const hypha_test::StampedReading&)
    {
        return value();
    }
};

template <>
struct Definition<hypha_test::StampedReading>
{
    static const char* value()
    {
        return "Header header\nint32 value\nstring label\n"
               "================================================================================\n"
               "MSG: std_msgs/Header\nuint32 seq\ntime stamp\nstring frame_id\n";
    }

    static const char* value(const hypha_test::StampedReading&)
    {
        return value();
    }
};

template <>
struct DataType<hypha_test::ComputeTrajectory::Request>
{
    static const char* value()
    {
        return "hypha_test/ComputeTrajectoryRequest";
    }

    static const char* value(const hypha_test::ComputeTrajectory::Request&)
    {
        return value();
    }
};

template <>
struct MD5Sum<hypha_test::ComputeTrajectory::Request>
{
    static const char* value()
    {
        return "11112222333344445555666677778888";
    }

    static const char* value(const hypha_test::ComputeTrajectory::Request&)
    {
        return value();
    }
};

template <>
struct Definition<hypha_test::ComputeTrajectory::Request>
{
    static const char* value()
    {
        return "float64 max_velocity\nstring goal\n";
    }

    static const char* value(const hypha_test::ComputeTrajectory::Request&)
    {
        return value();
    }
};

template <>
struct DataType<hypha_test::ComputeTrajectory::Response>
{
    static const char* value()
    {
        return "hypha_test/ComputeTrajectoryResponse";
    }

    static const char* value(const hypha_test::ComputeTrajectory::Response&)
    {
        return value();
    }
};

template <>
struct MD5Sum<hypha_test::ComputeTrajectory::Response>
{
    static const char* value()
    {
        return "99998888777766665555444433332222";
    }

    static const char* value(const hypha_test::ComputeTrajectory::Response&)
    {
        return value();
    }
};

template <>
struct Definition<hypha_test::ComputeTrajectory::Response>
{
    static const char* value()
    {
        return "bool success\nstring message\n";
    }

    static const char* value(const hypha_test::ComputeTrajectory::Response&)
    {
        return value();
    }
};

}  // namespace ros::message_traits

namespace ros::serialization {

template <>
struct Serializer<hypha_test::Reading>
{
    template <typename Stream, typename T>
    inline static void allInOne(Stream& stream, T m)
    {
        stream.next(m.value);
        stream.next(m.label);
    }

    ROS_DECLARE_ALLINONE_SERIALIZER
};

template <>
struct Serializer<hypha_test::Command>
{
    template <typename Stream, typename T>
    inline static void allInOne(Stream& stream, T m)
    {
        stream.next(m.target);
    }

    ROS_DECLARE_ALLINONE_SERIALIZER
};

template <>
struct Serializer<hypha_test::Header>
{
    template <typename Stream, typename T>
    inline static void allInOne(Stream& stream, T m)
    {
        stream.next(m.seq);
        uint32_t sec = static_cast<uint32_t>(m.stamp.nanos() / 1000000000ULL);
        uint32_t nsec = static_cast<uint32_t>(m.stamp.nanos() % 1000000000ULL);
        stream.next(sec);
        stream.next(nsec);
        stream.next(m.frame_id);
    }

    ROS_DECLARE_ALLINONE_SERIALIZER
};

template <>
struct Serializer<hypha_test::StampedReading>
{
    template <typename Stream, typename T>
    inline static void allInOne(Stream& stream, T m)
    {
        stream.next(m.header);
        stream.next(m.value);
        stream.next(m.label);
    }

    ROS_DECLARE_ALLINONE_SERIALIZER
};

template <>
struct Serializer<hypha_test::ComputeTrajectory::Request>
{
    template <typename Stream, typename T>
    inline static void allInOne(Stream& stream, T m)
    {
        stream.next(m.max_velocity);
        stream.next(m.goal);
    }

    ROS_DECLARE_ALLINONE_SERIALIZER
};

template <>
struct Serializer<hypha_test::ComputeTrajectory::Response>
{
    template <typename Stream, typename T>
    inline static void allInOne(Stream& stream, T m)
    {
        stream.next(m.success);
        stream.next(m.message);
    }

    ROS_DECLARE_ALLINONE_SERIALIZER
};

}  // namespace ros::serialization
