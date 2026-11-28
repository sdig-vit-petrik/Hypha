// test-layer: unit
// The TF companion's buffer and its check, with no node and no bus: lookups, refusals and
// the history rules of tf::BufferCore, and transformRefusal() (#332, #342).

#include "hypha/tf/buffer_core.h"

#include <gtest/gtest.h>

#include <array>
#include <cmath>
#include <cstdint>
#include <limits>
#include <optional>
#include <stdexcept>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace {

constexpr int64_t SECOND = 1'000'000'000;
constexpr double  NaN = std::numeric_limits<double>::quiet_NaN();
constexpr double  INF = std::numeric_limits<double>::infinity();

/// One transform given to a buffer: child in parent at a stamp.
struct Sent
{
    std::string           parent;
    std::string           child;
    int64_t               nanos{0};
    std::array<double, 3> xyz{};
    bool                  isStatic{false};
    std::array<double, 4> xyzw{0.0, 0.0, 0.0, 1.0};
};

geometry_msgs::TransformStamped stamped(const Sent& sent)
{
    geometry_msgs::TransformStamped item{};
    item.header.frame_id = sent.parent;
    item.child_frame_id = sent.child;
    item.header.stamp.secs = static_cast<uint32_t>(sent.nanos / SECOND);
    item.header.stamp.nsecs = static_cast<uint32_t>(sent.nanos % SECOND);
    item.transform.translation.x = sent.xyz[0];
    item.transform.translation.y = sent.xyz[1];
    item.transform.translation.z = sent.xyz[2];
    item.transform.rotation.x = sent.xyzw[0];
    item.transform.rotation.y = sent.xyzw[1];
    item.transform.rotation.z = sent.xyzw[2];
    item.transform.rotation.w = sent.xyzw[3];
    return item;
}

hypha::tf::BufferCore
filled(const std::vector<Sent>& sent, hypha::Duration cache = hypha::tf::DEFAULT_CACHE)
{
    hypha::tf::BufferCore buffer{cache};
    for (const Sent& item : sent) {
        const hypha::tf::BufferCore::Insertion done = buffer.insert(stamped(item), item.isStatic);
        EXPECT_FALSE(done.refusal.has_value()) << *done.refusal;
    }
    return buffer;
}

/// One lookup and its answer: an error, or a translation and a stamp.
struct Query
{
    std::string                          target;
    std::string                          source;
    std::optional<int64_t>               at;  // the latest common time when empty
    std::optional<hypha::TransformError> error;
    std::array<double, 3>                xyz{};
    int64_t                              stamp{0};
};

void expectAnswers(const hypha::tf::BufferCore& buffer, const std::vector<Query>& queries)
{
    for (const Query& query : queries) {
        const std::string                   asked = query.target + " <- " + query.source;
        const hypha::tf::BufferCore::Lookup answer =
            buffer.lookup(query.target, query.source, query.at);
        if (query.error.has_value()) {
            ASSERT_FALSE(answer.has_value()) << asked;
            EXPECT_EQ(hypha::name(answer.error()), hypha::name(*query.error)) << asked;
            continue;
        }
        ASSERT_TRUE(answer.has_value()) << asked << ": " << hypha::name(answer.error());
        EXPECT_EQ(answer->header.frame_id, query.target) << asked;
        EXPECT_EQ(answer->child_frame_id, query.source) << asked;
        const geometry_msgs::Vector3& t = answer->transform.translation;
        EXPECT_NEAR(t.x, query.xyz[0], 1e-9) << asked;
        EXPECT_NEAR(t.y, query.xyz[1], 1e-9) << asked;
        EXPECT_NEAR(t.z, query.xyz[2], 1e-9) << asked;
        const hypha_msgs::RosTime& stamp = answer->header.stamp;
        EXPECT_EQ(static_cast<int64_t>(stamp.secs) * SECOND + stamp.nsecs, query.stamp) << asked;
    }
}

using hypha::TransformError;

}  // namespace

