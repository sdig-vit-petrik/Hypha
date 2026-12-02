// CycleTimer: a second rate inside a step, polled with the step's time. The unit tests
// need no node; the StepHarness tests step a CycleNode at chosen times; the bus tests
// start one, under simulated time (two runs, two ways of moving the clock, one tick
// sequence) and on host time.

#include "hypha/cycle_node.h"
#include "hypha/cycle_timer.h"
#include "hypha/hypha.h"
#include "hypha/testing.h"

#include "test_types.h"

#include <gtest/gtest.h>
#include <std_msgs/Float64.h>

#include <chrono>
#include <cstdint>
#include <optional>
#include <random>
#include <stdexcept>
#include <string>
#include <utility>
#include <vector>

using hypha::CycleTimer;
using hypha::Duration;
using hypha::Time;
using namespace hypha::literals;

namespace {

hypha::CycleTime at(int64_t millis)
{
    return hypha::CycleTime{.now = Time::fromNanos(millis * 1'000'000)};
}

int64_t millisOf(Time time)
{
    return time.nanos() / 1'000'000;
}

using Millis = std::vector<int64_t>;

}  // namespace

TEST(CycleTimer, TheFirstPollAnchorsTheGridAndGivesNoTick)
{
    CycleTimer timer{10_ms};

    EXPECT_FALSE(timer.poll(at(1000)));
    EXPECT_FALSE(timer.poll(at(1009)));
    const CycleTimer::Tick tick = timer.poll(at(1010));
    EXPECT_EQ(tick.periods, 1U) << "a step exactly at the instant ticks";
}

TEST(CycleTimer, ATenHertzTimerInAHundredHertzCycleTicksOnEveryTenthStep)
{
    CycleTimer timer{hypha::Hz(10.0)};
    Millis     ticked;
    for (int64_t t = 0; t <= 1000; t += 10) {
        const CycleTimer::Tick tick = timer.poll(at(t));
        if (tick) {
            ASSERT_EQ(tick.periods, 1U);
            ticked.push_back(t);
        }
    }
    EXPECT_EQ(ticked, (Millis{100, 200, 300, 400, 500, 600, 700, 800, 900, 1000}));
}

TEST(CycleTimer, ALongStepCountsItsMissedPeriodsAndTheGridDoesNotDrift)
{
    CycleTimer timer{100_ms};
    static_cast<void>(timer.poll(at(0)));
    EXPECT_EQ(timer.poll(at(100)).periods, 1U);

    // A step that took 350 ms: the next poll is at 460 ms.
    const CycleTimer::Tick late = timer.poll(at(460));
    EXPECT_EQ(late.periods, 3U) << "200, 300 and 400";

    EXPECT_FALSE(timer.poll(at(490)));
    const CycleTimer::Tick onGrid = timer.poll(at(500));
    EXPECT_EQ(onGrid.periods, 1U) << "still on multiples of 100";
}

TEST(CycleTimer, AnEarlyStepFindsNoneAndTheNextOneBoth)
{
    CycleTimer timer{10_ms};
    static_cast<void>(timer.poll(at(0)));
    EXPECT_EQ(timer.poll(at(10)).periods, 1U);
    EXPECT_FALSE(timer.poll(at(19)));
    EXPECT_EQ(timer.poll(at(30)).periods, 2U);
}

TEST(CycleTimer, APeriodThatTheStepDoesNotDivideTicksInTheFirstStepAtOrAfterEachInstant)
{
    CycleTimer timer{100_ms};
    static_cast<void>(timer.poll(at(0)));
    Millis steps;
    for (int64_t t = 30; t <= 600; t += 30) {
        if (timer.poll(at(t))) {
            steps.push_back(t);
        }
    }
    EXPECT_EQ(steps, (Millis{120, 210, 300, 420, 510, 600}));
}

TEST(CycleTimer, TimeGoingBackAnchorsTheGridAtTheNewTime)
{
    CycleTimer timer{10_ms};
    static_cast<void>(timer.poll(at(1000)));
    EXPECT_TRUE(timer.poll(at(1010)));

    // A backward step of the host wall clock: no tick, no burst, no freeze.
    EXPECT_FALSE(timer.poll(at(500)));
    EXPECT_FALSE(timer.poll(at(509)));
    EXPECT_EQ(timer.poll(at(510)).periods, 1U);
}

