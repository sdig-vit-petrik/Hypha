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

// The exit codes of runNode(). A supervisor restarts on kExitRuntime and never on
// kExitConfiguration.

/// The run ended with a clean stop.
inline constexpr int kExitClean = 0;
/// The arguments are wrong: more than one parameter file.
inline constexpr int kExitUsage = 2;
/// The run failed, or start-up failed for a reason other than the configuration.
inline constexpr int kExitRuntime = 70;
/// The configuration was refused, before the run or by failRun(ConfigError): a restart cannot fix
/// it.
inline constexpr int kExitConfiguration = 78;

namespace detail {

/// The phases of runNode() that exitCodeFor() reads.
inline constexpr const char* kPhaseConfigurationLoading = "configuration loading";
inline constexpr const char* kPhaseConfigurationCheck = "configuration check";
inline constexpr const char* kPhaseRun = "run";

/// @brief What ended a start-up or a run that failed.
enum class Failure {
    /// A hypha::ConfigError, ParameterError among them, escaped a phase.
    ConfigError,
    /// Any other exception escaped a phase.
    OtherException,
    /// failRun() was called with a reason, from any thread and in any phase.
    FailRun,
    /// failRun() was called with a hypha::ConfigError, from any thread and in any phase.
    FailRunConfiguration,
    /// run() returned a result that is not OK.
    RunResult,
};

/// @brief The exit code of runNode() for @p failure in @p phase.
inline int exitCodeFor(std::string_view phase, Failure failure)
{
    if (failure == Failure::FailRun) {
        return kExitRuntime;
    }
    if (failure == Failure::FailRunConfiguration) {
        return kExitConfiguration;
    }
    if (failure == Failure::RunResult) {
        return kExitRuntime;
    }
    if (phase == kPhaseRun) {
        return kExitRuntime;
    }
    if (failure == Failure::ConfigError) {
        return kExitConfiguration;
    }
    const bool configurationPhase =
        phase == kPhaseConfigurationLoading || phase == kPhaseConfigurationCheck;
    if (configurationPhase) {
        return kExitConfiguration;
    }
    return kExitRuntime;
}

/// @brief The first failure an application reports. Thread-safe.
class RunFailure
{
  public:
    /// @return True only for the first reason. Later reasons, and their kind, are dropped.
    bool record(const std::string& reason, Failure kind)
    {
        const std::lock_guard<std::mutex> lock(this->mutex_);
        if (this->reason_.has_value()) {
            return false;
        }
        this->reason_ = reason;
        this->kind_ = kind;
        return true;
    }

    /// @return Failure::FailRun or Failure::FailRunConfiguration, as the first report gave.
    Failure kind() const
    {
        const std::lock_guard<std::mutex> lock(this->mutex_);
        return this->kind_;
    }

    bool failed() const
    {
        const std::lock_guard<std::mutex> lock(this->mutex_);
        return this->reason_.has_value();
    }

  private:
    mutable std::mutex         mutex_;
    std::optional<std::string> reason_;
    Failure                    kind_ = Failure::FailRun;
};

/// @return The fields of a run outcome, as numbers, for one log line.
inline std::string describeRun(const RunResult& result)
{
    return "call status " + std::string(result.call().name()) + ", stop reason "
         + std::to_string(static_cast<int>(result.reason())) + ", run status "
         + std::string(result.status().name()) + ", failed attachment "
         + std::to_string(result.failedAttachment());
}

/// @brief Requests a stop when it goes out of scope: runNode() declares it after the
///        application, so it runs before the application's destructor joins its threads.
class StopOnExit
{
  public:
    explicit StopOnExit(std::stop_source& source) : source_(source)
    {
    }

    StopOnExit(const StopOnExit&) = delete;
    StopOnExit& operator=(const StopOnExit&) = delete;

    ~StopOnExit()
    {
        this->source_.request_stop();
    }

  private:
    std::stop_source& source_;
};

/// @brief Publishes the node manifest (latched, `~/introspection`) and the node state
///        (`~/state`, every second) of an application.
class NodeReport
{
  public:
    /// @brief Open both publishers and the timer, and publish.
    /// @throws std::runtime_error when an endpoint or a snapshot is refused.
    explicit NodeReport(Node& node)
        : manifest_(
              node.advertise<hypha_msgs::NodeIntrospection>(Topic{"~/introspection"}, latched)
          )
        , state_(node.advertise<hypha_msgs::NodeState>(Topic{"~/state"}))
        , timer_(node.timer(Duration::fromSeconds(1.0), Tick{this}))
    {
        // The publishers above are rows of the manifest, so the snapshot comes last.
        const bool manifestSent = this->manifest_.publish(require(introspect(), "node manifest"));
        if (!manifestSent) {
            require(this->manifest_.lastPublishStatus(), "node manifest");
        }
        this->publishState();
    }

    NodeReport(const NodeReport&) = delete;
    NodeReport& operator=(const NodeReport&) = delete;
    NodeReport(NodeReport&&) = delete;
    NodeReport& operator=(NodeReport&&) = delete;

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

    void publishState()
    {
        const std::expected<hypha_msgs::NodeState, Status> state = nodeState();
        if (state) {
            // A state above the payload bound of `report` is TooLarge: counted and warned.
            static_cast<void>(this->state_.publishOrWarn(*state));
        }
    }

