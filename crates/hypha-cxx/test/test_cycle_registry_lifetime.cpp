// The node owns every cycle of the session, below the C ABI. A cycle keeps running
// while the session lives, even after the Node handle it was started through is
// destroyed, and session shutdown destroys it once.

#include "hypha/cycle_node.h"
#include "hypha/hypha.h"

#include "test_types.h"

#include <gtest/gtest.h>
#include <std_msgs/Float64.h>

#include <atomic>
#include <memory>
#include <optional>
#include <string>
#include <vector>

namespace {

/// The step counts its calls in storage that the test keeps.
struct CountingStep
{
    std::shared_ptr<std::atomic<int>> calls;

    hypha::State operator()(const hypha::CycleTime&) const
    {
        this->calls->fetch_add(1);
        return hypha::ready();
    }
};

}  // namespace

TEST(CycleRegistryLifetime, aCycleStartedThroughADefaultNodeKeepsRunningAfterThatHandleIsDestroyed)
{
    hypha::Node  owner("registry_lifetime_owner");
    auto         calls = std::make_shared<std::atomic<int>>(0);
    hypha::Cycle cycle("registry_lifetime_cycle");
    cycle.setRate(hypha::Hz(200.0));
    // Another test in this binary can leave a simulated clock installed for the
    // process. Its framework time does not move, so no cycle fires. Restore the
    // monotonic clock first, as the runner tests do.
    ASSERT_TRUE(hypha::disableSimTime());
    auto handle = std::make_unique<hypha::Node>();
    ASSERT_TRUE(cycle.start(*handle, CountingStep{calls}).has_value());

    ASSERT_TRUE(owner.runFor(hypha::Duration::fromNanos(100000000)).ok());
    ASSERT_GT(calls->load(), 0);

    handle.reset();
    const int beforeRun = calls->load();
    ASSERT_TRUE(owner.runFor(hypha::Duration::fromNanos(100000000)).ok());
    EXPECT_GT(calls->load(), beforeRun);
}

namespace {

/// The step keeps `lifetime`. The deleter of that storage counts each release.
struct OrphanStep
{
    std::shared_ptr<int> lifetime;

    hypha::State operator()(const hypha::CycleTime&) const
    {
        return hypha::ready();
    }
};

struct ReleaseCounter
{
    int* releases;

    void operator()(int* value) const
    {
        ++*this->releases;
        delete value;
    }
};

}  // namespace

TEST(CycleRegistryLifetime, aCycleOrphanedByADefaultNodeIsDestroyedOnceAtSessionShutdown)
{
    auto                 owner = std::make_unique<hypha::Node>("registry_orphan_owner");
    int                  releases = 0;
    std::shared_ptr<int> lifetime(new int(0), ReleaseCounter{&releases});
    hypha::Cycle         cycle("registry_orphan_cycle");
    cycle.setRate(hypha::Hz(200.0));
    ASSERT_TRUE(hypha::disableSimTime());
    auto handle = std::make_unique<hypha::Node>();
    ASSERT_TRUE(cycle.start(*handle, OrphanStep{lifetime}).has_value());
    lifetime.reset();

    handle.reset();
    ASSERT_TRUE(owner->runFor(hypha::Duration::fromNanos(100000000)).ok());
    EXPECT_EQ(releases, 0);

    owner.reset();
    EXPECT_EQ(releases, 1);
}

namespace {

/// The step is the only owner of a Node that the test drops before shutdown.
struct NodeHoldingStep
{
    std::shared_ptr<int>         lifetime;
    std::shared_ptr<hypha::Node> held;

    hypha::State operator()(const hypha::CycleTime&) const
    {
        return hypha::ready();
    }
};

}  // namespace

TEST(CycleRegistryLifetime, aNodeDestroyedDuringShutdownHandsItsCyclesToAnotherReleasePass)
{
    auto         owner = std::make_unique<hypha::Node>("registry_reentrant_owner");
    int          releases = 0;
    auto         detached = std::make_shared<hypha::Node>();
    hypha::Cycle inner("registry_reentrant_inner");
    inner.setRate(hypha::Hz(200.0));
    std::shared_ptr<int> innerLifetime(new int(0), ReleaseCounter{&releases});
    ASSERT_TRUE(inner.start(*detached, OrphanStep{innerLifetime}).has_value());
    innerLifetime.reset();

    hypha::Cycle outer("registry_reentrant_outer");
    outer.setRate(hypha::Hz(200.0));
    std::shared_ptr<int> outerLifetime(new int(0), ReleaseCounter{&releases});
    ASSERT_TRUE(outer.start(*owner, NodeHoldingStep{outerLifetime, detached}).has_value());
    outerLifetime.reset();
    detached.reset();

    // Releasing outer destroys its step, which destroys the detached Node. That Node's
    // inner cycle is released by the same shutdown: the node owns both.
    owner.reset();
    EXPECT_EQ(releases, 2);
}

