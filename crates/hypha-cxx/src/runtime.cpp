#include "hypha/application_node.h"
#include "hypha/backend/cycle.h"
#include "hypha/backend/endpoint_factory.h"
#include "hypha/backend/session.h"
#include "hypha/backend/subscriber_handle.h"
#include "hypha/backend/text_readers.h"
#include "hypha/backend/typed.h"
#include "hypha/cycle_clock_driver.h"
#include "hypha/cycle_node.h"
#include "hypha/cycle_port.h"
#include "hypha/cycle_runtime.h"
#include "hypha/cycle_supervision.h"
#include "hypha/detail/report.h"
#include "hypha/node.h"
#include "hypha/source.h"
#include "hypha/status.h"

#include <algorithm>
#include <cstdint>
#include <expected>
#include <functional>
#include <memory>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <stop_token>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace hypha {

namespace detail {

std::string failureText(std::string_view context, Status status, std::string_view reason)
{
    std::string text = "hypha: " + std::string(context) + " failed: " + std::string(status.name());
    if (!reason.empty()) {
        text += ": " + std::string(reason);
    }
    return text;
}

std::string currentFailureText(std::string_view context, Status status)
{
    return failureText(context, status, backend::lastError());
}

void throwFailure(std::string_view context, Status status)
{
    std::string reason = backend::lastError();
    std::string text = failureText(context, status, reason);
    throw StatusError(status, text, std::move(reason));
}

bool RunFailure::record(const std::string& reason, HyphaLifecycleFailure kind)
{
    const std::lock_guard<std::mutex> lock(this->mutex_);
    if (this->reason_.has_value()) {
        return false;
    }
    this->reason_ = reason;
    this->kind_ = kind;
    return true;
}

HyphaLifecycleFailure RunFailure::kind() const
{
    const std::lock_guard<std::mutex> lock(this->mutex_);
    return this->kind_;
}

bool RunFailure::failed() const
{
    const std::lock_guard<std::mutex> lock(this->mutex_);
    return this->reason_.has_value();
}

std::string describeRun(const RunResult& result)
{
    return "call status " + std::string(result.call().name()) + ", stop reason "
         + std::to_string(static_cast<int>(result.reason())) + ", run status "
         + std::string(result.status().name()) + ", failed attachment "
         + std::to_string(result.failedAttachment());
}

StopOnExit::StopOnExit(std::stop_source& source) : source_(source)
{
}

StopOnExit::~StopOnExit()
{
    this->source_.request_stop();
}

namespace {

/// The largest `~/state` report, in serialized bytes: the 64 checks at their longest take
/// 25 KB, and the rest holds about 200 inputs with 60-byte topic names. A larger report is
/// TooLarge, never grown.
constexpr uint64_t STATE_PAYLOAD_BOUND = 65536;

}  // namespace

NodeReport::NodeReport(Node& node)
    : state_(node.advertise<hypha_msgs::NodeState>(
          Topic{"~/state"}, maxPayloadDynamic(STATE_PAYLOAD_BOUND)
      ))
    , timer_(node.timer(Duration::fromSeconds(1.0), Tick{this}))
{
    this->publishState();
}

void NodeReport::publishState()
{
    // Nobody reads the state: build and send nothing, so the report takes no locks and no
    // loan. A count the transport cannot tell publishes.
    if (this->state_.subscriberCount() == std::optional<size_t>{0}) {
        return;
    }
    const std::expected<hypha_msgs::NodeState, Status> state = nodeState();
    if (state) {
        if (!this->state_.publish(*state)) {
            // A report above its bound is counted and warned about once a period.
            static_cast<void>(this->refusals_.noteWarning(
                "hypha: node state not sent: "
                + std::string(this->state_.lastPublishStatus().name())
            ));
        }
    }
}

std::string cycleFailure(const std::string& cycleName, const std::string& where, int status)
{
    std::string text = "hypha: cycle '" + cycleName + "': ";
    if (!where.empty()) {
        text += where + ": ";
    }
    text += Status(static_cast<::HyphaStatus>(status)).name();
    const std::string reason = backend::lastError();
    if (!reason.empty()) {
        text += ": " + reason;
    }
    return text;
}

std::string describePort(const char* kind, const TopicSource& topic)
{
    if (topic.fromParam()) {
        return std::string(kind) + " '" + topic.paramName + "'";
    }
    return std::string(kind) + " source";
}

StepLeave::~StepLeave()
{
    for (Port* port : this->ports) {
        port->leaveStep();
    }
}

StepEmission::StepEmission(CycleLink& owner, HyphaStep emission) : link(owner)
{
    this->link.emission = emission;
    for (Port* port : this->link.ports) {
        port->setEmission(emission);
    }
}

StepEmission::~StepEmission()
{
    this->link.emission = 0;
    for (Port* port : this->link.ports) {
        port->setEmission(0);
    }
}

::HyphaStatus CycleRunner::run(HyphaStep step, const HyphaCycleTime& time) noexcept
{
    try {
        return this->invoke(step, time);
    } catch (const StepFailure& failure) {
        this->logThrow(failure.what());
        return failure.status;
    } catch (const std::bad_alloc& error) {
        this->logThrow(error.what());
        return HYPHA_STATUS_RESOURCE_LIMIT;
    } catch (const std::exception& error) {
        this->logThrow(error.what());
        return HYPHA_STATUS_PANIC;
    } catch (...) {
        this->logThrow(nullptr);
        return HYPHA_STATUS_PANIC;
    }
}

::HyphaStatus CycleRunner::invoke(HyphaStep step, const HyphaCycleTime& rawTime)
{
    if (this->link_->released) {
        return HYPHA_STATUS_INVALID_STATE;
    }
    const std::expected<CycleTime, ::HyphaStatus> time = cycleTimeFrom(rawTime);
    if (!time) {
        return time.error();
    }
    return this->invokeWith(step, *time);
}

::HyphaStatus CycleRunner::invokeWith(HyphaStep step, const CycleTime& time)
{
    const StepLeave leave{this->link_->ports};
    for (Port* port : this->link_->ports) {
        port->endStep();
    }
    for (Port* port : this->link_->ports) {
        const ::HyphaStatus status = port->capture(step);
        if (status != HYPHA_STATUS_OK) {
            return status;
        }
    }
    {
        const StepEmission emissionScope{*this->link_, step};
        this->step_(time);
    }
    // A send the step refused and caught still fails the step.
    for (Port* port : this->link_->ports) {
        if (const std::optional<::HyphaStatus> failure = port->takeStepFailure()) {
            return *failure;
        }
    }
    return HYPHA_STATUS_OK;
}

void CycleRunner::logThrow(const char* what) const noexcept
{
    try {
        const std::string text = what != nullptr
                                   ? std::string("step threw: ") + what
                                   : "step threw an exception that is not a std::exception";
        detail::error("hypha: cycle '" + this->link_->name + "': " + text);
    } catch (...) {
        return;
    }
}

namespace {

/// Open a source on @p topic for messages of @p type with subscriber @p options. An empty @p topic
/// gives a disabled source.
std::expected<InputSource, Status> openSource(
    HyphaWaitSet*                 waitset,
    const std::string&            topic,
    const MessageType&            type,
    const HyphaSubscriberOptions& options
)
{
    if (waitset == nullptr) {
        return std::unexpected(Status::InvalidState);
    }
    HyphaSubscriber* subscriber = nullptr;
    if (!topic.empty()) {
        const Status topicStatus = validateTopicName(topic);
        if (topicStatus != Status::Ok) {
            return std::unexpected(topicStatus);
        }
        backend::LoanedRawSubscriberHandle opened =
            backend::openLoanedSubscriber(topic, type.dataType, type.md5, type.definition, options);
        if (!opened.isValid()) {
            return std::unexpected(opened.status());
        }
        subscriber = opened.release();
    }
    std::expected<backend::UniqueInputSource, ::HyphaStatus> created =
        backend::createInputSource(waitset, subscriber);
    if (!created) {
        return std::unexpected(Status(created.error()));
    }
    if (!*created) {
        return std::unexpected(Status::InvalidState);
    }
    return InputSource{std::move(*created), topic.empty()};
}

}  // namespace

::HyphaStatus
ensureSource(SourceSlot& slot, uint32_t depth, const MessageType& type, bool& tableRefused)
{
    if (slot.source.valid()) {
        return HYPHA_STATUS_OK;
    }
    const std::expected<std::string, Status> resolved = slot.topic.resolve();
    if (!resolved) {
        // A bad `topic` in the port's table: a restart cannot fix it.
        tableRefused = true;
        return static_cast<::HyphaStatus>(resolved.error());
    }
    std::expected<InputSource, Status> opened =
        openSource(backend::defaultWaitSet(), *resolved, type, backend::subscriberOptions(depth));
    if (!opened) {
        return static_cast<::HyphaStatus>(opened.error());
    }
    slot.source = std::move(*opened);
    return HYPHA_STATUS_OK;
}

InputSupervision::InputSupervision(std::string name, bool readsSource)
    : name_(std::move(name)), readsSource_(readsSource)
{
}

std::expected<InputState, Status> InputSupervision::state(const HyphaCycle* cycle) const
{
    if (this->image_ != 0 && this->viewStatus_ != HYPHA_STATUS_OK) {
        return std::unexpected(Status(this->viewStatus_));
    }
    if (this->image_ != 0) {
        // The image holds this step's whole state: capture, counts and transport.
        return backend::toInputState(this->view_);
    }
    if (cycle == nullptr) {
        return std::unexpected(Status::InvalidState);
    }
    const std::expected<backend::CycleStateRead, ::HyphaStatus> read =
        backend::readCycleState(cycle);
    if (!read) {
        return std::unexpected(Status(read.error()));
    }
    if (this->index_ >= read->inputs.size()) {
        return std::unexpected(Status::InvalidArgument);
    }
    return read->inputs[this->index_];
}

::HyphaStatus
InputSupervision::bind(HyphaCycle* cycle, uint32_t index, const InputSettings& settings, bool alive)
{
    HyphaNode* node = backend::nodeHandle();
    if (node == nullptr) {
        return HYPHA_STATUS_INVALID_STATE;
    }
    backend::InputSupervisionRequest request;
    request.cycle = cycle;
    request.index = index;
    request.node = node;
    request.name = this->name_;
    request.unsupervised = settings.unsupervised ? 1 : 0;
    request.checkStagnation = alive ? 1 : 0;
    request.takesTopic = this->readsSource_ ? 0 : 1;
    const backend::InputSupervisionResult result = backend::bindInputSupervision(request);
    this->detail_ = result.detail;
    if (result.status != HYPHA_STATUS_OK) {
        return result.status;
    }
    this->bound_ = result.attached;
    this->silenceNanos_ = result.silenceNanos;
    this->untimed_ = result.silenceNanos == 0;
    this->decided_ = true;
    this->index_ = index;
    return HYPHA_STATUS_OK;
}

void InputSupervision::capture(HyphaStep image, uint32_t index, const HyphaInputState& captured)
{
    this->image_ = image;
    this->index_ = index;
    this->view_ = captured;
    this->viewStatus_ = HYPHA_STATUS_OK;
}

void InputSupervision::endStep()
{
    this->image_ = 0;
}

#if defined(HYPHA_FEATURE_TESTING)
void InputSupervision::bindHeadless(HyphaStepCycle* stepCycle, uint32_t index) noexcept
{
    this->stepCycle_ = stepCycle;
    this->index_ = index;
}

void InputSupervision::unbindHeadless() noexcept
{
    this->stepCycle_ = nullptr;
    this->image_ = 0;
    this->silenceNanos_ = 0;
}
#endif

std::string InputSupervision::describe(const TopicSource& topic) const
{
    std::string port = this->named() ? "input '" + this->name_ + "'" : describePort("input", topic);
    if (this->detail_.empty()) {
        return port;
    }
    return port + ": " + this->detail_;
}

}  // namespace detail

