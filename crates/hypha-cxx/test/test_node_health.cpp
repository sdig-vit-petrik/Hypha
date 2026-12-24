// A node reports its input verdict in its ~/state record (hypha::nodeState()); a cycle reports
// its step times in its own health (hypha::Cycle::health()).

#include <hypha_msgs/NodeState.h>

#include "test_types.h"

#include <gtest/gtest.h>

#include <chrono>
#include <cstdint>
#include <expected>
#include <optional>
#include <stdexcept>
#include <string>
#include <thread>

using namespace hypha::literals;

namespace {

constexpr int64_t TEST_CLOCK_START_NANOS = 1000000000;

class NodeHealthFixture : public ::testing::Test
{
  protected:
    void SetUp() override
    {
        ASSERT_TRUE(hypha::enableSimTime(hypha::Time::fromNanos(TEST_CLOCK_START_NANOS)));
        this->node.emplace("node_health");
    }

    std::optional<hypha::Node> node;
};

TEST_F(NodeHealthFixture, ANodeWithoutInputsOrChecksIsUsable)
{
    const hypha_msgs::NodeState state = hypha_test::stateNow();
    EXPECT_EQ(state.node, "node_health");
    EXPECT_EQ(state.state, hypha_msgs::NodeState::INPUTS_USABLE);
    EXPECT_TRUE(state.inputs.empty());
    EXPECT_TRUE(state.checks.empty());
}

/// The check named @p name in @p state; a test failure when there is none.
hypha_msgs::NodeCheck checkNamed(const hypha_msgs::NodeState& state, const std::string& name)
{
    for (const hypha_msgs::NodeCheck& check : state.checks) {
        if (check.name == name) {
            return check;
        }
    }
    throw std::runtime_error("no check named " + name);
}

TEST_F(NodeHealthFixture, ADeclaredCheckIsNotSetThenJudgedByItsSilence)
{
    hypha::Check          port{"gnss/serial_port", "receiver answers", hypha::silence(2_s)};
    hypha_msgs::NodeState state = hypha_test::stateNow();
    EXPECT_EQ(state.state, hypha_msgs::NodeState::WAITING) << "a check never set holds the node";
    EXPECT_EQ(checkNamed(state, "gnss/serial_port").level, hypha_msgs::NodeCheck::NOT_SET);
    EXPECT_EQ(checkNamed(state, "gnss/serial_port").description, "receiver answers");

    port.ok("answers");
    state = hypha_test::stateNow();
    EXPECT_EQ(state.state, hypha_msgs::NodeState::INPUTS_USABLE);
    EXPECT_EQ(checkNamed(state, "gnss/serial_port").level, hypha_msgs::NodeCheck::OK);

    ASSERT_TRUE(hypha::setSimTime(hypha::Time::fromNanos(TEST_CLOCK_START_NANOS + 2000000001)));
    state = hypha_test::stateNow();
    EXPECT_EQ(checkNamed(state, "gnss/serial_port").level, hypha_msgs::NodeCheck::STALE);
    EXPECT_EQ(state.state, hypha_msgs::NodeState::DEGRADED) << "a stale check degrades the node";
}

TEST_F(NodeHealthFixture, ADuplicateNameIsRefusedAndADestroyedOwnerLeavesItsCheckStale)
{
    std::optional<hypha::Check> fix;
    fix.emplace("gnss/fix", "receiver holds a fix", hypha::holds);
    EXPECT_THROW(hypha::Check("gnss/fix", "again", hypha::holds), std::invalid_argument);
    EXPECT_THROW(hypha::Check("GNSS", "", hypha::holds), std::invalid_argument);
    fix->errorIf(true, "no fix");
    EXPECT_EQ(checkNamed(hypha_test::stateNow(), "gnss/fix").level, hypha_msgs::NodeCheck::ERROR);
    fix.reset();
    const hypha_msgs::NodeCheck gone = checkNamed(hypha_test::stateNow(), "gnss/fix");
    EXPECT_EQ(gone.level, hypha_msgs::NodeCheck::STALE);
    EXPECT_EQ(gone.message, "owner destroyed");
}

}  // namespace

namespace {

/// A rate cycle that counts its steps and sleeps @p sleepFirst in its first one.
class TimedCycle final : public hypha_test::StepCycle
{
  public:
    TimedCycle(std::string name, std::chrono::milliseconds sleepFirst)
        : hypha_test::StepCycle(std::move(name)), sleepFirst_(sleepFirst)
    {
    }

    int steps{0};

