#pragma once

/// @file
/// What the application says of its node: the state a step returns, and the checks it declares.
///
///     if (satellites < 4) return hypha::degraded("only 3 satellites");
///     return hypha::ready();

#include "hypha/backend/introspection.h"
#include "hypha/backend/ros1_codec.h"
#include "hypha/backend/session.h"
#include "hypha/backend/text_readers.h"
#include "hypha/status.h"
#include "hypha_base/time.h"
#include <hypha_msgs/NodeState.h>

#include <algorithm>
#include <array>
#include <cstddef>
#include <cstdint>
#include <expected>
#include <stdexcept>
#include <string>
#include <string_view>
#include <utility>
#include <vector>

namespace hypha {

namespace detail {

/// @brief Read one encoded record of this node with @p read and decode it as @p M.
/// @throws std::runtime_error naming @p call before a Node exists.
template <typename M, typename Reader>
std::expected<M, Status> readNodeRecord(Reader read, const char* call)
{
    HyphaNode* node = backend::nodeHandle();
    if (node == nullptr) {
        throw std::runtime_error(std::string("hypha: ") + call + " before a Node exists");
    }
    const std::expected<std::vector<uint8_t>, Status> bytes = read(node);
    if (!bytes) {
        return std::unexpected(bytes.error());
    }
    M record{};
    if (!codec::decode(*bytes, record)) {
        return std::unexpected(Status::CorruptPayload);
    }
    return record;
}

}  // namespace detail

/// @brief What a step returns: whether its node can do its work, and why not. The return is the
///        state of the node on `~/state`; no input and no check changes it.
///
///     hypha::State step(const hypha::CycleTime& time) override
///     {
///         if (!gps.latest()) return hypha::waiting("no fix yet");
///         if (satellites < 4) return hypha::degraded("only 3 satellites");
///         return hypha::ready();
///     }
///
/// The reason is copied into the State, so it may be built at run time and nothing is allocated.
/// The library cuts it at 256 bytes.
class State
{
  public:
    /// The states, with the codes of `hypha_msgs/NodeState`.
    enum class Level : uint8_t {
        Ready = hypha_msgs::NodeState::READY,
        Waiting = hypha_msgs::NodeState::WAITING,
        Degraded = hypha_msgs::NodeState::DEGRADED,
    };

    State(Level level, std::string_view reason) noexcept : level_(level), length_(reason.size())
    {
        if (this->length_ > CAPACITY) {
            // Cut before a character, never inside one: a continuation byte is 0b10xxxxxx.
            this->length_ = CAPACITY;
            while (this->length_ > 0
                   && (static_cast<uint8_t>(reason[this->length_]) & 0xC0U) == 0x80U) {
                --this->length_;
            }
        }
        std::copy_n(reason.begin(), this->length_, this->reason_.begin());
    }

    [[nodiscard]] Level level() const noexcept
    {
        return this->level_;
    }

    [[nodiscard]] std::string_view reason() const noexcept
    {
        return {this->reason_.data(), this->length_};
    }

  private:
    /// One UTF-8 character more than the 256 bytes the library keeps, so the library sees that a
    /// reason is too long and marks the cut.
    static constexpr std::size_t CAPACITY = 260;

    Level                      level_;
    std::size_t                length_;
    std::array<char, CAPACITY> reason_{};
};

/// The node can do its work now. A @p reason tells why it is idle: `ready("idle: no job")`.
[[nodiscard]] inline State ready(std::string_view reason = {}) noexcept
{
    return State{State::Level::Ready, reason};
}

/// The node cannot do its work yet.
[[nodiscard]] inline State waiting(std::string_view reason) noexcept
{
    return State{State::Level::Waiting, reason};
}

/// The node cannot do its work as it should.
[[nodiscard]] inline State degraded(std::string_view reason) noexcept
{
    return State{State::Level::Degraded, reason};
}

/// @brief Set the state of a node that has no cycle, and so no step to return it. It holds until
///        the next call; until the first the node is `WAITING`. Any thread may call it.
/// @throws std::runtime_error before a Node exists; std::logic_error when the node has a cycle.
void setState(const State& state);

/// @brief The `~/state` of this node now: its state and reason, its cycles, required inputs and
///        checks. Call it on the thread that runs the node.
/// @throws std::runtime_error before a Node exists.
inline std::expected<hypha_msgs::NodeState, Status> nodeState()
{
    return detail::readNodeRecord<hypha_msgs::NodeState>(backend::readNodeState, "nodeState()");
}

/// The level of a declared check, as `~/state` carries it. A check is `NotSet` until its
/// owner sets it, and `Stale` once its owner stopped setting it within its rule: both are the
/// framework's verdicts, never set.
enum class CheckLevel : uint8_t {
    Ok = 0,
    Warn = 1,
    Error = 2,
    Stale = 3,
    NotSet = 4,
};

/// The rule of a check that is set in every completed step of the cycle named @p cycle.
struct EveryStep
{
    std::string cycle;
};

/// The rule of a check that is set at least once every @p limit of the node clock.
struct Silence
{
    Duration limit;
};

/// The rule of a check that is set once: a fact that holds until its owner goes.
struct Holds
{
};

/// A check set in every completed step of @p cycle.
inline EveryStep everyStep(std::string cycle)
{
    return EveryStep{std::move(cycle)};
}

/// A check set at least once every @p limit.
inline Silence silence(Duration limit)
{
    return Silence{limit};
}

/// A check set once.
inline constexpr Holds holds{};

/// @brief One declared check of this process's node (#819): a fact the application knows and
///        its inputs cannot say, such as "the receiver holds a fix". `~/state` carries it with
///        its description and rule. It names one condition; no check changes the state of the
///        node, which the step returns (State).
///
///     hypha::Check fix{"gnss/fix", "receiver holds a fix", hypha::everyStep("control")};
///     fix.errorIf(satellites < 4, "only 3 satellites in view: check the antenna cable");
///
/// A name is `component/check`, 1 to 128 bytes of `[a-z0-9_/]`; a description at most 128
/// bytes; at most 64 checks a node. The setters neither allocate nor throw. Within one step of
/// an every-step check the worst level wins. Destroying the check makes it STALE, "owner
/// destroyed". A set after the node is gone does nothing.
class Check
{
  public:
    /// @throws std::runtime_error before a Node exists; std::invalid_argument for a refused
    ///         declaration (a bad name or rule, a name declared before, a 65th check).
    Check(std::string_view name, std::string_view description, const EveryStep& rule)
        : Check(name, description, 0, rule.cycle, 0)
    {
    }

