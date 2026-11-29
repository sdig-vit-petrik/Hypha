// A replay participant with a Requests or a Calls port, for the lockstep tests of services
// (apps/hypha_tools/tests/service_lockstep.rs, docs/design/native-services.md §4, FSR-44).
//
//   HYPHA_USE_SIM_TIME=1 SERVICE_PEER_ROLE=<role> [SERVICE_PEER_TRIGGERED=1] \
//       [SERVICE_PEER_PAIR_RATE=<hz>] [SERVICE_PEER_OUTPUT=1] [SERVICE_PEER_SENDER=...] \
//       [SERVICE_PEER_READER=...] [SERVICE_PEER_LOOP=1] [SERVICE_PEER_CALLS=1] \
//       service_lockstep_peer <parameters.toml>
//
// A cycle node on simulated time, run by hypha::runNode, at `[cycle] rate_hz` or, with
// SERVICE_PEER_TRIGGERED=1, on each sample of its input `tick`. With SERVICE_PEER_OUTPUT=1
// each step also sends its step count on the output `out`. Each line it prints is one fact
// of a step, stamped with the step's time, so two runs of one replay print the same lines.
// Roles (hypha_test_srvs/Echo):
//
//   server  [ports.servers.serve]: answers each request `<text>` with `<text>@<step ms>`.
//   client  [ports.clients.call]: calls `c<k>` whenever no call is in flight, and prints
//           each outcome it reads.
//   mutual  both, in one cycle: serves as `server` and calls as `client`.
//   relay   both: defers a request, calls on with `<text>>`, and answers the deferred
//           request with the outcome's text and `<` when it comes: the middle of a chain.
//   pair    a client, and a server of a second cycle in the same node (one WaitSet), at
//           SERVICE_PEER_PAIR_RATE or `[cycle] rate_hz`.
//   twin    a client, and a second client in a second cycle of the node, both on the
//           port `call`: their requests tie on stamp and node.
//   chain   no service: each step prints the values its input `tick` holds, so a chain of
//           nodes joined by topics (SERVICE_PEER_OUTPUT, SERVICE_PEER_TRIGGERED) shows what
//           each one read at each step.
//   plain   no cycle: a plain server of `serve` that answers `<text>@plain`; it takes no
//           part in the replay.
//   topic   two cycles of one node joined by a topic (#307): the sender sends its step's
//           time in ms on `link`, the reader prints what its `Arrivals` port `link_in`
//           holds. SERVICE_PEER_SENDER=main|second picks the cycle that sends, and so the
//           turn order; SERVICE_PEER_READER=rate|tick|link steps the reader at the rate,
//           on each `tick`, or on each sample of `link_in`. SERVICE_PEER_LOOP=1 closes a
//           loop: the reader sends on `back`, which the sender reads as `back_in`. With
//           SERVICE_PEER_CALLS=1 the sender also serves `serve` and the reader calls on
//           `call`, as `server` and `client` do.

#include "hypha/cycle_node.h"
#include "hypha/hypha.h"
#include <hypha_test_srvs/Echo.h>

#include <std_msgs/UInt32.h>
#include <std_msgs/UInt64.h>

#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <optional>
#include <string>

namespace {

using Echo = hypha_test_srvs::Echo;

std::string environment(const char* name)
{
    const char* value = std::getenv(name);
    return value == nullptr ? std::string() : std::string(value);
}

long long millis(const hypha::CycleTime& time)
{
    return static_cast<long long>(time.now.nanos() / 1'000'000);
}

void print(const std::string& line)
{
    std::printf("%s\n", line.c_str());
    std::fflush(stdout);
}

/// Answer each request of @p port at @p time.
void serve(hypha::Requests<Echo>& port, const hypha::CycleTime& time, const std::string& who)
{
    for (hypha::Request<Echo>& request : port.requests()) {
        const std::string text = request->text + "@" + std::to_string(millis(time));
        print(who + " t=" + std::to_string(millis(time)) + " serve " + text);
        static_cast<void>(request.reply({.text = text}));
    }
}

/// Calls with `<prefix><k>` whenever no call is in flight, and prints what it reads.
struct Caller
{
    std::string prefix;
    bool        inFlight{false};
    uint32_t    next{0};

    void step(hypha::Calls<Echo>& port, const hypha::CycleTime& time, const std::string& who)
    {
        const std::string at = " t=" + std::to_string(millis(time));
        for (const hypha::CallResult<Echo>& result : port.results()) {
            this->inFlight = false;
            const std::string what = result.ok() ? result.response().text : result.description();
            print(who + at + " result " + what);
        }
        if (this->inFlight) {
            return;
        }
        const std::string       text = this->prefix + std::to_string(this->next++);
        const hypha::CallStatus status = port.call({.text = text});
        this->inFlight = status == hypha::CallStatus::Sent;
        print(who + at + " call " + text + " " + hypha::toString(status));
    }
};

/// The second cycle of a pair or a twin.
struct SecondCycle
{
    hypha::Requests<Echo>* server;
    hypha::Calls<Echo>*    client;
    Caller*                caller;

