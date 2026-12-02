// A translation unit without HYPHA_LOG_MODULE_INIT writes to the module "default".

#include <hypha_log/hypha_log.h>

#include "test_types.h"

#include <gtest/gtest.h>

#include <string>

TEST(LogModuleDefault, aTranslationUnitWithoutInitWritesALine)
{
    const std::string out = hypha_test::stderrOf([] {
        HYPHA_LOG_ERROR("line from the default module");
    });
    EXPECT_EQ(hypha_test::occurrences(out, "line from the default module"), 1U) << out;
}
