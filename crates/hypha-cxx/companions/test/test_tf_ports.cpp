// The TF companion over the SDK: the Transforms port of a cycle, in a StepHarness and on
// the bus, and the TransformBuffer and broadcasters of a plain node on the bus. Host time;
// the stamps of the transforms are data. The buffer's rules are tested in
// test_tf_buffer_core.cpp.

#include "hypha/cycle_node.h"
#include "hypha/hypha.h"
#include "hypha/testing.h"
#include "hypha/tf/broadcaster.h"
#include "hypha/tf/testing.h"
#include "hypha/tf/transform_buffer.h"
#include "hypha/tf/transforms.h"

#include "test_types.h"

#include <geometry_msgs/TransformStamped.h>
#include <gtest/gtest.h>
#include <tf2_msgs/TFMessage.h>

#include <cstdint>
#include <expected>
#include <limits>
#include <optional>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

using hypha_test::testTopic;
using namespace hypha::literals;

namespace {

using Looked = std::expected<geometry_msgs::TransformStamped, hypha::TransformError>;

hypha::TransformTopics topics()
{
    return hypha::TransformTopics{.tf = testTopic("/tf"), .tfStatic = testTopic("/tf_static")};
}

geometry_msgs::TransformStamped
transform(const std::string& parent, const std::string& child, uint32_t seconds, double x)
{
    geometry_msgs::TransformStamped item{};
    item.header.frame_id = parent;
    item.header.stamp.secs = seconds;
    item.child_frame_id = child;
    item.transform.translation.x = x;
    item.transform.rotation.w = 1.0;
    return item;
}

tf2_msgs::TFMessage message(const geometry_msgs::TransformStamped& item)
{
    tf2_msgs::TFMessage result{};
    result.transforms.push_back(item);
    return result;
}

/// Asks its Transforms port for the latest map <- base and base <- lidar every step, and
/// clears the port when told to.
class Mapper final : public hypha::CycleNode
{
  public:
    explicit Mapper(hypha::TransformTopics names = topics()) : tf(*this, 10_s, std::move(names))
    {
        this->setRate(hypha::Hz(100.0));
    }

    hypha::Transforms   tf;
    std::vector<Looked> answers;
    bool                clearNext{false};
    bool                foundAfterClear{false};
    int                 steps{0};

    void step(const hypha::CycleTime&) override
    {
        this->answers = {
            this->tf.lookupLatest("map", "base"), this->tf.lookupLatest("base", "lidar")
        };
        if (std::exchange(this->clearNext, false)) {
            this->tf.clear();
            this->foundAfterClear = this->tf.lookupLatest("map", "base").has_value();
        }
        ++this->steps;
    }

    bool found(size_t index) const
    {
        return this->answers.size() > index && this->answers[index].has_value();
    }
};

}  // namespace

TEST(TfHarness, DeliveredTransformsAreLookedUpAndClearKeepsOnlyTheStaticOnes)
{
    Mapper                      mapper;
    hypha::testing::StepHarness harness{mapper};
    harness.step(mapper);
    ASSERT_FALSE(mapper.found(0));
    EXPECT_EQ(mapper.answers[0].error(), hypha::TransformError::UnknownFrame) << "an empty buffer";

    hypha::testing::deliver(harness, mapper.tf, {transform("map", "base", 1, 1.0)});
    hypha::testing::deliver(harness, mapper.tf, {transform("map", "base", 2, 2.0)});
    hypha::testing::deliverStatic(harness, mapper.tf, {transform("base", "lidar", 0, 0.5)});
    harness.step(mapper);
    ASSERT_TRUE(mapper.found(0) && mapper.found(1));
    EXPECT_EQ(mapper.answers[0]->header.stamp.secs, 2U) << "both deliveries reached the step";
    EXPECT_EQ(mapper.answers[1]->transform.translation.x, 0.5);

    harness.step(mapper);
    EXPECT_TRUE(mapper.found(0)) << "the buffer keeps what earlier steps took";

    mapper.clearNext = true;
    harness.step(mapper);
    EXPECT_TRUE(mapper.foundAfterClear) << "the clearing step still finds the old ones";
    EXPECT_TRUE(harness.cleared(mapper.tf));
    harness.step(mapper);
    EXPECT_FALSE(mapper.found(0));
    EXPECT_TRUE(mapper.found(1)) << "a clear keeps the static transforms";

    hypha::testing::deliver(harness, mapper.tf, {transform("map", "base", 3, 1.0)});
    harness.step(mapper);
    EXPECT_TRUE(mapper.found(0));
}

