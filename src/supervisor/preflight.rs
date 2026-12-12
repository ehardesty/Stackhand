//! Check for possible conflicts without sending bytes, accepting connections,
//! or resolving arbitrary names. A busy address is a hint, never a lifecycle event.
use crate::model::{ProcessSpec, ReadinessProbe};
use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

pub(super) fn targets(spec: &ProcessSpec) -> BTreeSet<SocketAddr> {
    let checks = spec
        .readiness
        .iter()
        .flat_map(|c| &c.checks)
        .chain(spec.liveness.iter().flat_map(|c| &c.checks));
    let mut addresses = BTreeSet::new();
    for check in checks {
        let (host, port) = match &check.probe {
            ReadinessProbe::Tcp { host, port } | ReadinessProbe::Http { host, port, .. } => {
                (host, *port)
            }
            _ => continue,
        };
        if host.eq_ignore_ascii_case("localhost") {
            addresses.insert(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
            addresses.insert(SocketAddr::from((Ipv6Addr::LOCALHOST, port)));
        } else if let Ok(ip) = host.parse::<IpAddr>()
            && ip.is_loopback()
        {
            addresses.insert(SocketAddr::new(ip, port));
        }
    }
    addresses
}

pub(super) fn busy(addr: &SocketAddr) -> bool {
    use rustix::net::{AddressFamily, SocketType, bind, ipproto};
    let family = if addr.is_ipv4() {
        AddressFamily::INET
    } else {
        AddressFamily::INET6
    };
    #[cfg(target_os = "linux")]
    let fd = {
        use rustix::net::{SocketFlags, socket_with, sockopt::set_socket_reuseaddr};
        let Ok(fd) = socket_with(
            family,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            Some(ipproto::TCP),
        ) else {
            return false;
        };
        // Avoid warning about reusable TIME_WAIT sockets. On macOS reuse
        // can mask a wildcard listener, so only use it on Linux.
        let _ = set_socket_reuseaddr(&fd, true);
        fd
    };
    #[cfg(not(target_os = "linux"))]
    let fd = {
        let _exclusive = crate::runtime::SPAWN_GUARD.write();
        let Ok(fd) = rustix::net::socket(family, SocketType::STREAM, Some(ipproto::TCP)) else {
            return false;
        };
        if rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC).is_err() {
            return false;
        }
        fd
    };
    bind(&fd, addr) == Err(rustix::io::Errno::ADDRINUSE)
}
