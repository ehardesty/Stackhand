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
    #[cfg(target_os = "macos")]
    {
        // Reuse skips TIME_WAIT on macOS, but allows a more specific bind
        // alongside a wildcard listener. Only probe the wildcard address
        // when a plain loopback bind failed and reuse cleared the conflict.
        if !bind_conflicts(addr, false) {
            return false;
        }
        let wildcard = if addr.is_ipv4() {
            SocketAddr::from((Ipv4Addr::UNSPECIFIED, addr.port()))
        } else {
            SocketAddr::from((Ipv6Addr::UNSPECIFIED, addr.port()))
        };
        bind_conflicts(addr, true) || bind_conflicts(&wildcard, true)
    }
    #[cfg(not(target_os = "macos"))]
    bind_conflicts(addr, cfg!(target_os = "linux"))
}

fn bind_conflicts(addr: &SocketAddr, reuse: bool) -> bool {
    use rustix::net::{AddressFamily, SocketType, bind, ipproto, sockopt::set_socket_reuseaddr};
    let family = if addr.is_ipv4() {
        AddressFamily::INET
    } else {
        AddressFamily::INET6
    };
    #[cfg(target_os = "linux")]
    let fd = {
        use rustix::net::{SocketFlags, socket_with};
        let Ok(fd) = socket_with(
            family,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            Some(ipproto::TCP),
        ) else {
            return false;
        };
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
    if reuse {
        let _ = set_socket_reuseaddr(&fd, true);
    }
    bind(&fd, addr) == Err(rustix::io::Errno::ADDRINUSE)
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn distinguishes_a_wildcard_listener_from_its_closing_connection() {
    use std::io::Read;
    use std::net::{TcpListener, TcpStream};

    let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).unwrap();
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, listener.local_addr().unwrap().port()));
    assert!(busy(&addr));
    let mut client = TcpStream::connect(addr).unwrap();
    let (server, _) = listener.accept().unwrap();
    drop(listener);
    drop(server);
    assert_eq!(client.read(&mut [0]).unwrap(), 0);
    // The server closed first, as it can after an HTTP health check.
    drop(client);
    let warned = busy(&addr);
    // Another test may have acquired the port in the meantime. Only
    // compare the warning when a real replacement could bind.
    if let Ok(_replacement) = TcpListener::bind(addr) {
        assert!(!warned, "a reusable connection was reported as a listener");
        assert!(busy(&addr));
    }
}
