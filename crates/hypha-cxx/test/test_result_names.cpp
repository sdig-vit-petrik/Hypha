// test-layer: unit (no node, no bus, no C function; #336)
/// @file
/// The names of the result enums: every enumerator by its own name, "Unknown" for a value
/// outside the enum, as Status::name() gives.

#include <hypha/cycle.h>
#include <hypha/raw.h>
#include <hypha/status.h>

#include <gtest/gtest.h>

#include <cstdint>
#include <string>
#include <type_traits>

TEST(ResultNames, EveryInputVerdictHasItsName)
{
    EXPECT_EQ(hypha::name(hypha::InputVerdict::NeverArrived), "NeverArrived");
    EXPECT_EQ(hypha::name(hypha::InputVerdict::Usable), "Usable");
    EXPECT_EQ(hypha::name(hypha::InputVerdict::Stale), "Stale");
    EXPECT_EQ(hypha::name(static_cast<hypha::InputVerdict>(uint32_t{7})), "Unknown");
}

TEST(ResultNames, EveryStopReasonHasItsName)
{
    EXPECT_EQ(hypha::name(hypha::StopReason::Requested), "Requested");
    EXPECT_EQ(hypha::name(hypha::StopReason::SetupFailed), "SetupFailed");
    EXPECT_EQ(hypha::name(hypha::StopReason::RuntimeFailed), "RuntimeFailed");
    EXPECT_EQ(hypha::name(hypha::StopReason::Deadline), "Deadline");
    EXPECT_EQ(hypha::name(static_cast<hypha::StopReason>(uint8_t{9})), "Unknown");
}

// The names are constant expressions, as Status::name() is.
static_assert(hypha::name(hypha::InputVerdict::Stale) == "Stale");
static_assert(hypha::name(hypha::StopReason::Deadline) == "Deadline");

// A Status is not a bool and not an integer: `if (status)` does not compile, because Ok is 0.
// It converts out only explicitly; a code or the C enum converts in.
static_assert(!std::is_convertible_v<hypha::Status, bool>);
static_assert(!std::is_constructible_v<bool, hypha::Status>);
static_assert(!std::is_convertible_v<hypha::Status, int>);
static_assert(!std::is_convertible_v<hypha::Status, ::HyphaStatus>);
static_assert(!std::is_convertible_v<hypha::Status, hypha::Status::Code>);
static_assert(std::is_constructible_v<::HyphaStatus, hypha::Status>);
static_assert(std::is_convertible_v<hypha::Status::Code, hypha::Status>);
static_assert(std::is_convertible_v<::HyphaStatus, hypha::Status>);
static_assert(hypha::Status().ok());
static_assert(!hypha::Status(hypha::Status::Timeout).ok());

TEST(StatusErrorType, CarriesTheStatusAndTheReason)
{
    const hypha::StatusError error(hypha::Status::InvalidTopic, "hypha: x failed", "bad name");
    EXPECT_EQ(error.status(), hypha::Status::InvalidTopic);
    EXPECT_EQ(error.reason(), "bad name");
    EXPECT_EQ(std::string(error.what()), "hypha: x failed");
}

TEST(StatusErrorType, AConfigErrorIsAStatusError)
{
    const hypha::ConfigError plain("refused");
    EXPECT_EQ(plain.status(), hypha::Status::InvalidArgument);
    const hypha::StatusError& base = plain;
    EXPECT_EQ(std::string(base.what()), "refused");
    const hypha::ConfigError qos("qos", hypha::Status::QosMismatch, "depth");
    EXPECT_EQ(qos.status(), hypha::Status::QosMismatch);
    EXPECT_EQ(qos.reason(), "depth");
}
