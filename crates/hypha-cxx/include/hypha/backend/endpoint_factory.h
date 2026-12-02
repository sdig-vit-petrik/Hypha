#pragma once

#include "hypha/backend/raw_publisher.h"
#include "hypha/backend/subscriber_handle.h"
#include "hypha/hypha_ffi.h"
#include "hypha/raw.h"
#include "hypha/status.h"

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
    const HyphaSubscriberOptions&     qos,
    HyphaSubscriber**                 out
);

/// Open a subscriber that no WaitSet drives. An empty @p md5 expects no schema.
LoanedRawSubscriberHandle openLoanedSubscriber(
    const std::string&            pattern,
    const std::string&            dataType,
    const std::string&            md5,
    const std::string&            definition,
    const HyphaSubscriberOptions& qos
);

LoanedRawSubscriberHandle subscribeLoanedTypedWithQos(
    const std::string&            pattern,
    const std::string&            dataType,
    const std::string&            md5,
    const std::string&            definition,
    const HyphaSubscriberOptions& qos
);

RawPublisherHandle publishRawWithQos(
    const std::string&           topic,
    const std::string&           dataType,
    const std::string&           md5,
    const std::string&           definition,
    const HyphaPublisherOptions& qos
);

/// Attach a callback subscriber. An empty @p dataType means an untyped subscriber.
std::expected<SubscriberHandle, Status> attachSubscription(
    const std::string&                           pattern,
    std::function<void(const hypha::RawSample&)> callback,
    const std::optional<std::string>&            dataType,
    const std::string&                           md5,
    const std::string&                           definition,
    const HyphaSubscriberOptions&                qos
);

std::expected<SubscriberHandle, Status> subscribeTypedWithQos(
    const std::string&                           pattern,
    const std::string&                           dataType,
    std::function<void(const hypha::RawSample&)> callback,
    const std::string&                           md5,
    const std::string&                           definition,
    const HyphaSubscriberOptions&                qos
);

}  // namespace hypha::backend
