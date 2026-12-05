#include "hypha/detail/report.h"

#include "hypha/backend/abi.h"
#include <hypha_log/hypha_log.h>

#include <atomic>
#include <cstdint>
#include <cstdio>
#include <limits>
#include <string>
#include <string_view>

namespace hypha::detail {

static_assert(std::numeric_limits<int64_t>::min() == ::hypha::log::detail::NEVER_WRITTEN);

namespace {

HyphaLogModule hyphaLogTuModule()
{
    static const HyphaLogModule module = ::hypha::log::detail::registerModule("hypha");
    return module;
}

bool canLogAcrossAbi()
{
    return ::hypha::backend::verifyAbi();
}

}  // namespace

std::string
tooLargeText(const std::string& output, const std::string& topic, size_t bytes, uint64_t bound)
{
    std::string text = "hypha: output '" + output + "'";
    if (!topic.empty()) {
        text += " (" + topic + ")";
    }
    text += ": a sample of " + std::to_string(bytes) + " bytes is larger than ";
    text += bound == 0 ? std::string("the payload of a frame")
                       : "its bound, " + std::to_string(bound) + " bytes";
    return text;
}

std::string perStepText(const std::string& output, uint32_t bound, const StepSamples* busiest)
{
    std::string text = "hypha: output '" + output + "' exceeded its perStep("
                     + std::to_string(bound) + ") bound in one step (the default is 1)";
    if (busiest != nullptr && busiest->samples > bound) {
        text += "; trigger '" + busiest->name + "' brought " + std::to_string(busiest->samples)
              + " samples to this step: an output that sends once for each of them declares its "
                "input's bound, perStep("
              + std::to_string(busiest->perStep) + ")";
    }
    return text;
}

void info(const std::string& message)
{
    if (canLogAcrossAbi()) {
        HYPHA_LOG_INFO("{}", message);
    } else {
        static_cast<void>(std::fprintf(stderr, "hypha: %s\n", message.c_str()));
    }
}

void warn(const std::string& message)
{
    if (canLogAcrossAbi()) {
        HYPHA_LOG_WARN("{}", message);
    } else {
        static_cast<void>(std::fprintf(stderr, "hypha: %s\n", message.c_str()));
    }
}

void error(const std::string& message)
{
    if (canLogAcrossAbi()) {
        HYPHA_LOG_ERROR("{}", message);
    } else {
        static_cast<void>(std::fprintf(stderr, "hypha: %s\n", message.c_str()));
    }
}

uint64_t RecurringFault::note(const std::string& message)
{
    const uint64_t total = this->occurrences.fetch_add(1, std::memory_order_relaxed) + 1;
    if (canLogAcrossAbi()) {
        const HyphaLogModule module = hyphaLogTuModule();
        if (::hypha::log::detail::enabled(module, HYPHA_LOG_LEVEL_ERROR)
            && ::hypha::log::detail::throttlePermits(
                module, this->lastErrorWrite_, FAULT_REPEAT_PERIOD_SECONDS
            )) {
            ::hypha::log::detail::write(
                module, HYPHA_LOG_LEVEL_ERROR, "{} (occurrence {})", message, total
            );
        }
    } else if (total == 1) {
        static_cast<void>(std::fprintf(stderr, "hypha: %s\n", message.c_str()));
    }
    return total;
}

uint64_t RecurringFault::noteWarning(const std::string& message)
{
    const uint64_t total = this->occurrences.fetch_add(1, std::memory_order_relaxed) + 1;
    if (canLogAcrossAbi()) {
        const HyphaLogModule module = hyphaLogTuModule();
        if (::hypha::log::detail::enabled(module, HYPHA_LOG_LEVEL_WARN)
            && ::hypha::log::detail::throttlePermits(
                module, this->lastWarningWrite_, FAULT_REPEAT_PERIOD_SECONDS
            )) {
            ::hypha::log::detail::write(
                module, HYPHA_LOG_LEVEL_WARN, "{} (occurrence {})", message, total
            );
        }
    } else if (total == 1) {
        static_cast<void>(std::fprintf(stderr, "hypha: %s\n", message.c_str()));
    }
    return total;
}

void RefusalWarning::note(const std::string& topic, std::string_view status)
{
    const uint64_t total = this->refused_.fetch_add(1, std::memory_order_relaxed) + 1;
    if (canLogAcrossAbi()) {
        const HyphaLogModule module = hyphaLogTuModule();
        if (::hypha::log::detail::enabled(module, HYPHA_LOG_LEVEL_WARN)
            && ::hypha::log::detail::throttlePermits(
                module, this->lastWrite_, WARNING_PERIOD_SECONDS
            )) {
            ::hypha::log::detail::write(
                module,
                HYPHA_LOG_LEVEL_WARN,
                "topic '{}': message not sent: {} ({} refused so far)",
                topic,
                status,
                total
            );
        }
    } else if (total == 1) {
        static_cast<void>(std::fprintf(
            stderr,
            "hypha: topic '%s': message not sent: %.*s\n",
            topic.c_str(),
            static_cast<int>(status.size()),
            status.data()
        ));
    }
}

}  // namespace hypha::detail
