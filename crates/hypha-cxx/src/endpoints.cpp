#include "hypha/backend/cycle.h"
#include "hypha/backend/endpoint_factory.h"
#include "hypha/backend/raw_publisher.h"
#include "hypha/backend/session.h"
#include "hypha/backend/subscriber_handle.h"
#include "hypha/backend/text_readers.h"
#include "hypha/backend/timer.h"
#include "hypha/detail/report.h"

#include "session_internal.h"

#include <algorithm>
#include <atomic>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <expected>
#include <functional>
#include <memory>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace hypha::backend {

std::optional<size_t> publisherSubscriberCount(const HyphaPublisher* publisher)
{
    size_t count = 0;
    if (hypha_publisher_subscriber_count(publisher, &count) != HYPHA_STATUS_OK) {
        return std::nullopt;
    }
    return count;
}

LoanedBuffer::LoanedBuffer(LoanedBuffer&& other) noexcept
    : loan(std::move(other.loan))
    , writable(std::exchange(other.writable, nullptr))
    , length(std::exchange(other.length, 0))
    , frameworkSentNanos(std::exchange(other.frameworkSentNanos, -1))
{
}

LoanedBuffer& LoanedBuffer::operator=(LoanedBuffer&& other) noexcept
{
    if (this != &other) {
        this->loan = std::move(other.loan);
        this->writable = std::exchange(other.writable, nullptr);
        this->length = std::exchange(other.length, 0);
        this->frameworkSentNanos = std::exchange(other.frameworkSentNanos, -1);
    }
    return *this;
}

Status LoanedBuffer::setFrameworkSent(hypha::Time sent)
{
    if (!this->loan) {
        return HYPHA_STATUS_INVALID_STATE;
    }
    if (sent.nanos() < 0) {
        return HYPHA_STATUS_INVALID_ARGUMENT;
    }
    this->frameworkSentNanos = sent.nanos();
    return HYPHA_STATUS_OK;
}

Status LoanedBuffer::shrink(size_t size)
{
    if (!this->loan) {
        return HYPHA_STATUS_INVALID_STATE;
    }
    const Status status = hypha_loan_shrink(this->loan.get(), size);
    if (status == HYPHA_STATUS_OK) {
        this->length = size;
    }
    return status;
}

LoanedBuffer::LoanedBuffer(HyphaLoan* handle, uint8_t* bytes, size_t size)
    : loan(handle), writable(bytes), length(size)
{
}

HyphaLoan* LoanedBuffer::release()
{
    this->writable = nullptr;
    this->length = 0;
    return this->loan.release();
}

RawPublisherHandle::RawPublisherHandle(
    std::string                  topic,
    std::string                  dataType,
    std::string                  md5,
    const std::string&           definition,
    const HyphaPublisherOptions& qos
)
    : topicName(std::move(topic)), dataTypeName(std::move(dataType)), md5Sum(std::move(md5))
{
    HyphaNode* node = nodeHandle();
    if (node == nullptr) {
        this->creation = HYPHA_STATUS_INVALID_STATE;
        return;
    }
    const Status status = hypha_publish_with_qos(
        node,
        this->topicName.data(),
        this->topicName.size(),
        this->dataTypeName.data(),
        this->dataTypeName.size(),
        this->md5Sum.data(),
        this->md5Sum.size(),
        definition.data(),
        definition.size(),
        &qos,
        this->publisher.put()
    );
    this->creation = status;
    this->valid = status == HYPHA_STATUS_OK;
}

RawPublisherHandle::RawPublisherHandle(RawPublisherHandle&& other) noexcept
{
    this->take(std::move(other));
}

RawPublisherHandle& RawPublisherHandle::operator=(RawPublisherHandle&& other) noexcept
{
    if (this != &other) {
        this->take(std::move(other));
    }
    return *this;
}

Status RawPublisherHandle::publish(const std::vector<uint8_t>& bytes) const
{
    if (!this->valid) {
        return HYPHA_STATUS_INVALID_STATE;
    }
    HyphaLoan*   loan = nullptr;
    uint8_t*     buffer = nullptr;
    const Status loanStatus =
        hypha_publisher_loan_frame(this->publisher.get(), bytes.size(), &loan, &buffer);
    if (loanStatus != HYPHA_STATUS_OK) {
        return loanStatus;
    }
    if (!bytes.empty()) {
        std::memcpy(buffer, bytes.data(), bytes.size());
    }
    return hypha_loan_send(loan, -1);
}