TEST(CycleTimer, APeriodOfNothingIsRefused)
{
    EXPECT_THROW(CycleTimer(Duration::fromNanos(0)), std::invalid_argument);
    EXPECT_THROW(CycleTimer(Duration::fromNanos(-1)), std::invalid_argument);
    EXPECT_THROW(CycleTimer(hypha::Hz(0.0)), std::invalid_argument);
    EXPECT_THROW(CycleTimer(hypha::Hz(-5.0)), std::invalid_argument);
}

// ---- The MRS port's Ticker, step by step ----

namespace {

/// The Ticker of the playground's MRS tracker port, as it is written there: a grid anchored
/// at the first poll, the count of instants in (previous poll, now], none on the first call.
class MrsTicker
{
  public:
    explicit MrsTicker(Duration every) : period(every)
    {
    }

    uint32_t poll(Time now)
    {
        if (!this->due) {
            this->due = now + this->period;
            return 0;
        }
        uint32_t ticks = 0;
        while (now >= *this->due) {
            this->due = *this->due + this->period;
            ++ticks;
        }
        return ticks;
    }

  private:
    Duration            period;
    std::optional<Time> due;
};

}  // namespace

TEST(CycleTimer, CountsThePeriodsOfTheMrsTickerAtEveryStep)
{
    // A jittered 100 Hz step with long stalls and early steps, from an odd start: the
    // timer's periods equal the Ticker's count at every one of 100000 steps.
    for (const Duration period : {10_ms, 100_ms, Duration::fromNanos(3'333'333)}) {
        std::mt19937_64                        random{42};
        std::uniform_int_distribution<int64_t> jitter{0, 20'000'000};
        std::uniform_int_distribution<int>     stall{0, 999};
        MrsTicker                              ticker{period};
        CycleTimer                             timer{period};
        int64_t                                nanos = 1'234'567'891;
        uint64_t                               periods = 0;
        for (int index = 0; index < 100'000; ++index) {
            nanos += jitter(random) + (stall(random) == 0 ? 750'000'000 : 0);
            const hypha::CycleTime time{.now = Time::fromNanos(nanos)};
            const uint32_t         expected = ticker.poll(time.now);
            const CycleTimer::Tick tick = timer.poll(time);
            ASSERT_EQ(tick.periods, expected) << "step " << index << " at " << nanos;
            periods += tick.periods;
        }
        EXPECT_GT(periods, 0U);
    }
}

// ---- StepHarness: the timer in a step, before the inputs are read ----

namespace {

/// A 100 Hz control loop with a 10 Hz status timer.
class Controller final : public hypha::CycleNode
{
  public:
    using Record = std::pair<int64_t, uint64_t>;  // (step in ms, periods)

    hypha::Latest<std_msgs::Float64> reference{*this, "reference"};
    hypha::Output<std_msgs::Float64> command{*this, "command"};

    hypha::CycleTimer   status{hypha::Hz(10.0)};
    std::vector<Record> statusTicks;
    double              integrated{0.0};

    void step(const hypha::CycleTime& time) override
    {
        if (const hypha::CycleTimer::Tick tick = this->status.poll(time)) {
            this->statusTicks.emplace_back(millisOf(time.now), tick.periods);
            this->integrated += static_cast<double>(tick.periods);
        }
        if (this->reference.usable()) {
            this->command.send({.data = this->reference->data + this->integrated});
        }
    }
};

struct ControllerRun
{
    std::vector<Controller::Record> status;
    std::vector<double>             sent;
};

/// A 100 Hz step from 0 to 1 s with one step 350 ms late.
ControllerRun runController()
{
    Controller                  controller;
    hypha::testing::StepHarness harness{controller};
    harness.set(controller.reference, std_msgs::Float64{.data = 100.0});
    ControllerRun run;
    int64_t       t = 0;
    while (t <= 1000) {
        harness.step(controller, at(t));
        for (const std_msgs::Float64& sent : harness.sent(controller.command)) {
            run.sent.push_back(sent.data);
        }
        t += (t == 410) ? 350 : 10;  // the step at 410 ms took 350 ms
    }
    run.status = controller.statusTicks;
    return run;
}

}  // namespace

TEST(CycleTimerStepHarness, TheTimerTicksOnItsGridAndCountsTheLongStep)
{
    const ControllerRun run = runController();
    using R = Controller::Record;
    EXPECT_EQ(
        run.status,
        (std::vector<R>{
            {100, 1},
            {200, 1},
            {300, 1},
            {400, 1},
            {760, 3},  // 500, 600, 700: two periods missed by the long step
            {800, 1},
            {900, 1},
            {1000, 1},
        })
    );
    ASSERT_FALSE(run.sent.empty());
    EXPECT_DOUBLE_EQ(run.sent.back(), 110.0) << "the step at 1000 ms sends after its tick";
}

