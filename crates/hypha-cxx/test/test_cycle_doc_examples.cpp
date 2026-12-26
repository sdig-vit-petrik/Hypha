// The cycle examples of the documentation build as written: a missing overload or a
// renamed call fails the build. The tests run the step tests of cpp-api section 5.4.

#include "hypha/cycle_node.h"
#include "hypha/hypha.h"
#include "hypha/testing.h"

#include <gtest/gtest.h>
#include <std_msgs/Float64.h>

#include <deque>
#include <optional>
#include <stdexcept>
#include <string>
#include <vector>

namespace {

// Spec 4.4 and cpp-api 5.5: the level 2 cycle with a deque of ports.
struct Relay
{
    std::deque<hypha::Latest<std_msgs::Float64>>* inputs;
    hypha::Output<std_msgs::Float64>*             sum;

    hypha::State operator()(const hypha::CycleTime&) const
    {
        double total = 0.0;
        for (const auto& input : *this->inputs) {
            if (input.usable()) {
                total += input->data;
            }
        }
        this->sum->send({.data = total});
        return hypha::ready();
    }
};

[[maybe_unused]] void buildRelay(hypha::Node& node, const std::vector<std::string>& topicParameters)
{
    hypha::Cycle                                 cycle("relay");
    std::deque<hypha::Latest<std_msgs::Float64>> inputs;  // deque: elements never move
    for (const std::string& parameter : topicParameters) {
        inputs.emplace_back(cycle, parameter);
    }
    hypha::Output<std_msgs::Float64> sum{cycle, "topic_sum"};
    cycle.setRate(hypha::Hz(50.0));
    hypha::require(cycle.start(node, Relay{&inputs, &sum}));
}

// cpp-api 5.4: the level 3 node class.
class Controller final : public hypha::CycleNode
{
  public:
    hypha::Latest<std_msgs::Float64>   speed{*this, "topic_speed"};
    hypha::Arrivals<std_msgs::Float64> setpoints{*this, "topic_setpoint"};
    hypha::Output<std_msgs::Float64>   command{*this, "topic_command"};

    void setup(hypha::Node&) override
    {
        this->setRate(hypha::Hz(100.0));
    }

    hypha::State step(const hypha::CycleTime&) override
    {
        if (!this->speed.usable()) {
            return hypha::ready();
        }
        this->command.send({.data = -this->speed->data});
        return hypha::ready();
    }
};

// cpp-api: a step tested without a bus. The harness sets what a capture would set and
// keeps what the step sends.
TEST(StepWithoutABus, ASetInputReachesTheStepAndTheSentMessageIsReadable)
{
    Controller                  controller;
    hypha::testing::StepHarness harness{controller};
    harness.set(controller.speed, std_msgs::Float64{4.0});
    hypha::CycleTime time;
    time.now = hypha::Time::fromNanos(10'000'000);
    harness.step(controller, time);
    ASSERT_EQ(harness.sent(controller.command).size(), 1U);
    EXPECT_DOUBLE_EQ(harness.sent(controller.command).front().data, -4.0);
}

TEST(StepWithoutABus, AnOutputThatSentNothingHasNoMessage)
{
    Controller                  controller;
    hypha::testing::StepHarness harness{controller};
    harness.setStale(controller.speed);
    harness.step(controller);
    EXPECT_TRUE(harness.sent(controller.command).empty());
}

}  // namespace
