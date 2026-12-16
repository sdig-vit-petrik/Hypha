// A library that reports another ABI revision, or another build of the bridge, must be
// refused before any node or configuration call crosses the ABI.
// This executable defines its own hypha_abi_revision(), which takes precedence over
// libhypha_ffi, and counts calls to the startup entry points.

#include "hypha/backend/abi.h"
#include "hypha/config.h"
#include "hypha/hypha_ffi.h"
#include "hypha/node.h"
#include "hypha/testing/bus.h"

#include <gtest/gtest.h>

#include <stdexcept>
#include <string>

namespace {

int abiCallsPastTheCheck = 0;
int reportedRevision = 0;

}  // namespace

extern "C" {

uint32_t hypha_abi_revision(void)
{
    return static_cast<uint32_t>(reportedRevision);
}

HyphaStatus hypha_node_create(
    const char*, size_t, const char*, size_t, const struct HyphaConfig*, struct HyphaNode**
)
{
    ++abiCallsPastTheCheck;
    return HYPHA_STATUS_BACKEND;
}

HyphaStatus hypha_config_create(const char*, size_t, struct HyphaConfig**)
{
    ++abiCallsPastTheCheck;
    return HYPHA_STATUS_BACKEND;
}

}  // extern "C"

namespace {

bool applicationWasConstructed = false;

class UnreachableApp final : public hypha::Node
{
  public:
    UnreachableApp()
    {
        applicationWasConstructed = true;
    }

    void step(const hypha::CycleTime&) override
    {
    }
};

class AbiMismatch : public ::testing::Test
{
  protected:
    void SetUp() override
    {
        abiCallsPastTheCheck = 0;
        applicationWasConstructed = false;
        reportedRevision = static_cast<int>(HYPHA_ABI_REVISION) + 1;
    }
};

TEST_F(AbiMismatch, TheDiagnosticNamesBothRevisions)
{
    std::string diagnostic;

    EXPECT_FALSE(hypha::backend::verifyAbi(&diagnostic));

    const std::string expected = "hypha ABI revision mismatch: SDK expects "
                               + std::to_string(HYPHA_ABI_REVISION) + ", library reports "
                               + std::to_string(reportedRevision);
    EXPECT_EQ(diagnostic, expected);
}

TEST_F(AbiMismatch, TheExactRevisionIsAccepted)
{
    reportedRevision = static_cast<int>(HYPHA_ABI_REVISION);

    EXPECT_TRUE(hypha::backend::verifyAbi());
}

TEST_F(AbiMismatch, AnOlderLibraryIsRefusedToo)
{
    reportedRevision = static_cast<int>(HYPHA_ABI_REVISION) - 1;

    EXPECT_FALSE(hypha::backend::verifyAbi());
}

TEST(BridgeMismatch, TheIdOfTheLibraryMustEqualTheIdOfTheGlue)
{
    EXPECT_TRUE(hypha::backend::bridgeIdMatches(0x1234U, 0x1234U));
    EXPECT_FALSE(hypha::backend::bridgeIdMatches(0x1234U, 0x1235U));
}

TEST(BridgeMismatch, TheDiagnosticNamesBothIds)
{
    std::string diagnostic;

    EXPECT_FALSE(
        hypha::backend::checkAbi(7, 7, 0xAAAA0000BBBB1111ULL, 0xCCCC2222DDDD3333ULL, &diagnostic)
    );

    EXPECT_EQ(
        diagnostic,
        "hypha ABI bridge mismatch: SDK expects build id 0xaaaa0000bbbb1111, library reports "
        "0xcccc2222dddd3333"
    );
}

TEST(BridgeMismatch, ARevisionMismatchIsNamedBeforeABridgeMismatch)
{
    std::string diagnostic;

    EXPECT_FALSE(hypha::backend::checkAbi(7, 8, 1, 2, &diagnostic));

    EXPECT_EQ(diagnostic, "hypha ABI revision mismatch: SDK expects 7, library reports 8");
}

TEST(BridgeMismatch, TheLibraryOfThisBuildIsAccepted)
{
    EXPECT_EQ(hypha::bridge::build_id(), HYPHA_BRIDGE_ID);
}

TEST_F(AbiMismatch, NodeCreationIsRefusedBeforeAnyAbiCall)
{
    testing::internal::CaptureStderr();

    EXPECT_THROW(hypha::testing::Bus("abi_mismatch_node"), std::runtime_error);

    const std::string errors = testing::internal::GetCapturedStderr();
    EXPECT_NE(errors.find("ABI revision mismatch"), std::string::npos) << errors;
    EXPECT_EQ(abiCallsPastTheCheck, 0);
}

TEST_F(AbiMismatch, ConfigurationLoadingIsRefusedBeforeAnyAbiCall)
{
    testing::internal::CaptureStderr();

    EXPECT_THROW(hypha::ConfigContext(std::string{}), std::runtime_error);

    const std::string errors = testing::internal::GetCapturedStderr();
    EXPECT_NE(errors.find("ABI revision mismatch"), std::string::npos) << errors;
    EXPECT_EQ(abiCallsPastTheCheck, 0);
}

TEST_F(AbiMismatch, RunNodeReturnsTheConfigurationCodeBeforeItBuildsTheApplication)
{
    char  name[] = "abi_mismatch_run";
    char* arguments[] = {name};
    testing::internal::CaptureStderr();

    const int exitCode = hypha::runNode<UnreachableApp>(1, arguments, "abi_mismatch_run");

    const std::string errors = testing::internal::GetCapturedStderr();
    EXPECT_EQ(exitCode, hypha::kExitConfiguration);
    EXPECT_NE(errors.find("ABI revision mismatch"), std::string::npos) << errors;
    EXPECT_FALSE(applicationWasConstructed);
    EXPECT_EQ(abiCallsPastTheCheck, 0);
}

}  // namespace
