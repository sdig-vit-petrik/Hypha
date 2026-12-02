// A valid module name compiles and registers. An invalid name is refused at
// compile time: see log_module_name_invalid.cpp, which a CTest must fail to build.

#include <hypha_log/hypha_log.h>

#include "test_types.h"

#include <gtest/gtest.h>

#include <string>

HYPHA_LOG_MODULE_INIT("test/log_module_name_Valid_09")

static_assert(hypha::log::detail::isValidModuleName("a"));
static_assert(hypha::log::detail::isValidModuleName("scan_cycle"));
static_assert(hypha::log::detail::isValidModuleName("hypha/transport"));
static_assert(hypha::log::detail::isValidModuleName(
    "0123456789012345678901234567890123456789012345678901234567890123"
));
static_assert(!hypha::log::detail::isValidModuleName(""));
static_assert(!hypha::log::detail::isValidModuleName("has space"));
static_assert(!hypha::log::detail::isValidModuleName("dash-name"));
static_assert(!hypha::log::detail::isValidModuleName("dot.name"));
static_assert(!hypha::log::detail::isValidModuleName(
    "01234567890123456789012345678901234567890123456789012345678901234"
));

TEST(LogModuleName, aValidNameRegistersAndALineWrites)
{
    const std::string out = hypha_test::stderrOf([] {
        HYPHA_LOG_ERROR("module {}", "test/log_module_name_Valid_09");
    });
    EXPECT_EQ(hypha_test::occurrences(out, "module test/log_module_name_Valid_09"), 1U) << out;
}

TEST(LogModuleName, theSameNameGivesTheSameModuleIdentifier)
{
    const std::string name = "test/log_module_name_Valid_09";
    HyphaLogModule    first = 0;
    HyphaLogModule    second = 0;
    ASSERT_EQ(hypha_log_module_register(name.data(), name.size(), &first), HYPHA_STATUS_OK);
    ASSERT_EQ(hypha_log_module_register(name.data(), name.size(), &second), HYPHA_STATUS_OK);
    EXPECT_EQ(first, second);
}
