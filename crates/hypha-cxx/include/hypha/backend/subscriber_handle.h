#pragma once

#include "hypha/backend/handles.h"
#include "hypha/hypha_ffi.h"
#include "hypha/input_state.h"
#include "hypha/status.h"

#include <cstdint>
#include <memory>

namespace hypha::backend {

namespace ffi {
struct Subscription;
}

#if defined(HYPHA_FEATURE_TESTING)
/// A subscriber that a WaitSet callback drives: testing::Bus only, a node reads its inputs
/// through its ports.
class SubscriberHandle
{
  public:
    SubscriberHandle();
    explicit SubscriberHandle(std::shared_ptr<ffi::Subscription> held);

    SubscriberHandle(const SubscriberHandle&) = delete;
    SubscriberHandle& operator=(const SubscriberHandle&) = delete;

    SubscriberHandle(SubscriberHandle&& other) noexcept;
    SubscriberHandle& operator=(SubscriberHandle&& other) noexcept;
    ~SubscriberHandle();

    bool              isValid() const;
    HyphaSubscriber*  rawSubscriber() const;
    hypha::InputState state() const;

  private:
    void release();

    std::shared_ptr<ffi::Subscription> subscription;
};

using RawSubscriberHandle = SubscriberHandle;
#endif

class LoanedRawSubscriberHandle
{
  public:
    LoanedRawSubscriberHandle() = default;

    explicit LoanedRawSubscriberHandle(Status initialStatus)
        : subscriber(nullptr), lastStatus(initialStatus)
    {
    }

    explicit LoanedRawSubscriberHandle(
        HyphaSubscriber* value, Status initialStatus = HYPHA_STATUS_OK
    )
        : subscriber(value), lastStatus(initialStatus)
    {
    }

    bool isValid() const
    {
        return static_cast<bool>(this->subscriber);
    }

    /// Transfer endpoint ownership to a managed input source.
    HyphaSubscriber* release()
    {
        return this->subscriber.release();
    }

    Status status() const
    {
        return this->lastStatus;
    }

  private:
    UniqueSubscriber subscriber;
    Status           lastStatus{HYPHA_STATUS_OK};
};

}  // namespace hypha::backend
