// Trial of #936: one slice through the bridge that the cxx crate generates. A node with a
// bell, one typed input and one loaned output. The peer of the test is a testing::Bus node.

#include "hypha/hypha.h"
#include "hypha/testing/bus.h"

#include "test_types.h"
#include "trial_node.h"

#include <gtest/gtest.h>
#include <sensor_msgs/Image.h>
#include <std_msgs/UInt32.h>

#include <cstdint>
#include <optional>
#include <thread>
#include <vector>

using namespace hypha::literals;
using hypha_test::testTopic;
using sensor_msgs::Image;
using std_msgs::UInt32;

namespace {

constexpr uint32_t WIDTH = 512;
constexpr uint32_t HEIGHT = 256;
constexpr size_t   PIXELS = size_t{WIDTH} * HEIGHT;
// A wait for a step or for a frame is bounded by a count, never asserted on.
constexpr uint64_t STEP_LIMIT_NANOS = 20'000'000'000;
constexpr int      PEER_TURNS = 2000;

struct Slice
{
    Slice()
        : peer("trial_peer")
        , in(testTopic("/trial_in"))
        , out(testTopic("/trial_out"))
        , node("trial_node")
        , feed(peer.advertise<UInt32>(hypha::Topic{in}))
        , frames(peer.subscribe<Image>(hypha::Topic{out}, [this](const auto& image) {
            received.push_back(*image);
        }))
    {
        EXPECT_TRUE(node.open());
        input = node.addInput<UInt32>(in).value_or(UINT32_MAX);
        output = node.addOutput<Image>(out, 1U << 20U).value_or(UINT32_MAX);
        auto added = node.addBell();
        EXPECT_TRUE(added);
        bell = *added;
        EXPECT_TRUE(node.commit());
        // The peer publishes once the node's subscriber has joined.
        for (int turn = 0; turn < PEER_TURNS && feed.subscriberCount().value_or(0) == 0; ++turn) {
            EXPECT_TRUE(peer.runFor(1_ms).ok());
        }
        EXPECT_EQ(feed.subscriberCount().value_or(0), 1U);
    }

    /// The peer runs until @p count frames arrived.
    bool peerReceives(size_t count, int turns = PEER_TURNS)
    {
        for (int turn = 0; turn < turns && received.size() < count; ++turn) {
            EXPECT_TRUE(peer.runFor(1_ms).ok());
        }
        return received.size() >= count;
    }

    hypha::testing::Bus               peer;
    std::string                       in;
    std::string                       out;
    hypha::trial::Node                node;
    hypha::testing::Publisher<UInt32> feed;
    std::vector<Image>                received;
    hypha::testing::Subscriber<Image> frames;
    hypha::trial::Bell                bell;
    uint32_t                          input{UINT32_MAX};
    uint32_t                          output{UINT32_MAX};
};

/// Ring from the node's "own thread", as a driver does.
void ringFromAnotherThread(const hypha::trial::Bell& bell)
{
    std::thread([&bell] {
        EXPECT_TRUE(bell.ring());
    }).join();
}

}  // namespace

TEST(TrialSlice, ABellStepReadsTheInputAndSendsALoanWrittenInPlace)
{
    Slice slice;
    ASSERT_TRUE(slice.feed.publish(UInt32{42}));
    ringFromAnotherThread(slice.bell);

    bool       sawBell = false;
    size_t     slotBytes = 0;
    const auto steps = slice.node.run(
        [&](const hypha::trial::bridge::StepTime& time, hypha::trial::StepIo& io) {
            sawBell = time.at_bell;
            const auto sample = io.latest<UInt32>(slice.input);
            EXPECT_TRUE(sample && sample->has_value());
            const uint32_t value = sample && *sample ? (*sample)->data : 0;
            Image          head;
            head.header.frame_id = "camera";
            head.height = HEIGHT;
            head.width = WIDTH;
            head.encoding = "mono8";
            head.step = WIDTH;
            auto loan = io.loan<Image>(slice.output, std::move(head), PIXELS);
            EXPECT_TRUE(loan);
            if (!loan) {
                return false;
            }
            // The large field is written where it will be read: in the shared-memory slot.
            auto pixels = loan->data();
            slotBytes = pixels.size();
            for (size_t i = 0; i < pixels.size(); ++i) {
                pixels[i] = static_cast<std::byte>((value + i) & 0xFFU);
            }
            EXPECT_TRUE(loan->send(pixels.size()));
            return false;
        },
        STEP_LIMIT_NANOS
    );
    ASSERT_TRUE(steps) << steps.error().reason;
    EXPECT_EQ(*steps, 1U);
    EXPECT_TRUE(sawBell);
    EXPECT_EQ(slotBytes, PIXELS);

    ASSERT_TRUE(slice.peerReceives(1));
    const Image& image = slice.received.front();
    EXPECT_EQ(image.header.frame_id, "camera");
    EXPECT_EQ(image.width, WIDTH);
    ASSERT_EQ(image.data.size(), PIXELS);
    for (size_t i = 0; i < PIXELS; ++i) {
        ASSERT_EQ(image.data[i], static_cast<uint8_t>((42 + i) & 0xFFU)) << "pixel " << i;
    }
}

