/// hypha_cloud_processor: an event-driven sensor node, an ApplicationNode started by
/// runNode, in the shape of a ported ROS 1 LiDAR node, with one worker thread that does the
/// heavy work.
///   hypha_cloud_processor examples/sensor_pipeline/config/processor.toml

#include <hypha/hypha.h>

#include <geometry_msgs/PointStamped.h>
#include <sensor_msgs/Imu.h>
#include <sensor_msgs/PointCloud2.h>
#include <sensor_msgs/PointField.h>

#include <algorithm>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <deque>
#include <exception>
#include <mutex>
#include <optional>
#include <stop_token>
#include <string>
#include <thread>
#include <utility>
#include <vector>

HYPHA_LOG_MODULE_INIT("cloud_processor")

namespace {

using ImuPtr = hypha::MessagePtr<sensor_msgs::Imu>;
using CloudPtr = hypha::MessagePtr<sensor_msgs::PointCloud2>;
using CentroidPublisher = hypha::Publisher<geometry_msgs::PointStamped>;
using Milliseconds = std::chrono::milliseconds;

struct ProcessorSettings
{
    int64_t  reportPeriodMs;
    uint32_t handoverDepth;
    bool     slowEnabled;
    int64_t  slowWorkerDelayMs;
    int64_t  slowStallMs;
};

int64_t requiredMillis(const hypha::ConfigView& view, const std::string& key)
{
    const int64_t millis = view.required<int64_t>(key);
    if (millis < 0) {
        throw hypha::ConfigError("hypha: parameter '" + view.name(key) + "': must not be negative");
    }
    return millis;
}

ProcessorSettings readSettings()
{
    const hypha::ConfigView root{};
    ProcessorSettings       settings;
    settings.reportPeriodMs = requiredMillis(root, "report_period_ms");
    if (settings.reportPeriodMs == 0) {
        throw hypha::ConfigError("hypha: parameter 'report_period_ms': must be at least 1");
    }
    settings.handoverDepth = root.required<uint32_t>("handover_depth");
    if (settings.handoverDepth == 0U) {
        throw hypha::ConfigError("hypha: parameter 'handover_depth': must be at least 1");
    }
    const hypha::ConfigView slow{"slow"};
    settings.slowEnabled = slow.required<bool>("enabled");
    settings.slowWorkerDelayMs = requiredMillis(slow, "worker_delay_ms");
    settings.slowStallMs = requiredMillis(slow, "stall_ms");
    return settings;
}

/// What the worker counts. The worker writes, the Reporter reads on the run() thread.
struct WorkerCounters
{
    std::atomic<uint64_t> processed{0};
    std::atomic<uint64_t> published{0};
    std::atomic<uint64_t> publishFailed{0};
    std::atomic<uint64_t> badCloud{0};
};

/// The bounded queue from the run() thread to the worker. A full queue drops its oldest
/// cloud and counts it. pop() waits for a cloud or the node's stop; after the stop it returns
/// what is queued, then none, so the worker drains and ends.
class CloudQueue
{
  public:
    CloudQueue(uint32_t depth, std::stop_token stop) : depth_(depth), stop_(std::move(stop))
    {
    }

    void push(CloudPtr cloud)
    {
        {
            const std::lock_guard<std::mutex> lock(this->mutex_);
            if (this->clouds_.size() >= this->depth_) {
                this->clouds_.pop_front();
                this->dropped_.fetch_add(1U, std::memory_order_relaxed);
                HYPHA_LOG_WARN_THROTTLE(1.0, "hand-over full: the oldest cloud is dropped");
            }
            this->clouds_.push_back(std::move(cloud));
        }
        this->ready_.notify_one();
    }

    std::optional<CloudPtr> pop()
    {
        std::unique_lock<std::mutex> lock(this->mutex_);
        this->ready_.wait(lock, this->stop_, [this] {
            return !this->clouds_.empty();
        });
        if (this->clouds_.empty()) {
            return std::nullopt;
        }
        CloudPtr cloud = std::move(this->clouds_.front());
        this->clouds_.pop_front();
        return cloud;
    }

    uint64_t dropped() const
    {
        return this->dropped_.load(std::memory_order_relaxed);
    }

