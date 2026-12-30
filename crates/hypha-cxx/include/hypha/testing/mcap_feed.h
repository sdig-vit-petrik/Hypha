#pragma once

/// @file
/// detail::McapFeed: one port that testing::McapReplay feeds from its file.

#include "hypha/backend/ros1_codec.h"
#include "hypha/cycle_arrivals.h"
#include "hypha/cycle_latest.h"
#include "hypha/cycle_port.h"
#include "hypha/testing.h"
#include "hypha_base/time.h"
#include <hypha/testing/mcap_reader.h>

#include <string>
#include <utility>
#include <vector>

namespace hypha::detail {

/// @brief What a step gives an Arrivals port: every sample taken since the last step (All), or,
///        for a trigger, the one it steps on (Fires; FiresNewest passes the older ones of that
///        time), none but the send time of those that wait while another trigger fires (Waits),
///        or none and stale, at a fallback past its limit (IsSilent).
enum class FeedTurn { All, Fires, FiresNewest, Waits, IsSilent };

/// @brief One fed port: it decodes the recorded messages of its topic for the harness.
struct McapFeed
{
    const Port* port;
    std::string topic;  ///< The topic of the file; empty for a port that gets no sample.
    const char* typeName;

    McapFeed(const Port& fed, std::string from, const char* type)
        : port(&fed), topic(std::move(from)), typeName(type)
    {
    }

    McapFeed(const McapFeed&) = delete;
    McapFeed& operator=(const McapFeed&) = delete;
    virtual ~McapFeed() = default;

    /// @brief Take @p message, sent at @p sentAt, for the next step; false when it does not decode.
    virtual bool take(testing::StepHarness&, const HyphaMcapMessage& message, Time sentAt) = 0;

    /// @brief Give the next step of the harness what it holds of the samples taken.
    virtual void give(testing::StepHarness&, FeedTurn turn) = 0;
};

/// @brief Feeds a Latest port: the harness holds each value at once. A view port
///        (`Latest<View<M>>`) is fed its plain message, as the harness delivers it.
template <typename M>
class McapLatestFeed final : public McapFeed
{
  public:
    using Message = MessageOf<M>;

    McapLatestFeed(Latest<M>& fed, std::string from)
        : McapFeed(fed, std::move(from), codec::dataType<Message>()), input_(fed)
    {
    }

    bool take(testing::StepHarness& harness, const HyphaMcapMessage& message, Time sentAt) override
    {
        Message    value{};
        const bool decoded = codec::decode(message.payload.data, message.payload.len, value);
        if (decoded) {
            harness.deliver(this->input_, std::move(value), sentAt);
        }
        return decoded;
    }

    void give(testing::StepHarness&, FeedTurn) override
    {
    }

  private:
    Latest<M>& input_;
};

/// @brief Feeds an Arrivals port: it keeps the samples until their step.
template <typename M>
class McapArrivalsFeed final : public McapFeed
{
  public:
    using Message = MessageOf<M>;

    McapArrivalsFeed(Arrivals<M>& fed, std::string from)
        : McapFeed(fed, std::move(from), codec::dataType<Message>()), input_(fed)
    {
    }

    bool take(testing::StepHarness&, const HyphaMcapMessage& message, Time sentAt) override
    {
        Message    value{};
        const bool decoded = codec::decode(message.payload.data, message.payload.len, value);
        if (decoded) {
            this->samples_.push_back(std::move(value));
            this->newestSentAt_ = sentAt;
            this->announced_ = false;
        }
        return decoded;
    }

    void give(testing::StepHarness& harness, FeedTurn turn) override
    {
        if (turn == FeedTurn::IsSilent) {
            harness.setStale(this->input_);
        }
        if (this->samples_.empty()) {
            return;
        }
        if (turn == FeedTurn::All) {
            harness.deliver(this->input_, std::move(this->samples_), this->newestSentAt_);
            this->samples_.clear();
        } else if (turn == FeedTurn::Fires || turn == FeedTurn::FiresNewest) {
            const bool newest = turn == FeedTurn::FiresNewest;
            const auto fired = newest ? this->samples_.end() - 1 : this->samples_.begin();
            harness.deliver(this->input_, {std::move(*fired)}, this->newestSentAt_);
            this->samples_.erase(this->samples_.begin(), fired + 1);
        } else if (!this->announced_) {
            harness.deliver(this->input_, {}, this->newestSentAt_);
        }
        this->announced_ = true;
    }

  private:
    Arrivals<M>&         input_;
    std::vector<Message> samples_;
    Time                 newestSentAt_;
    bool                 announced_{false};
};

}  // namespace hypha::detail
