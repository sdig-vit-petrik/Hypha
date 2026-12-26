#include "hypha/cycle_node.h"
#include "hypha/hypha.h"
#include "hypha/testing.h"

#include "test_types.h"

#include <gtest/gtest.h>

#include <atomic>
#include <chrono>
#include <condition_variable>
#include <filesystem>
#include <fstream>
#include <mutex>
#include <stdexcept>
#include <string>
#include <thread>
#include <tuple>

namespace {

int runNodeStepParameter = -1;

/// The name in the node's own `~/state` while runNode runs.
std::string runNodeSnapshot;

/// Each firing advances the test clock, so the periodic timer stays due. Only a
/// firing after 200 ms of host time requests the stop. The stop then lands in
/// run(), after runNode's one-millisecond executor turn.
struct StopRun
{
    std::chrono::steady_clock::time_point started;

    void operator()() const
    {
        runNodeSnapshot = hypha_test::stateNow().node;
        const auto elapsed = std::chrono::steady_clock::now() - this->started;
        if (elapsed >= std::chrono::milliseconds(200)) {
            hypha::requestStop();
            return;
        }
        hypha_test::advance(hypha::Duration::fromMillis(2));
    }
};

class RunNodeApp final : public hypha::CycleNode
{
  public:
    void setup(hypha::Node& node) override
    {
        runNodeStepParameter = hypha::config().optional<int>("count", -1);
        this->setRate(hypha::Hz(100.0));
        this->stop_ =
            node.timer(hypha::Duration::fromMillis(1), StopRun{std::chrono::steady_clock::now()});
        hypha_test::advance(hypha::Duration::fromMillis(2));
    }

    hypha::State step(const hypha::CycleTime&) override
    {
        return hypha::ready();
    }

  private:
    hypha::Timer stop_;
};

}  // namespace

class RunNodeTest : public ::testing::Test
{
  protected:
    void SetUp() override
    {
        this->path = std::filesystem::temp_directory_path() / "hypha_cycle_node_run.toml";
        std::ofstream output(this->path);
        output << "count=7\n";
        output.close();
        ASSERT_TRUE(hypha::enableSimTime(hypha::Time::fromNanos(1000000000)));
        runNodeStepParameter = -1;
    }

    void TearDown() override
    {
        std::filesystem::remove(this->path);
    }

    std::filesystem::path path;
};

TEST_F(RunNodeTest, RunNodeReportsTheNodeStateWhileItRuns)
{
    char        first[] = "prog";
    std::string file = this->path.string();
    char*       argv[] = {first, file.data(), nullptr};
    runNodeSnapshot.clear();
    const int exitCode = hypha::runNode<RunNodeApp>(2, argv, "run_node_snapshot");
    EXPECT_EQ(exitCode, 0);
    EXPECT_EQ(runNodeStepParameter, 7) << "runNode passes the parameter file";
    EXPECT_EQ(runNodeSnapshot, "run_node_snapshot");
}

/// A timer callback takes about 2 ms and asks for a stop. Its timer is due before
/// runNode's 1 ms executor turn, so the callback runs inside the turn.
struct BusyStop
{
    void operator()() const
    {
        const auto begin = std::chrono::steady_clock::now();
        while (std::chrono::steady_clock::now() - begin < std::chrono::milliseconds(2)) {
            std::this_thread::yield();
        }
        hypha::requestStop();
    }
};

class StopInExecutorTurn final : public hypha::CycleNode
{
  public:
    void setup(hypha::Node& node) override
    {
        std::ignore = hypha::config().optional<int>("count", -1);
        this->setRate(hypha::Hz(100.0));
        this->stop_ = node.timer(hypha::Duration::fromMillis(1), BusyStop{});
        hypha_test::advance(hypha::Duration::fromMillis(2));
    }

    hypha::State step(const hypha::CycleTime&) override
    {
        return hypha::ready();
    }

  private:
    hypha::Timer stop_;
};

