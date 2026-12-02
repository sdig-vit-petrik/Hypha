#pragma once

/// @file
/// DiagnosticStatusWrapper: the `diagnostic_msgs/DiagnosticStatus` that a diagnostic task
/// fills, with the calls of ROS's `diagnostic_updater::DiagnosticStatusWrapper`
/// (`summary`, `mergeSummary`, `add`). The messages of the framework stay the messages
/// of ROS.

#include "hypha_base/time.h"

#include <diagnostic_msgs/DiagnosticStatus.h>

#include <cstdint>
#include <locale>
#include <sstream>
#include <string>
#include <type_traits>
#include <vector>

namespace hypha {

/// @brief A DiagnosticStatus with the calls a task uses to fill it. The levels are those of
///        the message: `OK`, `WARN`, `ERROR`, `STALE`, also reachable as `stat.OK`.
class DiagnosticStatusWrapper : public diagnostic_msgs::DiagnosticStatus
{
  public:
    /// @brief Set the level and the message.
    void summary(int8_t newLevel, const std::string& newMessage)
    {
        this->level = newLevel;
        this->message = newMessage;
    }

    /// @brief Take the level and the message of @p source.
    void summary(const diagnostic_msgs::DiagnosticStatus& source)
    {
        this->summary(source.level, source.message);
    }

    /// @brief Combine a summary with the one held: the level is the worst of both. Two
    ///        messages of OK, or two of a fault, join with "; "; a fault replaces an OK message.
    void mergeSummary(int8_t otherLevel, const std::string& otherMessage)
    {
        const bool sameSide = (otherLevel > 0) == (this->level > 0);
        if (sameSide) {
            if (!this->message.empty()) {
                this->message += "; ";
            }
            this->message += otherMessage;
        } else if (otherLevel > this->level) {
            this->message = otherMessage;
        }
        if (otherLevel > this->level) {
            this->level = otherLevel;
        }
    }

    void mergeSummary(const diagnostic_msgs::DiagnosticStatus& other)
    {
        this->mergeSummary(other.level, other.message);
    }

    /// @brief Append a key and its value. A bool reads `True` or `False`, other values are
    ///        written with `operator<<` in the "C" locale.
    template <typename T>
    void add(const std::string& key, const T& value)
    {
        diagnostic_msgs::KeyValue entry;
        entry.key = key;
        if constexpr (std::is_same_v<T, bool>) {
            entry.value = value ? "True" : "False";
        } else if constexpr (std::is_convertible_v<const T&, std::string>) {
            entry.value = value;
        } else {
            std::ostringstream text;
            text.imbue(std::locale::classic());
            text << value;
            entry.value = text.str();
        }
        this->values.push_back(std::move(entry));
    }

    /// @brief Remove the keys and values; the summary stays.
    void clear()
    {
        this->values.clear();
    }

    /// @brief The framework time of the update that runs the task: what the task measures
    ///        against, so that a replay or a test decides it. Zero outside an update.
    Time now() const
    {
        return this->updateTime_;
    }

    /// @brief Set by the updater before it runs a task.
    void setNow(Time time)
    {
        this->updateTime_ = time;
    }

  private:
    Time updateTime_;
};

}  // namespace hypha
