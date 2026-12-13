#pragma once

/// @file
/// What keeps an adapter's exception on its own side of the plugin interface
/// (docs/gateway.md): the gateway core is not C++, so no exception may cross `plugin.h`.

#include "hypha_gateway/plugin.h"

#include <cstdint>
#include <cstdio>
#include <exception>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <utility>

namespace hypha::gateway::detail {

/// The text of the exception being handled: "`what` threw: <its message>". Call it only
/// inside a handler.
inline std::string thrown(std::string_view what)
{
    std::string said{what};
    said += " threw: ";
    try {
        throw;
    } catch (const std::exception& error) {
        said += error.what();
    } catch (...) {
        said += "an exception of no standard type";
    }
    return said;
}

/// An adapter's bridge or driver behind the plugin interface. The first exception it lets
/// escape faults it: the text is kept and written to standard error, and no function of
/// the object is called again but its destructor.
template <typename T>
class Guarded
{
  public:
    explicit Guarded(std::unique_ptr<T> held) : object(std::move(held))
    {
    }

    /// The text of the exception that faulted the object; empty while it is in use.
    const std::string& fault() const noexcept
    {
        return this->said;
    }

    /// The result of `call(object)`, or `failed` when it throws or the object is faulted.
    template <typename Result, typename Call>
    Result run(std::string_view what, Result failed, Call&& call) noexcept
    {
        if (!this->said.empty()) {
            return failed;
        }
        try {
            return std::forward<Call>(call)(*this->object);
        } catch (...) {
            this->said = thrown(what);
            std::fprintf(stderr, "hypha_gateway: %s\n", this->said.c_str());
        }
        return failed;
    }

    /// The status of `call(object)`, or `HYPHA_GATEWAY_BACKEND` with the fault as the reason.
    template <typename Call>
    int32_t status(std::string_view what, HyphaGatewayReason* reason, Call&& call) noexcept
    {
        const std::optional<int32_t> status =
            this->run(what, std::optional<int32_t>{}, std::forward<Call>(call));
        if (status.has_value()) {
            return *status;
        }
        hypha_gateway_reason_set(reason, this->said.data(), this->said.size());
        return HYPHA_GATEWAY_BACKEND;
    }

  private:
    std::unique_ptr<T> object;
    std::string        said;
};

}  // namespace hypha::gateway::detail
