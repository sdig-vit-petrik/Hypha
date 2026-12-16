#pragma once

/// @file
/// Trial of #936: a node with a bell, typed inputs and loaned outputs over the bridge that the
/// `cxx` crate generates (`crates/hypha_ffi/src/cxx_trial.rs`), in place of the C ABI.
/// Built only with HYPHA_CXX_TRIAL.

#include "hypha/backend/ros1_codec.h"
#include "hypha/loan.h"
#include "hypha/status.h"
#include "hypha_ffi/src/cxx_trial.rs.h"

#include <cstddef>
#include <cstdint>
#include <cstring>
#include <exception>
#include <expected>
#include <memory>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <utility>

namespace hypha::trial {

/// @brief A refusal: the status, and the reason the library recorded for it.
struct Failure
{
    hypha::Status status;
    std::string   reason;
};

template <typename T = void>
using Result = std::expected<T, Failure>;

/// @brief The bridge's status as a C++ value; empty for Ok.
inline std::optional<Failure> refusal(const bridge::Status& status)
{
    if (status.code == 0) {
        return std::nullopt;
    }
    return Failure{
        hypha::Status(static_cast<::HyphaStatus>(status.code)), std::string(status.reason)
    };
}

inline Result<> checked(const bridge::Status& status)
{
    if (auto failure = refusal(status)) {
        return std::unexpected(std::move(*failure));
    }
    return {};
}

/// @brief The bell of the node's cycle. Copies share it; ring() is for the node's own thread.
class Bell
{
  public:
    Bell() = default;

    /// @brief Ask for a step. InvalidState for an empty bell, Disconnected after the node.
    [[nodiscard]] Result<> ring() const noexcept
    {
        if (!this->bell_) {
            return std::unexpected(Failure{hypha::Status::InvalidState, "an empty bell"});
        }
        return checked((*this->bell_)->ring());
    }

  private:
    friend class Node;

    explicit Bell(rust::Box<bridge::Bell> bell)
        : bell_(std::make_shared<rust::Box<bridge::Bell>>(std::move(bell)))
    {
    }

    std::shared_ptr<rust::Box<bridge::Bell>> bell_;
};

/// @brief One message of @p M written in its shared-memory slot: the loaned field is the bytes
///        of the slot. Dropped unsent, it returns the slot.
template <typename M>
class Loan
{
    static_assert(hypha::LoanableMessage<M>, "the message has no field to write in place");

  public:
    using Element = typename hypha::detail::LoanedFieldType<M>::value_type;

    Loan(Loan&& other) noexcept
        : head_(std::move(other.head_))
        , runtime_(std::exchange(other.runtime_, nullptr))
        , bytes_(other.bytes_)
        , token_(other.token_)
        , offset_(other.offset_)
        , capacity_(other.capacity_)
        , headLength_(other.headLength_)
    {
    }

    Loan(const Loan&) = delete;
    Loan& operator=(const Loan&) = delete;
    Loan& operator=(Loan&&) = delete;

    ~Loan()
    {
        if (this->runtime_ != nullptr) {
            static_cast<void>(this->runtime_->give_back(this->token_));
        }
    }

    /// @brief The message's other fields. The loaned field stays empty.
    M& message()
    {
        return this->head_;
    }

    /// @brief The loaned field's bytes in the slot, `capacity` of them.
    std::span<std::byte> data()
    {
        return {reinterpret_cast<std::byte*>(this->bytes_.data()) + this->offset_, this->capacity_};
    }

    /// @brief Encode the head around the first @p used bytes of the field and send the message.
    ///        The loan is spent either way.
    [[nodiscard]] Result<> send(size_t used)
    {
        const auto& field = this->head_.*message_traits::LoanedField<M>::member;
        if (used > this->capacity_ || used % sizeof(Element) != 0 || !field.empty()) {
            return std::unexpected(
                Failure{hypha::Status::InvalidArgument, "the size does not fit"}
            );
        }
        hypha::detail::GapStream<hypha::detail::LoanedFieldType<M>> stream(
            this->bytes_.data(),
            this->bytes_.size(),
            &field,
            static_cast<uint32_t>(used / sizeof(Element)),
            used
        );
        ros::serialization::serialize(stream, this->head_);
        if (!stream.complete() || stream.gapOffset() != this->offset_
            || stream.length() != this->headLength_ + used) {
            return std::unexpected(
                Failure{hypha::Status::InvalidArgument, "the head changed shape"}
            );
        }
        bridge::Runtime* runtime = std::exchange(this->runtime_, nullptr);
        return checked(runtime->send(this->token_, stream.length()));
    }

  private:
    friend class StepIo;

    Loan(
        M                    head,
        bridge::Runtime&     runtime,
        rust::Slice<uint8_t> bytes,
        uint64_t             token,
        size_t               offset,
        size_t               capacity,
        size_t               headLength
    )
        : head_(std::move(head))
        , runtime_(&runtime)
        , bytes_(bytes)
        , token_(token)
        , offset_(offset)
        , capacity_(capacity)
        , headLength_(headLength)
    {
    }