    Publisher<hypha_msgs::NodeIntrospection> manifest_;
    Publisher<hypha_msgs::NodeState>         state_;
    Timer                                    timer_;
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
    /// application runs, so a worker that waits on it, with hypha::sleepFor(),
    /// hypha::Rate (`hypha/worker.h`) or a `std::condition_variable_any`, is ready to be
    /// joined there. Valid from the constructor on; a worker may take it by copy.
    std::stop_token stopToken() const
    {
        return this->stopSource_.get_token();
    }

    /// @brief Report a fatal application failure and end the run as failed. Thread-safe.
    ///
    /// The first reason makes runNode return kExitRuntime; later calls do nothing. A cycle
    /// step that returns after the call sends none of its messages. Call it from setup() or
    /// later, including during destruction; join the application's threads in its destructor.
    void failRun(const std::string& reason)
    {
        this->fail(reason, detail::Failure::FailRun);
    }

    /// @brief Report that the run failed because the configuration is wrong. Thread-safe.
    ///
    /// For a fault of the parameter file that only the running application can establish, such
    /// as a first frame larger than the configured limit. As failRun(const std::string&), but
    /// runNode returns kExitConfiguration, which a supervisor does not restart.
    void failRun(const ConfigError& error)
    {
        this->fail(error.what(), detail::Failure::FailRunConfiguration);
    }

  private:
    template <typename App, typename... Args>
    friend int runNode(int argc, char** argv, std::string nodeName, Args&&... args);

    void fail(const std::string& reason, detail::Failure kind)
    {
        const bool firstFailure = this->failure_ == nullptr || this->failure_->record(reason, kind);
        if (!firstFailure) {
            return;
        }
        detail::error("application failed: " + reason);
        backend::runFail();
    }

    virtual std::expected<void, std::string> commit(Node&)
    {
        return {};
    }

    /// The steps after the application object exists; @p phase names the current one.
    /// @return The exit code of the run, or nothing when simulated time went back. An
    ///         exception goes to the caller.
    static std::optional<int> runLifecycle(
        Node& node, ApplicationNode& lifecycle, detail::RunFailure& failure, const char*& phase
    )
    {
        phase = "setup";
        lifecycle.setup(node);
        if (failure.failed()) {
            return detail::exitCodeFor(phase, failure.kind());
        }
        phase = "cycle start";
        const std::expected<void, std::string> committed = lifecycle.commit(node);
        if (!committed) {
            throw std::runtime_error(committed.error());
        }
        phase = detail::kPhaseConfigurationCheck;
        const std::vector<std::string> unread = config().unreadKeys();
        if (!unread.empty()) {
            std::string joined;
            for (const std::string& key : unread) {
                joined += (joined.empty() ? "" : ", ") + key;
            }
            throw std::runtime_error("unread parameter(s): " + joined);
        }
        phase = "node report";
        const detail::NodeReport report(node);
        phase = "started";
        lifecycle.started(node);
        if (failure.failed()) {
            return detail::exitCodeFor(phase, failure.kind());
        }
        // A stop requested during start-up is kept: the run then returns at once.
        phase = detail::kPhaseRun;
        const RunResult result = node.run();
        const bool      rewound = result.status() == Status::ClockRewound;
        if (rewound) {
            return std::nullopt;
        }
        if (!result.ok()) {
            detail::error("node run failed: " + detail::describeRun(result));
            return detail::exitCodeFor(phase, detail::Failure::RunResult);
        }
        return kExitClean;
    }

    /// One start of runNode(). @return The exit code, or nothing when simulated time went back.
    template <typename App, typename... Args>
    static std::optional<int>
    runOnce(const std::string& nodeName, const std::string& parameterFile, Args&... args)
    {
        // Declared before Node and App: it outlives every thread they own.
        detail::RunFailure failure;
        std::optional<int> exitCode = kExitRuntime;
        const char*        phase = detail::kPhaseConfigurationLoading;
        try {
            ConfigContext configContext(parameterFile);
            // Declared before the application: its endpoints and ports must not outlive the node.
            std::optional<Node> node;
            phase = "application construction";
            App              application(args...);  // lvalues: a rewind constructs it again
            ApplicationNode& lifecycle = application;
            lifecycle.failure_ = &failure;
            // After the application: it stops the workers before their owner is destroyed.
            const detail::StopOnExit stopOnExit(lifecycle.stopSource_);
            phase = "node creation";
            node.emplace(nodeName, parameterFile);
            exitCode = ApplicationNode::runLifecycle(*node, lifecycle, failure, phase);
        } catch (const ConfigError& error) {
            detail::error("node failed in " + std::string(phase) + ": " + error.what());
            exitCode = detail::exitCodeFor(phase, detail::Failure::ConfigError);
        } catch (const std::exception& error) {
            detail::error("node failed in " + std::string(phase) + ": " + error.what());
            exitCode = detail::exitCodeFor(phase, detail::Failure::OtherException);
        } catch (...) {
            detail::error("node failed in " + std::string(phase) + ": unknown exception");
            exitCode = detail::exitCodeFor(phase, detail::Failure::OtherException);
        }
        // Read after the application is destroyed, to catch a failRun() from its destructor.
        if (failure.failed()) {
            exitCode = detail::exitCodeFor(phase, failure.kind());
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
        return kExitUsage;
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