TEST(TrialSlice, ALoanDroppedUnsentSendsNothingAndAStepBeforeAnySampleSeesNone)
{
    Slice slice;
    ringFromAnotherThread(slice.bell);
    std::optional<bool> sampleSeen;
    auto                dropped = slice.node.run(
        [&](const hypha::trial::bridge::StepTime&, hypha::trial::StepIo& io) {
            const auto sample = io.latest<UInt32>(slice.input);
            sampleSeen = sample && sample->has_value();
            auto loan = io.loan<Image>(slice.output, Image{}, 16);
            EXPECT_TRUE(loan);
            return false;
        },
        STEP_LIMIT_NANOS
    );
    ASSERT_TRUE(dropped);
    EXPECT_EQ(sampleSeen, std::optional<bool>(false));
    EXPECT_FALSE(slice.peerReceives(1, 50)) << "a loan that is not sent is a message not sent";
}

TEST(TrialSlice, AStatusCarriesItsReasonAndAStaleLoanOrBellIsRefused)
{
    hypha::testing::Bus peer("trial_refusals_peer");
    hypha::trial::Node  node("trial_refusals");
    const auto          early = node.addBell();
    ASSERT_FALSE(early) << "no node yet";
    EXPECT_EQ(early.error().status, hypha::Status::InvalidState);
    ASSERT_TRUE(node.open());
    auto bell = node.addBell();
    ASSERT_TRUE(bell);
    EXPECT_FALSE(node.addBell()) << "a second bell";
    EXPECT_FALSE(node.addBell().error().reason.empty());
    ASSERT_TRUE(node.addOutput<Image>(testTopic("/refused_out"), 1U << 12U));
    ASSERT_TRUE(node.commit());
    EXPECT_EQ(hypha::trial::Bell{}.ring().error().status, hypha::Status::InvalidState);

    ASSERT_TRUE(bell->ring());
    std::optional<hypha::trial::Loan<Image>> escaped;
    const auto                               steps = node.run(
        [&](const hypha::trial::bridge::StepTime&, hypha::trial::StepIo& io) {
            auto loan = io.loan<Image>(0, Image{}, 64);
            EXPECT_TRUE(loan);
            EXPECT_FALSE(io.loan<Image>(7, Image{}, 64)) << "an output that is not bound";
            escaped.emplace(std::move(*loan));
            return false;
        },
        STEP_LIMIT_NANOS
    );
    ASSERT_TRUE(steps);
    ASSERT_TRUE(escaped.has_value());
    const auto late = escaped->send(64);
    ASSERT_FALSE(late) << "the step is over: its loan is gone";
    EXPECT_EQ(late.error().status, hypha::Status::InvalidState);
    escaped.reset();
}

TEST(TrialSlice, ARingAfterTheNodeIsGoneIsDisconnected)
{
    hypha::trial::Bell kept;
    {
        hypha::trial::Node node("trial_gone");
        ASSERT_TRUE(node.open());
        auto bell = node.addBell();
        ASSERT_TRUE(bell);
        ASSERT_TRUE(node.commit());
        kept = *bell;
        EXPECT_TRUE(kept.ring());
    }
    EXPECT_EQ(kept.ring().error().status, hypha::Status::Disconnected);
}