std::expected<LoanedBuffer, Status> RawPublisherHandle::loan(size_t size) const
{
    if (!this->valid) {
        return std::unexpected(Status(HYPHA_STATUS_INVALID_STATE));
    }
    HyphaLoan*   loaned = nullptr;
    uint8_t*     bytes = nullptr;
    const Status loanStatus =
        hypha_publisher_loan_frame(this->publisher.get(), size, &loaned, &bytes);
    if (loanStatus != HYPHA_STATUS_OK) {
        return std::unexpected(Status(loanStatus));
    }
    return LoanedBuffer(loaned, bytes, size);
}

std::expected<LoanedBuffer, Status> RawPublisherHandle::reserve(size_t size) const
{
    if (!this->valid) {
        return std::unexpected(Status(HYPHA_STATUS_INVALID_STATE));
    }
    HyphaLoan*   loaned = nullptr;
    uint8_t*     bytes = nullptr;
    const Status loanStatus =
        hypha_publisher_reserve_frame(this->publisher.get(), size, &loaned, &bytes);
    if (loanStatus != HYPHA_STATUS_OK) {
        return std::unexpected(Status(loanStatus));
    }
    return LoanedBuffer(loaned, bytes, size);
}

Status RawPublisherHandle::publishLoan(LoanedBuffer&& loaned) const
{
    if (!this->valid) {
        return HYPHA_STATUS_INVALID_STATE;
    }
    const int64_t stamp = loaned.frameworkSentNanos;
    HyphaLoan*    handle = loaned.release();
    if (handle == nullptr) {
        return HYPHA_STATUS_INVALID_ARGUMENT;
    }
    return hypha_loan_send(handle, stamp);
}

std::optional<size_t> RawPublisherHandle::subscriberCount() const
{
    if (!this->valid) {
        return std::nullopt;
    }
    return publisherSubscriberCount(this->publisher.get());
}

HyphaPublisher* RawPublisherHandle::transfer()
{
    this->valid = false;
    return this->publisher.release();
}

void RawPublisherHandle::take(RawPublisherHandle&& other)
{
    this->topicName = std::move(other.topicName);
    this->dataTypeName = std::move(other.dataTypeName);
    this->md5Sum = std::move(other.md5Sum);
    this->publisher = std::move(other.publisher);
    this->valid = std::exchange(other.valid, false);
    this->creation = other.creation;
}

SubscriberHandle::SubscriberHandle() = default;

SubscriberHandle::SubscriberHandle(std::shared_ptr<ffi::Subscription> held)
    : subscription(std::move(held))
{
}

SubscriberHandle::SubscriberHandle(SubscriberHandle&& other) noexcept
    : subscription(std::move(other.subscription))
{
    other.subscription.reset();
}

SubscriberHandle& SubscriberHandle::operator=(SubscriberHandle&& other) noexcept
{
    if (this != &other) {
        this->release();
        this->subscription = std::move(other.subscription);
        other.subscription.reset();
    }
    return *this;
}

SubscriberHandle::~SubscriberHandle()
{
    this->release();
}

bool SubscriberHandle::isValid() const
{
    return this->subscription && this->subscription->active.load(std::memory_order_acquire);
}

HyphaSubscriber* SubscriberHandle::rawSubscriber() const
{
    return this->subscription ? this->subscription->subscriber.get() : nullptr;
}

hypha::InputState SubscriberHandle::state() const
{
    const HyphaSubscriber* subscriber = this->rawSubscriber();
    if (subscriber == nullptr) {
        return {};
    }
    HyphaInputState raw{};
    raw.size = sizeof(raw);
    require(Status(hypha_subscriber_state(subscriber, &raw)), "subscriber state");
    return toInputState(raw);
}

void SubscriberHandle::release()
{
    if (!this->subscription) {
        return;
    }
    this->subscription->active.store(false, std::memory_order_release);
    HyphaNode* node = nodeHandle();
    const bool isRegistered = this->subscription->executorId != 0;
    const bool isSameSession = this->subscription->generation == sessionGeneration();
    if (node != nullptr && isRegistered && isSameSession) {
        HyphaWaitSet* waitset = defaultWaitSet();
        if (waitset != nullptr) {
            const ::HyphaStatus status =
                hypha_waitset_detach(waitset, this->subscription->executorId);
            if (status != HYPHA_STATUS_OK) {
                hypha::detail::error(
                    "a subscription could not detach its registration: status "
                    + std::to_string(static_cast<int>(status))
                    + "; the registration stays until the WaitSet is destroyed"
                );
            }
        }
        {
            ffi::Handlers&                    registry = ffi::handlers();
            const std::lock_guard<std::mutex> lock(registry.mutex);
            registry.byItem.erase({HYPHA_WORK_SAMPLE, this->subscription->executorId});
        }
        this->subscription->executorId = 0;
    }
    this->subscription.reset();
}