std::optional<int> endLifecycle(
    HyphaLifecyclePhase   phase,
    HyphaLifecycleFailure failure,
    ::HyphaStatus         status,
    std::string_view      what
)
{
    int32_t             exitCode = 0;
    uint8_t             restart = 0;
    const ::HyphaStatus ended =
        hypha_lifecycle_end(phase, failure, status, what.data(), what.size(), &exitCode, &restart);
    if (ended != HYPHA_STATUS_OK) {
        // The arguments are typed, so this is a broken library. A supervisor restarts on 70.
        detail::error(detail::currentFailureText("lifecycle end", ended));
        return kExitRuntime;
    }
    if (restart != 0) {
        return std::nullopt;
    }
    return exitCode;
}

void require(const std::expected<void, Status>& result, std::string_view context)
{
    if (!result) {
        detail::throwFailure(context, result.error());
    }
}

void require(const std::expected<void, std::string>& result)
{
    if (!result) {
        throw std::runtime_error(result.error());
    }
}

void require(Status status, std::string_view context)
{
    if (status != Status::Ok) {
        detail::throwFailure(context, status);
    }
}

Timer::Timer(backend::TimerHandle handle)
    : held(std::make_shared<backend::TimerHandle>(std::move(handle)))
{
}

bool Timer::isValid() const
{
    return this->held && this->held->isValid();
}