TEST(CycleRegistryLifetime, aCycleObjectThatOutlivesTheSessionReleasesNothingTwice)
{
    int          releases = 0;
    hypha::Cycle cycle("registry_outlives_cycle");
    cycle.setRate(hypha::Hz(200.0));
    ASSERT_TRUE(hypha::disableSimTime());
    {
        hypha::Node          owner("registry_outlives_owner");
        std::shared_ptr<int> lifetime(new int(0), ReleaseCounter{&releases});
        ASSERT_TRUE(cycle.start(owner, OrphanStep{lifetime}).has_value());
        lifetime.reset();
        ASSERT_TRUE(cycle.health().has_value());
    }
    // The session destroyed the cycle. The Cycle object is destroyed after this
    // test body returns, and finds no cycle of its own to release.
    EXPECT_EQ(releases, 1);
    EXPECT_FALSE(cycle.health().has_value());
}

namespace {

using Float64 = std_msgs::Float64;

class PortLifetimeFixture : public ::testing::Test
{
  protected:
    void SetUp() override
    {
        ASSERT_TRUE(hypha::enableSimTime(hypha::Time::fromNanos(1000000000)));
    }
};

/// The ports are declared before the cycle, so the cycle is destroyed first. The cycle is
/// on the heap, so AddressSanitizer sees a port that reaches it afterwards.
struct PortsBeforeCycle
{
    explicit PortsBeforeCycle(const std::string& topic)
        : cycle(std::make_unique<hypha::Cycle>("ports_before_cycle"))
    {
        this->input.emplace(*this->cycle, hypha::Topic{topic}, hypha::unsupervised);
        this->cycle->setRate(hypha::Hz(100.0));
    }

    std::optional<hypha::Latest<Float64>> input;
    std::unique_ptr<hypha::Cycle>         cycle;
};

struct IdleStep
{
    hypha::State operator()(const hypha::CycleTime&) const
    {
        return hypha::ready();
    }
};

/// The step records what the one port that stays alive holds.
struct RecordingStep
{
    hypha::Latest<Float64>* input;
    std::vector<double>*    seen;

    hypha::State operator()(const hypha::CycleTime&) const
    {
        if (this->input->hasLastKnown()) {
            this->seen->push_back((**this->input).data);
        }
        return hypha::ready();
    }
};

}  // namespace

// A port that outlives its cycle must find the cycle gone: the cycle destructor tells it.
// Run under AddressSanitizer, the old code reported a use after free here.
TEST_F(PortLifetimeFixture, aPortDestroyedAfterItsCycleTouchesNothing)
{
    hypha::Node node("port_after_cycle");
    {
        PortsBeforeCycle ports(hypha_test::testTopic("/port_after_cycle"));
        ASSERT_TRUE(ports.cycle->start(node, IdleStep{}).has_value());
        ASSERT_TRUE(node.runFor(hypha::Duration::fromMillis(1)).ok());
        ports.cycle.reset();
        EXPECT_TRUE(ports.input->cycleName().empty());
        EXPECT_TRUE(
            ports.input->cycleName().empty() || ports.input->cycleName() == "ports_before_cycle"
        );
    }
    {
        PortsBeforeCycle unstarted(hypha_test::testTopic("/port_after_cycle_unstarted"));
    }
}

TEST_F(PortLifetimeFixture, aPortOfANeverStartedCycleOutlivingItReportsNoCycle)
{
    auto                   cycle = std::make_unique<hypha::Cycle>("port_never_started");
    hypha::Latest<Float64> input(
        *cycle, hypha::Topic{hypha_test::testTopic("/port_gone")}, hypha::unsupervised
    );
    cycle.reset();
    EXPECT_TRUE(input.cycleName().empty());
}

TEST_F(PortLifetimeFixture, destroyingOnePortLeavesTheOtherReceiving)
{
    const std::string topicKept = hypha_test::testTopic("/port_kept");
    const std::string topicDropped = hypha_test::testTopic("/port_dropped");

    hypha::Node            node("port_removal");
    hypha::Cycle           cycle("port_removal");
    hypha::Latest<Float64> kept(cycle, hypha::Topic{topicKept}, hypha::unsupervised);
    auto                   dropped = std::make_unique<hypha::Latest<Float64>>(
        cycle, hypha::Topic{topicDropped}, hypha::unsupervised
    );
    cycle.setRate(hypha::Hz(100.0));
    std::vector<double> seen;
    ASSERT_TRUE(cycle.start(node, RecordingStep{&kept, &seen}).has_value());

    dropped.reset();

    auto publisher = hypha::Node().advertise<Float64>(hypha::Topic{topicKept});
    ASSERT_TRUE(publisher.enabled());
    ASSERT_TRUE(publisher.publish(Float64{7.0}));
    ASSERT_TRUE(hypha_test::runUntil(node, [&] {
        hypha_test::advance(hypha::Duration::fromMillis(10));
        return !seen.empty();
    }));
    EXPECT_EQ(seen.front(), 7.0);
    EXPECT_TRUE(cycle.health().has_value());
}
