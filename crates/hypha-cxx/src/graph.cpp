#include "hypha/graph.h"

#include "hypha/backend/session.h"
#include "hypha/hypha_ffi.h"
#include "hypha/status.h"

#include <cstddef>
#include <expected>
#include <stdexcept>
#include <string>
#include <vector>

namespace hypha {
namespace {

/// One listing of the bus, released when it goes out of scope.
struct GraphSnapshot
{
    HyphaGraph* graph{nullptr};
    size_t      nodes{0};
    size_t      topics{0};
    Status      status{Status::Ok};

    /// Every node the registry knows, without streams.
    GraphSnapshot() : status(::hypha_graph_snapshot_nodes(&graph, &nodes))
    {
    }

    /// Every node, and every stream seen from `node`.
    explicit GraphSnapshot(const HyphaNode* node)
        : status(::hypha_graph_snapshot(node, &graph, &nodes, &topics))
    {
    }

    GraphSnapshot(const GraphSnapshot&) = delete;
    GraphSnapshot& operator=(const GraphSnapshot&) = delete;

    ~GraphSnapshot()
    {
        ::hypha_graph_destroy(graph);
    }
};

}  // namespace

std::vector<hypha::NodeInfo> listNodes()
{
    const GraphSnapshot          snapshot;
    std::vector<hypha::NodeInfo> out;
    if (snapshot.status != Status::Ok) {
        return out;
    }
    out.reserve(snapshot.nodes);
    for (size_t index = 0; index < snapshot.nodes; ++index) {
        HyphaNodeInfo info{};
        if (::hypha_graph_node(snapshot.graph, index, &info) != HYPHA_STATUS_OK) {
            continue;
        }
        out.push_back(
            hypha::NodeInfo{
                .name = std::string(info.name, info.name_len),
                .executable = std::string(info.executable, info.executable_len),
                .pid = info.pid,
                .alive = info.alive != 0,
            }
        );
    }
    return out;
}

std::expected<std::vector<hypha::TopicInfo>, Status> listTopics()
{
    HyphaNode* node = backend::nodeHandle();
    if (node == nullptr) {
        throw std::runtime_error("hypha: listTopics() before a node exists");
    }
    const GraphSnapshot snapshot(node);
    if (snapshot.status != Status::Ok) {
        return std::unexpected(snapshot.status);
    }
    std::vector<hypha::TopicInfo> out;
    out.reserve(snapshot.topics);
    for (size_t index = 0; index < snapshot.topics; ++index) {
        HyphaTopicInfo info{};
        if (::hypha_graph_topic(snapshot.graph, index, &info) != HYPHA_STATUS_OK) {
            continue;
        }
        out.push_back(
            hypha::TopicInfo{
                .name = std::string(info.name, info.name_len),
                .schemaHash = info.schema_hash,
                .publishers = info.publishers,
                .subscribers = info.subscribers,
            }
        );
    }
    return out;
}

}  // namespace hypha