uint64_t Timer::missedCount() const
{
    return this->held ? this->held->missedCount() : 0U;
}

bool ok()
{
    return backend::ok();
}

std::string nodeName()
{
    return backend::nodeName();
}

void requestStop()
{
    backend::runStop();
}

Node::~Node()
{
    if (this->joined_) {
        backend::leave();
    }
}

Node::Node(const std::string& name) : Node(name, std::string{})
{
}

Node::Node(const std::string& name, const std::string& parameterFile)
{
    std::string  refusal;
    const Status status = backend::init(name, parameterFile, nullptr, &refusal);
    this->joined_ = status == Status::Ok;
    if (!status.ok()) {
        throw StatusError(
            status, detail::failureText("node '" + name + "' creation", status, refusal), refusal
        );
    }
}

Timer Node::timer(Duration period, std::function<void()> callback)
{
    return Timer(require(backend::createTimer(period, std::move(callback)), "timer"));
}

RunResult Node::run()
{
    return backend::run();
}

RunResult Node::runFor(Duration limit)
{
    return backend::runFor(limit);
}

std::stop_token ApplicationNode::stopToken() const
{
    return this->stopSource_.get_token();
}

void ApplicationNode::failRun(const std::string& reason)
{
    this->fail(reason, HYPHA_LIFECYCLE_FAILURE_FAIL_RUN);
}