TEST(CycleTimerStepHarness, TwoRunsAreEqual)
{
    const ControllerRun first = runController();
    const ControllerRun second = runController();
    EXPECT_EQ(first.status, second.status);
    EXPECT_EQ(first.sent, second.sent);
}

// ---- On the bus ----

namespace {

/// A 30 Hz rate cycle with a 10 Hz timer: periods that do not divide.
class Divider final : public hypha::CycleNode
{
  public:
    hypha::CycleTimer                        timer{hypha::Hz(10.0)};
    std::vector<std::pair<int64_t, int64_t>> ticks;  // (step time, newest instant passed)
    uint64_t                                 periods{0};
    std::optional<Time>                      first;
    std::optional<Time>                      last;

    void setup(hypha::Node&) override
    {
        this->setRate(hypha::Hz(30.0));
    }

    void step(const hypha::CycleTime& time) override
    {
        // The first poll anchors the grid at the first step and gives no tick.
        if (const hypha::CycleTimer::Tick tick = this->timer.poll(time)) {
            this->periods += tick.periods;
            const int64_t instant =
                this->first->nanos() + static_cast<int64_t>(this->periods) * 100'000'000;
            this->ticks.emplace_back(time.now.nanos(), instant);
        }
        if (!this->first) {
            this->first = time.now;
        }
        this->last = time.now;
    }
};

class CycleTimerBus : public ::testing::Test
{
  protected:
    void TearDown() override
    {
        static_cast<void>(hypha::disableSimTime());
    }
};

/// One run under simulated time from 1 s: the clock moves by @p step until @p until.
std::vector<std::pair<int64_t, int64_t>> simulatedRun(Duration step, Duration until)
{
    EXPECT_TRUE(hypha::enableSimTime(Time::fromNanos(1'000'000'000)));
    std::vector<std::pair<int64_t, int64_t>> ticks;
    {
        hypha::Node node("cycle_timer_sim_" + std::to_string(step.nanos()));
        Divider     divider;
        divider.setup(node);
        EXPECT_TRUE(divider.start(node).has_value());
        Duration moved{};
        while (moved < until) {
            hypha_test::advance(step);
            moved += step;
            EXPECT_TRUE(node.runFor(1_ms).ok());
        }
        for (int turn = 0; turn < 20; ++turn) {
            EXPECT_TRUE(node.runFor(1_ms).ok());
        }
        ticks = divider.ticks;
    }
    EXPECT_TRUE(hypha::disableSimTime());
    return ticks;
}

}  // namespace

TEST_F(CycleTimerBus, TwoSimulatedRunsGiveTheSameTicksHoweverTheClockMoves)
{
    const auto   fine = simulatedRun(10_ms, 3_s);
    const auto   coarse = simulatedRun(370_ms, 3_s);  // 11 cycle periods in one jump
    const size_t common = std::min(fine.size(), coarse.size());
    ASSERT_GE(common, 25U);
    for (size_t index = 0; index < common; ++index) {
        ASSERT_EQ(fine[index], coarse[index]) << "tick " << index;
    }
    // A replayed step runs each deadline, so every tick is one period after the previous
    // and runs in the first step at or after its instant.
    for (size_t index = 1; index < common; ++index) {
        EXPECT_EQ(fine[index].second - fine[index - 1].second, 100'000'000);
        EXPECT_GE(fine[index].first, fine[index].second);
        EXPECT_LT(fine[index].first - fine[index].second, 33'333'334);
    }
}

TEST_F(CycleTimerBus, OnHostTimeEveryPeriodOfTheGridIsCounted)
{
    hypha::Node node("cycle_timer_host");
    Divider     divider;
    divider.setup(node);
    ASSERT_TRUE(divider.start(node).has_value());
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(30);
    while (divider.ticks.size() < 5 && std::chrono::steady_clock::now() < deadline) {
        ASSERT_TRUE(node.runFor(50_ms).ok());
    }
    ASSERT_GE(divider.ticks.size(), 5U);
    ASSERT_TRUE(divider.first.has_value());
    for (const auto& [stepAt, instant] : divider.ticks) {
        EXPECT_GE(stepAt, instant) << "a tick runs at or after its instant";
        EXPECT_LT(stepAt - instant, 100'000'000) << "the newest instant passed is counted";
    }
    // Every instant of the grid up to the last step is in a tick's count.
    const int64_t span = divider.last->nanos() - divider.first->nanos();
    EXPECT_EQ(static_cast<int64_t>(divider.periods), span / 100'000'000);
}