::HyphaStatus subscribeOnNode(
    HyphaNode*                        node,
    const std::string&                pattern,
    const std::optional<std::string>& dataType,
    const std::string&                md5,
    const std::string&                definition,
    const HyphaSubscriberOptions&     qos,
    HyphaSubscriber**                 out
)
{
    const char*  typeName = dataType.has_value() ? dataType->data() : nullptr;
    const size_t typeLength = dataType.has_value() ? dataType->size() : 0;
    return hypha_subscribe_typed(
        node,
        pattern.data(),
        pattern.size(),
        typeName,
        typeLength,
        md5.data(),
        md5.size(),
        definition.data(),
        definition.size(),
        &qos,
        out
    );
}

LoanedRawSubscriberHandle openLoanedSubscriber(
    const std::string&            pattern,
    const std::string&            dataType,
    const std::string&            md5,
    const std::string&            definition,
    const HyphaSubscriberOptions& qos
)
{
    HyphaNode* node = nodeHandle();
    if (node == nullptr) {
        return LoanedRawSubscriberHandle(HYPHA_STATUS_INVALID_ARGUMENT);
    }
    HyphaSubscriber* subscriber = nullptr;
    const Status     status = subscribeOnNode(
        node, pattern, std::optional<std::string>(dataType), md5, definition, qos, &subscriber
    );
    if (status != HYPHA_STATUS_OK) {
        return LoanedRawSubscriberHandle(status);
    }
    return LoanedRawSubscriberHandle(subscriber, status);
}

LoanedRawSubscriberHandle subscribeLoanedTypedWithQos(
    const std::string&            pattern,
    const std::string&            dataType,
    const std::string&            md5,
    const std::string&            definition,
    const HyphaSubscriberOptions& qos
)
{
    return openLoanedSubscriber(pattern, dataType, md5, definition, qos);
}

RawPublisherHandle publishRawWithQos(
    const std::string&           topic,
    const std::string&           dataType,
    const std::string&           md5,
    const std::string&           definition,
    const HyphaPublisherOptions& qos
)
{
    return RawPublisherHandle(topic, dataType, md5, definition, qos);
}

std::expected<SubscriberHandle, Status> attachSubscription(
    const std::string&                           pattern,
    std::function<void(const hypha::RawSample&)> callback,
    const std::optional<std::string>&            dataType,
    const std::string&                           md5,
    const std::string&                           definition,
    const HyphaSubscriberOptions&                qos
)
{
    HyphaNode* node = nodeHandle();
    if (node == nullptr) {
        return std::unexpected(Status::InvalidState);
    }
    std::shared_ptr<ffi::Subscription> held = std::make_shared<ffi::Subscription>();
    held->pattern = pattern;
    held->callback = std::move(callback);
    const Status status =
        subscribeOnNode(node, pattern, dataType, md5, definition, qos, held->subscriber.put());
    if (status != HYPHA_STATUS_OK) {
        return std::unexpected(status);
    }
    HyphaWaitSet* waitset = defaultWaitSet();
    if (waitset == nullptr) {
        held->subscriber.reset();
        return std::unexpected(Status::InvalidState);
    }
    held->generation = sessionGeneration();
    // Held across the attach, so no run hands out a sample before its handler is registered.
    ffi::Handlers&                    registry = ffi::handlers();
    const std::lock_guard<std::mutex> lock(registry.mutex);
    const Status                      registerStatus =
        hypha_waitset_attach_subscription(waitset, held->subscriber.get(), &held->executorId);
    if (registerStatus == HYPHA_STATUS_OK) {
        registry.byItem.emplace(ffi::Handlers::Key{HYPHA_WORK_SAMPLE, held->executorId}, held);
    }
    if (registerStatus != HYPHA_STATUS_OK) {
        held->subscriber.reset();
        hypha::detail::error(
            "subscription '" + pattern + "' was refused by the WaitSet: status "
            + std::to_string(registerStatus.asInt())
        );
        return std::unexpected(registerStatus);
    }
    return SubscriberHandle(held);
}

