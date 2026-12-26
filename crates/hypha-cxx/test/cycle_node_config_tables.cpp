// Class-based cycle tables ([cycles.<name>] and [ports.inputs.<name>]) read
// through runNode, and the input role the snapshot shows for two ports on one topic.

#include "hypha/cycle_node.h"
#include "hypha/hypha.h"

#include "test_types.h"

#include <gtest/gtest.h>
#include <std_msgs/Float64.h>

#include <algorithm>
#include <expected>
#include <filesystem>
#include <fstream>
#include <optional>
#include <stdexcept>
#include <string>
#include <vector>

using Float64 = std_msgs::Float64;

namespace {

/// The topics of the required inputs that `~/state` judges, one per line, as a timer saw them.
std::string observedSnapshot;

struct CaptureAndStop
{
    void operator()() const
    {
        observedSnapshot.clear();
        for (const hypha_msgs::RequiredInput& input : hypha_test::stateNow().inputs) {
            observedSnapshot += input.topic + "\n";
        }
        hypha::requestStop();
    }
};

class TableNode final : public hypha::CycleNode
{
  public:
    Arrivals<Float64> speed{*this, "speed", perStep(2)};

    void setup(hypha::Node& node) override
    {
        this->setRate(hypha::Hz(100.0));
        this->timer_ = node.timer(hypha::Duration::fromMillis(1), CaptureAndStop{});
        hypha_test::advance(hypha::Duration::fromMillis(2));
    }

    hypha::State step(const hypha::CycleTime&) override
    {
        return hypha::ready();
    }

  private:
    hypha::Timer timer_;
};

/// Takes its rate from `[cycle] rate_hz`. Its first step checks the clock of a step.
class RateFromTableNode final : public hypha::CycleNode
{
  public:
    hypha::Arrivals<Float64> speed{*this, "speed"};

    /// Moves simulated time past the first deadline of the cycle, once the run has it.
    struct PassTheDeadline
    {
        void operator()() const
        {
            hypha_test::advance(hypha::Duration::fromMillis(25));
        }
    };

    void setup(hypha::Node& node) override
    {
        this->timer_ = node.timer(hypha::Duration::fromMillis(1), PassTheDeadline{});
        hypha_test::advance(hypha::Duration::fromMillis(2));
    }

    hypha::State step(const hypha::CycleTime& time) override
    {
        const bool nowIsTheStepTime = hypha::now() == time.now;
        // The clock moves on while the step runs; the step still reads its own time.
        hypha_test::advance(hypha::Duration::fromMillis(7));
        stepClockHeld = nowIsTheStepTime && hypha::now() == time.now;
        stampIsNow = hypha::fromRosTime(time.stamp) == time.now;
        hypha::requestStop();
        return hypha::ready();
    }

    static inline bool stepClockHeld{false};
    static inline bool stampIsNow{false};

  private:
    hypha::Timer timer_;
};

/// A port whose name the parameter file chooses: the constructor reads configuration.
class LateBoundPortNode final : public hypha::CycleNode
{
  public:
    Latest<Float64> signal{*this, hypha::config().required<std::string>("signal_port")};

    void setup(hypha::Node& node) override
    {
        this->setRate(hypha::Hz(100.0));
        this->timer_ = node.timer(hypha::Duration::fromMillis(1), CaptureAndStop{});
        hypha_test::advance(hypha::Duration::fromMillis(2));
    }

    hypha::State step(const hypha::CycleTime&) override
    {
        return hypha::ready();
    }

  private:
    hypha::Timer timer_;
};

class CycleNodeConfigTables : public ::testing::Test
{
  protected:
    void SetUp() override
    {
        ASSERT_TRUE(hypha::enableSimTime(hypha::Time::fromNanos(1000000000)));
        observedSnapshot.clear();
    }

    void TearDown() override
    {
        std::filesystem::remove(this->path);
    }

    template <typename NodeType = TableNode>
    int run(const std::string& cycleKeys, const std::string& portKeys)
    {
        this->path = std::filesystem::temp_directory_path()
                   / ("hypha_cycle_node_config_tables_"
                      + std::to_string(std::hash<std::string>{}(cycleKeys + portKeys)) + ".toml");
        std::ofstream output(this->path);
        output << "[cycle]\n" << cycleKeys << "\n";
        // One hour: these tests are about the tables, not about staleness.
        output << "[ports.inputs.speed]\ntopic='" << hypha_test::testTopic("/speed")
               << "'\nsilence_ms = 3600000\n"
               << portKeys << "\n";
        output.close();
        char        program[] = "prog";
        std::string file = this->path.string();
        char*       arguments[] = {program, file.data(), nullptr};
        return hypha::runNode<NodeType>(2, arguments, "cycle_table_node");
    }

