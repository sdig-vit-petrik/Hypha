// What a worker thread of an ApplicationNode has to end at the node's stop (#263): a sleep
// that returns early and says so. The worker sleeps for ten seconds;
// every test here must be over within a few.

#include "hypha/hypha.h"
#include "hypha/worker.h"

#include <gtest/gtest.h>

#include <atomic>
#include <chrono>
#include <cstdint>
#include <stdexcept>
#include <stop_token>
#include <string>
#include <thread>
#include <utility>

namespace {

using Clock = std::chrono::steady_clock;
using std::chrono::milliseconds;
using std::chrono::seconds;

/// The time from @p start until now, in milliseconds.
int64_t elapsedMillis(Clock::time_point start)
{
    return std::chrono::duration_cast<milliseconds>(Clock::now() - start).count();
}

/// The longest a stop may take to reach a worker, on a loaded machine.
constexpr int64_t kStopBoundMillis = 1500;

/// Runs @p runner as a process would, on the monotonic clock, with no parameter file.
int runWithoutArguments(int (*runner)(int, char**, std::string))
{
    EXPECT_TRUE(hypha::disableSimTime());
    char  program[] = "prog";
    char* argv[] = {program, nullptr};
    return runner(1, argv, "worker_stop_app");
}

/// Joins its thread at destruction, before the application's other members go.
class Worker
{
  public:
    Worker() = default;
    Worker(const Worker&) = delete;
    Worker& operator=(const Worker&) = delete;

    ~Worker()
    {
        if (this->thread_.joinable()) {
            this->thread_.join();
        }
    }

    void start(std::thread&& thread)
    {
        this->thread_ = std::move(thread);
    }

  private:
    std::thread thread_;
};

/// Asks the node to stop from a thread, after a delay.
struct StopAfter
{
    milliseconds delay;

    void operator()() const
    {
        std::this_thread::sleep_for(this->delay);
        hypha::requestStop();
    }
};

/// The result of the one worker of a test application. Reset by each test.
struct WorkerResult
{
    std::atomic<bool>    started{false};
    std::atomic<bool>    slept{true};
    std::atomic<int64_t> sleepMillis{-1};

    void reset()
    {
        this->started = false;
        this->slept = true;
        this->sleepMillis = -1;
    }
};

WorkerResult gResult;

/// A worker that sleeps ten seconds on the node's stop; the node is stopped from outside.
class SleepingWorkerApp final : public hypha::ApplicationNode
{
  public:
    void started(hypha::Node&) override
    {
        this->worker_.start(std::thread(Sleep{this->stopToken()}));
        this->stopper_.start(std::thread(StopAfter{milliseconds(300)}));
    }

  private:
    struct Sleep
    {
        std::stop_token stop;

        void operator()() const
        {
            const Clock::time_point start = Clock::now();
            gResult.started = true;
            gResult.slept = hypha::sleepFor(this->stop, seconds(10));
            gResult.sleepMillis = elapsedMillis(start);
        }
    };

    Worker worker_;
    Worker stopper_;
};

/// Starts a sleeping worker in setup(), then refuses start-up: nothing stops the node
/// but the failure, and the destructor joins the worker.
class SetupFailsAfterWorkerApp final : public hypha::ApplicationNode
{
  public:
    void setup(hypha::Node&) override
    {
        this->worker_.start(std::thread(Sleep{this->stopToken()}));
        throw std::runtime_error("setup refused");
    }

  private:
    struct Sleep
    {
        std::stop_token stop;

        void operator()() const
        {
            gResult.started = true;
            gResult.slept = hypha::sleepFor(this->stop, seconds(10));
        }
    };

    Worker worker_;
};

/// A worker that fails the run itself, then sleeps: the failure is the stop.
class FailingWorkerApp final : public hypha::ApplicationNode
{
  public:
    void started(hypha::Node&) override
    {
        this->worker_.start(std::thread(Fail{this, this->stopToken()}));
    }

  private:
    struct Fail
    {
        FailingWorkerApp* app;
        std::stop_token   stop;

        void operator()() const
        {
            this->app->failRun("the device is gone");
            gResult.slept = hypha::sleepFor(this->stop, seconds(10));
        }
    };

    Worker worker_;
};

}  // namespace

