// Compile-only check: the node examples of docs/ros1-migration-guide.md build as the guide
// prints them. Nothing here runs. Keep the two classes below equal to the guide: copy them
// from it, without its `#include` lines and `main`.

#include "hypha/hypha.h"
#include "hypha_log/hypha_log.h"  // test_hypha defines HYPHA_NO_LOGGING; hypha.h includes it

#include <geometry_msgs/PoseStamped.h>
#include <gtest/gtest.h>
#include <sensor_msgs/PointCloud2.h>

#include <mutex>
#include <optional>
#include <stop_token>
#include <thread>
#include <type_traits>

namespace {

class Locator final : public hypha::Node
{
  public:
    // The bus is not joined yet. Read and check the parameters here: a refused value
    // ends the run with exit 78.
    Locator() : gain_(hypha::config().required<double>("gain", hypha::constraints::positive()))
    {
    }

    // Choose what runs the step: here, each sample of `scan`.
    void setup() override
    {
        this->setTrigger(this->scan_);
    }

    // The ROS callback and its publish. The samples of one step are in `scan_`.
    void step(const hypha::CycleTime&) override
    {
        for (const sensor_msgs::PointCloud2& scan : this->scan_.samples()) {
            geometry_msgs::PoseStamped pose;
            pose.header = scan.header;
            pose.pose.position.x = this->gain_ * static_cast<double>(scan.width);  // the logic
            this->pose_.send(pose);
        }
    }

  private:
    double                             gain_;
    Arrivals<sensor_msgs::PointCloud2> scan_{*this, "scan"};  // [ports.inputs.scan]
    Output<geometry_msgs::PoseStamped> pose_{*this, "pose"};  // [ports.outputs.pose]
};

sensor_msgs::PointCloud2 readFromDevice();  // the driver's blocking read, with a timeout

class LidarNode final : public hypha::Node
{
  public:
    ~LidarNode() override
    {
        if (this->worker_.joinable()) {
            this->worker_.join();  // the stop is already requested
        }
    }

    // The bell is the thread's way to run the step. After 0.5 s without a ring, a step
    // with no cloud runs, so the node notices a silent device.
    void setup() override
    {
        this->bell_ = this->addBell(hypha::Duration::fromMillis(500));
    }

    void started() override
    {
        this->worker_ =
            std::thread(&LidarNode::readLoop, this, this->stopToken());  // after the checks
    }

    // Only this thread calls hypha: it sends what the worker read.
    void step(const hypha::CycleTime& time) override
    {
        std::optional<sensor_msgs::PointCloud2> cloud;
        {
            const std::lock_guard<std::mutex> lock(this->mutex_);
            cloud.swap(this->cloud_);
        }
        if (cloud) {
            this->points_.send(*cloud);
        } else if (!time.atBell) {
            HYPHA_LOG_WARN_THROTTLE(1.0, "no cloud from the device");
        }
    }

  private:
    // The worker owns the device and never calls hypha, except Bell::ring().
    void readLoop(std::stop_token stop)
    {
        while (!stop.stop_requested()) {  // the node stopped
            try {
                sensor_msgs::PointCloud2 cloud = readFromDevice();
                {
                    const std::lock_guard<std::mutex> lock(this->mutex_);
                    this->cloud_ = std::move(cloud);
                }
                if (!this->bell_.ring()) {
                    return;  // the node is gone
                }
            } catch (const std::exception& error) {
                this->failRun(error.what());
                return;
            }
        }
    }

    Output<sensor_msgs::PointCloud2>        points_{*this, "points"};
    hypha::Bell                             bell_;
    std::mutex                              mutex_;
    std::optional<sensor_msgs::PointCloud2> cloud_;
    std::thread                             worker_;
};

sensor_msgs::PointCloud2 readFromDevice()
{
    return {};
}

}  // namespace

TEST(RosGuideExamples, TheGuideClassesAreNodes)
{
    EXPECT_TRUE((std::is_base_of_v<hypha::Node, Locator>));
    EXPECT_TRUE((std::is_base_of_v<hypha::Node, LidarNode>));
}
