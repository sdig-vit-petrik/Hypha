#pragma once

#include "hypha/config.h"
#include "hypha/detail/report.h"
#include "hypha/introspection.h"
#include "hypha/node.h"

#include <expected>
#include <iostream>
#include <mutex>
#include <optional>
#include <stop_token>
#include <string>
#include <string_view>
#include <type_traits>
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
/// HYPHA_LIFECYCLE_FAILURE_CONFIG_ERROR and HYPHA_LIFECYCLE_FAILURE_EXCEPTION only, with the text
/// of the error that escaped in @p what. The other failures were logged where they were raised.
/// @param status The status of the run, read for HYPHA_LIFECYCLE_FAILURE_RUN_ENDED only: OK is
///        a clean stop, ClockRewound a restart, any other status a failed run.
/// @return The exit code: kExitClean, kExitUsage, kExitRuntime or kExitConfiguration. Nothing
///         when simulated time went back: the caller builds the node again instead of exiting.
std::optional<int> endLifecycle(
    HyphaLifecyclePhase   phase,
    HyphaLifecycleFailure failure,
    ::HyphaStatus         status = HYPHA_STATUS_OK,
    std::string_view      what = {}
);

namespace detail {

/// @brief The first failure an application reports. Thread-safe.
class RunFailure
{
  public:
    /// @return True only for the first reason. Later reasons, and their kind, are dropped.
    bool record(const std::string& reason, HyphaLifecycleFailure kind);

    /// @return HYPHA_LIFECYCLE_FAILURE_FAIL_RUN or ..._FAIL_RUN_CONFIGURATION, as the first
    ///         report gave.
    HyphaLifecycleFailure kind() const;

    bool failed() const;

  private:
    mutable std::mutex         mutex_;
    std::optional<std::string> reason_;
    HyphaLifecycleFailure      kind_ = HYPHA_LIFECYCLE_FAILURE_FAIL_RUN;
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

/// @brief Publishes the node state of an application on `~/state`, every second while it
///        has a subscriber.
class NodeReport
{
  public:
    /// @brief Open the publisher and the timer, and publish.
    /// @throws StatusError when an endpoint is refused.
    explicit NodeReport(Node& node);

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

    Publisher<hypha_msgs::NodeState> state_;
    RecurringFault                   refusals_;
    Timer                            timer_;
};

}  // namespace detail

/// @brief An application: the object runNode() constructs, sets up and runs.
///
/// The constructor may read configuration but has no bus yet; setup() creates the endpoints.
class ApplicationNode
{
  public:
    virtual ~ApplicationNode() = default;

    /// @brief Create endpoints and finish the configuration of the node.
    /// Throw, or call failRun(), to refuse start-up.
    virtual void setup(Node&)
    {
    }

    /// @brief Called once after start-up, before the run, when every endpoint and cycle exists.
    /// Throw, or call failRun(), to refuse the run.
    virtual void started(Node&)
    {
    }

  protected:
    /// @brief The node's stop, for the application's worker threads. Thread-safe.
    ///
    /// Stopped when the run ends, whatever ended it: hypha::requestStop(), a signal,
    /// failRun(), or a refused start-up. It is stopped before the destructor of the
    /// application runs, so a worker that waits on it with a
    /// `std::condition_variable_any` is ready to be joined there. Valid from the constructor on; a
    /// worker may take it by copy.
    std::stop_token stopToken() const;

    /// @brief Report a fatal application failure and end the run as failed. Thread-safe.
    ///
    /// The first reason makes runNode return kExitRuntime; later calls do nothing. A cycle
    /// step that returns after the call sends none of its messages. Call it from setup() or
    /// later, including during destruction; join the application's threads in its destructor.
    void failRun(const std::string& reason);

    /// @brief Report that the run failed because the configuration is wrong. Thread-safe.
    ///
    /// For a fault of the parameter file that only the running application can establish, such
    /// as a first frame larger than the configured limit. As failRun(const std::string&), but
    /// runNode returns kExitConfiguration, which a supervisor does not restart.
    void failRun(const ConfigError& error);

