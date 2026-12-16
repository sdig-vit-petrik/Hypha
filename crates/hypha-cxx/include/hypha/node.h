#pragma once

/// @file
/// hypha::Node, the node: its ports are members, its work is one step, and runNode() runs it.
///
///     class Follower : public hypha::Node {
///         Latest<Pose>  pose{*this, "pose"};
///         Output<Twist> command{*this, "command"};
///         void step(const hypha::CycleTime&) override {
///             if (pose.usable()) command.send(follow(*pose));
///         }
///     };
///
///     int main(int argc, char** argv) { return hypha::runNode<Follower>(argc, argv, "follower"); }

#include "hypha/backend/session.h"
#include "hypha/backend/timer.h"
#include "hypha/backend/typed.h"
#include "hypha/config.h"
#include "hypha/cycle_arrivals.h"
#include "hypha/cycle_input.h"
#include "hypha/cycle_latest.h"
#include "hypha/cycle_output.h"
#include "hypha/cycle_runtime.h"
#include "hypha/detail/report.h"
#include "hypha/introspection.h"
#include "hypha/options.h"
#include "hypha/run_result.h"

#include <expected>
#include <iostream>
#include <mutex>
#include <optional>
#include <stop_token>
#include <string>
#include <string_view>
#include <type_traits>
#include <utility>
#include <vector>

namespace hypha {

// The exit codes of runNode(), the HYPHA_EXIT_* codes of the C ABI. A supervisor restarts on
// kExitRuntime and never on kExitConfiguration.

/// The run ended with a clean stop.
inline constexpr int kExitClean = HYPHA_EXIT_CLEAN;
/// The arguments are wrong: more than one parameter file.
inline constexpr int kExitUsage = HYPHA_EXIT_USAGE;
/// The run failed, or start-up failed for a reason other than the configuration.
inline constexpr int kExitRuntime = HYPHA_EXIT_RUNTIME;
/// The configuration was refused, before the run or by failRun(ConfigError): a restart cannot fix
/// it.
inline constexpr int kExitConfiguration = HYPHA_EXIT_CONFIGURATION;

/// @brief How the process ends after @p failure ended @p phase: the one answer to "which exit
///        code does my own main return?", the same for a C++ and a Rust node. runNode() calls it;
///        a program with its own main() calls it with the phase it was in.
///
/// Logs `node failed in <phase>: <what>` (level error, module `hypha`) for
/// bridge::LifecycleFailure::ConfigError and bridge::LifecycleFailure::Exception only, with the
/// text of the error that escaped in @p what. The other failures were logged where they were
/// raised.
/// @param status The status of the run, read for bridge::LifecycleFailure::RunEnded only: OK is
///        a clean stop, ClockRewound a restart, any other status a failed run.
/// @return The exit code: kExitClean, kExitUsage, kExitRuntime or kExitConfiguration. Nothing
///         when simulated time went back: the caller builds the node again instead of exiting.
std::optional<int> endLifecycle(
    bridge::LifecyclePhase   phase,
    bridge::LifecycleFailure failure,
    ::HyphaStatus            status = HYPHA_STATUS_OK,
    std::string_view         what = {}
);

namespace detail {

/// @brief The first failure an application reports. Thread-safe.
class RunFailure
{
  public:
    /// @return True only for the first reason. Later reasons, and their kind, are dropped.
    bool record(const std::string& reason, bridge::LifecycleFailure kind);

    /// @return bridge::LifecycleFailure::FailRun or ::FailRunConfiguration, as the first
    ///         report gave.
    bridge::LifecycleFailure kind() const;

    bool failed() const;

  private:
    mutable std::mutex         mutex_;
    std::optional<std::string> reason_;
    bridge::LifecycleFailure   kind_ = bridge::LifecycleFailure::FailRun;
};

/// @return The fields of a run outcome, as numbers, for one log line.
std::string describeRun(const RunResult& result);

/// @brief Requests a stop when it goes out of scope: runNode() declares it after the
///        application, so it runs before the application's destructor joins its threads.
class StopOnExit
{
  public:
    explicit StopOnExit(std::stop_source& source);

    StopOnExit(const StopOnExit&) = delete;
    StopOnExit& operator=(const StopOnExit&) = delete;

    ~StopOnExit();

  private:
    std::stop_source& source_;
};

/// @brief Publishes the node state on `~/state`, every second while it has a subscriber. The
///        library owns the report (its topic, its bound and the rule that nothing is built or
///        sent while nobody reads it); this holds when it is sent.
class NodeReport
{
  public:
    /// @brief Open the report and the timer, and publish.
    /// @throws StatusError when the report or the timer is refused.
    NodeReport();