    /// @copydoc Check(std::string_view, std::string_view, const EveryStep&)
    Check(std::string_view name, std::string_view description, Silence rule)
        : Check(name, description, 1, {}, rule.limit.nanos())
    {
    }

    /// @copydoc Check(std::string_view, std::string_view, const EveryStep&)
    Check(std::string_view name, std::string_view description, Holds /*rule*/)
        : Check(name, description, 2, {}, 0)
    {
    }

    Check(const Check&) = delete;
    Check& operator=(const Check&) = delete;

    Check(Check&& other) noexcept : node_(std::exchange(other.node_, nullptr)), id_(other.id_)
    {
    }

    Check& operator=(Check&& other) noexcept
    {
        if (this != &other) {
            this->release();
            this->node_ = std::exchange(other.node_, nullptr);
            this->id_ = other.id_;
        }
        return *this;
    }

    ~Check()
    {
        this->release();
    }

    /// Nothing wrong.
    void ok(std::string_view message = {}) noexcept
    {
        this->set(CheckLevel::Ok, message);
    }

    /// Needs attention.
    void warn(std::string_view message) noexcept
    {
        this->set(CheckLevel::Warn, message);
    }

    /// The condition does not hold.
    void error(std::string_view message) noexcept
    {
        this->set(CheckLevel::Error, message);
    }

    /// ERROR with @p message while @p failed holds, else OK.
    void errorIf(bool failed, std::string_view message) noexcept
    {
        this->set(
            failed ? CheckLevel::Error : CheckLevel::Ok, failed ? message : std::string_view{}
        );
    }

    /// WARN with @p message while @p doubtful holds, else OK.
    void warnIf(bool doubtful, std::string_view message) noexcept
    {
        this->set(
            doubtful ? CheckLevel::Warn : CheckLevel::Ok, doubtful ? message : std::string_view{}
        );
    }

    /// Set @p level, OK, WARN or ERROR, with @p message; STALE and NOT_SET are the framework's
    /// verdicts and are ignored here.
    void set(CheckLevel level, std::string_view message) noexcept
    {
        if (level == CheckLevel::Stale || level == CheckLevel::NotSet || !this->live()) {
            return;
        }
        static_cast<void>(
            backend::setCheck(this->node_, this->id_, static_cast<uint8_t>(level), message)
        );
    }

  private:
    Check(
        std::string_view name,
        std::string_view description,
        uint8_t          rule,
        std::string_view cycle,
        int64_t          silenceNanos
    )
        : node_(backend::nodeHandle())
    {
        if (this->node_ == nullptr) {
            throw std::runtime_error(
                "hypha: Check '" + std::string(name) + "' before a Node exists"
            );
        }
        const std::expected<uint32_t, Status> id =
            backend::declareCheck(this->node_, name, description, rule, cycle, silenceNanos);
        if (!id) {
            throw std::invalid_argument("hypha: " + backend::lastError());
        }
        this->id_ = *id;
    }

    /// The node this check was declared on still runs: a set after it is gone does nothing.
    [[nodiscard]] bool live() const noexcept
    {
        return this->node_ != nullptr && this->node_ == backend::nodeHandle();
    }

    void release() noexcept
    {
        if (this->live()) {
            static_cast<void>(backend::releaseCheck(this->node_, this->id_));
        }
        this->node_ = nullptr;
    }

    HyphaNode* node_ = nullptr;
    uint32_t   id_ = 0;
};

}  // namespace hypha