    void operator()(const hypha::CycleTime& time) const
    {
        if (this->server != nullptr) {
            serve(*this->server, time, "pair-server");
        } else {
            this->caller->step(*this->client, time, "twin");
        }
    }
};

class ServicePeer final : public hypha::CycleNode
{
  public:
    ServicePeer() : role_(environment("SERVICE_PEER_ROLE"))
    {
        const bool server =
            this->role_ == "server" || this->role_ == "relay" || this->role_ == "mutual";
        const bool client = this->role_ != "server" && this->role_ != "chain";
        if (server) {
            this->requests_.emplace(*this, "serve");
        }
        if (client) {
            this->calls_.emplace(*this, "call");
        }
        if (this->role_ == "pair") {
            this->secondServer_.emplace(this->second_, "serve");
        }
        if (this->role_ == "twin") {
            this->secondClient_.emplace(this->second_, "call");
        }
        if (environment("SERVICE_PEER_TRIGGERED") == "1") {
            this->tick_.emplace(*this, "tick");
            this->setTrigger(*this->tick_);
        }
        if (environment("SERVICE_PEER_OUTPUT") == "1") {
            this->out_.emplace(*this, "out");
        }
    }

    void setup(hypha::Node& node) override
    {
        print("start " + this->role_);
        if (!this->secondServer_ && !this->secondClient_) {
            return;
        }
        const std::string pairRate = environment("SERVICE_PEER_PAIR_RATE");
        const double rate = pairRate.empty() ? hypha::config("cycle").required<double>("rate_hz")
                                             : std::stod(pairRate);
        this->second_.setRate(hypha::Hz(rate));
        hypha::Requests<Echo>* server = this->secondServer_ ? &*this->secondServer_ : nullptr;
        hypha::Calls<Echo>*    client = this->secondClient_ ? &*this->secondClient_ : nullptr;
        const auto started = this->second_.start(node, SecondCycle{server, client, &this->twin_});
        if (!started) {
            this->failRun(started.error());
        }
    }

    void step(const hypha::CycleTime& time) override
    {
        if (this->out_) {
            this->out_->send(std_msgs::UInt32{this->steps_++});
        }
        if (this->role_ == "chain") {
            std::string ticks;
            if (this->tick_) {
                for (const std_msgs::UInt32& sample : this->tick_->samples()) {
                    ticks += (ticks.empty() ? "" : ",") + std::to_string(sample.data);
                }
            }
            print(
                "chain t=" + std::to_string(millis(time)) + " tick " + (ticks.empty() ? "-" : ticks)
            );
            return;
        }
        if (this->role_ == "server" || this->role_ == "mutual") {
            serve(*this->requests_, time, this->role_);
        }
        if (this->role_ == "server") {
            return;
        }
        if (this->role_ == "relay") {
            this->relay(" t=" + std::to_string(millis(time)));
            return;
        }
        this->caller_.step(*this->calls_, time, this->role_);
    }

  private:
    void relay(const std::string& at)
    {
        for (const hypha::CallResult<Echo>& result : this->calls_->results()) {
            const std::string what = result.ok() ? result.response().text : result.description();
            print("relay" + at + " result " + what);
            if (this->pending_) {
                static_cast<void>(this->pending_.reply({.text = what + "<"}));
            }
        }
        for (hypha::Request<Echo>& request : this->requests_->requests()) {
            if (this->pending_) {
                print("relay" + at + " refuse " + request->text);
                static_cast<void>(request.refuse("busy"));
                continue;
            }
            const hypha::CallStatus status = this->calls_->call({.text = request->text + ">"});
            print("relay" + at + " defer " + request->text + " " + hypha::toString(status));
            if (status == hypha::CallStatus::Sent) {
                this->pending_ = request.defer();
            } else {
                static_cast<void>(request.refuse(hypha::toString(status)));
            }
        }
    }

