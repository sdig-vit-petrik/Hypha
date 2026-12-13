//! The UDP bridge: non-blocking IPv4 sockets, one per local address and port, and the
//! cycle over the UDP routes of a manifest.

use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};

use hypha_fieldbus::Route;
use hypha_fieldbus::manifest::Direction;

use crate::bridge::Bridge;
use crate::endpoints::{EndpointManager, RouteId};
use crate::health::{Check, Level};
use crate::params::EndpointParams;
use crate::{Cause, Refused};

/// The most datagrams one socket drains per cycle, so a flood cannot starve other routes.
const MAX_DATAGRAMS_PER_CYCLE: usize = 256;
/// A buffer no UDP datagram is longer than.
const BUFFER_BYTES: usize = 65_536;

/// A socket bound to `ip` and `port`. A multicast `ip` binds the port on every interface
/// and joins the group.
fn bind(ip: Ipv4Addr, port: u16) -> Result<UdpSocket, String> {
    let local = if ip.is_multicast() { Ipv4Addr::UNSPECIFIED } else { ip };
    let socket = UdpSocket::bind(SocketAddrV4::new(local, port))
        .map_err(|error| format!("bind {ip}:{port}: {error}"))?;
    if ip.is_multicast() {
        socket
            .join_multicast_v4(&ip, &Ipv4Addr::UNSPECIFIED)
            .map_err(|error| format!("join {ip}: {error}"))?;
    }
    socket.set_nonblocking(true).map_err(|error| format!("set non-blocking: {error}"))?;
    Ok(socket)
}

/// An unbound socket that only sends.
fn sender() -> Result<UdpSocket, String> {
    let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))
        .map_err(|error| format!("socket: {error}"))?;
    socket.set_nonblocking(true).map_err(|error| format!("set non-blocking: {error}"))?;
    Ok(socket)
}

/// An incoming route and the datagram lengths it takes.
#[derive(Debug, Clone, Copy)]
struct Member {
    id: RouteId,
    /// The dataset's bytes.
    size: usize,
    /// The least length taken; `None` for exactly `size`.
    min_len: Option<usize>,
}

impl Member {
    fn takes(&self, length: usize) -> bool {
        self.min_len.map_or(length == self.size, |least| length >= least)
    }

    /// True when some datagram length fits both routes.
    fn overlaps(&self, other: &Self) -> bool {
        match (self.min_len, other.min_len) {
            (Some(_), Some(_)) => true,
            (None, _) => other.takes(self.size),
            (Some(_), None) => self.takes(other.size),
        }
    }
}

/// The incoming routes of one local address and port, and their socket.
struct SocketGroup {
    ip: Ipv4Addr,
    port: u16,
    socket: UdpSocket,
    routes: Vec<Member>,
}

struct Remote {
    id: RouteId,
    peer: SocketAddrV4,
}

/// The UDP routes of a manifest. An incoming route binds `ip` and `port`; an outgoing one
/// sends to them.
pub struct UdpBridge {
    incoming: Vec<SocketGroup>,
    outgoing: Vec<Remote>,
    send_socket: Option<UdpSocket>,
    buffer: Vec<u8>,
    socket_errors: u64,
    /// `socket_errors` at the last health report.
    reported_errors: u64,
    last_cycle_had_error: bool,
    last_error: String,
}

impl Default for UdpBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl UdpBridge {
    /// A bridge with no route.
    #[must_use]
    pub fn new() -> Self {
        Self {
            incoming: Vec::new(),
            outgoing: Vec::new(),
            send_socket: None,
            buffer: vec![0; BUFFER_BYTES],
            socket_errors: 0,
            reported_errors: 0,
            last_cycle_had_error: false,
            last_error: String::new(),
        }
    }

    fn socket_error(&mut self, reason: String) {
        self.socket_errors = self.socket_errors.saturating_add(1);
        self.last_cycle_had_error = true;
        self.last_error = reason;
    }

    /// Bind the port of an incoming route, or share it. Two routes share a port only when
    /// no datagram length fits both: only the length tells them apart.
    fn join_port(
        &mut self,
        endpoints: &EndpointManager<'_>,
        member: Member,
        ip: Ipv4Addr,
        port: u16,
    ) -> Result<(), (Cause, String)> {
        let found = self.incoming.iter_mut().find(|group| group.ip == ip && group.port == port);
        let Some(group) = found else {
            let socket = bind(ip, port).map_err(|reason| (Cause::Backend, reason))?;
            self.incoming.push(SocketGroup { ip, port, socket, routes: vec![member] });
            return Ok(());
        };
        if let Some(other) = group.routes.iter().find(|other| member.overlaps(other)) {
            let name = endpoints.route(other.id).map_or("", |route| route.name.as_str());
            let reason = format!(
                "shares {ip}:{port} with route `{name}`, and a datagram of one length fits both"
            );
            return Err((Cause::Config, reason));
        }
        group.routes.push(member);
        Ok(())
    }