TEST(TfBufferCore, EveryLookupAnswersByTheRulesOfTheChain)
{
    const hypha::tf::BufferCore buffer = filled({
        {"world", "base", 0, {0.0, 0.0, 0.0}},
        {"world", "base", 10 * SECOND, {10.0, 0.0, 0.0}},
        {"base", "sensor", 0, {0.0, 1.0, 0.0}, true},
        {"map", "b", 0, {1.0, 0.0, 0.0}, true},
    });
    expectAnswers(
        buffer,
        {
            {"world", "sensor", 5 * SECOND, {}, {5.0, 1.0, 0.0}, 5 * SECOND},  // interpolated
            {"world", "base", 0, {}, {0.0, 0.0, 0.0}, 0},  // time 0 is a time like any other
            {"world", "sensor", {}, {}, {10.0, 1.0, 0.0}, 10 * SECOND},  // the latest common time
            {"base", "sensor", {}, {}, {0.0, 1.0, 0.0}, 0},  // an all-static chain holds at 0
            {"base", "sensor", 7 * SECOND, {}, {0.0, 1.0, 0.0}, 7 * SECOND},
            {"sensor", "world", 10 * SECOND, {}, {-10.0, -1.0, 0.0}, 10 * SECOND},  // inverted
            {"/world", "/base", 5 * SECOND, {}, {5.0, 0.0, 0.0}, 5 * SECOND},  // one '/' drops
            {"nowhere", "nowhere", SECOND, {}, {0.0, 0.0, 0.0}, SECOND},  // equal names
            {"world", "base", 11 * SECOND, TransformError::AfterBuffer},
            {"world", "base", -1, TransformError::BeforeBuffer},
            {"world", "b", {}, TransformError::NotConnected},
            {"sensor", "b", SECOND, TransformError::NotConnected},
            {"world", "nowhere", {}, TransformError::UnknownFrame},
            {"/nowhere", "base", SECOND, TransformError::UnknownFrame},
            {"", "base", {}, TransformError::InvalidFrame},
            {"world", "/", SECOND, TransformError::InvalidFrame},
        }
    );
}

TEST(TfBufferCore, TheCacheBoundsTheHistoryAndTheLatestTimeIsCommonToEveryHop)
{
    std::vector<Sent> everySecond;
    for (int64_t second = 0; second <= 5; ++second) {
        everySecond.push_back({"world", "base", second * SECOND});
    }
    expectAnswers(
        filled(everySecond, hypha::Duration::fromSeconds(1.0)),
        {
            {"world", "base", 3 * SECOND + SECOND / 2, TransformError::BeforeBuffer},
            {"world", "base", 4 * SECOND + SECOND / 2, {}, {}, 4 * SECOND + SECOND / 2},
        }
    );
    expectAnswers(
        filled({
            {"map", "odom", 4},
            {"map", "odom", 9},
            {"odom", "base", 3},
            {"odom", "base", 7},
            {"map", "x", SECOND},
            {"map", "x", 2 * SECOND},
            {"x", "y", 5 * SECOND},
            {"x", "y", 6 * SECOND},
        }),
        {
            {"map", "base", {}, {}, {}, 7},  // the oldest newest sample of the chain
            {"map", "y", {}, TransformError::BeforeBuffer},  // the hops share no time
        }
    );
    // Dynamic frames in two trees: the disconnection, not the time, is the answer.
    expectAnswers(
        filled({{"world", "a", SECOND}, {"map", "b", SECOND}}),
        {
            {"a", "b", 5 * SECOND, TransformError::NotConnected},
            {"a", "nowhere", 5 * SECOND, TransformError::UnknownFrame},
        }
    );
}

