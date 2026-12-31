//! Bounds on what one address can ask of the replay links.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::http::HeaderMap;

/// Links one address may turn on or off, and shared replays it may open, per
/// [`WINDOW`].
pub const MAX_SHARES: usize = 120;
pub const MAX_SHARED_VIEWS: usize = 300;
pub const WINDOW: Duration = Duration::from_secs(600);

/// Counts requests per address over a sliding window.
pub struct IpLimiter {
    limit: usize,
    hits: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
}

impl IpLimiter {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            hits: Mutex::default(),
        }
    }

    /// Record a request; `false` when the address is over the limit.
    pub fn allow(&self, ip: IpAddr) -> bool {
        self.allow_at(ip, Instant::now())
    }

    fn allow_at(&self, ip: IpAddr, now: Instant) -> bool {
        let mut hits = self.hits.lock().unwrap_or_else(|p| p.into_inner());
        let old = |t: &Instant| now.saturating_duration_since(*t) >= WINDOW;
        hits.retain(|_, q| q.back().is_some_and(|t| !old(t)));
        let q = hits.entry(ip).or_default();
        while q.front().is_some_and(old) {
            q.pop_front();
        }
        if q.len() >= self.limit {
            return false;
        }
        q.push_back(now);
        true
    }
}

fn is_private(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_loopback() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

/// Who a request came from. Behind the reverse proxies the peer is a private
/// address, and each proxy appends the address it saw to `X-Forwarded-For`, so
/// the last public one there is the client. Anything before it is unproven.
pub fn client_ip(headers: &HeaderMap, peer: SocketAddr) -> IpAddr {
    let peer = peer.ip().to_canonical();
    if !is_private(&peer) {
        return peer;
    }
    let chain: Vec<IpAddr> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|part| part.trim().parse::<IpAddr>().ok())
        .map(|ip| ip.to_canonical())
        .collect();
    let public = chain.iter().rev().find(|ip| !is_private(ip));
    let ip = *public.or(chain.first()).unwrap_or(&peer);
    match ip {
        // One household usually controls a whole /64.
        IpAddr::V6(v6) if !is_private(&ip) => {
            let mut parts = v6.segments();
            parts[4..].fill(0);
            IpAddr::V6(parts.into())
        }
        ip => ip,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_slide_per_address() {
        let l = IpLimiter::new(2);
        let (a, b) = ([8, 8, 8, 8].into(), [9, 9, 9, 9].into());
        let t = Instant::now();
        assert!(l.allow_at(a, t) && l.allow_at(a, t));
        assert!(!l.allow_at(a, t));
        assert!(l.allow_at(b, t));
        assert!(l.allow_at(a, t + WINDOW));
    }

    #[test]
    fn a_client_cannot_choose_its_own_address() {
        let ip = |peer: &str, forwarded: &str| {
            let mut headers = HeaderMap::new();
            headers.insert("x-forwarded-for", forwarded.parse().unwrap());
            client_ip(&headers, format!("{peer}:1").parse().unwrap()).to_string()
        };
        assert_eq!(ip("172.18.0.4", "9.9.9.9, 8.8.8.8, 172.18.0.2"), "8.8.8.8");
        assert_eq!(ip("172.18.0.4", "192.168.1.7, 172.18.0.2"), "192.168.1.7");
        assert_eq!(ip("172.18.0.4", ""), "172.18.0.4");
        assert_eq!(ip("8.8.4.4", "9.9.9.9"), "8.8.4.4", "not behind a proxy");
        assert_eq!(ip("172.18.0.4", "2001:db8:1:2:3:4:5:6"), "2001:db8:1:2::");
    }
}
