#pragma once

/// @file
/// The transforms a testing::StepHarness step gives a Transforms port, through the
/// port's two Arrivals inputs as a started cycle receives them. Not part of hypha/hypha.h.
///
///     hypha::testing::StepHarness harness{mapper};
///     hypha::testing::deliverStatic(harness, mapper.tf, {baseToLidar});
///     hypha::testing::deliver(harness, mapper.tf, {mapToBase});
///     harness.step(mapper);  // the step's lookups find both
///
/// The next step() puts what was delivered into the port's buffer, which keeps it as a
/// started cycle's does: dynamic transforms for the cache, static ones until the end.
/// A transform the buffer refuses is left out, and a lookup on its frame answers
/// TransformError::Refused. Transforms::clear() in a step forgets the dynamic ones when
/// the step returns, and harness.cleared(port) is true for that step.

#include "hypha/testing.h"
#include "hypha/tf/transforms.h"
#include "hypha_base/time.h"

#include <geometry_msgs/TransformStamped.h>
#include <tf2_msgs/TFMessage.h>

#include <stdexcept>
#include <utility>
#include <vector>

namespace hypha::tf::detail {

/// The samples @p input already holds for the next step, and one message of @p transforms.
inline std::vector<tf2_msgs::TFMessage> withOneMore(
    const Arrivals<tf2_msgs::TFMessage>&         input,
    std::vector<geometry_msgs::TransformStamped> transforms
)
{
    std::vector<tf2_msgs::TFMessage> batch(input.samples().begin(), input.samples().end());
    tf2_msgs::TFMessage              message{};
    message.transforms = std::move(transforms);
    batch.push_back(std::move(message));
    return batch;
}

}  // namespace hypha::tf::detail

namespace hypha::testing {

/// @brief The next step of @p harness receives @p transforms on the `/tf` input of @p port,
///        as one TFMessage after any delivered since the last step.
/// @throws std::logic_error from StepHarness::deliver().
inline void deliver(
    StepHarness& harness, Transforms& port, std::vector<geometry_msgs::TransformStamped> transforms
)
{
    if (!port.dynamic_) {
        throw std::logic_error("hypha: deliver() of dynamic transforms to a port that reads none");
    }
    std::vector<tf2_msgs::TFMessage> batch =
        tf::detail::withOneMore(*port.dynamic_, std::move(transforms));
    harness.deliver(*port.dynamic_, std::move(batch), Time::fromNanos(0));
    port.fresh_ = true;
}

/// @brief As deliver(), on the `/tf_static` input: transforms that hold at every time.
inline void deliverStatic(
    StepHarness& harness, Transforms& port, std::vector<geometry_msgs::TransformStamped> transforms
)
{
    std::vector<tf2_msgs::TFMessage> batch =
        tf::detail::withOneMore(port.fixed_, std::move(transforms));
    harness.deliver(port.fixed_, std::move(batch), Time::fromNanos(0));
    port.fresh_ = true;
}

}  // namespace hypha::testing