void ApplicationNode::failRun(const ConfigError& error)
{
    this->fail(error.what(), HYPHA_LIFECYCLE_FAILURE_FAIL_RUN_CONFIGURATION);
}

void ApplicationNode::fail(const std::string& reason, HyphaLifecycleFailure kind)
{
    const bool firstFailure = this->failure_ == nullptr || this->failure_->record(reason, kind);
    if (!firstFailure) {
        return;
    }
    detail::error("application failed: " + reason);
    backend::runFail();
}

std::expected<void, std::string> ApplicationNode::commit(Node&)
{
    return {};
}

namespace {

/// The status that tells the library how @p result ended: OK for a run that stopped as asked,
/// and never OK for a run that did not.
::HyphaStatus runEndStatus(const RunResult& result)
{
    if (result.ok()) {
        return HYPHA_STATUS_OK;
    }
    return result.status().ok() ? HYPHA_STATUS_BACKEND
                                : static_cast<::HyphaStatus>(result.status());
}

}  // namespace

std::optional<int> ApplicationNode::runLifecycle(
    Node& node, ApplicationNode& lifecycle, detail::RunFailure& failure, HyphaLifecyclePhase& phase
)
{
    phase = HYPHA_LIFECYCLE_PHASE_SETUP;
    lifecycle.setup(node);
    if (failure.failed()) {
        return endLifecycle(phase, failure.kind());
    }
    phase = HYPHA_LIFECYCLE_PHASE_CYCLE_START;
    const std::expected<void, std::string> committed = lifecycle.commit(node);
    if (!committed) {
        throw std::runtime_error(committed.error());
    }
    phase = HYPHA_LIFECYCLE_PHASE_CONFIGURATION_CHECK;
    if (const HyphaConfig* parameters = backend::configHandle();
        parameters != nullptr && ::hypha_config_check_unread(parameters) != HYPHA_STATUS_OK) {
        throw std::runtime_error(backend::lastError());
    }
    phase = HYPHA_LIFECYCLE_PHASE_NODE_REPORT;
    const detail::NodeReport report(node);
    phase = HYPHA_LIFECYCLE_PHASE_STARTED;
    lifecycle.started(node);
    if (failure.failed()) {
        return endLifecycle(phase, failure.kind());
    }
    phase = HYPHA_LIFECYCLE_PHASE_RUN;
    const RunResult          result = node.run();
    const std::optional<int> exitCode =
        endLifecycle(phase, HYPHA_LIFECYCLE_FAILURE_RUN_ENDED, runEndStatus(result));
    if (exitCode && *exitCode != kExitClean) {
        detail::error("node run failed: " + detail::describeRun(result));
    }
    return exitCode;
}