    void step(const hypha::CycleTime&) override
    {
        ++this->steps;
        if (this->steps == 1) {
            std::this_thread::sleep_for(this->sleepFirst_);
        }
    }

  private:
    std::chrono::milliseconds sleepFirst_;
};

}  // namespace

TEST(CycleHealthSteps, ACycleCountsStepsAndMeasuresASlowStep)
{
    ASSERT_TRUE(hypha::disableSimTime());
    hypha::Node node("node_state_cycles");
    TimedCycle  slow("slow", std::chrono::milliseconds(15));
    TimedCycle  fast("fast", std::chrono::milliseconds(0));
    slow.setRate(hypha::Hz(100.0));
    fast.setRate(hypha::Hz(100.0));
    ASSERT_TRUE(slow.start(node).has_value());
    ASSERT_TRUE(fast.start(node).has_value());

    // Run until each cycle has counted five steps, however fast the host steps them (#344);
    // the cap only ends a run that never steps.
    for (int slice = 0; slice < 500 && (slow.steps < 5 || fast.steps < 5); ++slice) {
        ASSERT_TRUE(node.runFor(10_ms).ok());
    }

    const auto row = slow.health();
    ASSERT_TRUE(row.has_value());
    EXPECT_EQ(row->steps, static_cast<uint64_t>(slow.steps));
    EXPECT_GE(row->max_step_nanos, 15'000'000U) << "the first step slept 15 ms";
    EXPECT_GE(row->max_step_nanos, row->last_step_nanos);
    EXPECT_GE(row->overruns, 1U) << "the 15 ms step is longer than the 10 ms period";
    EXPECT_EQ(hypha_test::stateNow().state, hypha_msgs::NodeState::INPUTS_USABLE)
        << "a missed period or an overrun does not change the state";
}

TEST(CycleHealthSteps, ASlowStepUnderSimulatedTimeCountsNoOverrun)
{
    ASSERT_TRUE(hypha::enableSimTime(hypha::Time::fromNanos(TEST_CLOCK_START_NANOS)));
    hypha::Node node("node_state_sim_cycles");
    TimedCycle  slow("slow", std::chrono::milliseconds(15));
    slow.setRate(hypha::Hz(100.0));
    ASSERT_TRUE(slow.start(node).has_value());
    for (int slice = 0; slice < 5; ++slice) {
        hypha_test::advance(10_ms);
        ASSERT_TRUE(node.runFor(1_ms).ok());
    }

    const auto row = slow.health();
    ASSERT_TRUE(row.has_value());
    EXPECT_GE(row->steps, 1U);
    EXPECT_GE(row->max_step_nanos, 15'000'000U);
    EXPECT_EQ(row->overruns, 0U);
}

namespace {

/// A rate cycle that sets its every-step check while @p setting holds.
class CheckingCycle final : public hypha_test::StepCycle
{
  public:
    explicit CheckingCycle(std::string name) : hypha_test::StepCycle(std::move(name))
    {
    }

    std::optional<hypha::Check> check;
    bool                        setting{true};
    int                         steps{0};

    void step(const hypha::CycleTime&) override
    {
        ++this->steps;
        if (this->setting && this->check) {
            this->check->ok("stepped");
        }
    }
};

}  // namespace

TEST(CycleHealthSteps, AnEveryStepCheckGoesStaleOnceAStepCompletesWithoutIt)
{
    ASSERT_TRUE(hypha::enableSimTime(hypha::Time::fromNanos(TEST_CLOCK_START_NANOS)));
    hypha::Node   node("node_state_every_step");
    CheckingCycle control("control");
    control.check.emplace(
        "control/loop", "the loop computes a command", hypha::everyStep("control")
    );
    control.setRate(hypha::Hz(100.0));
    ASSERT_TRUE(control.start(node).has_value());
    const auto runUntilSteps = [&](int steps) {
        for (int slice = 0; slice < 50 && control.steps < steps; ++slice) {
            hypha_test::advance(10_ms);
            ASSERT_TRUE(node.runFor(1_ms).ok());
        }
    };
    runUntilSteps(2);
    EXPECT_EQ(checkNamed(hypha_test::stateNow(), "control/loop").level, hypha_msgs::NodeCheck::OK);

    control.setting = false;
    runUntilSteps(control.steps + 1);
    const hypha_msgs::NodeCheck stale = checkNamed(hypha_test::stateNow(), "control/loop");
    EXPECT_EQ(stale.level, hypha_msgs::NodeCheck::STALE);
    EXPECT_EQ(stale.message, "not set in a step of 'control'");
}