    std::filesystem::path path;
};

TEST_F(CycleNodeConfigTables, ThePortTableWiresTheRequiredInput)
{
    const int exitCode = this->run("", "");

    EXPECT_EQ(exitCode, 0);
    EXPECT_EQ(observedSnapshot, hypha_test::testTopic("/speed") + "\n");
}

TEST_F(CycleNodeConfigTables, TheRateComesFromTheCycleTable)
{
    RateFromTableNode::stepClockHeld = false;
    RateFromTableNode::stampIsNow = false;

    const int exitCode = this->run<RateFromTableNode>("rate_hz = 50", "");

    EXPECT_EQ(exitCode, 0) << "the cycle steps at the rate of its table";
    EXPECT_TRUE(RateFromTableNode::stepClockHeld) << "now() in a step is the step's time";
    EXPECT_TRUE(RateFromTableNode::stampIsNow);
}

TEST_F(CycleNodeConfigTables, ARateInTheTableAndInCodeReturnsTheConfigurationCode)
{
    ::testing::internal::CaptureStderr();
    const int         exitCode = this->run("rate_hz = 50", "");
    const std::string errors = ::testing::internal::GetCapturedStderr();

    EXPECT_EQ(exitCode, hypha::kExitConfiguration);
    EXPECT_NE(errors.find("keep one"), std::string::npos) << errors;
}

TEST_F(CycleNodeConfigTables, ACycleNodeWithoutARateReturnsTheConfigurationCode)
{
    ::testing::internal::CaptureStderr();
    const int         exitCode = this->run<RateFromTableNode>("", "");
    const std::string errors = ::testing::internal::GetCapturedStderr();

    EXPECT_EQ(exitCode, hypha::kExitConfiguration);
    EXPECT_NE(errors.find("neither a rate nor a trigger"), std::string::npos) << errors;
}

TEST_F(CycleNodeConfigTables, ARateThatIsNotPositiveReturnsTheConfigurationCode)
{
    ::testing::internal::CaptureStderr();
    const int         exitCode = this->run<RateFromTableNode>("rate_hz = 0", "");
    const std::string errors = ::testing::internal::GetCapturedStderr();

    EXPECT_EQ(exitCode, hypha::kExitConfiguration);
    EXPECT_NE(errors.find("cycle.rate_hz"), std::string::npos) << errors;
}

TEST_F(CycleNodeConfigTables, AConfiguredPortNameSelectsItsOwnSupervisionTable)
{
    this->path = std::filesystem::temp_directory_path() / "hypha_late_bound_supervision.toml";
    std::ofstream output(this->path);
    output << "signal_port = 'actual'\n"
              "[ports.inputs.actual]\n"
              "topic='/late_bound_signal'\n"
              "silence_ms=5000\n";
    output.close();
    char        program[] = "prog";
    std::string file = this->path.string();
    char*       arguments[] = {program, file.data(), nullptr};

    EXPECT_EQ(hypha::runNode<LateBoundPortNode>(2, arguments, "late_binding_node"), 0)
        << observedSnapshot;
    // The binding takes the topic of [ports.inputs.actual].
    EXPECT_EQ(observedSnapshot, "/late_bound_signal\n");
}

struct NoStep
{
    hypha::State operator()(const hypha::CycleTime&) const
    {
        return hypha::ready();
    }
};

class ComposedCycleOptions : public ::testing::Test
{
  protected:
    void SetUp() override
    {
        ASSERT_TRUE(hypha::enableSimTime(hypha::Time::fromNanos(1000000000)));
        this->node.emplace("composed_cycle_options");
    }

    void TearDown() override
    {
        this->node.reset();
    }

    std::optional<hypha::Node> node;
};

TEST_F(ComposedCycleOptions, AnOptionalTopicPortWithoutATableIsDisabled)
{
    hypha::Cycle             cycle("topic_rules_cycle");
    hypha::Arrivals<Float64> input{cycle, "cabin", hypha::optionalTopic};
    hypha::Output<Float64>   output{cycle, "cabin", hypha::optionalTopic};
    cycle.setRate(hypha::Hz(100.0));
    ASSERT_TRUE(cycle.start(*this->node, NoStep{}).has_value());

    EXPECT_FALSE(input.enabled());
    EXPECT_FALSE(output.enabled());
    EXPECT_FALSE(output.hasSubscribers());
}

/// What a step saw of an Arrivals port: its batch size and its input state.
struct StateSeen
{
    size_t            samples{0};
    hypha::InputState state;
};

struct RecordState
{
    hypha::Arrivals<Float64>* arrivals;
    std::vector<StateSeen>*   seen;