  private:
    const size_t                depth_;
    std::stop_token             stop_;
    std::mutex                  mutex_;
    std::condition_variable_any ready_;
    std::deque<CloudPtr>        clouds_;
    std::atomic<uint64_t>       dropped_{0};
};

/// Sleeps for @p span, or until @p stop is requested; false at the stop.
bool sleepFor(const std::stop_token& stop, Milliseconds span)
{
    std::mutex                   mutex;
    std::condition_variable_any  wake;
    std::unique_lock<std::mutex> lock(mutex);
    (void)wake.wait_for(lock, stop, span, [] {
        return false;
    });
    return !stop.stop_requested();
}

struct Vector3
{
    double x;
    double y;
    double z;
};

/// The byte offset of the FLOAT32 field @p name, or none.
std::optional<uint32_t> floatFieldOffset(const sensor_msgs::PointCloud2& cloud, const char* name)
{
    for (const sensor_msgs::PointField& field : cloud.fields) {
        const bool matches =
            field.name == name && field.datatype == sensor_msgs::PointField::FLOAT32;
        if (matches) {
            return field.offset;
        }
    }
    return std::nullopt;
}

/// The little-endian FLOAT32 at @p offset, widened to double.
double floatAt(const std::vector<uint8_t>& data, size_t offset)
{
    float value = 0.0F;
    std::memcpy(&value, data.data() + offset, sizeof(float));
    return static_cast<double>(value);
}

/// The mean of the x, y, z fields of @p cloud, or none for a cloud this node cannot read:
/// big-endian, a missing field, a field past the point, or data shorter than its size.
std::optional<Vector3> centroidOf(const sensor_msgs::PointCloud2& cloud)
{
    const std::optional<uint32_t> xOffset = floatFieldOffset(cloud, "x");
    const std::optional<uint32_t> yOffset = floatFieldOffset(cloud, "y");
    const std::optional<uint32_t> zOffset = floatFieldOffset(cloud, "z");
    const bool fieldsPresent = xOffset.has_value() && yOffset.has_value() && zOffset.has_value();
    if (!fieldsPresent) {
        return std::nullopt;
    }
    const uint64_t points = static_cast<uint64_t>(cloud.width) * cloud.height;
    const uint64_t lastField = std::max({*xOffset, *yOffset, *zOffset}) + sizeof(float);
    const uint64_t rowBytes = static_cast<uint64_t>(cloud.point_step) * cloud.width;
    const uint64_t dataBytes = static_cast<uint64_t>(cloud.row_step) * cloud.height;
    const bool     littleEndian = !cloud.is_bigendian;
    const bool     hasPoints = points > 0U;
    const bool     fieldsInPoint = lastField <= cloud.point_step;
    const bool     pointsInRow = rowBytes <= cloud.row_step;
    const bool     dataComplete = dataBytes <= cloud.data.size();
    const bool readable = littleEndian && hasPoints && fieldsInPoint && pointsInRow && dataComplete;
    if (!readable) {
        return std::nullopt;
    }
    Vector3 sum{0.0, 0.0, 0.0};
    for (uint32_t row = 0; row < cloud.height; ++row) {
        for (uint32_t column = 0; column < cloud.width; ++column) {
            const size_t point = static_cast<size_t>(row) * cloud.row_step
                               + static_cast<size_t>(column) * cloud.point_step;
            sum.x += floatAt(cloud.data, point + *xOffset);
            sum.y += floatAt(cloud.data, point + *yOffset);
            sum.z += floatAt(cloud.data, point + *zOffset);
        }
    }
    const double count = static_cast<double>(points);
    return Vector3{sum.x / count, sum.y / count, sum.z / count};
}

/// The worker thread's body. A named functor: std::thread keeps it for the thread's life.
/// It owns the result publisher; nothing else touches it.
struct CloudWorker
{
    CloudQueue*                 queue;
    std::stop_token             stop;
    WorkerCounters*             counters;
    CentroidPublisher           centroids;
    std::optional<Milliseconds> slowDelay;

    void operator()()
    {
        for (;;) {
            // Empty only at the node's stop, once the queue is drained.
            const std::optional<CloudPtr> cloud = this->queue->pop();
            if (!cloud.has_value()) {
                return;
            }
            if (this->slowDelay.has_value()) {
                // A stop ends the delay: the clouds still queued are processed without it.
                (void)sleepFor(this->stop, *this->slowDelay);
            }
            this->process(**cloud);
            this->counters->processed.fetch_add(1U, std::memory_order_relaxed);
        }
    }

