/// hypha_cloud_processor: an event-driven sensor node, a hypha::Node started by runNode, in the
/// shape of a ported ROS 1 LiDAR node. Its step runs on each cloud and on each ring of a bell.
/// One worker thread does the heavy work and rings the bell when a result is ready.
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
#include <memory>
#include <mutex>
#include <optional>
#include <stop_token>
#include <string>
#include <thread>
#include <utility>
#include <vector>

HYPHA_LOG_MODULE_INIT("cloud_processor")

namespace {

using CloudPtr = std::shared_ptr<const sensor_msgs::PointCloud2>;
using Milliseconds = std::chrono::milliseconds;

/// The most results one step sends: the capacity of the result queue and the perStep() bound of
/// the output.
constexpr uint32_t kMaxResultsPerStep = 16;

/// The IMU samples the node queues between two steps, the `queue_size` of the ROS node: 0.5 s at
/// 400 Hz.
constexpr uint32_t kImuQueue = 200;

/// The longest silence limit of a bell, one hour in milliseconds.
constexpr int64_t kMaxBellSilenceMs = 3'600'000;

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
    if (settings.reportPeriodMs > kMaxBellSilenceMs) {
        throw hypha::ConfigError("hypha: parameter 'report_period_ms': must be at most 3600000");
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

/// What the worker counts. The worker writes, the step thread and the destructor read.
struct WorkerCounters
{
    std::atomic<uint64_t> processed{0};
    std::atomic<uint64_t> badCloud{0};
    std::atomic<uint64_t> resultDropped{0};
};

/// The bounded queue from the step thread to the worker. A full queue drops its oldest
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

/// The bounded queue from the worker to the step thread. Neither side waits on it. A full queue
/// drops its oldest result and counts it.
class ResultQueue
{
  public:
    explicit ResultQueue(WorkerCounters& counters) : counters_(counters)
    {
    }

    void push(geometry_msgs::PointStamped result)
    {
        const std::lock_guard<std::mutex> lock(this->mutex_);
        if (this->results_.size() >= kMaxResultsPerStep) {
            this->results_.pop_front();
            this->counters_.resultDropped.fetch_add(1U, std::memory_order_relaxed);
        }
        this->results_.push_back(std::move(result));
    }

    /// Takes every queued result, oldest first.
    std::deque<geometry_msgs::PointStamped> take()
    {
        const std::lock_guard<std::mutex> lock(this->mutex_);
        return std::exchange(this->results_, {});
    }

    size_t size() const
    {
        const std::lock_guard<std::mutex> lock(this->mutex_);
        return this->results_.size();
    }

  private:
    WorkerCounters&                         counters_;
    mutable std::mutex                      mutex_;
    std::deque<geometry_msgs::PointStamped> results_;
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
/// It never calls hypha, except Bell::ring(): the step thread sends what it leaves in the
/// result queue.
struct CloudWorker
{
    CloudQueue*                 queue;
    ResultQueue*                results;
    std::stop_token             stop;
    WorkerCounters*             counters;
    hypha::Bell                 bell;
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
        this->results->push(std::move(result));
        // An error means the node is gone: the result stays queued and the final report
        // counts it as pending.
        (void)this->bell.ring();
    }
};

/// The node. The constructor reads the parameters, so a bad file ends the run with exit 78
/// before the bus is joined. setup() gives the node its bell; started() starts the worker once
/// runNode has checked that no parameter is unread. The worker is joined in the destructor,
/// before any port it rings through is destroyed.
///
/// step() is the only place that calls hypha. A step has one of three causes: a cloud (its
/// trigger), a ring of the bell (a result is ready), or the bell's silence limit, which is
/// `report_period_ms`: the fallback step lets the report run without any input.
class CloudProcessorNode final : public hypha::Node
{
  public:
    // The IMU only counts. Its port queues kImuQueue samples, so a stalled step shows as an
    // overflow. Untimed: the node does not judge its age.
    Arrivals<sensor_msgs::Imu> imu{*this, "imu", unsupervised, perStep(kImuQueue)};
    // The trigger: one step for each cloud. The node does not judge the cloud's age either.
    Arrivals<sensor_msgs::PointCloud2> clouds{*this, "cloud", unsupervised};
    // 40 bytes and the frame name, so 256 bytes bound it. Each step sends at most the
    // results of its queue.
    Output<geometry_msgs::PointStamped> centroid{
        *this, "centroid", perStep(kMaxResultsPerStep), maxPayloadDynamic(256)
    };

    CloudProcessorNode()
        : settings_(readSettings())
        , queue_(settings_.handoverDepth, this->stopToken())
        , results_(counters_)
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
            this->print("final");
        } catch (const std::exception& error) {
            this->failRun(error.what());
        }
    }

    void setup() override
    {
        this->setTrigger(this->clouds);
        this->bell_ = this->addBell(hypha::Duration::fromMillis(this->settings_.reportPeriodMs));
    }