    hypha::State operator()(const hypha::CycleTime&) const
    {
        const auto state = this->arrivals->state();
        if (!state) {
            throw std::runtime_error("state() failed in step()");
        }
        this->seen->push_back(StateSeen{this->arrivals->samples().size(), *state});
        return hypha::ready();
    }
};

TEST_F(ComposedCycleOptions, InputStateInAStepCountsThisStepsWorkLimitDrops)
{
    const std::string topic = hypha_test::testTopic("/direct_input_health");
    auto              publisher = hypha::Node().advertise<Float64>(hypha::Topic{topic});
    hypha::Cycle      cycle("direct_input_health_cycle");
    // The subscriber queues three samples; newestOnly takes one of them.
    hypha::Arrivals<Float64> arrivals{
        cycle, hypha::Topic{topic}, hypha::perStep(3), hypha::newestOnly, hypha::unsupervised
    };
    EXPECT_EQ(arrivals.state().error(), hypha::Status::InvalidState);
    std::vector<StateSeen> seen;
    cycle.setRate(hypha::Hz(100.0));
    ASSERT_TRUE(cycle.start(*this->node, RecordState{&arrivals, &seen}).has_value());

    for (const double value : {1.0, 2.0, 3.0}) {
        ASSERT_TRUE(publisher.publish(Float64{value}));
    }
    for (int round = 0; round < 10 && (seen.empty() || seen.back().samples == 0); ++round) {
        hypha_test::advance(hypha::Duration::fromMillis(10));
        ASSERT_TRUE(this->node->runFor(hypha::Duration::fromMillis(20)).ok());
    }

    ASSERT_FALSE(seen.empty());
    const StateSeen& first = seen.back();
    ASSERT_EQ(first.samples, 1U);
    // Over the bound the oldest samples go: the step sees the newest.
    EXPECT_EQ(arrivals.samples().front().data, 3.0);
    EXPECT_TRUE(first.state.hasCapture);
    EXPECT_EQ(first.state.capture.workLimitDrops, 2U);
    EXPECT_EQ(first.state.loss.workLimit, 2U);
    EXPECT_EQ(first.state.ageRejections, 0U);
    EXPECT_GT(first.state.transport.loanBudget, 0U) << "the step's image carries the transport";

    const auto between = arrivals.state();
    ASSERT_TRUE(between.has_value());
    EXPECT_EQ(between->loss.workLimit, 2U);
}

TEST_F(ComposedCycleOptions, ADisabledPortReportsAZeroInputState)
{
    hypha::Cycle             cycle("disabled_health_cycle");
    hypha::Arrivals<Float64> cabin{cycle, "cabin", hypha::optionalTopic};
    cycle.setRate(hypha::Hz(100.0));
    ASSERT_TRUE(cycle.start(*this->node, NoStep{}).has_value());

    ASSERT_FALSE(cabin.enabled());
    const auto state = cabin.state();
    ASSERT_TRUE(state.has_value());
    EXPECT_EQ(state->loss.workLimit, 0U);
}

struct CountSubscribers
{
    hypha::Output<Float64>* output;
    std::optional<size_t>*  count;

    hypha::State operator()(const hypha::CycleTime&) const
    {
        *this->count = this->output->subscriberCount();
        return hypha::ready();
    }
};

TEST_F(ComposedCycleOptions, AnOutputReportsItsConnectedSubscribers)
{
    const std::string topic = hypha_test::testTopic("/counted_output");
    const auto        file = std::filesystem::temp_directory_path() / "hypha_counted_output.toml";
    std::ofstream(file) << "[ports.outputs.counted]\ntopic='" << topic << "'\n";
    this->node.reset();
    this->node.emplace("counted_output_node", file.string());
    hypha::Cycle           cycle("counted_output_cycle");
    hypha::Output<Float64> output{cycle, "counted"};
    auto                   listener = hypha::Node().subscribe<Float64>(hypha::Topic{topic});
    std::optional<size_t>  count;
    cycle.setRate(hypha::Hz(100.0));
    ASSERT_TRUE(cycle.start(*this->node, CountSubscribers{&output, &count}).has_value());

    ASSERT_TRUE(this->node->runFor(hypha::Duration::fromMillis(50)).ok());
    hypha_test::advance(hypha::Duration::fromMillis(20));
    ASSERT_TRUE(this->node->runFor(hypha::Duration::fromMillis(50)).ok());

    std::filesystem::remove(file);
    ASSERT_TRUE(count.has_value());
    EXPECT_TRUE(output.hasSubscribers());
    EXPECT_EQ(*count, 1U);
}

/// The step of an incremental stream (#358): the whole state to a subscriber that joined since
/// the last step, else only what changed. 100 stands for a snapshot, 1 for a change.
struct SnapshotOnJoin
{
    hypha::Output<Float64>* output;
    size_t*                 known;