std::expected<SubscriberHandle, Status> subscribeTypedWithQos(
    const std::string&                           pattern,
    const std::string&                           dataType,
    std::function<void(const hypha::RawSample&)> callback,
    const std::string&                           md5,
    const std::string&                           definition,
    const HyphaSubscriberOptions&                qos
)
{
    return attachSubscription(pattern, std::move(callback), dataType, md5, definition, qos);
}

TimerHandle::TimerHandle() = default;

TimerHandle::TimerHandle(std::shared_ptr<ffi::TimerState> held) : timer(std::move(held))
{
}

TimerHandle::TimerHandle(TimerHandle&& other) noexcept : timer(std::move(other.timer))
{
    other.timer.reset();
}

TimerHandle& TimerHandle::operator=(TimerHandle&& other) noexcept
{
    if (this != &other) {
        this->release();
        this->timer = std::move(other.timer);
        other.timer.reset();
    }
    return *this;
}

TimerHandle::~TimerHandle()
{
    this->release();
}

bool TimerHandle::isValid() const
{
    return static_cast<bool>(this->timer) && this->timer->active.load(std::memory_order_acquire);
}

uint64_t TimerHandle::missedCount() const
{
    return this->timer ? this->timer->missed.load(std::memory_order_relaxed) : 0U;
}

void TimerHandle::release()
{
    if (!this->timer) {
        return;
    }
    this->timer->active.store(false, std::memory_order_release);
    HyphaNode* node = nodeHandle();
    const bool isRegistered = this->timer->executorId != 0;
    const bool isSameSession = this->timer->generation == sessionGeneration();
    if (node != nullptr && isRegistered && isSameSession) {
        HyphaWaitSet* waitset = defaultWaitSet();
        if (waitset != nullptr) {
            const Status status = hypha_waitset_detach(waitset, this->timer->executorId);
            if (status != HYPHA_STATUS_OK) {
                hypha::detail::error(
                    "a timer could not detach its registration: status "
                    + std::to_string(hypha::Status(status).asInt())
                    + "; the registration stays until the WaitSet is destroyed"
                );
            }
        }
        {
            ffi::Handlers&                    registry = ffi::handlers();
            const std::lock_guard<std::mutex> lock(registry.mutex);
            registry.byItem.erase({HYPHA_WORK_TIMER, this->timer->executorId});
        }
        this->timer->executorId = 0;
    }
    this->timer.reset();
}

std::expected<TimerHandle, Status> createTimer(Duration period, std::function<void()> callback)
{
    std::shared_ptr<ffi::TimerState> held = std::make_shared<ffi::TimerState>();
    held->callback = std::move(callback);
    HyphaWaitSet* waitset = defaultWaitSet();
    if (waitset == nullptr) {
        held->active.store(false, std::memory_order_release);
        return std::unexpected(Status::InvalidState);
    }
    const uint64_t periodNanos = period.nanos() > 0 ? static_cast<uint64_t>(period.nanos()) : 0U;
    held->generation = sessionGeneration();
    // Held across the attach, so no run hands out a period before its handler is registered.
    ffi::Handlers&                    registry = ffi::handlers();
    const std::lock_guard<std::mutex> lock(registry.mutex);
    const Status status = hypha_waitset_attach_timer(waitset, periodNanos, &held->executorId);
    if (status != HYPHA_STATUS_OK) {
        held->active.store(false, std::memory_order_release);
        return std::unexpected(status);
    }
    registry.byItem.emplace(ffi::Handlers::Key{HYPHA_WORK_TIMER, held->executorId}, held);
    return TimerHandle(held);
}

std::expected<HyphaCycle*, ::HyphaStatus>
createCycle(HyphaWaitSet* waitset, std::string_view name, uint64_t periodNanos, uint64_t& id)
{
    HyphaCycle*         created = nullptr;
    const ::HyphaStatus status =
        hypha_cycle_create(waitset, name.data(), name.size(), periodNanos, &created, &id);
    if (status != HYPHA_STATUS_OK) {
        return std::unexpected(status);
    }
    return created;
}

std::expected<UniqueInputSource, ::HyphaStatus>
createInputSource(HyphaWaitSet* waitset, HyphaSubscriber* subscriber)
{
    HyphaInputSource*   created = nullptr;
    const ::HyphaStatus status = hypha_input_source_create(waitset, subscriber, &created);
    if (status != HYPHA_STATUS_OK) {
        if (subscriber != nullptr) {
            hypha_subscriber_destroy(subscriber);
        }
        return std::unexpected(status);
    }
    return UniqueInputSource(created);
}