TEST(WorkerStop, ASleepOfTenSecondsEndsWhenTheNodeIsStopped)
{
    gResult.reset();
    const Clock::time_point start = Clock::now();
    const int               exitCode = runWithoutArguments(&hypha::runNode<SleepingWorkerApp>);
    EXPECT_EQ(exitCode, hypha::kExitClean);
    EXPECT_LT(elapsedMillis(start), kStopBoundMillis);
    EXPECT_TRUE(gResult.started);
    EXPECT_FALSE(gResult.slept) << "the sleep must say that the stop ended it";
    EXPECT_LT(gResult.sleepMillis, kStopBoundMillis);
    EXPECT_GE(gResult.sleepMillis, 250) << "the sleep ended before the stop was requested";
}

TEST(WorkerStop, AFailedStartUpStopsTheWorkerBeforeTheApplicationIsDestroyed)
{
    gResult.reset();
    const Clock::time_point start = Clock::now();
    const int exitCode = runWithoutArguments(&hypha::runNode<SetupFailsAfterWorkerApp>);
    EXPECT_NE(exitCode, hypha::kExitClean);
    EXPECT_LT(elapsedMillis(start), kStopBoundMillis);
    EXPECT_FALSE(gResult.slept);
}

TEST(WorkerStop, AFailRunFromTheWorkerEndsItsSleep)
{
    gResult.reset();
    const Clock::time_point start = Clock::now();
    const int               exitCode = runWithoutArguments(&hypha::runNode<FailingWorkerApp>);
    EXPECT_EQ(exitCode, hypha::kExitRuntime);
    EXPECT_LT(elapsedMillis(start), kStopBoundMillis);
    EXPECT_FALSE(gResult.slept);
}

TEST(WorkerStop, ASleepOnAStopThatCameBeforeReturnsAtOnce)
{
    std::stop_source source;
    source.request_stop();
    const Clock::time_point start = Clock::now();
    EXPECT_FALSE(hypha::sleepFor(source.get_token(), seconds(10)));
    EXPECT_FALSE(hypha::sleepFor(source.get_token(), hypha::Duration::fromSeconds(10.0)));
    EXPECT_FALSE(hypha::sleepUntil(source.get_token(), Clock::now() + seconds(10)));
    EXPECT_LT(elapsedMillis(start), 200);
}

TEST(WorkerStop, ASleepThatIsNotStoppedSleepsTheWholeTimeAndSaysSo)
{
    std::stop_source        source;
    const Clock::time_point start = Clock::now();
    EXPECT_TRUE(hypha::sleepFor(source.get_token(), milliseconds(120)));
    EXPECT_GE(elapsedMillis(start), 119);
    EXPECT_TRUE(hypha::sleepFor(source.get_token(), hypha::Duration::fromMillis(30)));
    EXPECT_TRUE(hypha::sleepUntil(source.get_token(), Clock::now() + milliseconds(30)));
    // A span that is not positive is over at once and is no stop.
    EXPECT_TRUE(hypha::sleepFor(source.get_token(), milliseconds(0)));
    EXPECT_TRUE(hypha::sleepFor(source.get_token(), milliseconds(-5)));
}

TEST(WorkerStop, ASleepIsEndedByAStopRequestedFromAnotherThread)
{
    std::stop_source        source;
    std::thread             stopper([&source] {
        std::this_thread::sleep_for(milliseconds(100));
        source.request_stop();
    });
    const Clock::time_point start = Clock::now();
    EXPECT_FALSE(hypha::sleepFor(source.get_token(), seconds(10)));
    EXPECT_LT(elapsedMillis(start), kStopBoundMillis);
    stopper.join();
}

TEST(WorkerStop, ASleepOfAnEndlessSpanIsRefusedByNothingAndEndsAtTheStop)
{
    std::stop_source source;
    std::thread      stopper([&source] {
        std::this_thread::sleep_for(milliseconds(50));
        source.request_stop();
    });
    EXPECT_FALSE(hypha::sleepFor(source.get_token(), hypha::Duration::fromNanos(INT64_MAX)));
    EXPECT_FALSE(hypha::sleepFor(source.get_token(), std::chrono::hours(1000000)));
    stopper.join();
}