    /// Publish every waiting datagram of `group` to the route that takes its length. One
    /// that no route takes, or a socket error, is a refusal of every route on the port.
    fn receive(
        group: &SocketGroup,
        buffer: &mut [u8],
        endpoints: &mut EndpointManager<'_>,
    ) -> Option<String> {
        for _ in 0..MAX_DATAGRAMS_PER_CYCLE {
            let received = match group.socket.recv_from(buffer) {
                Ok((length, _)) => Ok(length),
                Err(error)
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) =>
                {
                    return None;
                }
                Err(error) => Err(format!("recvfrom: {error}")),
            };
            let taker = received.as_ref().ok().and_then(|&length| {
                let member = group.routes.iter().find(|member| member.takes(length))?;
                Some((member.id, buffer.get(..length)?))
            });
            match taker {
                // A refused dataset is counted by the manager.
                Some((id, datagram)) => _ = endpoints.publish(id, datagram),
                None => group.routes.iter().for_each(|member| endpoints.count_refused(member.id)),
            }
            if let Err(reason) = received {
                return Some(reason);
            }
        }
        None
    }
}

impl Bridge for UdpBridge {
    fn kind(&self) -> &'static str {
        "udp"
    }

    fn add(
        &mut self,
        endpoints: &mut EndpointManager<'_>,
        route: &Route,
    ) -> Result<RouteId, Refused> {
        let mut params = EndpointParams::new(route, self.kind());
        let ip = params.required_string("ip");
        let port = params.required_int("port", 1, 65_535);
        params.finish()?;
        let port = u16::try_from(port)
            .map_err(|_| Refused::of_route(route, Cause::Config, "endpoint: `port` is no port"))?;
        let ip: Ipv4Addr = ip.parse().map_err(|_| {
            Refused::of_route(route, Cause::Config, &format!("`{ip}` is not an IPv4 address"))
        })?;
        // The bus side first: a route that waits for its schema opens no socket meanwhile.
        let id = endpoints.add(route)?;
        let opened = match route.direction {
            Direction::Out => {
                let ready = match self.send_socket {
                    Some(_) => Ok(()),
                    None => sender().map(|socket| self.send_socket = Some(socket)),
                };
                ready
                    .map(|()| self.outgoing.push(Remote { id, peer: SocketAddrV4::new(ip, port) }))
                    .map_err(|reason| (Cause::Backend, reason))
            }
            Direction::In => {
                let member =
                    Member { id, size: endpoints.dataset_size(id), min_len: route.min_len };
                self.join_port(endpoints, member, ip, port)
            }
        };
        opened.map(|()| id).map_err(|(cause, reason)| {
            endpoints.remove(id);
            Refused::of_route(route, cause, &reason)
        })
    }

    fn remove(&mut self, endpoints: &mut EndpointManager<'_>, id: RouteId) -> bool {
        for group in &mut self.incoming {
            group.routes.retain(|member| member.id != id);
        }
        // A port closes with its last route.
        self.incoming.retain(|group| !group.routes.is_empty());
        self.outgoing.retain(|remote| remote.id != id);
        endpoints.remove(id)
    }

    fn cycle(&mut self, endpoints: &mut EndpointManager<'_>) {
        self.last_cycle_had_error = false;
        let mut failures = Vec::new();
        for group in &self.incoming {
            failures.extend(Self::receive(group, &mut self.buffer, endpoints));
        }
        for remote in &self.outgoing {
            let Ok(dataset) = endpoints.output(remote.id) else {
                continue;
            };
            let sent = match &self.send_socket {
                Some(socket) => match socket.send_to(dataset, remote.peer) {
                    Ok(length) if length == dataset.len() => Ok(()),
                    Ok(_) => Err("sendto: short write".to_owned()),
                    Err(error) => Err(format!("sendto: {error}")),
                },
                None => Err("sendto: no socket".to_owned()),
            };
            match sent {
                Ok(()) => endpoints.count_forwarded(remote.id),
                Err(reason) => {
                    failures.push(reason);
                    endpoints.count_refused(remote.id);
                }
            }
        }
        for reason in failures {
            self.socket_error(reason);
        }
    }

    fn health(&mut self) -> Check {
        let incoming: usize = self.incoming.iter().map(|group| group.routes.len()).sum();
        let stats =
            format!("in={incoming} out={} errors={}", self.outgoing.len(), self.socket_errors);
        // A warning stands for the errors since the last report, not for ever.
        let recent = self.socket_errors != self.reported_errors;
        self.reported_errors = self.socket_errors;
        if self.last_cycle_had_error {
            Check::new("bridge/udp", Level::Error, format!("{} ({stats})", self.last_error))
        } else if recent {
            let message = format!("recovered after {} ({stats})", self.last_error);
            Check::new("bridge/udp", Level::Warn, message)
        } else {
            Check::new("bridge/udp", Level::Ok, format!("ok ({stats})"))
        }
    }
}