    hypha::State operator()(const hypha::CycleTime&) const
    {
        const size_t now = this->output->subscriberCount().value_or(0U);
        const bool   joined = now > *this->known;
        *this->known = now;
        Float64 message;
        message.data = joined ? 100.0 : 1.0;
        this->output->send(message);
        return hypha::ready();
    }
};

struct CollectValues
{
    std::vector<double>* values;

    void operator()(const hypha::Subscriber<Float64>::ConstPtr& message) const
    {
        this->values->push_back(message->data);
    }
};

TEST_F(ComposedCycleOptions, AStepSendsASnapshotOnceTheSubscriberCountRises)
{
    const std::string topic = hypha_test::testTopic("/snapshot_on_join");
    const auto        file = std::filesystem::temp_directory_path() / "hypha_snapshot_on_join.toml";
    std::ofstream(file) << "[ports.outputs.grid]\ntopic='" << topic << "'\n";
    this->node.reset();
    this->node.emplace("snapshot_on_join_node", file.string());
    hypha::Cycle           cycle("snapshot_on_join_cycle");
    hypha::Output<Float64> output{cycle, "grid"};
    size_t                 known = 0;
    cycle.setRate(hypha::Hz(100.0));
    ASSERT_TRUE(cycle.start(*this->node, SnapshotOnJoin{&output, &known}).has_value());
    for (int step = 0; step < 3; ++step) {
        hypha_test::advance(hypha::Duration::fromMillis(10));
        ASSERT_TRUE(this->node->runFor(hypha::Duration::fromMillis(20)).ok());
    }
    ASSERT_EQ(known, 0U) << "no subscriber yet: every step sent a change";

    std::vector<double> values;
    auto viewer = hypha::Node().subscribe<Float64>(hypha::Topic{topic}, CollectValues{&values});
    // Count steps, not time (#64): the cap only ends a run whose snapshot never arrives.
    for (int step = 0; step < 200 && std::ranges::find(values, 100.0) == values.end(); ++step) {
        hypha_test::advance(hypha::Duration::fromMillis(10));
        ASSERT_TRUE(this->node->runFor(hypha::Duration::fromMillis(20)).ok());
    }

    std::filesystem::remove(file);
    EXPECT_EQ(known, 1U);
    EXPECT_EQ(std::ranges::count(values, 100.0), 1) << "one snapshot for the one join";
}

class OneTopicRoles : public ::testing::Test
{
  protected:
    void SetUp() override
    {
        ASSERT_TRUE(hypha::enableSimTime(hypha::Time::fromNanos(1000000000)));
        this->node.emplace("one_topic_roles");
    }

    void TearDown() override
    {
        this->node.reset();
    }

    std::optional<hypha::Node> node;
};

TEST_F(OneTopicRoles, OnlyTheRequiredBindingOfATopicIsJudged)
{
    const std::string      topic = hypha_test::testTopic("/shared");
    hypha::Cycle           cycle("roles_cycle");
    hypha::Latest<Float64> needed{cycle, "needed", hypha::Topic{topic}, hypha::unsupervised};
    hypha::Latest<Float64> extra{
        cycle, "extra", hypha::Topic{topic}, hypha::advisory, hypha::unsupervised
    };
    cycle.setRate(hypha::Hz(100.0));
    ASSERT_TRUE(cycle.start(*this->node, NoStep{}).has_value());

    const hypha_msgs::NodeState state = hypha_test::stateNow();
    ASSERT_EQ(state.inputs.size(), 1U) << "the advisory binding is not judged";
    EXPECT_EQ(state.inputs[0].topic, topic);
}

}  // namespace