TEST(TfHarness, AStaticOnlyPortReadsNoTfAndFindsTheStaticTransforms)
{
    // A localizer that broadcasts /tf and needs only static transforms reads no /tf, so it
    // waits for no other broadcaster in a replay lockstep (#404).
    Mapper                      mapper{hypha::TransformTopics::staticOnly()};
    hypha::testing::StepHarness harness{mapper};
    EXPECT_EQ(mapper.tf.dynamicInput(), nullptr) << "no /tf input exists";

    hypha::testing::deliverStatic(harness, mapper.tf, {transform("base", "lidar", 0, 0.5)});
    harness.step(mapper);
    EXPECT_TRUE(mapper.found(1)) << "the static transform is found";
    EXPECT_FALSE(mapper.found(0)) << "and no dynamic one exists";
    EXPECT_THROW(
        hypha::testing::deliver(harness, mapper.tf, {transform("map", "base", 1, 1.0)}),
        std::logic_error
    ) << "a port that reads no /tf takes no dynamic transform";
}

TEST(TfHarness, ARefusedTransformIsLeftOutCountedAndItsFrameAnswersRefused)
{
    Mapper                          mapper;
    hypha::testing::StepHarness     harness{mapper};
    geometry_msgs::TransformStamped skewed = transform("map", "base", 1, 1.0);
    skewed.transform.rotation.w = 0.0;  // no unit quaternion
    hypha::testing::deliver(harness, mapper.tf, {skewed});
    harness.step(mapper);
    ASSERT_FALSE(mapper.found(0));
    EXPECT_EQ(mapper.answers[0].error(), hypha::TransformError::Refused);
    EXPECT_EQ(mapper.tf.refused(), 1U);
}

TEST(TfHarness, ALookupOrAClearOutsideAStepThrowsAndSoDoesANonPositiveCache)
{
    Mapper                      mapper;
    hypha::testing::StepHarness harness{mapper};
    hypha::testing::deliver(harness, mapper.tf, {transform("map", "base", 1, 1.0)});
    EXPECT_THROW(static_cast<void>(mapper.tf.lookupLatest("map", "base")), std::logic_error);
    EXPECT_THROW(mapper.tf.clear(), std::logic_error);

    class NoCache final : public hypha::CycleNode
    {
      public:
        NoCache() : tf(*this, hypha::Duration::fromNanos(0))
        {
        }

        hypha::Transforms tf;

        void step(const hypha::CycleTime&) override
        {
        }
    };

    EXPECT_THROW(static_cast<void>(NoCache{}), std::invalid_argument);
}