Cycle::Cycle(std::string name) : name_(std::move(name))
{
}

Cycle::Cycle() : classBased_(true)
{
}

Cycle::~Cycle()
{
    this->release();
    for (Port* port : this->ports_) {
        port->owner_ = nullptr;
    }
}

void Cycle::setRate(Hz rate)
{
    this->refuseAfterStart("setRate()");
    this->rateSet_ = true;
    this->period_ = detail::periodFromHz(rate);
}

void Cycle::setTrigger(const Port& port)
{
    this->refuseAfterStart("setTrigger()");
    if (std::ranges::find(this->ports_, &port) == this->ports_.end()) {
        throw std::invalid_argument("hypha: cycle '" + this->name_ + "': foreign trigger port");
    }
    if (std::ranges::find(this->triggers_, &port) == this->triggers_.end()) {
        this->triggers_.push_back(&port);
    }
}

Bell Cycle::addBell(Duration silence)
{
    this->refuseAfterStart("addBell()");
    if (this->bell_) {
        throw std::logic_error("hypha: cycle '" + this->name_ + "': a second bell");
    }
    constexpr int64_t kNanosPerMilli = 1'000'000;
    const int64_t     nanos = silence.nanos();
    const bool        whole = nanos >= 0 && nanos % kNanosPerMilli == 0;
    const bool        fits = nanos / kNanosPerMilli <= static_cast<int64_t>(UINT32_MAX);
    if (!whole || !fits) {
        throw std::invalid_argument(
            "hypha: cycle '" + this->name_ + "': the bell's silence limit is not whole milliseconds"
        );
    }
    this->bellSilenceMs_ = static_cast<uint32_t>(nanos / kNanosPerMilli);
    this->bell_ = std::make_shared<detail::BellLink>();
    return Bell(this->bell_);
}

