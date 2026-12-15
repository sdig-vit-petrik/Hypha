// Past 256 modules, a new module name writes under the module "default" instead
// of aborting the process. Its own executable: the module table is process-wide.

#include <hypha_log/hypha_log.h>

#include "test_types.h"

#include <gtest/gtest.h>

#include <string>

TEST(LogModuleOverflow, aModulePast256DoesNotAbortAndUsesTheDefaultModule)
{
    HyphaLogModule last = 1;
    for (int index = 0; index < 300; ++index) {
        const std::string name = "overflow_" + std::to_string(index);
        last = hypha::log::detail::registerModule(name);
    }
    EXPECT_EQ(last, 0U) << "a name past the limit gets the identifier of \"default\"";
    HyphaLogModule refused = 7;
    EXPECT_EQ(
        hypha_log_module_register("overflow_c_abi", 14, &refused), HYPHA_STATUS_RESOURCE_LIMIT
    );
    EXPECT_EQ(refused, 7U) << "the C ABI refuses the name and leaves `out` untouched";
    const std::string out = hypha_test::stderrOf([last] {
        hypha::log::detail::write(last, HYPHA_LOG_LEVEL_ERROR, "line past the module limit");
    });
    EXPECT_EQ(hypha_test::occurrences(out, "line past the module limit"), 1U) << out;
}