TEST(TfBufferCore, RotationsComposeAndInterpolateBySlerp)
{
    const double                half = std::sqrt(0.5);
    const hypha::tf::BufferCore buffer = filled({
        {"world", "base", 0},
        {"world", "base", 10 * SECOND, {}, false, {0.0, 0.0, half, half}},  // 90 degrees of yaw
        {"base", "arm", 0, {1.0, 0.0, 0.0}, true},
    });
    expectAnswers(buffer, {{"world", "arm", 10 * SECOND, {}, {0.0, 1.0, 0.0}, 10 * SECOND}});
    const hypha::tf::BufferCore::Lookup between = buffer.lookup("world", "base", 5 * SECOND);
    ASSERT_TRUE(between.has_value());
    const double eighth = std::acos(-1.0) / 8.0;  // 45 degrees of yaw, as a half angle
    EXPECT_NEAR(between->transform.rotation.z, std::sin(eighth), 1e-12);
    EXPECT_NEAR(between->transform.rotation.w, std::cos(eighth), 1e-12);
}

TEST(TfBufferCore, EachRefusedTransformIsLeftOutCountedAndNamed)
{
    struct Case
    {
        const char*       what;
        std::vector<Sent> before;
        Sent              refused;
        const char*       reason;
    };

    const std::vector<Case> cases{
        {"no unit quaternion",
         {},
         {"a", "b", 0, {}, false, {0.0, 0.0, 0.0, 2.0}},
         "'b' in 'a': transform rejected: rotation is not a unit quaternion (norm: 2)"},
        {"a NaN translation",
         {},
         {"map", "base", SECOND, {NaN, 0.0, 0.0}},
         "'base' in 'map': transform rejected: transform contains non-finite values"},
        {"an infinite rotation",
         {},
         {"map", "base", SECOND, {}, false, {0.0, 0.0, INF, 1.0}},
         "non-finite values"},
        {"an empty parent", {}, {"", "a", 0}, "'a' in '': invalid frame name ''"},
        {"a child of only '/'", {}, {"a", "/", 0}, "invalid frame name '/'"},
        {"a second parent",
         {{"a", "b", SECOND}},
         {"c", "b", SECOND},
         "the frame already has the parent 'a'"},
        {"its own parent", {}, {"a", "/a", 0}, "a frame cannot be its own parent"},
        {"a cycle",
         {{"a", "b", 0, {}, true}, {"b", "c", 0, {}, true}},
         {"c", "a", 0, {}, true},
         "would create a cycle"},
        {"static, then dynamic",
         {{"a", "b", 0, {}, true}},
         {"a", "b", SECOND},
         "cannot mix static and dynamic"},
        {"dynamic, then static",
         {{"a", "b", SECOND}},
         {"a", "b", 0, {}, true},
         "cannot mix static and dynamic"},
    };
    for (const Case& item : cases) {
        hypha::tf::BufferCore                  buffer = filled(item.before);
        const hypha::tf::BufferCore::Insertion done =
            buffer.insert(stamped(item.refused), item.refused.isStatic);
        ASSERT_TRUE(done.refusal.has_value()) << item.what;
        EXPECT_NE(done.refusal->find(item.reason), std::string::npos)
            << item.what << ": " << *done.refusal;
        EXPECT_EQ(buffer.refused(), 1U) << item.what;
    }
    geometry_msgs::TransformStamped noTime = stamped({"world", "bad", SECOND});
    noTime.header.stamp.nsecs = 1'000'000'000;
    hypha::tf::BufferCore buffer{};
    EXPECT_EQ(
        buffer.insert(noTime, false).refusal, "'bad' in 'world': invalid stamp 1.1000000000 s"
    );
    EXPECT_FALSE(buffer.insert(noTime, true).refusal.has_value()) << "a static stamp is not read";
}

