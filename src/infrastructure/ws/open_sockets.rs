use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

/// Most WebSockets one IP may have open. Loose on purpose: a school or an office shares one.
pub const MAX_SOCKETS_PER_IP: usize = 200;

/// How many WebSockets each IP has open.
#[derive(Clone, Default)]
pub struct OpenSockets(Arc<Mutex<HashMap<IpAddr, usize>>>);

impl OpenSockets {
    /// Counts one more socket for `ip` until the returned guard is dropped; `None` if it
    /// already has `MAX_SOCKETS_PER_IP`.
    pub fn open(&self, ip: IpAddr) -> Option<SocketGuard> {
        let mut open = self.0.lock().unwrap();
        let count = open.entry(ip).or_default();
        if *count >= MAX_SOCKETS_PER_IP {
            return None;
        }
        *count += 1;
        Some(SocketGuard { sockets: self.clone(), ip })
    }

    /// Every open socket, whatever its IP.
    pub fn count(&self) -> usize {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).values().sum()
    }
}

/// One open socket. Dropping it gives its place back, however the socket ended.
pub struct SocketGuard {
    sockets: OpenSockets,
    ip: IpAddr,
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        let mut open = self.sockets.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(count) = open.get_mut(&self.ip) {
            *count -= 1;
            if *count == 0 {
                open.remove(&self.ip);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_ip_has_its_own_places_and_closing_gives_one_back() {
        let sockets = OpenSockets::default();
        let (a, b): (IpAddr, IpAddr) = ("203.0.113.1".parse().unwrap(), "203.0.113.2".parse().unwrap());
        let mut open: Vec<_> = (0..MAX_SOCKETS_PER_IP).map(|_| sockets.open(a).expect("a place")).collect();
        assert!(sockets.open(a).is_none());
        assert!(sockets.open(b).is_some(), "other IPs are not affected");

        open.pop();
        assert!(sockets.open(a).is_some());
        drop(open);
        assert!(sockets.0.lock().unwrap().is_empty(), "nothing is kept for an IP with no sockets");
    }
}