std::expected<void, std::string>
Cycle::startBound(Node& node, HyphaWaitSet* waitset, detail::StepFunction step)
{
    if (this->started_) {
        return std::unexpected("hypha: cycle '" + this->name_ + "': already started");
    }
    this->startRefusedByConfiguration_ = false;
    const bool takesNodeName = this->classBased_ && this->name_.empty();
    if (takesNodeName) {
        this->name_ = backend::nodeName();
    }
    // The cycle joins the session's node, which owns it from here on.
    static_cast<void>(node);
    if (waitset == nullptr) {
        return std::unexpected(detail::cycleFailure(this->name_, "", HYPHA_STATUS_INVALID_STATE));
    }

    std::shared_ptr<detail::CycleLink> link = std::make_shared<detail::CycleLink>();
    link->name = this->name_;
    link->ports = this->ports_;
    std::shared_ptr<detail::CycleRunner> runner =
        std::make_shared<detail::CycleRunner>(std::move(step), link);
    uint64_t                                  id = 0;
    std::expected<HyphaCycle*, ::HyphaStatus> created = backend::createCycle(
        waitset, this->name_, static_cast<uint64_t>(this->period_.nanos()), id
    );
    if (!created) {
        return std::unexpected(detail::cycleFailure(this->name_, "", created.error()));
    }
    // The runner serves the steps of the cycle until the cycle is released.
    backend::registerCycle(id, [runner](HyphaStep token, const HyphaCycleTime& time) {
        return runner->run(token, time);
    });
    HyphaCycle*             raw = *created;
    detail::CycleSetupGuard guard{raw, id};

    const ::HyphaStatus classBased = hypha_cycle_set_class_based(raw, this->classBased_ ? 1 : 0);
    if (classBased != HYPHA_STATUS_OK) {
        return std::unexpected(detail::cycleFailure(this->name_, "", classBased));
    }

    for (Port* port : this->ports_) {
        const ::HyphaStatus bound = port->bind(raw);
        if (bound != HYPHA_STATUS_OK) {
            this->startRefusedByConfiguration_ = port->bindRefusedByConfiguration();
            return std::unexpected(
                detail::cycleFailure(this->name_, port->describeFailure(), bound)
            );
        }
    }
    for (const Port* trigger : this->triggers_) {
        const std::optional<uint32_t> index = trigger->triggerIndex();
        if (!index.has_value()) {
            return std::unexpected(
                "hypha: cycle '" + this->name_ + "': the trigger must be an Arrivals port"
            );
        }
        const ::HyphaStatus set = hypha_cycle_set_trigger(raw, *index);
        if (set != HYPHA_STATUS_OK) {
            return std::unexpected(
                detail::cycleFailure(this->name_, trigger->describeFailure(), set)
            );
        }
    }
    if (this->bell_) {
        // A bell serves one start(): a cycle whose start failed after its bell opened is done.
        const bool          served = this->bell_->ready.load(std::memory_order_acquire) != nullptr;
        backend::UniqueBell bell;
        ::HyphaStatus       added = HYPHA_STATUS_INVALID_STATE;
        if (!served) {
            added = hypha_cycle_add_bell(raw, this->bellSilenceMs_, bell.put());
        }
        if (added != HYPHA_STATUS_OK) {
            return std::unexpected(detail::cycleFailure(this->name_, "bell", added));
        }
        this->bell_->ready.store(bell.get(), std::memory_order_release);
        this->bell_->owned = std::move(bell);
    }
#if defined(HYPHA_FEATURE_REPLAY)
    if (this->clockDriver_.has_value() && this->bindClockDriver_ != nullptr) {
        const ::HyphaStatus set = this->bindClockDriver_(raw, *this->clockDriver_);
        if (set != HYPHA_STATUS_OK) {
            return std::unexpected(detail::cycleFailure(this->name_, "clock driver", set));
        }
    }
#endif
    const ::HyphaStatus committed = hypha_cycle_commit(raw);
    if (committed != HYPHA_STATUS_OK) {
        this->startRefusedByConfiguration_ = committed == HYPHA_STATUS_INVALID_ARGUMENT;
        return std::unexpected(detail::cycleFailure(this->name_, "", committed));
    }
    guard.release();
    this->cycle_ = raw;
    this->id_ = id;
    this->generation_ = backend::sessionGeneration();
    this->link_ = link;
    this->started_ = true;
    return {};
}

std::expected<CycleHealth, Status> Cycle::health() const
{
    const bool notRunning = this->cycle_ == nullptr || !this->nodeOwnsCycle();
    if (notRunning) {
        return std::unexpected(Status::InvalidState);
    }
    const std::expected<backend::CycleStateRead, ::HyphaStatus> read =
        backend::readCycleState(this->cycle_);
    if (!read) {
        return std::unexpected(Status(read.error()));
    }
    return read->health;
}

bool Cycle::nodeOwnsCycle() const noexcept
{
    return backend::nodeHandle() != nullptr && backend::sessionGeneration() == this->generation_;
}

void Cycle::release() noexcept
{
    HyphaCycle* cycle = this->cycle_;
    if (cycle == nullptr) {
        return;
    }
    this->link_->released = true;
    this->link_->ports.clear();
    this->cycle_ = nullptr;
    // After the end of its session only the handle is left, and the destroy frees it. While a
    // WaitSet runs on another thread, or a step of this cycle is open, the library frees the
    // handle now and the cycle leaves the WaitSet at the next safe point of the run.
    const bool inSession = this->nodeOwnsCycle();
    hypha_cycle_destroy(cycle);
    if (inSession) {
        backend::unregisterCycle(this->id_);
    }
}

void Cycle::refuseAfterStart(const char* call) const
{
    if (this->started_) {
        throw std::logic_error("hypha: cycle '" + this->name_ + "': " + call + " after start()");
    }
}

void Cycle::addPort(Port* port)
{
    if (this->started_) {
        throw std::logic_error(
            "hypha: cycle '" + this->name_ + "': a port is created after start()"
        );
    }
    this->ports_.push_back(port);
}

void Cycle::removePort(Port* port) noexcept
{
    std::erase(this->ports_, port);
    std::erase(this->triggers_, port);
    if (this->link_) {
        std::erase(this->link_->ports, port);
    }
}

