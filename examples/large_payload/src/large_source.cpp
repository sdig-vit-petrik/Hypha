/// Sends large frames and reports what the send path itself costs.
///
///   large_source --size-mb 2 --rate 200 --count 2000
///
/// A rate hypha::Node: one step a period, one frame a step, written once into a loan of its
/// output. hypha::runNode takes one argument, the parameter file, so main parses the flags
/// itself and gives runNode a small parameter file of the port table (bench_util.h).
///
/// The cost has three parts: the loan, the fill of the frame, and the send. send() only
/// registers the frame; the transport publishes it when the step returns, so that part is not
/// in the numbers.

#include <hypha/hypha.h>

#include "bench_util.h"
#include "large_frame_type.h"

#include <sensor_msgs/Image.h>

#include <algorithm>
#include <cstdint>
#include <cstdlib>
#include <cstring>
#include <exception>
#include <string>
#include <utility>
#include <vector>

namespace {

struct Options
{
    size_t sizeBytes{2U * 1024 * 1024};
    double rateHz{200.0};
    int    count{2000};
    int    warmup{50};
};

/// What a run counted. The node writes it and main reads it after runNode returns.
struct Report
{
    std::vector<int64_t> loanNs;
    std::vector<int64_t> fillNs;
    std::vector<int64_t> sendNs;
    uint64_t             sent{0};
    uint64_t             refused{0};
};

Options parseOptions(int argc, char** argv)
{
    Options options;
    for (int i = 1; i + 1 < argc; i += 2) {
        const std::string flag = argv[i];
        if (flag == "--size-mb") {
            options.sizeBytes = static_cast<size_t>(std::atoi(argv[i + 1])) * 1024 * 1024;
        } else if (flag == "--size-kb") {
            options.sizeBytes = static_cast<size_t>(std::atoi(argv[i + 1])) * 1024;
        } else if (flag == "--rate") {
            options.rateHz = std::atof(argv[i + 1]);
        } else if (flag == "--count") {
            options.count = std::atoi(argv[i + 1]);
        }
    }
    return options;
}

/// One frame per step, with the cost of each stage recorded.
class Source final : public hypha::Node
{
  public:
    // Each slot of the output's pool holds one frame.
    Output<sensor_msgs::Image> frames;

    Source(const Options& options, Report* report)
        : frames(
              *this,
              "frames",
              maxPayloadDynamic(options.sizeBytes + hypha_bench::LARGE_FRAME_HEAD_ROOM)
          )
        , options_(options)
        , report_(report)
        , head_(hypha_bench::frameHead(options.sizeBytes))
        , frameBytes_(hypha_bench::frameBytes(options.sizeBytes))
    {
    }

    void setup() override
    {
        HYPHA_LOG_INFO(
            "large_source: {} MB at {} Hz",
            this->options_.sizeBytes / (1024 * 1024),
            this->options_.rateHz
        );
        this->setRate(hypha::Hz(this->options_.rateHz));
    }

    void step(const hypha::CycleTime& /*time*/) override
    {
        if (this->sequence_ >= this->options_.count) {
            hypha::requestStop();
            return;
        }
        const int     current = this->sequence_++;
        const int64_t loanStarted = hypha_bench::wallNowNanos();

        std::expected<hypha::Loan<sensor_msgs::Image>, hypha::Status> loaned =
            this->frames.loan(this->head_, this->frameBytes_);
        if (!loaned.has_value()) {
            HYPHA_LOG_WARN_THROTTLE(
                1.0, "large_source: loan refused with status {}", loaned.error().asInt()
            );
            ++this->report_->refused;
            return;
        }
        const int64_t loanDone = hypha_bench::wallNowNanos();

        // Fill first, then stamp: the send time must not include the time spent
        // writing the payload, or the measurement reports memory bandwidth.
        std::memset(loaned->data().data(), 0xA5, loaned->data().size());
        const int64_t sentAt = hypha_bench::wallNowNanos();
        loaned->message().header.stamp = hypha::rosTimeFromNanos(sentAt);

        this->frames.send(std::move(*loaned));
        const int64_t sendDone = hypha_bench::wallNowNanos();
        ++this->report_->sent;

        const bool pastWarmup = current >= this->options_.warmup;
        if (pastWarmup) {
            this->report_->loanNs.push_back(loanDone - loanStarted);
            this->report_->fillNs.push_back(sentAt - loanDone);
            this->report_->sendNs.push_back(sendDone - sentAt);
        }
    }

  private:
    Options            options_;
    Report*            report_;
    sensor_msgs::Image head_;
    size_t             frameBytes_;
    int                sequence_{0};
};

}  // namespace

int main(int argc, char** argv)
{
    const Options options = parseOptions(argc, argv);
    // A rate that is not positive has no period.
    if (!(options.rateHz > 0.0)) {
        HYPHA_LOG_ERROR("large_source: --rate must be positive");
        return 2;
    }
    Report     report;
    const auto reserved = [&options] {
        std::vector<int64_t> samples;
        samples.reserve(static_cast<size_t>(std::max(options.count, 0)));
        return samples;
    };
    report.loanNs = reserved();
    report.fillNs = reserved();
    report.sendNs = reserved();

    int exitCode = 1;
    try {
        hypha_bench::ParameterFile ports("large_source", hypha_bench::SOURCE_PORTS);
        std::array<char*, 2>       arguments = ports.arguments(argv[0]);
        exitCode = hypha::runNode<Source>(
            static_cast<int>(arguments.size()), arguments.data(), "large_source", options, &report
        );
    } catch (const std::exception& error) {
        HYPHA_LOG_ERROR("large_source: {}", error.what());
        return 1;
    }
    if (exitCode != hypha::kExitClean) {
        return exitCode;
    }

    std::sort(report.loanNs.begin(), report.loanNs.end());
    std::sort(report.fillNs.begin(), report.fillNs.end());
    std::sort(report.sendNs.begin(), report.sendNs.end());
    HYPHA_LOG_INFO(
        "large_source: sent={} refused={} loan_p50={}us fill_p50={}us send_p50={}us "
        "send_p99={}us",
        report.sent,
        report.refused,
        hypha_bench::percentileUs(report.loanNs, 0.50),
        hypha_bench::percentileUs(report.fillNs, 0.50),
        hypha_bench::percentileUs(report.sendNs, 0.50),
        hypha_bench::percentileUs(report.sendNs, 0.99)
    );

    // A frame that was refused is a lost frame. The exit status must say so.
    return report.refused > 0 ? 1 : 0;
}
