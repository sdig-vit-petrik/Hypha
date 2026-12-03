#include "hypha/application_node.h"
#include "hypha/backend/cycle.h"
#include "hypha/backend/session.h"
#include "hypha/backend/text_readers.h"
#include "hypha/cycle_clock_driver.h"
#include "hypha/cycle_node.h"
#include "hypha/cycle_port.h"
#include "hypha/cycle_runtime.h"
#include "hypha/cycle_supervision.h"
#include "hypha/cycle_timer.h"
#include "hypha/detail/report.h"
#include "hypha/node.h"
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

void throwFailure(std::string_view context, Status status)
{
    if (status == Status::QosMismatch) {
        throw ConfigError(failureText(context, status));
    }
    throw std::runtime_error(failureText(context, status));
}

int exitCodeFor(std::string_view phase, Failure failure)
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

bool RunFailure::record(const std::string& reason, Failure kind)
{
    const std::lock_guard<std::mutex> lock(this->mutex_);
    if (this->reason_.has_value()) {
        return false;
    }
    this->reason_ = reason;
    this->kind_ = kind;
    return true;
}

Failure RunFailure::kind() const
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

NodeReport::NodeReport(Node& node)
    : manifest_(node.advertise<hypha_msgs::NodeIntrospection>(Topic{"~/introspection"}, latched))
    , state_(node.advertise<hypha_msgs::NodeState>(Topic{"~/state"}))
    , timer_(node.timer(Duration::fromSeconds(1.0), Tick{this}))
{
    const bool manifestSent = this->manifest_.publish(require(introspect(), "node manifest"));
    if (!manifestSent) {
        require(this->manifest_.lastPublishStatus(), "node manifest");
    }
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
        static_cast<void>(this->state_.publishOrWarn(*state));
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

StepEmission::StepEmission(CycleLink& owner, HyphaCycleEmission* emission) : link(owner)
{
    this->link.emission = emission;
    for (Port* port : this->link.ports) {
        port->setEmission(emission);
    }
}

StepEmission::~StepEmission()
{
    this->link.emission = nullptr;
    for (Port* port : this->link.ports) {
        port->setEmission(nullptr);
    }
}

::HyphaStatus bindClockDriver(HyphaCycle* cycle, const ClockDriverOptions& options)
{
    HyphaClockDriverOptions raw{};
    raw.start_nanos = options.start.nanos();
    const int64_t timeout = options.timeout.nanos();
    raw.timeout_nanos = timeout > 0 ? static_cast<uint64_t>(timeout) : 0;
    raw.real_time_factor = options.realTimeFactor.value_or(0.0);
    const bool zeroFactor = options.realTimeFactor.has_value() && *options.realTimeFactor == 0.0;
    if (zeroFactor) {
        return HYPHA_STATUS_INVALID_ARGUMENT;
    }
    ::HyphaStatus status = hypha_cycle_set_clock_driver(cycle, &raw);
    for (const std::string& name : options.participants) {
        if (status != HYPHA_STATUS_OK) {
            break;
        }
        status = hypha_cycle_expect_participant(cycle, name.data(), name.size());
    }
    return status;
}

void throwHeadlessConfigError(::HyphaStatus status, const char* fallback)
{
    const std::string detail = backend::lastError();
    const std::string text = detail.empty() ? std::string(fallback) : "hypha: " + detail;
    if (status == HYPHA_STATUS_INVALID_STATE) {
        throw std::logic_error(text);
    }
    if (status == HYPHA_STATUS_INVALID_SCHEMA || status == HYPHA_STATUS_NOT_AVAILABLE) {
        throw ParameterError(text);
    }
    throw ConfigError(text);
}

InputSupervision::InputSupervision(std::string name, bool readsSource)
    : name_(std::move(name)), readsSource_(readsSource)
{
}

::HyphaStatus InputSupervision::view(const HyphaCycle* cycle, HyphaCycleBindingView& out) const
{
    if (this->image_ != nullptr) {
        out = this->view_;
        return this->viewStatus_;
    }
    if (cycle != nullptr) {
        return hypha_cycle_binding(cycle, this->index_, &out);
    }
    return HYPHA_STATUS_INVALID_STATE;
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

void InputSupervision::capture(
    const HyphaCycleImage* image, uint32_t index, const HyphaCycleBindingView& captured
)
{
    this->image_ = image;
    this->index_ = index;
    this->view_ = captured;
    this->viewStatus_ = HYPHA_STATUS_OK;
}

void InputSupervision::endStep()
{
    this->image_ = nullptr;
}

void InputSupervision::setIgnored(uint32_t index, bool ignore)
{
    if (this->image_ == nullptr) {
        throw std::logic_error("hypha: setIgnored() outside step()");
    }
    if (!this->bound_) {
        throw std::logic_error("hypha: setIgnored() needs a supervised port");
    }
    const ::HyphaStatus status =
        hypha_cycle_image_set_ignored(this->image_, index, static_cast<uint8_t>(ignore ? 1 : 0));
    if (status != HYPHA_STATUS_OK) {
        throw std::runtime_error(
            "hypha: setIgnored() failed with status " + std::to_string(static_cast<int>(status))
        );
    }
    this->viewStatus_ = hypha_cycle_image_binding(this->image_, this->index_, &this->view_);
}

void InputSupervision::bindHeadless(HyphaStepCycle* stepCycle, uint32_t index) noexcept
{
    this->stepCycle_ = stepCycle;
    this->index_ = index;
}

void InputSupervision::unbindHeadless() noexcept
{
    this->stepCycle_ = nullptr;
    this->image_ = nullptr;
    this->silenceNanos_ = 0;
}

std::string InputSupervision::describe(const TopicSource& topic) const
{
    const std::string port =
        this->named() ? "input '" + this->name_ + "'" : describePort("input", topic);
    if (this->detail_.empty()) {
        return port;
    }
    return port + ": " + this->detail_;
}

}  // namespace detail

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
    if (status != Status::Ok) {
        throw std::runtime_error(
            detail::failureText("node '" + name + "' creation", status, refusal)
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
    this->fail(reason, detail::Failure::FailRun);
}

void ApplicationNode::failRun(const ConfigError& error)
{
    this->fail(error.what(), detail::Failure::FailRunConfiguration);
}

void ApplicationNode::fail(const std::string& reason, detail::Failure kind)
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

std::optional<int> ApplicationNode::runLifecycle(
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
    phase = detail::kPhaseRun;
    const RunResult result = node.run();
    if (result.status() == Status::ClockRewound) {
        return std::nullopt;
    }
    if (!result.ok()) {
        detail::error("node run failed: " + detail::describeRun(result));
        return detail::exitCodeFor(phase, detail::Failure::RunResult);
    }
    return kExitClean;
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

void Cycle::setClockDriver(ClockDriverOptions options)
{
    this->refuseAfterStart("setClockDriver()");
    this->clockDriver_ = std::move(options);
}

bool Cycle::inputsOk() const
{
    return std::ranges::all_of(this->ports_, [](const Port* port) {
        return port->inputOk();
    });
}

std::expected<CycleHealth, Status> Cycle::health() const
{
    const bool notRunning = this->cycle_ == nullptr || !this->nodeOwnsCycle();
    if (notRunning) {
        return std::unexpected(Status::InvalidState);
    }
    CycleHealth         health{};
    const ::HyphaStatus status = hypha_cycle_health(this->cycle_, &health);
    if (status != HYPHA_STATUS_OK) {
        return std::unexpected(Status(status));
    }
    return health;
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
    if (!this->nodeOwnsCycle()) {
        return;
    }
    const ::HyphaStatus status = hypha_cycle_destroy(cycle);
    if (status == HYPHA_STATUS_OK) {
        return;
    }
    detail::warn("a cycle was released while its WaitSet runs; it fails at its next tick");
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
}

void Cycle::requestDeadline(const char* call, Time at, bool armed)
{
    HyphaCycleEmission* const emission = this->link_ ? this->link_->emission : nullptr;
    if (emission == nullptr) {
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

Port::Port(Cycle& owner) : owner_(owner)
{
    this->owner_.addPort(this);
}

Port::~Port()
{
    this->owner_.release();
    this->owner_.removePort(this);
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
    for (const Port* trigger : this->owner_.triggers_) {
        std::optional<detail::StepSamples> step = trigger->stepSamples();
        if (step.has_value() && (!busiest.has_value() || step->samples > busiest->samples)) {
            busiest = std::move(step);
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
    return this->owner_.started_;
}

void Port::refuseAfterStart(const char* call) const
{
    if (this->owner_.started_) {
        throw std::logic_error(
            std::string("hypha: cycle '") + this->owner_.name_ + "': " + call + " after start()"
        );
    }
}

const std::string& Port::cycleName() const
{
    return this->owner_.name_;
}

HyphaCycle* Port::liveCycle() const
{
    const bool live = this->owner_.cycle_ != nullptr && this->owner_.nodeOwnsCycle();
    return live ? this->owner_.cycle_ : nullptr;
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

CycleTimer::CycleTimer(Duration period) : period_(checked(period))
{
}

CycleTimer::CycleTimer(Hz rate) : CycleTimer(detail::periodFromHz(rate))
{
}

CycleTimer::Tick CycleTimer::poll(const CycleTime& time)
{
    const Time now = time.now;
    const bool wentBack = this->anchored_ && now < this->lastPoll_;
    this->lastPoll_ = now;
    if (!this->anchored_ || wentBack) {
        this->anchored_ = true;
        this->next_ = now + this->period_;
        return {};
    }
    if (now < this->next_) {
        return {};
    }
    const int64_t period = this->period_.nanos();
    const int64_t passed = (now - this->next_).nanos() / period + 1;
    this->next_ = this->next_ + Duration::fromNanos(detail::saturatingMul(passed, period));
    return Tick{static_cast<uint64_t>(passed)};
}

Duration CycleTimer::checked(Duration period)
{
    if (period.nanos() <= 0) {
        throw std::invalid_argument("hypha: a CycleTimer period must be positive");
    }
    return period;
}

}  // namespace hypha
