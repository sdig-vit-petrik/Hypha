#pragma once

/// @file
/// hypha::fieldbus: the transport-agnostic route manifest and translation plans of the
/// fieldbus gateway, over the Rust core. A bridge reads its routes here and moves bytes;
/// it parses no schema and touches no bit offset. The manifest keys are in docs/gateway.md.

#include "hypha/backend/handles.h"
#include "hypha/cycle.h"
#include "hypha/hypha_ffi.h"
#include "hypha/raw_api.h"
#include "hypha/status.h"

#include <cstddef>
#include <cstdint>
#include <expected>
#include <map>
#include <optional>
#include <span>
#include <string>
#include <variant>
#include <vector>

namespace hypha::fieldbus {

/// @brief Which way a route carries data.
enum class Direction : uint8_t {
    In = HYPHA_FIELDBUS_DIRECTION_IN,  ///< Fieldbus to bus topic: the bridge publishes.
    Out = HYPHA_FIELDBUS_DIRECTION_OUT,  ///< Bus topic to fieldbus: the bridge subscribes.
};

/// @brief The byte order of a dataset's multi-byte fields.
enum class Endianness : uint8_t {
    Big = HYPHA_FIELDBUS_ENDIANNESS_BIG,
    Little = HYPHA_FIELDBUS_ENDIANNESS_LITTLE,
};

/// @brief The container type of a dataset field.
enum class Scalar : uint8_t {
    Bool = HYPHA_FIELDBUS_SCALAR_BOOL,
    U8 = HYPHA_FIELDBUS_SCALAR_U8,
    U16 = HYPHA_FIELDBUS_SCALAR_U16,
    U32 = HYPHA_FIELDBUS_SCALAR_U32,
    U64 = HYPHA_FIELDBUS_SCALAR_U64,
    I8 = HYPHA_FIELDBUS_SCALAR_I8,
    I16 = HYPHA_FIELDBUS_SCALAR_I16,
    I32 = HYPHA_FIELDBUS_SCALAR_I32,
    I64 = HYPHA_FIELDBUS_SCALAR_I64,
    F32 = HYPHA_FIELDBUS_SCALAR_F32,
    F64 = HYPHA_FIELDBUS_SCALAR_F64,
};

/// @brief The health of an outgoing route's bus input against `[supervision]`: the verdict
///        of a cycle input and its stagnation flag. The verdict is NeverArrived before the
///        first accepted message, Stale when the last one is older than `silence_ms`, else
///        Usable. `stagnant` is set when the alive field stood past `stagnation_ms`,
///        whatever the verdict.
struct Health
{
    InputVerdict verdict{InputVerdict::NeverArrived};
    bool         stagnant{false};

    /// @brief Every check holds: the verdict is Usable and the alive field moves.
    constexpr bool usable() const
    {
        return this->verdict == InputVerdict::Usable && !this->stagnant;
    }

    friend bool operator==(const Health&, const Health&) = default;
};

/// @brief One scalar parameter value from a route's `[routes.endpoint]` table.
using ParamValue = std::variant<std::string, int64_t, double, bool>;

/// @brief The opaque fieldbus end of a route: its transport name and scalar parameters.
struct Endpoint
{
    std::string                       kind;  ///< Selects the bridge (e.g. "udp", "trdp", "mvb").
    std::map<std::string, ParamValue> params;  ///< Transport-specific keys from `endpoint`.
};

/// @brief One field of a route: where its container sits in the dataset.
struct Field
{
    std::string                msg;  ///< The ROS field path.
    size_t                     offset{0};  ///< The container's first byte.
    size_t                     size{0};  ///< The container's bytes.
    Scalar                     scalar{Scalar::U8};
    uint32_t                   bit{0};  ///< The first bit of a bit field.
    uint32_t                   bits{0};  ///< The width of a bit field; 0 for the whole container.
    std::optional<std::string> address;  ///< Optional transport-specific address (e.g. OD entry).
};

/// @brief One route, transport-agnostic, as the manifest gives it. An auto-packed route
///        (no `[[routes.fields]]`) has no fields and a datasetSize of 0 here: its layout
///        comes from the schema, and Plan::datasetSize() gives its size.
struct Route
{
    size_t             index{0};  ///< The route's place in the manifest.
    std::string        name;
    std::string        shmTopic;
    std::string        msgType;
    Direction          direction{Direction::In};
    size_t             qosDepth{0};
    Endianness         endianness{Endianness::Big};
    Endpoint           endpoint;
    size_t             datasetSize{0};  ///< 0 for an auto-packed route: use the plan's.
    size_t             minLen{0};  ///< Least incoming length; 0 for exactly datasetSize.
    std::vector<Field> fields;  ///< Empty for an auto-packed route.
};

/// @brief A refusal and its reason, as the library logged it.
struct Error
{
    Status      status{Status::InvalidArgument};
    std::string reason;
};

/// @brief A loaded route manifest. Move-only; the routes are copies.
class Manifest
{
  public:
    /// Read and check the manifest at @p path.
    [[nodiscard]] static std::expected<Manifest, Error> load(const std::string& path);

    uint32_t rateHz() const
    {
        return this->rate;
    }

    uint32_t silenceMs() const
    {
        return this->silence;
    }

    uint32_t stagnationMs() const
    {
        return this->stagnation;
    }

    const std::vector<Route>& routes() const
    {
        return this->routeList;
    }

    const HyphaFieldbusManifest* handle() const
    {
        return this->owned.get();
    }

  private:
    backend::UniqueFieldbusManifest owned;
    uint32_t                        rate{0};
    uint32_t                        silence{0};
    uint32_t                        stagnation{0};
    std::vector<Route>              routeList;
};

/// @brief A route's compiled translation plan. Move-only. One thread uses it at a time.
class Plan
{
  public:
    /// Compile @p route on this process's node against the schema of the topic's live
    /// stream. Returns NotAvailable when no peer has opened the topic yet. A hypha::Node
    /// must exist, and no WaitSet run may be in progress on this thread.
    [[nodiscard]] static std::expected<Plan, Error>
    compile(const Manifest& manifest, const Route& route);

    /// The ROS type the plan translates, for the route's raw publisher or subscriber.
    const RawType& rawType() const
    {
        return this->type;
    }

    /// The bytes of each message receive() writes.
    size_t messageLen() const
    {
        return this->messageBytes;
    }

    /// The bytes of the dataset.
    size_t datasetSize() const
    {
        return this->datasetBytes;
    }

    /// Translate fieldbus bytes into one ROS 1 message.
    /// @return The message length, or InvalidFrame (wrong size, value out of range),
    ///         CorruptPayload (failed integrity check), TooLarge (@p message too small).
    [[nodiscard]] std::expected<size_t, Status>
    receive(std::span<const uint8_t> dataset, std::span<uint8_t> message) const;

    /// Translate one ROS 1 message into the dataset, and count it as an arrival of the
    /// route's bus input at the framework clock's now.
    /// @return The dataset size, or InvalidFrame (not a message of the type, value out of
    ///         range), TooLarge (@p dataset too small).
    [[nodiscard]] std::expected<size_t, Status>
    transmit(std::span<const uint8_t> message, std::span<uint8_t> dataset);

    /// The health of the route's bus input at the framework clock's now. INVALID_STATE
    /// when the library reports a verdict this header does not know.
    std::expected<Health, Status> health() const;

  private:
    backend::UniqueFieldbusPlan owned;
    RawType                     type;
    size_t                      messageBytes{0};
    size_t                      datasetBytes{0};
};

}  // namespace hypha::fieldbus