hypha::InputState toInputState(const HyphaInputState& raw)
{
    hypha::InputState state{};
    state.hasCapture = raw.has_capture != 0;
    if (state.hasCapture) {
        const HyphaInputCapture& capture = raw.capture;
        state.capture = {
            .verdict = static_cast<InputVerdict>(capture.verdict),
            .stagnant = capture.stagnant != 0,
            .late = capture.late != 0,
            .ok = capture.ok != 0,
            .ageNanos = capture.age_nanos,
            .receivedTotal = capture.received_total,
            .heldSequence =
                capture.has_held != 0 ? std::optional(capture.held_sequence) : std::nullopt,
            .sampleCount = capture.sample_count,
            .workLimitDrops = capture.work_limit_drops,
        };
    }
    state.loss = {raw.loss.overflow, raw.loss.work_limit, raw.loss.sequence};
    state.ageRejections = raw.age_rejections;
    state.transport = {
        raw.transport.not_newer,
        raw.transport.invalid_frame,
        raw.transport.corrupt_payload,
        raw.transport.schema_mismatch,
        raw.transport.loan_budget,
        raw.transport.loan_held,
        raw.transport.loan_refused,
    };
    return state;
}

std::expected<CycleStateRead, ::HyphaStatus> readCycleState(const HyphaCycle* cycle)
{
    HyphaCycleState head{};
    head.size = sizeof(head);
    // A cycle with inputs answers the call without room with its count and TooLarge.
    const ::HyphaStatus counted = hypha_cycle_state(cycle, &head, nullptr, 0);
    if (counted != HYPHA_STATUS_OK && counted != HYPHA_STATUS_TOO_LARGE) {
        return std::unexpected(counted);
    }
    std::vector<HyphaInputState> raw(head.input_count);
    for (HyphaInputState& input : raw) {
        input.size = sizeof(input);
    }
    const ::HyphaStatus read = hypha_cycle_state(cycle, &head, raw.data(), raw.size());
    if (read != HYPHA_STATUS_OK) {
        return std::unexpected(read);
    }
    CycleStateRead state{head.health, {}};
    state.inputs.reserve(raw.size());
    for (const HyphaInputState& input : raw) {
        state.inputs.push_back(toInputState(input));
    }
    return state;
}

::HyphaStatus cycleBindOutput(
    HyphaCycle* cycle, HyphaPublisher* endpoint, uint32_t maxMessagesPerStep, uint32_t* outIndex
)
{
    const ::HyphaStatus bound =
        hypha_cycle_bind_output(cycle, endpoint, maxMessagesPerStep, outIndex);
    if (bound != HYPHA_STATUS_OK) {
        hypha_publisher_destroy(endpoint);
    }
    return bound;
}

namespace {

::HyphaStatus bindInputSupervisionOnce(
    const InputSupervisionRequest& request,
    HyphaInputSupervisionResult*   out,
    char*                          detail,
    size_t                         capacity,
    size_t*                        detailLength
)
{
    HyphaInputSupervisionRequest raw{};
    raw.node = request.node;
    raw.name = request.name.data();
    raw.name_len = request.name.size();
    raw.unsupervised = request.unsupervised;
    raw.check_stagnation = request.checkStagnation;
    raw.takes_topic = request.takesTopic;
    return hypha_cycle_bind_input_supervision(
        request.cycle, request.index, &raw, out, detail, capacity, detailLength
    );
}

}  // namespace

InputSupervisionResult bindInputSupervision(const InputSupervisionRequest& request)
{
    HyphaInputSupervisionResult attached{};
    std::string                 detail(256, '\0');
    size_t                      detailLength = 0;
    ::HyphaStatus               status =
        bindInputSupervisionOnce(request, &attached, detail.data(), detail.size(), &detailLength);
    if (status == HYPHA_STATUS_TOO_LARGE) {
        detail.resize(detailLength);
        status = bindInputSupervisionOnce(
            request, &attached, detail.data(), detail.size(), &detailLength
        );
    }
    detail.resize(detailLength);
    InputSupervisionResult result;
    result.status = status;
    result.attached = attached.attached != 0;
    result.silenceNanos = attached.limits.silence_nanos;
    result.detail = std::move(detail);
    return result;
}

}  // namespace hypha::backend