TEST(TfBufferCore, ALookupThatFailsOnARefusedFrameAnswersRefusedUntilItIsAcceptedAgain)
{
    hypha::tf::BufferCore buffer = filled({
        {"map", "base", SECOND, {1.0, 0.0, 0.0}},
        {"base", "lidar", SECOND, {0.5, 0.0, 0.0}},
        {"base", "lidar", 3 * SECOND, {0.5, 0.0, 0.0}},
    });
    ASSERT_TRUE(
        buffer.insert(stamped({"map", "base", 2 * SECOND, {NaN, 0.0, 0.0}}), false).refusal
    );
    ASSERT_TRUE(
        buffer.insert(stamped({"map", "gnss", 2 * SECOND, {NaN, 0.0, 0.0}}), false).refusal
    );
    EXPECT_EQ(buffer.refused(), 2U);
    expectAnswers(
        buffer,
        {
            {"map", "base", SECOND, {}, {1.0, 0.0, 0.0}, SECOND},  // the good sample still answers
            {"map", "base", 2 * SECOND, TransformError::Refused},  // after it: broken, not late
            {"map", "lidar", 2 * SECOND, TransformError::Refused},  // a refused frame on the chain
            {"map", "gnss", {}, TransformError::Refused},  // never accepted
            {"map", "nowhere", {}, TransformError::UnknownFrame},
        }
    );
    ASSERT_FALSE(
        buffer.insert(stamped({"map", "base", 3 * SECOND, {1.0, 0.0, 0.0}}), false).refusal
    );
    expectAnswers(
        buffer,
        {
            {"map", "lidar", 2 * SECOND, {}, {1.5, 0.0, 0.0}, 2 * SECOND},
            {"map", "lidar", 9 * SECOND, TransformError::AfterBuffer},
        }
    );
}

TEST(TfBufferCore, ATransformMoreThanTheCacheBehindItsFrameStartsANewHistory)
{
    hypha::tf::BufferCore buffer{};
    ASSERT_FALSE(buffer.insert(stamped({"map", "base", 100 * SECOND, {1.0, 0.0, 0.0}}), false)
                     .droppedNewestNanos);
    ASSERT_FALSE(buffer.insert(stamped({"base", "lidar", 0, {0.0, 0.0, 1.0}, true}), true).refusal);
    EXPECT_FALSE(
        buffer.insert(stamped({"map", "base", 95 * SECOND, {9.0, 0.0, 0.0}}), false)
            .droppedNewestNanos
    ) << "within the cache the history stays";
    expectAnswers(buffer, {{"map", "base", {}, {}, {1.0, 0.0, 0.0}, 100 * SECOND}});

    // The host clock stepped back 30 s, more than the 10 s cache.
    hypha::tf::IngestReport report{};
    tf2_msgs::TFMessage     back{};
    back.transforms = {
        stamped({"map", "base", 70 * SECOND, {3.0, 0.0, 0.0}}),
        stamped({"map", "base", 71 * SECOND, {3.0, 0.0, 0.0}})
    };
    buffer.ingest(back, false, report);
    ASSERT_EQ(report.restarted.size(), 1U) << "one line per frame";
    EXPECT_EQ(
        report.restarted.front(),
        "'base' in 'map' is stamped 30.000 s before its newest transform, more than the 10.000 s "
        "buffer: its older transforms are dropped"
    );
    expectAnswers(buffer, {{"map", "lidar", 70 * SECOND, {}, {3.0, 0.0, 1.0}, 70 * SECOND}});
    expectAnswers(buffer, {{"map", "base", {}, {}, {3.0, 0.0, 0.0}, 71 * SECOND}});
}

TEST(TfBufferCore, AClearForgetsTheDynamicTransformsAndKeepsTheStaticOnes)
{
    hypha::tf::BufferCore buffer = filled({
        {"map", "base", 100 * SECOND, {1.0, 0.0, 0.0}},
        {"base", "lidar", 0, {0.0, 0.0, 1.0}, true},
    });
    EXPECT_EQ(buffer.clearDynamic(), 1U);
    expectAnswers(
        buffer,
        {
            {"map", "base", {}, TransformError::UnknownFrame},
            {"base", "lidar", {}, {}, {0.0, 0.0, 1.0}, 0},
        }
    );
    // An earlier stamp is a new history, not one more than the cache behind.
    EXPECT_FALSE(buffer.insert(stamped({"map", "base", 50 * SECOND, {2.0, 0.0, 0.0}}), false)
                     .droppedNewestNanos);
    expectAnswers(buffer, {{"map", "lidar", {}, {}, {2.0, 0.0, 1.0}, 50 * SECOND}});
}