    void process(const sensor_msgs::PointCloud2& cloud)
    {
        const std::optional<hypha::Time> stamp = hypha::fromRosTime(cloud.header.stamp);
        const std::optional<Vector3>     centroid = centroidOf(cloud);
        const bool                       usable = stamp.has_value() && centroid.has_value();
        if (!usable) {
            this->counters->badCloud.fetch_add(1U, std::memory_order_relaxed);
            return;
        }
        geometry_msgs::PointStamped result;
        result.header.stamp = cloud.header.stamp;  // the source stamp, never the host time
        result.header.frame_id = cloud.header.frame_id;
        result.point.x = centroid->x;
        result.point.y = centroid->y;
        result.point.z = centroid->z;
        const bool sent = this->centroids.publish(result);
        if (!sent) {
            this->counters->publishFailed.fetch_add(1U, std::memory_order_relaxed);
            HYPHA_LOG_WARN_THROTTLE(
                1.0, "centroid not sent: {}", this->centroids.lastPublishStatus().name()
            );
            return;
        }
        this->counters->published.fetch_add(1U, std::memory_order_relaxed);
    }
};

/// IMU subscription callback, on the run() thread.
class ImuCounter
{
  public:
    void onImu(const ImuPtr& /*imu*/)
    {
        ++this->received_;
    }

    uint64_t received() const
    {
        return this->received_;
    }

  private:
    uint64_t received_{0};
};

/// Cloud subscription callback, on the run() thread: hands the cloud to the worker. The
/// MessagePtr is a shared pointer to an owning copy, so the worker may keep it.
class CloudForwarder
{
  public:
    explicit CloudForwarder(CloudQueue& queue) : queue_(queue)
    {
    }

    void onCloud(const CloudPtr& cloud)
    {
        ++this->received_;
        this->queue_.push(cloud);
    }

    uint64_t received() const
    {
        return this->received_;
    }

  private:
    CloudQueue& queue_;
    uint64_t    received_{0};
};

/// The timer callback, on the run() thread: prints the diagnostics every report_period_ms,
/// and the application prints them once more at exit. In slow mode it then blocks the
/// run() thread.
class Reporter
{
  public:
    Reporter(
        const ProcessorSettings&                           settings,
        const ImuCounter&                                  imuCounter,
        const CloudForwarder&                              cloudForwarder,
        const hypha::Subscriber<sensor_msgs::Imu>&         imu,
        const hypha::Subscriber<sensor_msgs::PointCloud2>& clouds,
        const CloudQueue&                                  queue,
        const WorkerCounters&                              counters
    )
        : settings_(settings)
        , imuCounter_(imuCounter)
        , cloudForwarder_(cloudForwarder)
        , imu_(imu)
        , clouds_(clouds)
        , queue_(queue)
        , counters_(counters)
    {
    }

    /// Called from setup() once the timer exists.
    void watch(const hypha::Timer& timer)
    {
        this->timer_ = &timer;
    }

    void onTick()
    {
        this->print("report");
        this->setNodeState();
        if (this->settings_.slowEnabled) {
            std::this_thread::sleep_for(Milliseconds(this->settings_.slowStallMs));
        }
    }

    void print(const char* kind) const
    {
        const double seconds = static_cast<double>(hypha::now().nanos()) / 1e9;
        printSubscriber(kind, seconds, "imu", this->imuCounter_.received(), this->imu_.state());
        printSubscriber(
            kind, seconds, "cloud", this->cloudForwarder_.received(), this->clouds_.state()
        );
        const uint64_t timerMissed = this->timer_ != nullptr ? this->timer_->missedCount() : 0U;
        std::printf(
            "%s t=%.3f node timer_missed=%llu handover_dropped=%llu processed=%llu published=%llu "
            "publish_failed=%llu bad_cloud=%llu\n",
            kind,
            seconds,
            static_cast<unsigned long long>(timerMissed),
            static_cast<unsigned long long>(this->queue_.dropped()),
            load(this->counters_.processed),
            load(this->counters_.published),
            load(this->counters_.publishFailed),
            load(this->counters_.badCloud)
        );
        std::fflush(stdout);
    }

  private:
    /// The node has no cycle, so no step returns its state: each report sets it.
    void setNodeState()
    {
        const uint64_t received = this->cloudForwarder_.received();
        if (received == 0) {
            hypha::setState(hypha::waiting("no cloud yet"));
        } else if (received == this->reportedClouds_) {
            hypha::setState(hypha::degraded("no cloud since the last report"));
        } else {
            hypha::setState(hypha::ready());
        }
        this->reportedClouds_ = received;
    }

    static unsigned long long load(const std::atomic<uint64_t>& counter)
    {
        return static_cast<unsigned long long>(counter.load(std::memory_order_relaxed));
    }