  private:
    template <typename App, typename... Args>
    friend int runNode(int argc, char** argv, std::string nodeName, Args&&... args);

    void fail(const std::string& reason, HyphaLifecycleFailure kind);

    virtual std::expected<void, std::string> commit(Node&);

    /// The steps after the application object exists; @p phase names the current one.
    /// @return The exit code of the run, or nothing when simulated time went back. An
    ///         exception goes to the caller.
    static std::optional<int> runLifecycle(
        Node&                node,
        ApplicationNode&     lifecycle,
        detail::RunFailure&  failure,
        HyphaLifecyclePhase& phase
    );

    /// One start of runNode(). @return The exit code, or nothing when simulated time went back.
    template <typename App, typename... Args>
    static std::optional<int>
    runOnce(const std::string& nodeName, const std::string& parameterFile, Args&... args)
    {
        // Declared before Node and App: it outlives every thread they own.
        detail::RunFailure  failure;
        std::optional<int>  exitCode = kExitRuntime;
        HyphaLifecyclePhase phase = HYPHA_LIFECYCLE_PHASE_CONFIGURATION_LOADING;
        try {
            ConfigContext configContext(parameterFile);
            // Declared before the application: its endpoints and ports must not outlive the node.
            std::optional<Node> node;
            phase = HYPHA_LIFECYCLE_PHASE_APPLICATION_CONSTRUCTION;
            App              application(args...);  // lvalues: a rewind constructs it again
            ApplicationNode& lifecycle = application;
            lifecycle.failure_ = &failure;
            // After the application: it stops the workers before their owner is destroyed.
            const detail::StopOnExit stopOnExit(lifecycle.stopSource_);
            phase = HYPHA_LIFECYCLE_PHASE_NODE_CREATION;
            node.emplace(nodeName, parameterFile);
            exitCode = ApplicationNode::runLifecycle(*node, lifecycle, failure, phase);
        } catch (const ConfigError& error) {
            exitCode = endLifecycle(
                phase, HYPHA_LIFECYCLE_FAILURE_CONFIG_ERROR, HYPHA_STATUS_OK, error.what()
            );
        } catch (const std::exception& error) {
            exitCode = endLifecycle(
                phase, HYPHA_LIFECYCLE_FAILURE_EXCEPTION, HYPHA_STATUS_OK, error.what()
            );
        } catch (...) {
            exitCode = endLifecycle(
                phase, HYPHA_LIFECYCLE_FAILURE_EXCEPTION, HYPHA_STATUS_OK, "unknown exception"
            );
        }
        // Read after the application is destroyed, to catch a failRun() from its destructor.
        if (failure.failed()) {
            exitCode = endLifecycle(phase, failure.kind());
        }
        return exitCode;
    }

    detail::RunFailure* failure_ = nullptr;
    std::stop_source    stopSource_;
};

/// @brief Run an application node: load the parameter file, construct the application
///        from @p args, join the bus, set up, and run until the node stops.
///
/// `argv` holds zero or one argument, the parameter file. When simulated time goes back, the
/// node and the application are destroyed and built again in this process.
/// @return One of the kExit codes above.
template <typename App, typename... Args>
// The signature is public, and callers take its address.
// NOLINTNEXTLINE(performance-unnecessary-value-param)
int runNode(int argc, char** argv, std::string nodeName, Args&&... args)
{
    static_assert(std::is_base_of_v<ApplicationNode, App>);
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
        return endLifecycle(HYPHA_LIFECYCLE_PHASE_ARGUMENTS, HYPHA_LIFECYCLE_FAILURE_USAGE)
            .value_or(kExitUsage);
    }
    const std::string parameterFile = argc == 2 ? std::string(argv[1]) : std::string{};

    // A backward /clock ends the run: the node and the application are built again here.
    while (true) {
        const std::optional<int> exitCode =
            ApplicationNode::runOnce<App>(nodeName, parameterFile, args...);
        if (exitCode) {
            return *exitCode;
        }
        detail::info("simulated time went back; starting the node again in this process");
    }
}

}  // namespace hypha
