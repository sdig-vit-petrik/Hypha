// What a port of a node with a rich configuration reads: arrays inside the entries of a
// table list, a parameter given as one value or a list, a value from a short list, the
// tables under a scope, and a matrix (#234).

#include "hypha/config.h"
#include "hypha/hypha.h"

#include <gtest/gtest.h>

#include <cstdint>
#include <filesystem>
#include <fstream>
#include <optional>
#include <string>
#include <vector>

namespace {

class ConfigWalkFixture : public ::testing::Test
{
  protected:
    void SetUp() override
    {
        this->path = std::filesystem::temp_directory_path() / "hypha_config_walk_test.toml";
        std::ofstream output(this->path);
        output << "[[sensors]]\n"
                  "name = 'imu'\n"
                  "weights = [0.5, 1.5, 2.5]\n"
                  "bad_weights = [1.0, 'x']\n"
                  "[[sensors]]\n"
                  "name = 'gps'\n"
                  "weights = [4.0]\n"
                  "[[goals]]\n"
                  "name = 'pick'\n"
                  "[[goals.waypoints]]\n"
                  "x = 1.0\n"
                  "[[goals.waypoints]]\n"
                  "x = 2.0\n";
        output.close();
        ASSERT_TRUE(hypha::enableSimTime(hypha::Time::fromNanos(1000000000)));
        this->node.emplace("config_walk_test", this->path.string());
    }

    void TearDown() override
    {
        this->node.reset();
        std::filesystem::remove(this->path);
    }

    std::optional<hypha::Node> node;
    std::filesystem::path      path;
};

template <typename Read>
std::string refusal(Read read)
{
    try {
        read();
    } catch (const hypha::ParameterError& error) {
        return error.what();
    }
    return {};
}

}  // namespace

// (a) arrays, and lists of tables, inside the entries of a table list.

TEST_F(ConfigWalkFixture, AnEntryOfATableListReadsItsOwnArrays)
{
    const hypha::ConfigList sensors = hypha::config().list("sensors");
    EXPECT_EQ(
        sensors.at(0).required<std::vector<double>>("weights"), (std::vector<double>{0.5, 1.5, 2.5})
    );
    const auto single = sensors.at(1).required<std::array<double, 1>>("weights");
    EXPECT_EQ(single[0], 4.0);
    EXPECT_FALSE(sensors.at(1).optional<std::vector<double>>("absent").has_value());
    EXPECT_EQ(
        refusal([&sensors]() {
            sensors.at(0).required<std::vector<double>>("bad_weights");
        }),
        "hypha: parameter 'sensors[0].bad_weights[1]': expected a number, found \"x\""
    );
    EXPECT_EQ(
        refusal([&sensors]() {
            sensors.at(1).required<std::array<double, 3>>("weights");
        }),
        "hypha: parameter 'sensors[1].weights': expected 3 elements, found 1"
    );
}

TEST_F(ConfigWalkFixture, AnEntryOfATableListHoldsAListOfTables)
{
    double sum = 0.0;
    for (const hypha::ConfigView goal : hypha::config().list("goals")) {
        for (const hypha::ConfigView waypoint : goal.list("waypoints")) {
            sum += waypoint.required<double>("x");
        }
    }
    EXPECT_DOUBLE_EQ(sum, 3.0);
    const std::string missing = refusal([]() {
        hypha::config().list("goals").at(0).list("absent");
    });
    EXPECT_EQ(missing, "hypha: required list not set: goals[0].absent");
}