TEST(TfBufferCore, ACacheThatIsNotPositiveIsRefusedAndAStampPastARosTimeThrows)
{
    EXPECT_THROW(
        static_cast<void>(hypha::tf::BufferCore{hypha::Duration::fromNanos(0)}),
        std::invalid_argument
    );
    EXPECT_THROW(
        static_cast<void>(hypha::tf::BufferCore{hypha::Duration::fromMillis(-5)}),
        std::invalid_argument
    );
    const hypha::tf::BufferCore buffer = filled({{"base", "camera", 0, {0.1, 0.0, 0.0}, true}});
    EXPECT_THROW(
        static_cast<void>(buffer.lookup("base", "camera", 5'000'000'000 * SECOND)),
        std::out_of_range
    );
}

TEST(TransformRefusal, TheCheckOfEverySenderAndBuffer)
{
    struct Case
    {
        const char*                what;
        Sent                       sent;
        bool                       isStatic;
        std::optional<uint32_t>    nsecs;  // replaces the stamp's
        std::optional<std::string> reason;  // nothing: it passes
    };

    const std::vector<Case> cases{
        {"a valid dynamic transform", {"map", "base", SECOND}, false, {}, {}},
        {"a valid static transform", {"map", "base", 0}, true, {}, {}},
        {"a NaN translation",
         {"map", "base", SECOND, {NaN, 0.0, 0.0}},
         false,
         {},
         "'base' in 'map': transform rejected: transform contains non-finite values"},
        {"a NaN rotation",
         {"map", "base", SECOND, {}, false, {NaN, 0.0, 0.0, 1.0}},
         true,
         {},
         "'base' in 'map': transform rejected: transform contains non-finite values"},
        {"no unit quaternion",
         {"map", "base", SECOND, {}, false, {0.0, 0.0, 0.0, 0.0}},
         false,
         {},
         "'base' in 'map': transform rejected: rotation is not a unit quaternion (norm: 0)"},
        {"within the tolerance",
         {"map", "base", SECOND, {}, false, {0.0, 0.0, 0.0, 1.0 + 5e-7}},
         false,
         {},
         {}},
        {"a stamp that is no time",
         {"map", "base", SECOND},
         false,
         1'000'000'000U,
         "'base' in 'map': invalid stamp 1.1000000000 s"},
        {"a static stamp, not read", {"map", "base", SECOND}, true, 1'000'000'000U, {}},
        {"an empty parent", {"", "base", SECOND}, false, {}, "'base' in '': invalid frame name ''"},
        {"an empty child", {"map", "", SECOND}, true, {}, "'' in 'map': invalid frame name ''"},
        {"a parent of only '/'",
         {"/", "base", SECOND},
         false,
         {},
         "'base' in '/': invalid frame name '/'"},
    };
    for (const Case& item : cases) {
        geometry_msgs::TransformStamped transform = stamped(item.sent);
        if (item.nsecs.has_value()) {
            transform.header.stamp.nsecs = *item.nsecs;
        }
        EXPECT_EQ(hypha::transformRefusal(transform, item.isStatic), item.reason) << item.what;
        // The buffer refuses what the check refuses, for the same reason.
        hypha::tf::BufferCore buffer{};
        EXPECT_EQ(buffer.insert(transform, item.isStatic).refusal, item.reason) << item.what;
    }
}

TEST(TfTransformError, EveryErrorHasItsName)
{
    const std::vector<std::pair<TransformError, std::string_view>> names{
        {TransformError::InvalidFrame, "InvalidFrame"},
        {TransformError::UnknownFrame, "UnknownFrame"},
        {TransformError::NotConnected, "NotConnected"},
        {TransformError::BeforeBuffer, "BeforeBuffer"},
        {TransformError::AfterBuffer, "AfterBuffer"},
        {TransformError::Refused, "Refused"},
        {static_cast<TransformError>(99), "Unknown"},
    };
    for (const auto& [error, text] : names) {
        EXPECT_EQ(hypha::name(error), text);
    }
    static_assert(hypha::name(TransformError::AfterBuffer) == "AfterBuffer");
}
