#include "hypha/backend/cycle.h"
#include "hypha/backend/endpoint_factory.h"
#include "hypha/backend/raw_publisher.h"
#include "hypha/backend/session.h"
#include "hypha/backend/subscriber_handle.h"
#include "hypha/backend/text_readers.h"
#include "hypha/backend/timer.h"
#include "hypha/detail/report.h"
#include "hypha/status.h"
#include "hypha/testing/bus.h"

#include "session_internal.h"

#include <atomic>
#include <cstddef>
#include <cstdint>
#include <expected>
#include <functional>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <utility>

// The endpoints of a testing::Bus: a subscriber that a WaitSet callback drives, a loan that
// is reserved and shrunk. A vehicle build leaves this file out with the C functions it calls.

namespace hypha::backend {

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
    const bridge::Node* node = sessionNode();
    const bool          isRegistered = this->subscription->executorId != 0;
    const bool          isSameSession = this->subscription->generation == sessionGeneration();
    if (node != nullptr && isRegistered && isSameSession) {
        bridge::WaitSet* waitset = defaultWaitSet();
        if (waitset != nullptr) {
            const bridge::Status detached =
                bridge::waitset_detach(*waitset, this->subscription->executorId);
            if (detached.code != HYPHA_STATUS_OK) {
                hypha::detail::error(
                    "a subscription could not detach its registration: status "
                    + std::to_string(detached.code)
                    + "; the registration stays until the WaitSet is destroyed"
                );
            }
        }
        {
            ffi::Handlers&                    registry = ffi::handlers();
            const std::lock_guard<std::mutex> lock(registry.mutex);
            registry.byItem.erase({bridge::WorkKind::Sample, this->subscription->executorId});
        }
        this->subscription->executorId = 0;
    }
    this->subscription.reset();
}

std::expected<SubscriberHandle, Status> attachSubscription(
    const std::string&                                    pattern,
    std::function<void(const hypha::testing::RawSample&)> callback,
    const std::optional<std::string>&                     dataType,
    const std::string&                                    md5,
    const std::string&                                    definition,
    const HyphaSubscriberOptions&                         options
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
        subscribeOnNode(node, pattern, dataType, md5, definition, options, held->subscriber.put());
    if (status != HYPHA_STATUS_OK) {
        return std::unexpected(status);
    }
    bridge::WaitSet* waitset = defaultWaitSet();
    if (waitset == nullptr) {
        held->subscriber.reset();
        return std::unexpected(Status::InvalidState);
    }
    held->generation = sessionGeneration();
    // Held across the attach, so no run hands out a sample before its handler is registered.
    ffi::Handlers&                    registry = ffi::handlers();
    const std::lock_guard<std::mutex> lock(registry.mutex);
    const Status                      registerStatus = hypha_waitset_attach_subscription(
        bridge::toC(waitset), held->subscriber.get(), &held->executorId
    );
    if (registerStatus == HYPHA_STATUS_OK) {
        registry.byItem.emplace(
            ffi::Handlers::Key{bridge::WorkKind::Sample, held->executorId}, held
        );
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

std::expected<std::string, hypha::Status> readSubscriberTopic(const HyphaSubscriber* subscriber)
{
    return readGrownText(::hypha_subscriber_topic, 256, subscriber);
}

}  // namespace hypha::backend

namespace hypha::testing {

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

Timer Bus::timer(Duration period, std::function<void()> callback)
{
    return Timer(require(backend::createTimer(period, std::move(callback)), "timer"));
}

RunResult Bus::run()
{
    return backend::run();
}

RunResult Bus::runFor(Duration limit)
{
    return backend::runFor(limit);
}

}  // namespace hypha::testing
