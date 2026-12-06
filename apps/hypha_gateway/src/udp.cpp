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
UdpSocket::sendTo(const std::string& ip, uint16_t port, std::span<const uint8_t> bytes) const
{
    std::expected<in_addr, SocketError> address = ipv4(ip);
    if (!address.has_value()) {
        return std::unexpected(std::move(address.error()));
    }
    sockaddr_in remote{};
    remote.sin_family = AF_INET;
    remote.sin_port = htons(port);
    remote.sin_addr = *address;
    const ssize_t sent = ::sendto(
        this->fd,
        bytes.data(),
        bytes.size(),
        0,
        reinterpret_cast<const sockaddr*>(&remote),
        sizeof(remote)
    );
    if (sent < 0) {
        return std::unexpected(failure("sendto " + ip + ":" + std::to_string(port)));
    }
    if (static_cast<size_t>(sent) != bytes.size()) {
        return std::unexpected(
            SocketError{"sendto " + ip + ":" + std::to_string(port) + ": short write"}
        );
    }
    return {};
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
    const auto                 port = static_cast<uint16_t>(*portValue);
    std::shared_ptr<UdpSocket> socket;
    if (route.direction == fieldbus::Direction::In) {
        std::expected<std::shared_ptr<UdpSocket>, SocketError> bound =
            this->ports->acquire(*ip, port);
        if (!bound.has_value()) {
            return std::unexpected(
                fieldbus::Error{
                    Status::Backend, "route `" + route.name + "`: " + bound.error().reason
                }
            );
        }
        socket = std::move(*bound);
    } else {
        std::expected<in_addr, SocketError> remote = ipv4(*ip);
        if (!remote.has_value()) {
            return std::unexpected(
                fieldbus::Error{
                    Status::InvalidArgument, "route `" + route.name + "`: " + remote.error().reason
                }
            );
        }
        if (this->sendSocket == nullptr) {
            std::expected<UdpSocket, SocketError> opened = UdpSocket::sender();
            if (!opened.has_value()) {
                return std::unexpected(fieldbus::Error{Status::Backend, opened.error().reason});
            }
            this->sendSocket = std::make_shared<UdpSocket>(std::move(*opened));
        }
    }
    std::expected<RouteId, fieldbus::Error> id = this->endpoints.add(route);
    if (!id.has_value()) {
        return id;
    }
    if (socket != nullptr) {
        this->incoming.push_back(Bound{*id, std::move(socket)});
    } else {
        this->outgoing.push_back(Remote{*id, std::move(*ip), port});
    }
    return id;
}

bool UdpBridge::remove(RouteId id)
{
    std::erase_if(this->incoming, [id](const Bound& bound) {
        return bound.id == id;
    });
    std::erase_if(this->outgoing, [id](const Remote& remote) {
        return remote.id == id;
    });
    return this->endpoints.remove(id);
}

void UdpBridge::cycle()
{
    // Routes that share a port share its datagrams: each is offered to every route there,
    // and the plan of each refuses one of another size.
    this->drained.clear();
    for (const Bound& bound : this->incoming) {
        if (std::ranges::find(this->drained, bound.socket.get()) != this->drained.end()) {
            continue;
        }
        this->drained.push_back(bound.socket.get());
        for (size_t count = 0; count < MAX_DATAGRAMS_PER_CYCLE; ++count) {
            std::expected<std::optional<size_t>, SocketError> received =
                bound.socket->receive(this->buffer);
            if (received.has_value() && !received->has_value()) {
                break;
            }
            const std::span<const uint8_t> datagram(
                this->buffer.data(), received.has_value() ? received->value_or(0) : 0
            );
            for (const Bound& other : this->incoming) {
                if (other.socket != bound.socket) {
                    continue;
                }
                if (!received.has_value()) {
                    this->endpoints.countRefused(other.id);
                    continue;
                }
                // A refused dataset is counted by the manager.
                static_cast<void>(this->endpoints.publish(other.id, datagram));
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
        if (this->sendSocket->sendTo(remote.ip, remote.port, *dataset).has_value()) {
            this->endpoints.countForwarded(remote.id);
        } else {
            this->endpoints.countRefused(remote.id);
        }
    }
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
