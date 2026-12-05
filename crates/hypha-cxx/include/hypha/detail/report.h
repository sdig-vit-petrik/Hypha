#pragma once

/// @file
/// How hypha reports a fault. A deployment error throws at start-up; bad data from the
/// bus is counted, logged and dropped.

#include <atomic>
#include <cstdint>
#include <limits>
#include <string>
#include <string_view>

namespace hypha::detail {

/// What a trigger port brought to the step, for the text of an output past its bound.
struct StepSamples
{
    std::string name;
    size_t      samples;
    size_t      perStep;
};

/// The failure of output @p output past perStep(@p bound) (#409). It names the trigger of
/// the step with the most samples, whose bound an output that sends once per sample copies.
std::string perStepText(const std::string& output, uint32_t bound, const StepSamples* busiest);

/// The failure of output @p output, which sends on @p topic (empty when it has none), for a
/// sample of @p bytes past its payload @p bound (#499). Zero is no bound the output declared.
std::string
tooLargeText(const std::string& output, const std::string& topic, size_t bytes, uint64_t bound);

/// How often a recurring fault repeats in the log, in seconds.
inline constexpr double FAULT_REPEAT_PERIOD_SECONDS = 10.0;

void info(const std::string& message);
void warn(const std::string& message);
void error(const std::string& message);

/// @brief A fault that recurs at message rate: counted always, logged at a
///        bounded rate with the running count attached.
class RecurringFault
{
  public:
    /// @return The total number of occurrences, including this one.
    uint64_t note(const std::string& message);

    /// As note(), logged as a warning: for what the design expects and the run goes on with
    /// (a drop the port counts on purpose), so an ERROR line keeps meaning a fault (#402).
    uint64_t noteWarning(const std::string& message);

  private:
    std::atomic<uint64_t> occurrences{0};
    std::atomic<int64_t>  lastErrorWrite_{std::numeric_limits<int64_t>::min()};
    std::atomic<int64_t>  lastWarningWrite_{std::numeric_limits<int64_t>::min()};
};

/// @brief What Publisher::publishOrWarn() says about a refused message: one warning a
///        second for each publisher, with the count of refusals so far. Copies of a
///        publisher share one.
class RefusalWarning
{
  public:
    void note(const std::string& topic, std::string_view status);

  private:
    static constexpr double WARNING_PERIOD_SECONDS = 1.0;

    std::atomic<uint64_t> refused_{0};
    std::atomic<int64_t>  lastWrite_{std::numeric_limits<int64_t>::min()};
};

}  // namespace hypha::detail
