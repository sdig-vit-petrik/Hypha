#pragma once

#include "hypha/backend/raw_publisher.h"
#include "hypha/backend/subscriber_handle.h"
#include "hypha/hypha_ffi.h"
#include "hypha/status.h"
#if defined(HYPHA_FEATURE_TESTING)
#    include "hypha/testing/raw.h"
#endif

#include <expected>
#include <functional>
#include <optional>
#include <string>

namespace hypha::backend {

/// The one place a C ABI subscriber is opened.
::HyphaStatus subscribeOnNode(
    HyphaNode*                        node,
    const std::string&                pattern,
    const std::optional<std::string>& dataType,
    const std::string&                md5,
    const std::string&                definition,
    const HyphaSubscriberOptions&     options,
    HyphaSubscriber**                 out
);

/// Open a subscriber that no WaitSet drives. An empty @p md5 expects no schema.
LoanedRawSubscriberHandle openLoanedSubscriber(
    const std::string&            pattern,
    const std::string&            dataType,
    const std::string&            md5,
    const std::string&            definition,
    const HyphaSubscriberOptions& options
);

RawPublisherHandle publishRaw(
    const std::string&           topic,
    const std::string&           dataType,
    const std::string&           md5,
    const std::string&           definition,
    const HyphaPublisherOptions& options
);

#if defined(HYPHA_FEATURE_TESTING)
/// Attach a callback subscriber. An empty @p dataType means an untyped subscriber.
std::expected<SubscriberHandle, Status> attachSubscription(
    const std::string&                                    pattern,
    std::function<void(const hypha::testing::RawSample&)> callback,
    const std::optional<std::string>&                     dataType,
    const std::string&                                    md5,
    const std::string&                                    definition,
    const HyphaSubscriberOptions&                         options
);
#endif

}  // namespace hypha::backend