    M                    head_;
    bridge::Runtime*     runtime_;
    rust::Slice<uint8_t> bytes_;
    uint64_t             token_;
    size_t               offset_;
    size_t               capacity_;
    size_t               headLength_;
};

/// @brief What a step reads and writes; valid until the step returns.
class StepIo
{
  public:
    /// @brief The newest sample of input @p index as a message; empty before the first sample.
    template <typename M>
    Result<std::optional<M>> latest(uint32_t index)
    {
        const bridge::Input input = this->runtime_.input(index);
        if (input.status.code == static_cast<int32_t>(hypha::Status::NotAvailable)) {
            return std::optional<M>{};
        }
        if (auto failure = refusal(input.status)) {
            return std::unexpected(std::move(*failure));
        }
        M message;
        if (!hypha::codec::decode(input.bytes.data(), input.bytes.size(), message)) {
            return std::unexpected(Failure{hypha::Status::InvalidSchema, "the sample is not an M"});
        }
        return std::optional<M>{std::move(message)};
    }

    /// @brief A loan of output @p index for @p head and @p capacity bytes of its loaned field.
    template <typename M>
    Result<Loan<M>> loan(uint32_t index, M head, size_t capacity)
    {
        using Element = typename Loan<M>::Element;
        const auto& field = head.*message_traits::LoanedField<M>::member;
        if (!field.empty() || capacity % sizeof(Element) != 0) {
            return std::unexpected(Failure{hypha::Status::InvalidArgument, "the head holds data"});
        }
        hypha::detail::GapStream<hypha::detail::LoanedFieldType<M>> measured(
            nullptr, static_cast<size_t>(-1), &field, 0, capacity
        );
        ros::serialization::serialize(measured, head);
        if (!measured.complete()) {
            return std::unexpected(
                Failure{hypha::Status::InvalidSchema, "the head does not measure"}
            );
        }
        bridge::Lent lent = this->runtime_.lend(index, measured.length());
        if (auto failure = refusal(lent.status)) {
            return std::unexpected(std::move(*failure));
        }
        // `lend` zeroes the slot; the head is written at the send, around the field.
        return Loan<M>(
            std::move(head),
            this->runtime_,
            lent.bytes,
            lent.token,
            measured.gapOffset(),
            capacity,
            measured.length() - capacity
        );
    }

  private:
    friend class Node;

    explicit StepIo(bridge::Runtime& runtime) : runtime_(runtime)
    {
    }

    bridge::Runtime& runtime_;
};

/// @brief A node with one triggered cycle, built from a bell, inputs and outputs, and run by
///        pulling its steps.
class Node
{
  public:
    explicit Node(std::string_view name)
        : runtime_(bridge::runtime_new(rust::Str(name.data(), name.size())))
    {
    }

    /// @brief Create the node and its cycle.
    Result<> open()
    {
        return checked(this->runtime_->open());
    }

    /// @brief Bind the newest sample of topic @p topic as an input; returns its index.
    template <typename M>
    Result<uint32_t> addInput(std::string_view topic, size_t depth = 8)
    {
        uint32_t index = 0;
        return checked(this->runtime_->add_input(
                           rust::Str(topic.data(), topic.size()),
                           hypha::codec::dataType<M>(),
                           hypha::codec::md5Sum<M>(),
                           hypha::codec::definition<M>(),
                           depth,
                           index
                       ))
            .transform([&index] {
                return index;
            });
    }

    /// @brief Bind topic @p topic as an output of messages of at most @p maxPayload bytes.
    template <typename M>
    Result<uint32_t> addOutput(std::string_view topic, uint64_t maxPayload)
    {
        uint32_t index = 0;
        return checked(this->runtime_->add_output(
                           rust::Str(topic.data(), topic.size()),
                           hypha::codec::dataType<M>(),
                           hypha::codec::md5Sum<M>(),
                           hypha::codec::definition<M>(),
                           maxPayload,
                           index
                       ))
            .transform([&index] {
                return index;
            });
    }

    /// @brief Give the cycle a bell: it steps on each ring. @p silenceMs 0 is no limit.
    Result<Bell> addBell(uint32_t silenceMs = 0)
    {
        return checked(this->runtime_->add_bell(silenceMs)).transform([this] {
            return Bell(this->runtime_->bell());
        });
    }

    Result<> commit()
    {
        return checked(this->runtime_->commit());
    }

    /// @brief Serve steps with @p step, `bool(const bridge::StepTime&, StepIo&)`: false ends the
    ///        run after that step. Returns the count of steps served. A step that throws fails
    ///        the run with Panic. Waits at most @p limitNanos for a step.
    template <typename Step>
    Result<size_t> run(Step&& step, uint64_t limitNanos)
    {
        size_t steps = 0;
        bool   stopping = false;
        for (;;) {
            const bridge::Work work = this->runtime_->next(limitNanos);
            if (auto failure = refusal(work.status)) {
                return std::unexpected(std::move(*failure));
            }
            if (work.kind == bridge::WorkKind::End) {
                return steps;
            }
            int answer = 0;
            if (!stopping) {
                ++steps;
                try {
                    StepIo io(*this->runtime_);
                    stopping = !step(work.time, io);
                } catch (...) {
                    answer = static_cast<int>(hypha::Status::Panic);
                }
            }
            if (auto failure = refusal(this->runtime_->done(answer))) {
                return std::unexpected(std::move(*failure));
            }
            if (stopping) {
                // The run ends when the items it has are given back.
                if (auto failure = refusal(this->runtime_->stop())) {
                    return std::unexpected(std::move(*failure));
                }
            }
        }
    }

  private:
    rust::Box<bridge::Runtime> runtime_;
};

}  // namespace hypha::trial
