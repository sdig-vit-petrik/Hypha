#pragma once

#include "hypha/status.h"
#include "hypha_base/clock.h"

#include <cstdint>
#include <expected>
#include <functional>
#include <memory>

namespace hypha::backend {

namespace ffi {
struct TimerState;
}

class TimerHandle
{
  public:
    TimerHandle();
    explicit TimerHandle(std::shared_ptr<ffi::TimerState> held);

    TimerHandle(const TimerHandle&) = delete;
    TimerHandle& operator=(const TimerHandle&) = delete;

    TimerHandle(TimerHandle&& other) noexcept;
    TimerHandle& operator=(TimerHandle&& other) noexcept;
    ~TimerHandle();

    bool     isValid() const;
    uint64_t missedCount() const;

  private:
    void release();

    std::shared_ptr<ffi::TimerState> timer;
};

std::expected<TimerHandle, Status> createTimer(Duration period, std::function<void()> callback);

}  // namespace hypha::backend