    NodeReport(const NodeReport&) = delete;
    NodeReport& operator=(const NodeReport&) = delete;
    NodeReport(NodeReport&&) = delete;
    NodeReport& operator=(NodeReport&&) = delete;
    ~NodeReport() = default;

  private:
    /// The timer keeps the callable, so it is a named functor that borrows the report.
    struct Tick
    {
        NodeReport* report;

        void operator()() const
        {
            this->report->publishState();
        }
    };

    void publishState();

    RecurringFault       refusals_;
    backend::TimerHandle timer_;
};

}  // namespace detail

/// @return False once the process has been asked to stop, e.g. by SIGINT.
bool ok();

/// @return The name in effect: the `node.name` key of the parameter file wins over code.
std::string nodeName();

/// @brief Ask the run of the node to return. The one operation another thread may call on a
///        running node. A stop requested before the run starts is kept: the run returns at
///        once.
void requestStop();

/// @brief The node: the object runNode() constructs, sets up and runs.
///
/// Its ports are members and register with it; step() is its work. The node's cycle takes the
/// node's name. Its rate is `rate_hz` of the `[cycle]` table, or setRate() in setup(); or it
/// steps on each sample of its setTrigger() ports, or each ring of its addBell() bell. The
/// constructor may read configuration but has no bus yet; setup() is the first place that
/// has one.
///
///     class Fusion : public hypha::Node {
///         Latest<Imu>     imu{*this, "imu"};  // [ports.inputs.imu] silence_ms = 50
///         Arrivals<Fix>   gnss{*this, "gnss", optionalTopic, perStep(16)};
///         Output<Pose>    pose{*this, "pose"};
///         void step(const hypha::CycleTime& time) override;
///     };
class Node : public Cycle
{
  public:
    Node() = default;

    ~Node() override = default;

    template <typename M>
    using Latest = hypha::Latest<M>;
    template <typename M>
    using Arrivals = hypha::Arrivals<M>;
    template <typename M>
    using Output = hypha::Output<M>;

    static constexpr OptionalTopic optionalTopic{};
    static constexpr Advisory      advisory{};
    static constexpr Unsupervised  unsupervised{};
    static constexpr Latched       latched{};

    static constexpr PerStep perStep(uint32_t count)
    {
        return hypha::perStep(count);
    }

    static constexpr MaxPayloadDynamic maxPayloadDynamic(uint64_t bytes)
    {
        return hypha::maxPayloadDynamic(bytes);
    }

    /// @brief The work of the node, once per tick of its cycle.
    virtual void step(const CycleTime& time) = 0;

    /// @brief Finish the configuration of the node: setRate(), setTrigger(), addBell(), the
    ///        checks of the parameters. Throw, or call failRun(), to refuse start-up.
    virtual void setup()
    {
    }

    /// @brief Called once after start-up, before the run, when every port and the cycle
    ///        exist. Throw, or call failRun(), to refuse the run.
    virtual void started()
    {
    }

    /// @brief Start the cycle with the rate of `[cycle] rate_hz` or setRate(). runNode() calls
    ///        it after setup(); a test that does not run the node calls it when a session
    ///        exists.
    /// @throws ConfigError when `rate_hz` is invalid (a ParameterError) or set with setRate().
    std::expected<void, std::string> start();

  protected:
    /// @brief The node's stop, for the node's own threads. Thread-safe.
    ///
    /// Stopped when the run ends, whatever ended it: hypha::requestStop(), a signal,
    /// failRun(), or a refused start-up. It is stopped before the destructor of the node
    /// runs, so a thread that waits on it with a `std::condition_variable_any` is ready to
    /// be joined there. Valid from the constructor on; a thread may take it by copy.
    std::stop_token stopToken() const;

    /// @brief Report a fatal failure and end the run as failed. Thread-safe.
    ///
    /// The first reason makes runNode return kExitRuntime; later calls do nothing. A step
    /// that returns after the call sends none of its messages. Call it from setup() or
    /// later, including during destruction; join the node's threads in its destructor.
    void failRun(const std::string& reason);

    /// @brief Report that the run failed because the configuration is wrong. Thread-safe.
    ///
    /// For a fault of the parameter file that only the running node can establish, such
    /// as a first frame larger than the configured limit. As failRun(const std::string&), but
    /// runNode returns kExitConfiguration, which a supervisor does not restart.
    void failRun(const ConfigError& error);