TEST(TfPort, AStepFindsAPublishedAndALatchedTransformAndAClearForgetsOnlyTheDynamicOne)
{
    hypha::Node node("tf_port_bus");
    auto        statics = hypha::Node().advertise<tf2_msgs::TFMessage>(
        hypha::Topic{topics().tfStatic}, hypha::latched
    );
    ASSERT_TRUE(statics.publish(message(transform("base", "lidar", 0, 0.5))));

    // The cycle subscribes after the static publisher sent its only sample.
    Mapper     mapper;
    const auto started = mapper.start(node);
    ASSERT_TRUE(started.has_value()) << started.error();
    EXPECT_THROW(static_cast<void>(mapper.tf.lookupLatest("map", "base")), std::logic_error);
    auto     publisher = hypha::Node().advertise<tf2_msgs::TFMessage>(hypha::Topic{topics().tf});
    uint64_t published = 0;
    ASSERT_TRUE(hypha_test::runUntil(node, [&] {
        if (publisher.publish(message(transform("map", "base", 2, 1.5)))) {
            ++published;
        }
        return mapper.found(0) && mapper.found(1);
    }));
    EXPECT_EQ(mapper.answers[0]->header.stamp.secs, 2U);
    EXPECT_EQ(mapper.answers[0]->transform.translation.x, 1.5);
    EXPECT_EQ(mapper.answers[1]->header.stamp.secs, 0U) << "a static chain holds at time 0";

    // Nothing is sent any more. Count, not time (#372): the clear waits until the port's
    // `/tf` input received every transform sent, so none arrives after it.
    ASSERT_TRUE(hypha_test::runUntil(node, [&] {
        return mapper.tf.dynamicInput()->received() >= published;
    }));
    const int sent = mapper.steps;
    mapper.clearNext = true;
    ASSERT_TRUE(hypha_test::runUntil(node, [&] {
        return !mapper.clearNext && mapper.steps >= sent + 4;
    }));
    EXPECT_TRUE(mapper.foundAfterClear);
    EXPECT_FALSE(mapper.found(0)) << "the dynamic transform is forgotten";
    EXPECT_TRUE(mapper.found(1)) << "the static one stays";
}

TEST(TransformBuffer, ABroadcastAndALateStaticSetReachABufferAndARefusalSendsNothing)
{
    hypha::Node                       node("tfb_bus");
    hypha::StaticTransformBroadcaster statics{node, hypha::Topic{topics().tfStatic}};
    ASSERT_TRUE(statics.send(transform("map", "odom", 0, 1.0)));
    ASSERT_TRUE(statics.send(transform("base", "lidar", 0, 0.5)));
    ASSERT_TRUE(statics.send(transform("map", "/odom", 0, 3.0)));
    ASSERT_EQ(statics.transforms().size(), 2U) << "a child frame's transform is replaced in place";

    hypha::TransformBroadcaster     broadcaster{node, hypha::Topic{topics().tf}};
    hypha::TransformBuffer          buffer{node, topics()};
    geometry_msgs::TransformStamped broken = transform("odom", "base", 2, 0.0);
    broken.transform.translation.x = std::numeric_limits<double>::quiet_NaN();
    EXPECT_FALSE(broadcaster.send(std::vector{transform("map", "base", 2, 9.0), broken}));
    EXPECT_EQ(broadcaster.lastPublishStatus(), hypha::Status::InvalidArgument);
    EXPECT_NE(broadcaster.lastRefusal().find("'base' in 'odom'"), std::string::npos)
        << broadcaster.lastRefusal();
    EXPECT_TRUE(broadcaster.send(transform("odom", "base", 1, 0.0)));
    EXPECT_TRUE(broadcaster.send(transform("odom", "base", 3, 2.0)));
    EXPECT_TRUE(broadcaster.lastRefusal().empty());

    ASSERT_TRUE(hypha_test::runUntil(node, [&buffer] {
        const Looked latest = buffer.lookupLatest("map", "base");
        return latest.has_value() && latest->header.stamp.secs == 3U
            && buffer.lookupLatest("base", "lidar").has_value();
    }));
    const Looked between = buffer.lookup("map", "base", hypha::Time::fromSeconds(2.0));
    ASSERT_TRUE(between.has_value());
    EXPECT_NEAR(between->transform.translation.x, 4.0, 1e-9) << "odom at 3 plus base at 1";
    EXPECT_EQ(buffer.refused(), 0U);

    // A sender that does not check, as a bridge or a replay can be: counted and Refused.
    auto raw = node.advertise<tf2_msgs::TFMessage>(hypha::Topic{topics().tf});
    ASSERT_TRUE(raw.publish(message(broken)));
    ASSERT_TRUE(hypha_test::runUntil(node, [&buffer] {
        return buffer.refused() == 1U;
    }));
    const Looked late = buffer.lookup("map", "base", hypha::Time::fromSeconds(9.0));
    ASSERT_FALSE(late.has_value());
    EXPECT_EQ(late.error(), hypha::TransformError::Refused);
}

