#pragma once

/// @file
/// bus_udp_bridge: non-blocking IPv4 UDP sockets, a registry that shares one socket per
/// local port, and the bridge's cycle over the UDP routes of a manifest.

#include "hypha_gateway/bridge.h"
#include "hypha_gateway/endpoint_manager.h"

#include <array>
#include <cstddef>
#include <cstdint>
#include <expected>
#include <map>
#include <memory>
#include <mutex>
#include <optional>
#include <span>
#include <string>
#include <utility>
#include <vector>

namespace hypha::gateway {

/// @brief A failed socket call: what was attempted and the errno text.
struct SocketError
{
    std::string reason;
};

/// @brief A pre-resolved IPv4 UDP destination so sendTo() does no string parsing per packet.
struct UdpPeer
{
    uint32_t ipv4NetworkOrder{0};
    uint16_t portHostOrder{0};
};

/// @brief One non-blocking IPv4 UDP socket. Move-only; the destructor closes it.
class UdpSocket
{
  public:
    /// Resolve @p ip and @p port once for repeated sendTo(const UdpPeer&, ...) calls.
    [[nodiscard]] static std::expected<UdpPeer, SocketError>
    resolve(const std::string& ip, uint16_t port);

    /// A socket bound to @p ip and @p port. A multicast @p ip binds the port on every
    /// interface and joins the group.
    [[nodiscard]] static std::expected<UdpSocket, SocketError>
    bind(const std::string& ip, uint16_t port);

    /// An unbound socket that only sends.
    [[nodiscard]] static std::expected<UdpSocket, SocketError> sender();

    UdpSocket(const UdpSocket&) = delete;
    UdpSocket& operator=(const UdpSocket&) = delete;

    UdpSocket(UdpSocket&& other) noexcept : fd(std::exchange(other.fd, -1))
    {
    }

    UdpSocket& operator=(UdpSocket&& other) noexcept;
    ~UdpSocket();

    /// The next datagram into @p buffer.
    /// @return Its length (0 for an empty datagram), std::nullopt when none is waiting, or an
    ///         error. A datagram longer than @p buffer is an error and is dropped.
    [[nodiscard]] std::expected<std::optional<size_t>, SocketError>
    receive(std::span<uint8_t> buffer) const;

    /// Send @p bytes to @p peer as one datagram (no address parsing on the hot path).
    [[nodiscard]] std::expected<void, SocketError>
    sendTo(const UdpPeer& peer, std::span<const uint8_t> bytes) const;

    /// Send @p bytes to @p ip and @p port as one datagram.
    [[nodiscard]] std::expected<void, SocketError>
    sendTo(const std::string& ip, uint16_t port, std::span<const uint8_t> bytes) const;

    /// The port the socket is bound to, 0 when unbound.
    uint16_t localPort() const;

  private:
    explicit UdpSocket(int descriptor) : fd(descriptor)
    {
    }

    int fd{-1};
};

/// @brief One socket per local address and port, shared by the routes bound there.
///        Thread-safe.
class BoundPortRegistry
{
  public:
    /// The socket bound to @p ip and @p port, bound on first use.
    [[nodiscard]] std::expected<std::shared_ptr<UdpSocket>, SocketError>
    acquire(const std::string& ip, uint16_t port);

    /// The sockets still bound: a socket is released with its last holder.
    size_t bound();

  private:
    std::mutex                                                           lock;
    std::map<std::pair<std::string, uint16_t>, std::weak_ptr<UdpSocket>> sockets;
};

/// @brief bus_udp_bridge: the UDP routes of a manifest on an EndpointManager.
class UdpBridge final : public Bridge
{
  public:
    UdpBridge(EndpointManager& manager, std::shared_ptr<BoundPortRegistry> registry)
        : endpoints(manager), ports(std::move(registry))
    {
    }

    std::string_view kind() const override
    {
        return "udp";
    }

    /// Bind the route's port (incoming) or share the send socket (outgoing). Two incoming
    /// routes may share a port only when no datagram length fits both.
    [[nodiscard]] std::expected<RouteId, fieldbus::Error>
    add(const fieldbus::Route& route) override;

    /// Remove a route, closing its port with its last route.
    bool remove(RouteId id) override;

    /// Publish every waiting datagram to the route of its port that takes its length, then
    /// send the dataset of each outgoing route whose bus input is fresh.
    void cycle() override;

    hypha::HealthCheck health() const override;

  private:
    /// An incoming route and the datagram lengths it takes.
    struct Member
    {
        RouteId id{0};
        size_t  size{0};  ///< The dataset's bytes.
        size_t  minLen{0};  ///< Least length taken; 0 for exactly `size`.

        bool takes(size_t length) const
        {
            return this->minLen == 0 ? length == this->size : length >= this->minLen;
        }

        /// True when some datagram length fits both routes.
        bool overlaps(const Member& other) const
        {
            if (this->minLen != 0 && other.minLen != 0) {
                return true;
            }
            return this->minLen == 0 ? other.takes(this->size) : this->takes(other.size);
        }
    };

    struct SocketGroup
    {
        std::shared_ptr<UdpSocket> socket;
        std::vector<Member>        routes;
    };

    struct Remote
    {
        RouteId id;
        UdpPeer peer;
    };

    EndpointManager&                   endpoints;
    std::shared_ptr<BoundPortRegistry> ports;
    std::vector<SocketGroup>           incoming;
    std::vector<Remote>                outgoing;
    std::shared_ptr<UdpSocket>         sendSocket;
    std::array<uint8_t, 65536>         buffer{};
    uint64_t                           socketErrors{0};
    mutable uint64_t                   reportedErrors{0};  ///< socketErrors at the last health().
    bool                               lastCycleHadError{false};
    std::string                        lastError;
};

/// @brief A BridgeFactory for the UDP routes of a manifest.
BridgeFactory udpBridge();

/// @brief Build a UdpBridge on @p endpoints.
std::expected<std::unique_ptr<Bridge>, fieldbus::Error> makeUdpBridge(EndpointManager& endpoints);

}  // namespace hypha::gateway
