#pragma once

/// @file
/// The generated header of the cxx bridge (`crates/hypha_ffi/src/bridge.rs`), and the one
/// conversion that every bridged call with text or bytes uses. A bridged call never throws:
/// a call that can fail returns a `hypha::bridge::Status`, which holds the code of a
/// `HyphaStatus` and the reason, or a struct that holds one.

#include "hypha/bridge.rs.h"
#include "hypha/hypha_ffi.h"

#include <cstdint>
#include <optional>
#include <string_view>

namespace hypha::bridge {

/// @brief The slice that a bridged call takes for @p text. Text crosses as bytes, never as
///        `rust::Str`, which throws on bytes that are not UTF-8. The slice does not own the
///        bytes: it is valid while @p text is.
inline rust::Slice<const std::uint8_t> bytes(std::string_view text) noexcept
{
    return {reinterpret_cast<const std::uint8_t*>(text.data()), text.size()};
}

/// @brief The object behind @p raw, owned by the returned box, or nothing for null. A bridged
///        call that makes an object returns its pointer in a struct, null unless the call
///        succeeded; the box drops the object. The caller adopts each pointer once.
template <typename T>
std::optional<rust::Box<T>> adopt(T* raw) noexcept
{
    if (raw == nullptr) {
        return std::nullopt;
    }
    return rust::Box<T>::from_raw(raw);
}

/// @brief The code of @p status as the C header names it.
inline ::HyphaStatus code(const Status& status) noexcept
{
    return static_cast<::HyphaStatus>(status.code);
}

/// @brief The handle that a C call takes, made from a bridge object. The C calls that have not
///        moved to the bridge take the node, the WaitSet and the configuration as their C
///        types; each bridge object has the layout of its C type, or is the address of it
///        (the node: `node_c_handle`). Step 7 of #939 removes these casts with those C calls.
///        Nothing else casts between the two.
inline const ::HyphaConfig* toC(const Config* config) noexcept
{
    return reinterpret_cast<const ::HyphaConfig*>(config);
}

/// @copydoc toC(const Config*)
inline ::HyphaNode* toC(const Node& node) noexcept
{
    return reinterpret_cast<::HyphaNode*>(node_c_handle(node));
}

/// @copydoc toC(const Config*)
inline ::HyphaWaitSet* toC(WaitSet* waitset) noexcept
{
    return reinterpret_cast<::HyphaWaitSet*>(waitset);
}

/// @brief The sample of a `Sample` work item, a delivery that stays where it is until the item
///        is given back; null for any other item.
inline const ::HyphaDelivery* sampleOf(const Work& work) noexcept
{
    return reinterpret_cast<const ::HyphaDelivery*>(work.sample);
}

}  // namespace hypha::bridge