    void started() override
    {
        std::optional<Milliseconds> slowDelay;
        if (this->settings_.slowEnabled) {
            slowDelay = Milliseconds(this->settings_.slowWorkerDelayMs);
        }
        this->worker_ = std::thread(
            CloudWorker{
                &this->queue_,
                &this->results_,
                this->stopToken(),
                &this->counters_,
                this->bell_,
                slowDelay,
            }
        );
        std::printf(
            "cloud_processor: ready (slow mode %s)\n", this->settings_.slowEnabled ? "on" : "off"
        );
        std::fflush(stdout);
    }

    void step(const hypha::CycleTime& time) override
    {
        ++this->steps_;
        for (const sensor_msgs::PointCloud2& cloud : this->clouds.samples()) {
            ++this->cloudsReceived_;
            // The sample is the step's: the worker gets a copy it may keep.
            this->queue_.push(std::make_shared<const sensor_msgs::PointCloud2>(cloud));
        }
        for (const geometry_msgs::PointStamped& result : this->results_.take()) {
            this->centroid.send(result);
            ++this->published_;
        }
        this->imuState_ = this->imu.state().value_or(hypha::InputState{});
        this->cloudState_ = this->clouds.state().value_or(hypha::InputState{});
        this->reportWhenDue(time);
    }

  private:
    /// Prints the report every report_period_ms of step time; in slow mode it then blocks the
    /// step thread.
    void reportWhenDue(const hypha::CycleTime& time)
    {
        const int64_t nowNanos = time.now.nanos();
        if (!this->reportedAtNanos_.has_value()) {
            this->reportedAtNanos_ = nowNanos;
            return;
        }
        const bool due =
            nowNanos - *this->reportedAtNanos_ >= this->settings_.reportPeriodMs * 1'000'000;
        if (!due) {
            return;
        }
        this->reportedAtNanos_ = nowNanos;
        this->print("report");
        if (this->settings_.slowEnabled) {
            (void)sleepFor(this->stopToken(), Milliseconds(this->settings_.slowStallMs));
        }
    }

    /// The input lines come from the state of the last step: a port's state is not readable
    /// after the run.
    void print(const char* kind) const
    {
        const double seconds = static_cast<double>(hypha::now().nanos()) / 1e9;
        printInput(kind, seconds, "imu", this->imu.received(), this->imuState_);
        printInput(kind, seconds, "cloud", this->cloudsReceived_, this->cloudState_);
        std::printf(
            "%s t=%.3f node steps=%llu handover_dropped=%llu result_dropped=%llu processed=%llu "
            "published=%llu pending=%llu bad_cloud=%llu\n",
            kind,
            seconds,
            static_cast<unsigned long long>(this->steps_),
            static_cast<unsigned long long>(this->queue_.dropped()),
            load(this->counters_.resultDropped),
            load(this->counters_.processed),
            static_cast<unsigned long long>(this->published_),
            static_cast<unsigned long long>(this->results_.size()),
            load(this->counters_.badCloud)
        );
        std::fflush(stdout);
    }

    static unsigned long long load(const std::atomic<uint64_t>& counter)
    {
        return static_cast<unsigned long long>(counter.load(std::memory_order_relaxed));
    }

    static void printInput(
        const char*              kind,
        double                   seconds,
        const char*              name,
        uint64_t                 received,
        const hypha::InputState& state
    )
    {
        const hypha::InputTransport& transport = state.transport;
        std::printf(
            "%s t=%.3f %s received=%llu missing=%llu overflow=%llu not_newer=%llu "
            "invalid_frame=%llu corrupt_payload=%llu schema_mismatch=%llu loan_budget=%llu "
            "loan_held=%llu loan_refused=%llu\n",
            kind,
            seconds,
            name,
            static_cast<unsigned long long>(received),
            static_cast<unsigned long long>(state.loss.sequence),
            static_cast<unsigned long long>(state.loss.overflow),
            static_cast<unsigned long long>(transport.notNewer),
            static_cast<unsigned long long>(transport.invalidFrame),
            static_cast<unsigned long long>(transport.corruptPayload),
            static_cast<unsigned long long>(transport.schemaMismatch),
            static_cast<unsigned long long>(transport.loanBudget),
            static_cast<unsigned long long>(transport.loanHeld),
            static_cast<unsigned long long>(transport.loanRefused)
        );
    }

    const ProcessorSettings settings_;
    WorkerCounters          counters_;
    CloudQueue              queue_;
    ResultQueue             results_;
    hypha::Bell             bell_;
    // The step thread's own state: the worker never touches it.
    uint64_t               steps_{0};
    uint64_t               cloudsReceived_{0};
    uint64_t               published_{0};
    hypha::InputState      imuState_;
    hypha::InputState      cloudState_;
    std::optional<int64_t> reportedAtNanos_;
    std::thread            worker_;
};

}  // namespace

int main(int argc, char** argv)
{
    return hypha::runNode<CloudProcessorNode>(argc, argv, "cloud_processor");
}
