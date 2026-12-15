// What the Node skeleton of docs/ros1-migration-guide.md section 10.2 no longer
// forces on a node (#213): a transform buffer as a plain member, a bound argument on
// hypha::bind, a RosTime from seconds or nanoseconds, and a call that says the clock has a
// value. Each of these first failed to compile or to behave.

#include "hypha/hypha.h"
#include "hypha/testing/bus.h"

#include "test_types.h"

#include <gtest/gtest.h>

#include <cstdint>
#include <cstdlib>
#include <functional>
#include <limits>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

using hypha_test::Reading;
using hypha_test::testTopic;

namespace {

/// One object that several inputs call into: which input a sample came from is the
/// bound argument.
class Inputs
{
  public:
    void onSample(size_t input, int value)
    {
        this->seen.emplace_back(input, value);
    }

    void onPointer(const std::string* name, int value)
    {
        this->names.push_back(*name + ":" + std::to_string(value));
    }

    int sum(int base, int first, int second) const
    {
        return base + first + second;
    }

    std::vector<std::pair<size_t, int>> seen;
    std::vector<std::string>            names;
};

}  // namespace

TEST(Bind, ABoundArgumentComesBeforeTheCallersArguments)
{
    Inputs inputs;
    auto   second = hypha::bind<&Inputs::onSample>(inputs, size_t{1});
    auto   third = hypha::bind<&Inputs::onSample>(inputs, size_t{2});
    second(10);
    third(20);
    second(11);
    ASSERT_EQ(inputs.seen.size(), 3U);
    EXPECT_EQ(inputs.seen[0], (std::pair<size_t, int>{1, 10}));
    EXPECT_EQ(inputs.seen[1], (std::pair<size_t, int>{2, 20}));
    EXPECT_EQ(inputs.seen[2], (std::pair<size_t, int>{1, 11}));
}

TEST(Bind, ABoundPointerAndSeveralBoundArgumentsWork)
{
    Inputs            inputs;
    const std::string name = "front";
    hypha::bind<&Inputs::onPointer>(inputs, &name)(7);
    ASSERT_EQ(inputs.names.size(), 1U);
    EXPECT_EQ(inputs.names[0], "front:7");
    EXPECT_EQ(hypha::bind<&Inputs::sum>(inputs, 100, 20)(3), 123);
}

TEST(Bind, TheBoundCallbackIsCopyableAndStoredByAStdFunction)
{
    Inputs                   inputs;
    std::function<void(int)> stored = hypha::bind<&Inputs::onSample>(inputs, size_t{5});
    const auto               copy = stored;
    copy(1);
    stored(2);
    ASSERT_EQ(inputs.seen.size(), 2U);
    EXPECT_EQ(inputs.seen[1].first, 5U);
}

TEST(Bind, ASubscriberCallsTheMemberWithItsInputIndex)
{
    ASSERT_TRUE(hypha::enableSimTime(hypha::Time::fromNanos(1'000'000'000)));
    hypha::testing::Bus node("bind_arguments_test");

    struct Collector
    {
        std::vector<size_t> inputs;

        void onReading(size_t input, const hypha::testing::MessagePtr<Reading>&)
        {
            this->inputs.push_back(input);
        }
    } collector;

    auto first = node.subscribe<Reading>(
        hypha::Topic{testTopic("/first")}, hypha::bind<&Collector::onReading>(collector, size_t{0})
    );
    auto second = node.subscribe<Reading>(
        hypha::Topic{testTopic("/second")}, hypha::bind<&Collector::onReading>(collector, size_t{1})
    );
    auto firstOut = node.advertise<Reading>(hypha::Topic{testTopic("/first")});
    auto secondOut = node.advertise<Reading>(hypha::Topic{testTopic("/second")});
    ASSERT_TRUE(secondOut.publish(Reading{1, "b"}));
    ASSERT_TRUE(firstOut.publish(Reading{2, "a"}));
    ASSERT_TRUE(hypha_test::runUntil(node, [&collector] {
        return collector.inputs.size() == 2;
    }));
    EXPECT_EQ(collector.inputs.size(), 2U);
    EXPECT_TRUE(
        (collector.inputs == std::vector<size_t>{0, 1})
        || (collector.inputs == std::vector<size_t>{1, 0})
    );
}

TEST(RosTimeFrom, SecondsAndNanosecondsGiveTheWireStamp)
{
    const hypha_msgs::RosTime fromSeconds = hypha::rosTimeFromSeconds(12.5);
    EXPECT_EQ(fromSeconds.secs, 12U);
    EXPECT_EQ(fromSeconds.nsecs, 500'000'000U);
    const hypha_msgs::RosTime fromNanos = hypha::rosTimeFromNanos(3'000'000'007);
    EXPECT_EQ(fromNanos.secs, 3U);
    EXPECT_EQ(fromNanos.nsecs, 7U);
}

TEST(RosTimeFrom, AValueTheWireCannotCarryThrowsAsToRosTimeDoes)
{
    EXPECT_THROW(hypha::rosTimeFromSeconds(-1.0), std::out_of_range);
    EXPECT_THROW(hypha::rosTimeFromNanos(-1), std::out_of_range);
    EXPECT_THROW(hypha::rosTimeFromSeconds(5.0e9), std::out_of_range);
    EXPECT_THROW(
        hypha::rosTimeFromSeconds(std::numeric_limits<double>::quiet_NaN()), std::invalid_argument
    );
}