    std::string                               role_;
    std::optional<Arrivals<std_msgs::UInt32>> tick_;
    std::optional<Output<std_msgs::UInt32>>   out_;
    std::optional<Requests<Echo>>             requests_;
    std::optional<Calls<Echo>>                calls_;
    hypha::Cycle                              second_{"second"};
    std::optional<hypha::Requests<Echo>>      secondServer_;
    std::optional<hypha::Calls<Echo>>         secondClient_;
    hypha::Deferred<Echo>                     pending_;
    Caller                                    caller_{"c"};
    Caller                                    twin_{"t"};
    uint32_t                                  steps_{0};
};

/// The values of @p port, as `a,b,c`, `-` for none.
std::string values(const hypha::Arrivals<std_msgs::UInt64>& port)
{
    std::string text;
    for (const std_msgs::UInt64& sample : port.samples()) {
        text += (text.empty() ? "" : ",") + std::to_string(sample.data);
    }
    return text.empty() ? std::string("-") : text;
}

/// Two cycles of one node joined by a topic: the role `topic`.
class TopicPair final : public hypha::CycleNode
{
  public:
    TopicPair()
        : senderIsMain_(environment("SERVICE_PEER_SENDER") != "second")
        , reader_(environment("SERVICE_PEER_READER"))
    {
        hypha::Cycle& sender =
            this->senderIsMain_ ? static_cast<hypha::Cycle&>(*this) : this->second_;
        hypha::Cycle& reader =
            this->senderIsMain_ ? this->second_ : static_cast<hypha::Cycle&>(*this);
        this->link_.emplace(sender, "link");
        // A turn may run a chunk of the sender's steps before the reader drains: 20 at
        // `--chunk 200`, which the queue must hold.
        this->linkIn_.emplace(reader, "link_in", hypha::perStep(32));
        if (environment("SERVICE_PEER_LOOP") == "1") {
            this->back_.emplace(reader, "back");
            this->backIn_.emplace(sender, "back_in", hypha::perStep(32));
        }
        if (environment("SERVICE_PEER_CALLS") == "1") {
            this->requests_.emplace(sender, "serve");
            this->calls_.emplace(reader, "call");
        }
        if (this->reader_ == "tick") {
            this->tick_.emplace(reader, "tick");
            reader.setTrigger(*this->tick_);
        } else if (this->reader_ == "link") {
            reader.setTrigger(*this->linkIn_);
        }
    }

    void setup(hypha::Node& node) override
    {
        print("start topic");
        const bool secondReads = this->senderIsMain_;
        if (!secondReads || this->reader_.empty() || this->reader_ == "rate") {
            const std::string rate = environment("SERVICE_PEER_PAIR_RATE");
            this->second_.setRate(hypha::Hz(rate.empty() ? 100.0 : std::stod(rate)));
        }
        const auto started = this->second_.start(node, [this](const hypha::CycleTime& time) {
            this->senderIsMain_ ? this->read(time) : this->send(time);
        });
        if (!started) {
            this->failRun(started.error());
        }
    }

    void step(const hypha::CycleTime& time) override
    {
        this->senderIsMain_ ? this->send(time) : this->read(time);
    }

  private:
    void send(const hypha::CycleTime& time)
    {
        const std::string at = " t=" + std::to_string(millis(time));
        if (this->backIn_) {
            print("sender" + at + " back " + values(*this->backIn_));
        }
        if (this->requests_) {
            serve(*this->requests_, time, "sender");
        }
        this->link_->send(std_msgs::UInt64{static_cast<uint64_t>(millis(time))});
    }

    void read(const hypha::CycleTime& time)
    {
        print("reader t=" + std::to_string(millis(time)) + " read " + values(*this->linkIn_));
        if (this->back_) {
            this->back_->send(std_msgs::UInt64{static_cast<uint64_t>(millis(time))});
        }
        if (this->calls_) {
            this->caller_.step(*this->calls_, time, "reader");
        }
    }

    bool                                      senderIsMain_;
    std::string                               reader_;
    hypha::Cycle                              second_{"second"};
    std::optional<Output<std_msgs::UInt64>>   link_;
    std::optional<Arrivals<std_msgs::UInt64>> linkIn_;
    std::optional<Output<std_msgs::UInt64>>   back_;
    std::optional<Arrivals<std_msgs::UInt64>> backIn_;
    std::optional<Arrivals<std_msgs::UInt32>> tick_;
    std::optional<Requests<Echo>>             requests_;
    std::optional<Calls<Echo>>                calls_;
    Caller                                    caller_{"c"};
};

/// A plain server that takes no part in the replay.
class PlainServer final : public hypha::ApplicationNode
{
  public:
    void setup(hypha::Node& node) override
    {
        this->server_ = node.advertiseService<Echo>("serve", [](hypha::Request<Echo>& request) {
            static_cast<void>(request.reply({.text = request->text + "@plain"}));
        });
        // After the server exists: the harness starts the replay once it reads this.
        print("start plain");
    }

  private:
    hypha::ServiceServer server_;
};

}  // namespace

int main(int argc, char** argv)
{
    if (environment("SERVICE_PEER_ROLE") == "plain") {
        return hypha::runNode<PlainServer>(argc, argv, "service_lockstep_peer");
    }
    if (environment("SERVICE_PEER_ROLE") == "topic") {
        return hypha::runNode<TopicPair>(argc, argv, "service_lockstep_peer");
    }
    return hypha::runNode<ServicePeer>(argc, argv, "service_lockstep_peer");
}