void Cycle::requestDeadline(const char* call, Time at, bool armed)
{
    HyphaStep const emission = this->link_ ? this->link_->emission : 0;
    if (emission == 0) {
        throw std::logic_error("hypha: cycle '" + this->name_ + "': " + call + " outside a step");
    }
    const ::HyphaStatus status =
        hypha_cycle_emission_set_deadline(emission, at.nanos(), armed ? 1 : 0);
    if (status != HYPHA_STATUS_OK) {
        throw std::logic_error(
            "hypha: cycle '" + this->name_ + "': " + call + " needs a triggered cycle"
        );
    }
}

void Cycle::setDeadline(Time at)
{
    this->requestDeadline("setDeadline()", at, true);
}

void Cycle::clearDeadline()
{
    this->requestDeadline("clearDeadline()", Time{}, false);
}

Port::Port(Cycle& owner) : owner_(&owner)
{
    owner.addPort(this);
}

Port::~Port()
{
    if (this->owner_ != nullptr) {
        this->owner_->removePort(this);
    }
}

::HyphaStatus Port::bindInputSource(
    HyphaCycle*                  cycle,
    HyphaInputSource*            source,
    bool                         queued,
    const detail::InputSettings& settings,
    uint32_t&                    index
) const
{
    HyphaCycleBindingOptions raw{};
    raw.mode = !queued             ? HYPHA_CYCLE_INPUT_MODE_LATEST
             : settings.newestOnly ? HYPHA_CYCLE_INPUT_MODE_NEWEST
                                   : HYPHA_CYCLE_INPUT_MODE_QUEUED;
    raw.optional = settings.countsForHealth ? 0 : 1;
    if (queued) {
        raw.max_samples_per_iteration = settings.perStep.value_or(HYPHA_DEFAULT_ARRIVALS_PER_STEP);
    }
    return hypha_cycle_bind_input(cycle, source, &raw, &index);
}

void Port::failPerStep(const std::string& output, uint32_t bound)
{
    std::optional<detail::StepSamples> busiest;
    if (this->owner_ != nullptr) {
        for (const Port* trigger : this->owner_->triggers_) {
            std::optional<detail::StepSamples> step = trigger->stepSamples();
            if (step.has_value() && (!busiest.has_value() || step->samples > busiest->samples)) {
                busiest = std::move(step);
            }
        }
    }
    const detail::StepSamples* named = busiest.has_value() ? &*busiest : nullptr;
    this->failStep(HYPHA_STATUS_RESOURCE_LIMIT, detail::perStepText(output, bound, named));
}

void Port::failStep(::HyphaStatus status, const std::string& what)
{
    if (!this->stepFailure_.has_value()) {
        this->stepFailure_ = status;
    }
    throw detail::StepFailure(status, what);
}

bool Port::started() const
{
    return this->owner_ != nullptr && this->owner_->started_;
}

void Port::refuseAfterStart(const char* call) const
{
    if (this->owner_ != nullptr && this->owner_->started_) {
        throw std::logic_error(
            std::string("hypha: cycle '") + this->owner_->name_ + "': " + call + " after start()"
        );
    }
}

const std::string& Port::cycleName() const
{
    static const std::string none;
    return this->owner_ != nullptr ? this->owner_->name_ : none;
}

HyphaCycle* Port::liveCycle() const
{
    if (this->owner_ == nullptr) {
        return nullptr;
    }
    const bool live = this->owner_->cycle_ != nullptr && this->owner_->nodeOwnsCycle();
    return live ? this->owner_->cycle_ : nullptr;
}

std::expected<void, std::string> CycleNode::start(Node& node)
{
    const std::optional<double> rate =
        config("cycle").optional<double>("rate_hz", constraints::positive());
    if (rate.has_value()) {
        if (this->hasRate()) {
            throw ConfigError(
                "hypha: cycle node: the rate is set by setRate() and by rate_hz of [cycle]; "
                "keep one"
            );
        }
        this->setRate(Hz(*rate));
    }
    return Cycle::start(node, detail::NodeStep{this});
}

std::expected<void, std::string> CycleNode::commit(Node& node)
{
    const std::expected<void, std::string> started = this->start(node);
    const bool configurationRefused = !started && this->startRefusedByConfiguration();
    if (configurationRefused) {
        throw ConfigError(started.error());
    }
    return started;
}

}  // namespace hypha
