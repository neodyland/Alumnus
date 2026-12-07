use std::{
    collections::{BTreeSet, HashMap},
    net::{IpAddr, Ipv6Addr, SocketAddr},
    sync::Mutex,
    time::{Duration, Instant},
};

use axum::{
    extract::{ConnectInfo, Request},
    http::HeaderValue,
};

const WINDOW: Duration = Duration::from_secs(60);
const MAX_SOURCES: usize = 4096;

type Source = Option<IpAddr>;

pub(crate) struct RateLimit<K = Source>(Mutex<Sources<K>>);

struct Sources<K> {
    counts: HashMap<K, (Instant, u16)>,
    windows: BTreeSet<(Instant, K)>,
    overflow: Option<(Instant, u16)>,
}

impl<K> Default for RateLimit<K> {
    fn default() -> Self {
        Self(Mutex::new(Sources {
            counts: HashMap::new(),
            windows: BTreeSet::new(),
            overflow: None,
        }))
    }
}

fn prefix(source: Source) -> Source {
    source.map(|address| match address.to_canonical() {
        IpAddr::V6(address) => IpAddr::V6(Ipv6Addr::from(address.to_bits() & (u128::MAX << 64))),
        ipv4 => ipv4,
    })
}

impl<K: Copy + Ord + std::hash::Hash> RateLimit<K> {
    pub(crate) fn limited(&self, source: K, per_minute: u16) -> bool {
        let mut sources = self.0.lock().unwrap_or_else(|error| error.into_inner());
        sources.expire(Instant::now());
        sources
            .counts
            .get(&source)
            .copied()
            .or_else(|| {
                (sources.counts.len() >= MAX_SOURCES)
                    .then_some(sources.overflow)
                    .flatten()
            })
            .is_some_and(|(_, count)| count >= per_minute)
    }

    pub(crate) fn allow(&self, source: K, per_minute: u16) -> bool {
        let mut sources = self.0.lock().unwrap_or_else(|error| error.into_inner());
        let now = Instant::now();
        sources.expire(now);
        let entry = if let Some(entry) = sources.counts.get_mut(&source) {
            entry
        } else if sources.counts.len() >= MAX_SOURCES {
            sources.overflow.get_or_insert((now, 0))
        } else {
            sources.windows.insert((now, source));
            sources.counts.entry(source).or_insert((now, 0))
        };
        if entry.1 >= per_minute {
            return false;
        }
        entry.1 += 1;
        true
    }
}

impl<K: Copy + Ord + std::hash::Hash> Sources<K> {
    fn expire(&mut self, now: Instant) {
        while let Some(&(start, key)) = self.windows.first()
            && now.duration_since(start) >= WINDOW
        {
            self.windows.pop_first();
            self.counts.remove(&key);
        }
        if self
            .overflow
            .is_some_and(|(start, _)| now.duration_since(start) >= WINDOW)
        {
            self.overflow = None;
        }
    }
}

pub(crate) fn source(request: &Request, trusted_proxy: Option<IpAddr>) -> Option<IpAddr> {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()?
        .0
        .ip()
        .to_canonical();
    if trusted_proxy == Some(peer) {
        // The trusted proxy appends the address it actually received the request from.
        return prefix(
            request
                .headers()
                .get_all("x-forwarded-for")
                .iter()
                .next_back()
                .and_then(|value: &HeaderValue| value.to_str().ok())
                .and_then(|value| value.rsplit(',').next())
                .and_then(|value| value.trim().parse::<IpAddr>().ok())
                .map(|address| address.to_canonical())
                .or(Some(peer)),
        );
    }
    prefix(Some(peer))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv6_interfaces_share_one_prefix_budget() {
        let limit = RateLimit::default();
        let source = |value: &str| prefix(Some(value.parse().unwrap()));
        assert!(limit.allow(source("2001:db8:1:2::1"), 1));
        assert!(limit.limited(source("2001:db8:1:2::ffff"), 1));
        assert!(!limit.allow(source("2001:db8:1:2::2"), 1));
        assert!(limit.allow(source("2001:db8:1:3::1"), 1));
    }

    #[test]
    fn overflow_budget_does_not_reset_active_sources() {
        let limit = RateLimit::default();
        let source = |index: usize| Some(IpAddr::V4((index as u32).into()));
        for index in 0..MAX_SOURCES {
            assert!(limit.allow(source(index), 1));
        }
        assert!(limit.allow(source(MAX_SOURCES), 1));
        assert!(!limit.allow(source(MAX_SOURCES + 1), 1));
        assert!(limit.limited(source(0), 1));
        assert!(limit.limited(source(MAX_SOURCES - 1), 1));
    }
}
