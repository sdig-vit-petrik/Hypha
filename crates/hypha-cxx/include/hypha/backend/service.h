#pragma once

/// @file
/// The C ABI of services, as the typed facade (hypha/service.h) uses it: the handle
/// owners, the declaration record, and the refusal of a create as an exception.

#include "hypha/backend/handles.h"
#include "hypha/hypha_ffi.h"
#include "hypha/status.h"
#include "hypha_base/clock.h"

#include <cstdint>
#include <string>
#include <string_view>

namespace hypha {

/// @brief The limits of a service, which its server and its clients declare alike.
struct ServicePolicy
{
    std::string name;
    uint32_t    clients{0};
    uint32_t    outstanding{0};
    uint64_t    requestBytes{0};
    uint64_t    responseBytes{0};
    Duration    timeout{};
};

/// @brief The policy both ends of a service of type @p Srv declare.
template <typename Srv>
struct ServicePolicyOf
{
    static inline const ServicePolicy value{};
};

}  // namespace hypha

namespace hypha::backend {

template <>
struct HandleRelease<HyphaServer>
{
    static void release(HyphaServer* handle)
    {
        hypha_service_server_destroy(handle);
    }
};

template <>
struct HandleRelease<HyphaClient>
{
    static void release(HyphaClient* handle)
    {
        hypha_service_client_destroy(handle);
    }
};

/// A deferred request: its release refuses it when it is still unanswered.
template <>
struct HandleRelease<HyphaRequest>
{
    static void release(HyphaRequest* handle)
    {
        hypha_request_destroy(handle);
    }
};

/// A headless cycle of a testing::StepHarness.
template <>
struct HandleRelease<HyphaStepCycle>
{
    static void release(HyphaStepCycle* handle)
    {
        hypha_step_cycle_destroy(handle);
    }
};

using UniqueServer = UniqueHandle<HyphaServer>;
using UniqueStepCycle = UniqueHandle<HyphaStepCycle>;
using UniqueClient = UniqueHandle<HyphaClient>;
using UniqueRequest = UniqueHandle<HyphaRequest>;

/// What a server or a client is declared with: a port of the ports tables, or a literal
/// service name.
struct ServiceDeclaration
{
    std::string      name;
    bool             literal{false};
    std::string      typeName;
    std::string      md5;
    ServicePolicy    policy;
    std::string_view requestDefinition;
    std::string_view responseDefinition;

    /// What a failure names: `ports.servers.<port>` or the service.
    std::string describe(const char* table) const;
};

/// The C record of @p declaration, which borrows its texts.
HyphaServiceDesc descriptionOf(const ServiceDeclaration& declaration);

/// @throws ConfigError for a port whose table is missing or refused, or a policy mismatch;
///         std::runtime_error for any other refusal.
[[noreturn]] void
throwServiceFailure(const ServiceDeclaration& declaration, const char* table, Status status);

/// The process node, or an exception when no named Node exists yet.
HyphaNode* serviceNode(const ServiceDeclaration& declaration, const char* table);

/// Create the server of @p declaration.
UniqueServer createServer(
    const ServiceDeclaration& declaration,
    HyphaServeCallback        serve,
    void*                     context,
    HyphaContextRelease       release
);

UniqueClient createClient(const ServiceDeclaration& declaration);

/// The library's status of @p client: whether a live server exists.
HyphaClientStatus clientStatus(const HyphaClient* client);

/// The text of a refused call, with the library's reason.
[[noreturn]] void throwCallFailure(std::string_view what, Status status);

}  // namespace hypha::backend
