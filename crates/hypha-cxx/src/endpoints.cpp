#include "hypha/backend/cycle.h"
#include "hypha/backend/endpoint_factory.h"
#include "hypha/backend/raw_publisher.h"
#include "hypha/backend/service.h"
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
    if (hypha_publisher_subscriber_count(publisher, &count) == 0) {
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

uint64_t SubscriberHandle::missingSequences() const
{
    const HyphaSubscriber* subscriber = this->rawSubscriber();
    if (subscriber == nullptr) {
        return 0;
    }
    uint64_t count = 0;
    require(
        Status(hypha_subscriber_missing_sequences(subscriber, &count)),
        "subscriber missing sequences"
    );
    return count;
}

hypha::SubscriberMetrics SubscriberHandle::counters() const
{
    hypha::SubscriberMetrics metrics{};
    const HyphaSubscriber*   subscriber = this->rawSubscriber();
    if (subscriber == nullptr) {
        return metrics;
    }
    static_assert(sizeof(HyphaSubscriberCounters) == 9 * sizeof(uint64_t));
    HyphaSubscriberCounters raw{};
    require(Status(hypha_subscriber_counters(subscriber, &raw)), "subscriber counters");
    metrics.sequenceGap = raw.sequence_gap;
    metrics.invalidFrame = raw.invalid_frame;
    metrics.corruptPayload = raw.corrupt_payload;
    metrics.schemaMismatch = raw.schema_mismatch;
    metrics.invalidTimestamp = raw.invalid_timestamp;
    metrics.loanBudget = raw.loan_budget;
    metrics.loanHeld = raw.loan_held;
    metrics.loanRefused = raw.loan_refused;
    if (raw.other_schemas != HYPHA_NOT_CHECKED) {
        metrics.otherSchemas = raw.other_schemas;
    }
    return metrics;
}

void SubscriberHandle::release()
{
    if (!this->subscription) {
        return;
    }
    this->subscription->active.store(false, std::memory_order_release);
    HyphaNode* node = nodeHandle();
    const bool isRegistered = this->subscription->executorId != 0;
    if (node != nullptr && isRegistered) {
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
    auto*           retained = new ffi::SubscriptionPtr(held);
    HyphaAttachment record{};
    record.kind = HYPHA_ATTACH_SUBSCRIPTION;
    record.subscriber = held->subscriber.get();
    record.subscription_callback = &ffi::deliver;
    record.context = retained;
    record.release = &ffi::releaseSubscription;
    const Status registerStatus = hypha_waitset_attach(waitset, &record, &held->executorId);
    if (registerStatus != HYPHA_STATUS_OK) {
        delete retained;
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
    if (node != nullptr && isRegistered) {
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
    held->attachmentRef = held;
    HyphaAttachment record{};
    record.kind = HYPHA_ATTACH_TIMER;
    record.period_nanos = periodNanos;
    record.periodic_callback = &ffi::fireTimer;
    record.context = held.get();
    record.release = &ffi::releaseTimerAttachment;
    const Status status = hypha_waitset_attach(waitset, &record, &held->executorId);
    if (status != HYPHA_STATUS_OK) {
        held->attachmentRef.reset();
        held->active.store(false, std::memory_order_release);
        return std::unexpected(status);
    }
    return TimerHandle(held);
}

std::expected<HyphaCycle*, ::HyphaStatus> createCycle(
    HyphaWaitSet*       waitset,
    std::string_view    name,
    uint64_t            periodNanos,
    HyphaCycleStep      step,
    void*               context,
    HyphaContextRelease release
)
{
    HyphaCycle*         created = nullptr;
    const ::HyphaStatus status = hypha_cycle_create(
        waitset, name.data(), name.size(), periodNanos, step, context, release, &created
    );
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

std::string ServiceDeclaration::describe(const char* table) const
{
    return this->literal ? "service '" + this->name + "'"
                         : std::string("ports.") + table + "." + this->name;
}

HyphaServiceDesc descriptionOf(const ServiceDeclaration& declaration)
{
    HyphaServiceDesc desc{};
    desc.name = declaration.name.data();
    desc.name_len = declaration.name.size();
    desc.literal = declaration.literal ? 1 : 0;
    desc.type_name = declaration.typeName.data();
    desc.type_name_len = declaration.typeName.size();
    desc.md5 = declaration.md5.data();
    desc.md5_len = declaration.md5.size();
    const ServicePolicy& policy = declaration.policy;
    desc.policy.name = policy.name.data();
    desc.policy.name_len = policy.name.size();
    desc.policy.clients = policy.clients;
    desc.policy.outstanding = policy.outstanding;
    desc.policy.request_bytes = policy.requestBytes;
    desc.policy.response_bytes = policy.responseBytes;
    desc.policy.timeout_nanos = static_cast<uint64_t>(std::max<int64_t>(policy.timeout.nanos(), 0));
    desc.request_definition = declaration.requestDefinition.data();
    desc.request_definition_len = declaration.requestDefinition.size();
    desc.response_definition = declaration.responseDefinition.data();
    desc.response_definition_len = declaration.responseDefinition.size();
    return desc;
}

void throwServiceFailure(const ServiceDeclaration& declaration, const char* table, Status status)
{
    const std::string text = detail::failureText(declaration.describe(table), status, lastError());
    const bool        configuration = status == Status::QosMismatch
                                   || (!declaration.literal && status == Status::InvalidArgument);
    if (configuration) {
        throw ConfigError(text);
    }
    throw std::runtime_error(text);
}

HyphaNode* serviceNode(const ServiceDeclaration& declaration, const char* table)
{
    HyphaNode* node = nodeHandle();
    if (node == nullptr) {
        throw std::runtime_error(
            detail::failureText(declaration.describe(table), Status::InvalidState)
            + ": no session exists; create a named hypha::Node first"
        );
    }
    return node;
}

UniqueServer createServer(
    const ServiceDeclaration& declaration,
    HyphaServeCallback        serve,
    void*                     context,
    HyphaContextRelease       release
)
{
    HyphaNode* node = nullptr;
    try {
        node = serviceNode(declaration, "servers");
    } catch (...) {
        if (release != nullptr) {
            release(context);
        }
        throw;
    }
    const HyphaServiceDesc desc = descriptionOf(declaration);
    UniqueServer           server;
    const Status           status =
        hypha_service_server_create(node, &desc, serve, context, release, server.put());
    if (status != Status::Ok) {
        throwServiceFailure(declaration, "servers", status);
    }
    return server;
}

UniqueClient createClient(const ServiceDeclaration& declaration)
{
    HyphaNode*             node = serviceNode(declaration, "clients");
    const HyphaServiceDesc desc = descriptionOf(declaration);
    UniqueClient           client;
    const Status           status = hypha_service_client_create(node, &desc, client.put());
    if (status != Status::Ok) {
        throwServiceFailure(declaration, "clients", status);
    }
    return client;
}

HyphaClientStatus clientStatus(const HyphaClient* client)
{
    HyphaClientStatus status{};
    if (client != nullptr) {
        require(Status(hypha_client_status(client, &status)), "service client status");
    }
    return status;
}

void throwCallFailure(std::string_view what, Status status)
{
    throw std::runtime_error(detail::failureText(what, status, lastError()));
}

}  // namespace hypha::backend
