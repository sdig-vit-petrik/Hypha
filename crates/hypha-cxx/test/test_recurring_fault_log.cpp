// A RecurringFault through the log engine: ERROR, or WARN for a drop the design expects
// (#402), each counted.

#include "hypha/detail/report.h"

#include <gtest/gtest.h>

#include <string>

namespace {

int countOccurrences(const std::string& text, const std::string& what)
{
    int count = 0;
    for (size_t at = text.find(what); at != std::string::npos; at = text.find(what, at + 1)) {
        ++count;
    }
    return count;
}

}  // namespace

TEST(RecurringFaultLog, ANoteIsAnErrorAndANoteWarningIsAWarningBothCounted)
{
    hypha::detail::RecurringFault fault;

    ::testing::internal::CaptureStderr();
    EXPECT_EQ(fault.note("hypha: a fault"), 1U);
    EXPECT_EQ(fault.noteWarning("hypha: a drop by design"), 2U);
    const std::string output = ::testing::internal::GetCapturedStderr();

    EXPECT_EQ(countOccurrences(output, "[ERROR]"), 1) << output;
    EXPECT_EQ(countOccurrences(output, "hypha: a fault (occurrence 1)"), 1) << output;
    EXPECT_EQ(countOccurrences(output, "[WARN]"), 1) << output;
    EXPECT_EQ(countOccurrences(output, "hypha: a drop by design (occurrence 2)"), 1) << output;
}