    static void printSubscriber(
        const char*              kind,
        double                   seconds,
        const char*              name,
        uint64_t                 received,
        const hypha::InputState& state
    )
    {
        const hypha::InputTransport& transport = state.transport;
        std::printf(
            "%s t=%.3f %s received=%llu missing=%llu not_newer=%llu invalid_frame=%llu "
            "corrupt_payload=%llu schema_mismatch=%llu loan_budget=%llu "
            "loan_held=%llu loan_refused=%llu\n",
            kind,
            seconds,
            name,
            static_cast<unsigned long long>(received),
            static_cast<unsigned long long>(state.loss.sequence),
            static_cast<unsigned long long>(transport.notNewer),
            static_cast<unsigned long long>(transport.invalidFrame),
            static_cast<unsigned long long>(transport.corruptPayload),
            static_cast<unsigned long long>(transport.schemaMismatch),
            static_cast<unsigned long long>(transport.loanBudget),
            static_cast<unsigned long long>(transport.loanHeld),
            static_cast<unsigned long long>(transport.loanRefused)
        );
    }

    const ProcessorSettings&                           settings_;
    const ImuCounter&                                  imuCounter_;
    const CloudForwarder&                              cloudForwarder_;
    const hypha::Subscriber<sensor_msgs::Imu>&         imu_;
    const hypha::Subscriber<sensor_msgs::PointCloud2>& clouds_;
    const CloudQueue&                                  queue_;
    const WorkerCounters&                              counters_;
    const hypha::Timer*                                timer_{nullptr};
    uint64_t                                           reportedClouds_{0};
};

/// The node. The constructor reads the parameters, so a bad file ends the run with exit 78
/// before the bus is joined. setup() creates the endpoints; started() starts the worker once
/// runNode has checked that no parameter is unread. The worker is joined in the destructor,
/// before any endpoint it uses is destroyed.
class CloudProcessorNode final : public hypha::ApplicationNode
{
  public:
    CloudProcessorNode()
        : settings_(readSettings())
        , queue_(settings_.handoverDepth, this->stopToken())
        , cloudForwarder_(queue_)
        , reporter_(settings_, imuCounter_, cloudForwarder_, imu_, clouds_, queue_, counters_)
    {
    }

    CloudProcessorNode(const CloudProcessorNode&) = delete;
    CloudProcessorNode& operator=(const CloudProcessorNode&) = delete;

    ~CloudProcessorNode() override
    {
        const bool workerStarted = this->worker_.joinable();
        if (!workerStarted) {
            return;  // start-up failed: there was no run to report
        }
        this->worker_.join();
        try {
            this->reporter_.print("final");
        } catch (const std::exception& error) {
            this->failRun(error.what());
        }
    }

    void setup(hypha::Node& node) override
    {
        // 200 samples, the `queue_size` of the ROS node: 0.5 s at 400 Hz.
        this->imu_ = node.subscribe<sensor_msgs::Imu>(
            "imu", hypha::bind<&ImuCounter::onImu>(this->imuCounter_), hypha::queueSize(200)
        );
        this->clouds_ = node.subscribe<sensor_msgs::PointCloud2>(
            "cloud", hypha::bind<&CloudForwarder::onCloud>(this->cloudForwarder_)
        );
        // 40 bytes and the frame name, so 256 bytes bound it.
        this->centroids_ =
            node.advertise<geometry_msgs::PointStamped>("centroid", hypha::maxPayloadDynamic(256));
        this->timer_ = node.timer(
            hypha::Duration::fromMillis(this->settings_.reportPeriodMs),
            hypha::bind<&Reporter::onTick>(this->reporter_)
        );
        this->reporter_.watch(this->timer_);
    }

    void started(hypha::Node& /*node*/) override
    {
        std::optional<Milliseconds> slowDelay;
        if (this->settings_.slowEnabled) {
            slowDelay = Milliseconds(this->settings_.slowWorkerDelayMs);
        }
        // The publisher moves into the worker: from here on the worker owns it alone.
        this->worker_ = std::thread(
            CloudWorker{
                &this->queue_,
                this->stopToken(),
                &this->counters_,
                std::move(this->centroids_),
                slowDelay,
            }
        );
        std::printf(
            "cloud_processor: ready (slow mode %s)\n", this->settings_.slowEnabled ? "on" : "off"
        );
        std::fflush(stdout);
    }

  private:
    const ProcessorSettings                     settings_;
    CloudQueue                                  queue_;
    WorkerCounters                              counters_;
    ImuCounter                                  imuCounter_;
    CloudForwarder                              cloudForwarder_;
    hypha::Subscriber<sensor_msgs::Imu>         imu_;
    hypha::Subscriber<sensor_msgs::PointCloud2> clouds_;
    CentroidPublisher                           centroids_;
    hypha::Timer                                timer_;
    Reporter                                    reporter_;
    std::thread                                 worker_;
};

}  // namespace

int main(int argc, char** argv)
{
    return hypha::runNode<CloudProcessorNode>(argc, argv, "cloud_processor");
}