/// Bounds a runNode call that runs on the test's own thread. Node creation needs
/// the main-thread stack (node creation recurses deeply under ASan).
/// The watchdog thread only requests the stop; it never runs hypha calls otherwise.
class RunWatchdog
{
  public:
    explicit RunWatchdog(std::chrono::seconds bound)
        : bound_(bound), thread_(&RunWatchdog::watch, this)
    {
    }

    RunWatchdog(const RunWatchdog&) = delete;
    RunWatchdog& operator=(const RunWatchdog&) = delete;

    ~RunWatchdog()
    {
        this->finish();
    }

    /// Call it after the run returns.
    void finish()
    {
        {
            const std::lock_guard<std::mutex> lock(this->mutex_);
            this->finished_ = true;
        }
        this->wake_.notify_all();
        if (this->thread_.joinable()) {
            this->thread_.join();
        }
    }

    bool timedOut() const
    {
        return this->timedOut_.load();
    }

  private:
    void watch()
    {
        std::unique_lock<std::mutex> lock(this->mutex_);
        const bool finishedInTime = this->wake_.wait_for(lock, this->bound_, [this]() {
            return this->finished_;
        });
        if (!finishedInTime) {
            this->timedOut_.store(true);
            hypha::requestStop();
        }
    }

    std::chrono::seconds    bound_;
    std::mutex              mutex_;
    std::condition_variable wake_;
    bool                    finished_{false};
    std::atomic<bool>       timedOut_{false};
    std::thread             thread_;
};

TEST_F(RunNodeTest, RunNodeReturnsZeroWhenAStopEndsTheExecutorTurn)
{
    char        first[] = "prog";
    std::string file = this->path.string();
    char*       argv[] = {first, file.data(), nullptr};
    RunWatchdog watchdog(std::chrono::seconds(10));
    const int   exitCode = hypha::runNode<StopInExecutorTurn>(2, argv, "run_node_turn_stop");
    watchdog.finish();
    EXPECT_FALSE(watchdog.timedOut())
        << "runNode kept running after a stop ended its executor turn";
    EXPECT_EQ(exitCode, 0);
}

class StopInSetup final : public hypha::CycleNode
{
  public:
    void setup(hypha::Node&) override
    {
        std::ignore = hypha::config().optional<int>("count", -1);
        this->setRate(hypha::Hz(100.0));
        // A stop that arrives before run() must not let run() start and block.
        hypha::requestStop();
    }

    hypha::State step(const hypha::CycleTime&) override
    {
        return hypha::ready();
    }
};

class ThrowsNonStandard final : public hypha::CycleNode
{
  public:
    void setup(hypha::Node&) override
    {
        throw 42;
    }

    hypha::State step(const hypha::CycleTime&) override
    {
        return hypha::ready();
    }
};

class ConstructorThrows final : public hypha::CycleNode
{
  public:
    ConstructorThrows()
    {
        throw std::runtime_error("constructor refused");
    }

    hypha::State step(const hypha::CycleTime&) override
    {
        return hypha::ready();
    }
};

TEST_F(RunNodeTest, RunNodeReturnsZeroWhenAStopArrivesBeforeRun)
{
    char        first[] = "prog";
    std::string file = this->path.string();
    char*       argv[] = {first, file.data(), nullptr};
    RunWatchdog watchdog(std::chrono::seconds(10));
    const int   exitCode = hypha::runNode<StopInSetup>(2, argv, "run_node_stop");
    watchdog.finish();
    EXPECT_FALSE(watchdog.timedOut()) << "runNode kept running after a stop request";
    EXPECT_EQ(exitCode, 0);
}

TEST_F(RunNodeTest, RunNodeReturnsTheRuntimeCodeForAThrowOfAnyType)
{
    char        first[] = "prog";
    std::string file = this->path.string();
    char*       argv[] = {first, file.data(), nullptr};
    EXPECT_EQ(
        (hypha::runNode<ThrowsNonStandard>(2, argv, "run_node_non_std")), hypha::kExitRuntime
    );
    EXPECT_EQ((hypha::runNode<ConstructorThrows>(2, argv, "run_node_ctor")), hypha::kExitRuntime);
}
