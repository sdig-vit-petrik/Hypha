#include "hypha_gateway/udp.h"

#include <arpa/inet.h>
#include <fcntl.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <unistd.h>

#include <algorithm>
#include <cerrno>
#include <string>
#include <system_error>

namespace hypha::gateway {

namespace {

/// Most datagrams one socket drains per cycle so a flood cannot starve other routes.
constexpr size_t MAX_DATAGRAMS_PER_CYCLE = 256;

SocketError failure(const std::string& what)
{
    return SocketError{what + ": " + std::system_category().message(errno)};
}

std::expected<in_addr, SocketError> ipv4(const std::string& ip)
{
    in_addr address{};
    if (::inet_pton(AF_INET, ip.c_str(), &address) != 1) {
        return std::unexpected(SocketError{"`" + ip + "` is not an IPv4 address"});
    }
    return address;
}

bool isMulticast(in_addr address)
{
    return (ntohl(address.s_addr) >> 28U) == 0xEU;
}

std::expected<int, SocketError> openNonBlocking()
{
    const int fd = ::socket(AF_INET, SOCK_DGRAM, 0);
    if (fd < 0) {
        return std::unexpected(failure("socket"));
    }
    const int flags = ::fcntl(fd, F_GETFL, 0);
    if (flags < 0 || ::fcntl(fd, F_SETFL, flags | O_NONBLOCK) < 0) {
        SocketError error = failure("fcntl O_NONBLOCK");
        ::close(fd);
        return std::unexpected(std::move(error));
    }
    return fd;
}

}  // namespace

UdpSocket& UdpSocket::operator=(UdpSocket&& other) noexcept
{
    if (this != &other) {
        if (this->fd >= 0) {
            ::close(this->fd);
        }
        this->fd = std::exchange(other.fd, -1);
    }
    return *this;
}

UdpSocket::~UdpSocket()
{
    if (this->fd >= 0) {
        ::close(this->fd);
    }
}

std::expected<UdpPeer, SocketError> UdpSocket::resolve(const std::string& ip, uint16_t port)
{
    std::expected<in_addr, SocketError> address = ipv4(ip);
    if (!address.has_value()) {
        return std::unexpected(std::move(address.error()));
    }
    return UdpPeer{address->s_addr, port};
}

std::expected<UdpSocket, SocketError> UdpSocket::bind(const std::string& ip, uint16_t port)
{
    std::expected<in_addr, SocketError> address = ipv4(ip);
    if (!address.has_value()) {
        return std::unexpected(std::move(address.error()));
    }
    std::expected<int, SocketError> opened = openNonBlocking();
    if (!opened.has_value()) {
        return std::unexpected(std::move(opened.error()));
    }
    UdpSocket  socket(*opened);
    const int  reuse = 1;
    const bool group = isMulticast(*address);
    if (::setsockopt(socket.fd, SOL_SOCKET, SO_REUSEADDR, &reuse, sizeof(reuse)) < 0) {
        return std::unexpected(failure("SO_REUSEADDR"));
    }
    sockaddr_in local{};
    local.sin_family = AF_INET;
    local.sin_port = htons(port);
    local.sin_addr = group ? in_addr{htonl(INADDR_ANY)} : *address;
    if (::bind(socket.fd, reinterpret_cast<const sockaddr*>(&local), sizeof(local)) < 0) {
        return std::unexpected(failure("bind " + ip + ":" + std::to_string(port)));
    }
    if (group) {
        ip_mreq membership{};
        membership.imr_multiaddr = *address;
        membership.imr_interface.s_addr = htonl(INADDR_ANY);
        if (::setsockopt(socket.fd, IPPROTO_IP, IP_ADD_MEMBERSHIP, &membership, sizeof(membership))
            < 0) {
            return std::unexpected(failure("join " + ip));
        }
    }
    return socket;
}

std::expected<UdpSocket, SocketError> UdpSocket::sender()
{
    std::expected<int, SocketError> opened = openNonBlocking();
    if (!opened.has_value()) {
        return std::unexpected(std::move(opened.error()));
    }
    return UdpSocket(*opened);
}

std::expected<std::optional<size_t>, SocketError>
UdpSocket::receive(std::span<uint8_t> buffer) const
{
    iovec  part{buffer.data(), buffer.size()};
    msghdr header{};
    header.msg_iov = &part;
    header.msg_iovlen = 1;
    const ssize_t received = ::recvmsg(this->fd, &header, 0);
    if (received < 0) {
        if (errno == EAGAIN || errno == EWOULDBLOCK || errno == EINTR) {
            return std::optional<size_t>{std::nullopt};
        }
        return std::unexpected(failure("recvmsg"));
    }
    if ((static_cast<unsigned>(header.msg_flags) & static_cast<unsigned>(MSG_TRUNC)) != 0U) {
        return std::unexpected(SocketError{"a datagram is longer than the receive buffer"});
    }
    return std::optional<size_t>{static_cast<size_t>(received)};
}

std::expected<void, SocketError>
UdpSocket::sendTo(const UdpPeer& peer, std::span<const uint8_t> bytes) const
{
    sockaddr_in remote{};
    remote.sin_family = AF_INET;
    remote.sin_port = htons(peer.portHostOrder);
    remote.sin_addr.s_addr = peer.ipv4NetworkOrder;
    const ssize_t sent = ::sendto(
        this->fd,
        bytes.data(),
        bytes.size(),
        0,
        reinterpret_cast<const sockaddr*>(&remote),
        sizeof(remote)
    );
    if (sent < 0) {
        return std::unexpected(failure("sendto"));
    }
    if (static_cast<size_t>(sent) != bytes.size()) {
        return std::unexpected(SocketError{"sendto: short write"});
    }
    return {};
}

std::expected<void, SocketError>
UdpSocket::sendTo(const std::string& ip, uint16_t port, std::span<const uint8_t> bytes) const
{
    std::expected<UdpPeer, SocketError> peer = resolve(ip, port);
    if (!peer.has_value()) {
        return std::unexpected(std::move(peer.error()));
    }
    return this->sendTo(*peer, bytes);
}

uint16_t UdpSocket::localPort() const
{
    sockaddr_in local{};
    socklen_t   length = sizeof(local);
    if (::getsockname(this->fd, reinterpret_cast<sockaddr*>(&local), &length) < 0) {
        return 0;
    }
    return ntohs(local.sin_port);
}

std::expected<std::shared_ptr<UdpSocket>, SocketError>
BoundPortRegistry::acquire(const std::string& ip, uint16_t port)
{
    const std::lock_guard<std::mutex> guard(this->lock);
    const auto                        key = std::make_pair(ip, port);
    if (std::shared_ptr<UdpSocket> held = this->sockets[key].lock()) {
        return held;
    }
    std::expected<UdpSocket, SocketError> bound = UdpSocket::bind(ip, port);
    if (!bound.has_value()) {
        this->sockets.erase(key);
        return std::unexpected(std::move(bound.error()));
    }
    auto shared = std::make_shared<UdpSocket>(std::move(*bound));
    this->sockets[key] = shared;
    return shared;
}

size_t BoundPortRegistry::bound()
{
    const std::lock_guard<std::mutex> guard(this->lock);
    std::erase_if(this->sockets, [](const auto& entry) {
        return entry.second.expired();
    });
    return this->sockets.size();
}

std::expected<RouteId, fieldbus::Error> UdpBridge::add(const fieldbus::Route& route)
{
    if (route.endpoint.kind != this->kind()) {
        return std::unexpected(
            fieldbus::Error{
                Status::InvalidArgument, "route `" + route.name + "` is not a UDP route"
            }
        );
    }
    EndpointParams params(route);
    auto           ip = params.requiredString("ip");
    if (!ip.has_value()) {
        return std::unexpected(std::move(ip.error()));
    }
    auto portValue = params.requiredInt("port", 1, 65535);
    if (!portValue.has_value()) {
        return std::unexpected(std::move(portValue.error()));
    }
    if (auto done = params.finish(); !done.has_value()) {
        return std::unexpected(std::move(done.error()));
    }
    const auto port = static_cast<uint16_t>(*portValue);
    UdpPeer    peer{};
    if (route.direction == fieldbus::Direction::Out) {
        std::expected<UdpPeer, SocketError> resolved = UdpSocket::resolve(*ip, port);
        if (!resolved.has_value()) {
            return std::unexpected(
                fieldbus::Error{
                    Status::InvalidArgument,
                    "route `" + route.name + "`: " + resolved.error().reason
                }
            );
        }
        peer = *resolved;
    }
    // The bus side first: a route that waits for its schema opens no socket meanwhile.
    std::expected<RouteId, fieldbus::Error> id = this->endpoints.add(route);
    if (!id.has_value()) {
        return id;
    }
    const auto refuse = [this, &id](Status status, std::string reason) {
        static_cast<void>(this->endpoints.remove(*id));
        return std::unexpected(fieldbus::Error{status, std::move(reason)});
    };
    if (route.direction == fieldbus::Direction::Out) {
        if (this->sendSocket == nullptr) {
            std::expected<UdpSocket, SocketError> opened = UdpSocket::sender();
            if (!opened.has_value()) {
                return refuse(Status::Backend, opened.error().reason);
            }
            this->sendSocket = std::make_shared<UdpSocket>(std::move(*opened));
        }
        this->outgoing.push_back(Remote{*id, peer});
        return id;
    }
    std::expected<std::shared_ptr<UdpSocket>, SocketError> bound = this->ports->acquire(*ip, port);
    if (!bound.has_value()) {
        return refuse(Status::Backend, "route `" + route.name + "`: " + bound.error().reason);
    }
    const Member member{*id, this->endpoints.datasetSize(*id), route.minLen};
    const auto existing = std::ranges::find_if(this->incoming, [&bound](const SocketGroup& group) {
        return group.socket == *bound;
    });
    if (existing == this->incoming.end()) {
        this->incoming.push_back(SocketGroup{std::move(*bound), {member}});
        return id;
    }
    // Only the length tells the routes of one port apart.
    for (const Member& other : existing->routes) {
        if (member.overlaps(other)) {
            const fieldbus::Route* peerRoute = this->endpoints.route(other.id);
            return refuse(
                Status::InvalidArgument,
                "route `" + route.name + "`: shares " + *ip + ":" + std::to_string(port)
                    + " with route `" + (peerRoute == nullptr ? std::string() : peerRoute->name)
                    + "`, and a datagram of one length fits both"
            );
        }
    }
    existing->routes.push_back(member);
    return id;
}

bool UdpBridge::remove(RouteId id)
{
    for (SocketGroup& group : this->incoming) {
        std::erase_if(group.routes, [id](const Member& member) {
            return member.id == id;
        });
    }
    std::erase_if(this->incoming, [](const SocketGroup& group) {
        return group.routes.empty();
    });
    std::erase_if(this->outgoing, [id](const Remote& remote) {
        return remote.id == id;
    });
    return this->endpoints.remove(id);
}

void UdpBridge::cycle()
{
    this->lastCycleHadError = false;
    // Routes that share a port differ in the lengths they take: a datagram goes to the one
    // route that takes its length. One that no route takes, or a socket error, is a refusal
    // of every route on the port.
    for (const SocketGroup& group : this->incoming) {
        for (size_t count = 0; count < MAX_DATAGRAMS_PER_CYCLE; ++count) {
            std::expected<std::optional<size_t>, SocketError> received =
                group.socket->receive(this->buffer);
            if (received.has_value() && !received->has_value()) {
                break;
            }
            if (!received.has_value()) {
                this->socketErrors += 1;
                this->lastCycleHadError = true;
                this->lastError = received.error().reason;
            }
            const size_t length = received.has_value() ? received->value_or(0) : 0;
            const auto   taker = received.has_value() ? std::ranges::find_if(
                                                            group.routes,
                                                            [length](const Member& member) {
                                                              return member.takes(length);
                                                            }
                                                        )
                                                      : group.routes.end();
            if (taker == group.routes.end()) {
                for (const Member& member : group.routes) {
                    this->endpoints.countRefused(member.id);
                }
            } else {
                // A refused dataset is counted by the manager.
                static_cast<void>(this->endpoints.publish(
                    taker->id, std::span<const uint8_t>(this->buffer.data(), length)
                ));
            }
            if (!received.has_value()) {
                break;
            }
        }
    }
    for (const Remote& remote : this->outgoing) {
        std::expected<std::span<const uint8_t>, fieldbus::Health> dataset =
            this->endpoints.output(remote.id);
        if (!dataset.has_value()) {
            continue;
        }
        std::expected<void, SocketError> sent = this->sendSocket->sendTo(remote.peer, *dataset);
        if (sent.has_value()) {
            this->endpoints.countForwarded(remote.id);
        } else {
            this->socketErrors += 1;
            this->lastCycleHadError = true;
            this->lastError = std::move(sent.error().reason);
            this->endpoints.countRefused(remote.id);
        }
    }
}

hypha::HealthCheck UdpBridge::health() const
{
    size_t incomingRoutes = 0;
    for (const SocketGroup& group : this->incoming) {
        incomingRoutes += group.routes.size();
    }
    const std::string stats = "in=" + std::to_string(incomingRoutes)
                            + " out=" + std::to_string(this->outgoing.size())
                            + " errors=" + std::to_string(this->socketErrors);
    // A warning stands for the errors since the last report, not for ever.
    const bool recent = this->socketErrors != this->reportedErrors;
    this->reportedErrors = this->socketErrors;
    if (this->lastCycleHadError) {
        return makeHealthCheck(
            "bridge/udp", HealthLevel::Error, this->lastError + " (" + stats + ")"
        );
    }
    if (recent) {
        return makeHealthCheck(
            "bridge/udp",
            HealthLevel::Warn,
            "recovered after " + this->lastError + " (" + stats + ")"
        );
    }
    return makeHealthCheck("bridge/udp", HealthLevel::Ok, "ok (" + stats + ")");
}

BridgeFactory udpBridge()
{
    return [](EndpointManager& endpoints) {
        return makeUdpBridge(endpoints);
    };
}

std::expected<std::unique_ptr<Bridge>, fieldbus::Error> makeUdpBridge(EndpointManager& endpoints)
{
    return std::make_unique<UdpBridge>(endpoints, std::make_shared<BoundPortRegistry>());
}

}  // namespace hypha::gateway