TEST(TransformBuffer, TheConstructorRefusesWhatAStartWouldAndAMovedBufferKeepsItsTransforms)
{
    hypha::Node node("tfb_refusals");
    EXPECT_THROW(
        static_cast<void>(hypha::TransformBuffer(node, topics(), 0_s)), std::invalid_argument
    );
    EXPECT_THROW(
        static_cast<void>(hypha::TransformBuffer(
            node, hypha::TransformTopics{.tf = topics().tf, .tfStatic = topics().tf}
        )),
        std::invalid_argument
    );
    // Static transforms only (#404): no /tf subscriber, and the buffer still answers.
    const hypha::TransformBuffer staticOnly{node, hypha::TransformTopics::staticOnly()};
    EXPECT_TRUE(staticOnly.isValid());
    EXPECT_FALSE(staticOnly.lookupLatest("map", "base").has_value());
    hypha::TransformBuffer never;
    EXPECT_FALSE(never.isValid());
    EXPECT_THROW(static_cast<void>(never.lookupLatest("map", "base")), std::runtime_error);

    hypha::TransformBuffer first{node, topics()};
    auto                   statics =
        node.advertise<tf2_msgs::TFMessage>(hypha::Topic{topics().tfStatic}, hypha::latched);
    ASSERT_TRUE(statics.publish(message(transform("base", "lidar", 0, 0.25))));
    ASSERT_TRUE(hypha_test::runUntil(node, [&first] {
        return first.lookupLatest("base", "lidar").has_value();
    }));
    never = std::move(first);
    EXPECT_TRUE(never.lookupLatest("base", "lidar").has_value());
    EXPECT_FALSE(first.isValid());  // NOLINT(bugprone-use-after-move): a moved-from buffer says so

    auto other = node.advertise<tf2_msgs::TFMessage>(
        hypha::Topic{testTopic("/tf_default")}, hypha::defaultQos
    );
    EXPECT_THROW(
        static_cast<void>(hypha::TransformBuffer(
            node,
            hypha::TransformTopics{
                .tf = testTopic("/tf_default"), .tfStatic = testTopic("/tf_static_2")
            }
        )),
        hypha::ConfigError
    );
}

namespace {

// cpp-api/tf.md: a TF lookup in a step, and a cycle that checks the transforms it sends.
class Planner final : public hypha::CycleNode
{
  public:
    Planner()
    {
        this->setRate(hypha::Hz(50.0));
    }

    hypha::Transforms                            tf{*this};  // 10 s of history per frame
    hypha::Output<tf2_msgs::TFMessage>           poses{*this, "tf_out"};
    std::vector<geometry_msgs::TransformStamped> computed;
    double                                       baseX{0.0};
    int                                          skipped{0};

    void step(const hypha::CycleTime&) override
    {
        // The latest time common to the chain.
        const auto found = this->tf.lookupLatest("map", "base_link");
        if (found) {
            this->baseX = found->transform.translation.x;  // base_link in map
        }
        tf2_msgs::TFMessage out;
        for (const geometry_msgs::TransformStamped& item : this->computed) {
            if (const std::optional<std::string> why = hypha::transformRefusal(item, false)) {
                ++this->skipped;  // every TF reader would refuse it; *why names the frames
                continue;
            }
            out.transforms.push_back(item);
        }
        if (!out.transforms.empty()) {
            this->poses.send(out);
        }
    }
};

}  // namespace

TEST(TfDocExamples, APlannerLooksUpAndSendsOnlyTheTransformsEveryReaderTakes)
{
    Planner                     planner;
    hypha::testing::StepHarness harness{planner};
    hypha::testing::deliver(harness, planner.tf, {transform("map", "base_link", 1, 4.0)});
    geometry_msgs::TransformStamped broken = transform("map", "odom", 1, 0.0);
    broken.transform.rotation.w = 2.0;
    planner.computed = {transform("map", "odom", 1, 1.0), broken};
    harness.step(planner);
    EXPECT_EQ(planner.baseX, 4.0);
    EXPECT_EQ(planner.skipped, 1);
    ASSERT_EQ(harness.sent(planner.poses).size(), 1U);
    EXPECT_EQ(harness.sent(planner.poses).front().transforms.size(), 1U);
}