  private:
    template <typename App, typename... Args>
    friend int runNode(int argc, char** argv, std::string nodeName, Args&&... args);

    void fail(const std::string& reason, bridge::LifecycleFailure kind);

    /// A refused cycle configuration throws ConfigError; any other refusal stays a runtime
    /// failure.
    std::expected<void, std::string> commit();

    /// The steps after the node object exists; @p phase names the current one.
    /// @return The exit code of the run, or nothing when simulated time went back. An
    ///         exception goes to the caller.
    static std::optional<int>
    runLifecycle(Node& node, detail::RunFailure& failure, bridge::LifecyclePhase& phase);

    /// One start of runNode(). @return The exit code, or nothing when simulated time went back.
    template <typename App, typename... Args>
    static std::optional<int>
    runOnce(const std::string& nodeName, const std::string& parameterFile, Args&... args)
    {
        // Declared before the session and the node: it outlives every thread they own.
        detail::RunFailure     failure;
        std::optional<int>     exitCode = kExitRuntime;
        bridge::LifecyclePhase phase = bridge::LifecyclePhase::ConfigurationLoading;
        try {
            ConfigContext configContext(parameterFile);
            // Declared before the node: its ports must not outlive the session.
            std::optional<backend::SessionLease> session;
            phase = bridge::LifecyclePhase::ApplicationConstruction;
            App   application(args...);  // lvalues: a rewind constructs it again
            Node& node = application;
            node.failure_ = &failure;
            // After the node: it stops the node's threads before their owner is destroyed.
            const detail::StopOnExit stopOnExit(node.stopSource_);
            phase = bridge::LifecyclePhase::NodeCreation;
            session.emplace(nodeName, parameterFile);
            exitCode = Node::runLifecycle(node, failure, phase);
        } catch (const ConfigError& error) {
            exitCode = endLifecycle(
                phase, bridge::LifecycleFailure::ConfigError, HYPHA_STATUS_OK, error.what()
            );
        } catch (const std::exception& error) {
            exitCode = endLifecycle(
                phase, bridge::LifecycleFailure::Exception, HYPHA_STATUS_OK, error.what()
            );
        } catch (...) {
            exitCode = endLifecycle(
                phase, bridge::LifecycleFailure::Exception, HYPHA_STATUS_OK, "unknown exception"
            );
        }
        // Read after the node is destroyed, to catch a failRun() from its destructor.
        if (failure.failed()) {
            exitCode = endLifecycle(phase, failure.kind());
        }
        return exitCode;
    }

    detail::RunFailure* failure_ = nullptr;
    std::stop_source    stopSource_;
};

namespace detail {

struct NodeStep
{
    Node* node;

    void operator()(const CycleTime& time) const
    {
        this->node->step(time);
    }
};

}  // namespace detail

/// @brief Run a node: load the parameter file, construct the node from @p args, join the
///        bus, set up, and run until the node stops.
///
/// `argv` holds zero or one argument, the parameter file. When simulated time goes back, the
/// node is destroyed and built again in this process.
/// @return One of the kExit codes above.
template <typename App, typename... Args>
// The signature is public, and callers take its address.
// NOLINTNEXTLINE(performance-unnecessary-value-param)
int runNode(int argc, char** argv, std::string nodeName, Args&&... args)
{
    static_assert(std::is_base_of_v<Node, App>);
    std::string abiDiagnostic;
    if (!backend::verifyAbi(&abiDiagnostic)) {
        // A restart cannot fix a library of another revision.
        std::cerr << abiDiagnostic << '\n';
        return kExitConfiguration;
    }
    const bool tooManyArguments = argc > 2;
    if (tooManyArguments) {
        std::cerr << "usage: " << nodeName << " [parameter_file]\n";
        // A usage failure never restarts.
        return endLifecycle(bridge::LifecyclePhase::Arguments, bridge::LifecycleFailure::Usage)
            .value_or(kExitUsage);
    }
    const std::string parameterFile = argc == 2 ? std::string(argv[1]) : std::string{};

    // A backward /clock ends the run: the node and the application are built again here.
    while (true) {
        const std::optional<int> exitCode = Node::runOnce<App>(nodeName, parameterFile, args...);
        if (exitCode) {
            return *exitCode;
        }
        detail::info("simulated time went back; starting the node again in this process");
    }
}

}  // namespace hypha
