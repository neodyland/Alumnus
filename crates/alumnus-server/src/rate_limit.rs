use std::{
    collections::{BTreeSet, HashMap},
    hash::{BuildHasher, RandomState},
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
    overflow: Overflow,
}

#[derive(Default)]
struct Overflow {
    counters: HashMap<(u8, u16), (Instant, u16)>,
    hash: RandomState,
}

impl<K> Default for RateLimit<K> {
    fn default() -> Self {
        Self(Mutex::new(Sources {
            counts: HashMap::new(),
            windows: BTreeSet::new(),
            overflow: Overflow::default(),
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
        self.check(source, per_minute, false)
    }

    pub(crate) fn allow(&self, source: K, per_minute: u16) -> bool {
        !self.check(source, per_minute, true)
    }

    fn check(&self, source: K, per_minute: u16, consume: bool) -> bool {
        let mut sources = self.0.lock().unwrap_or_else(|error| error.into_inner());
        let now = Instant::now();
        sources.expire(now);
        if let Some((_, count)) = sources.counts.get_mut(&source) {
            let limited = *count >= per_minute;
            if consume && !limited {
                *count += 1;
            }
            return limited;
        }
        let count = sources.overflow.estimate(source, now);
        let limited = count >= per_minute;
        if consume && !limited {
            if sources.counts.len() >= MAX_SOURCES {
                sources.overflow.record(source, now, count + 1);
            } else {
                sources.windows.insert((now, source));
                sources.counts.insert(source, (now, count + 1));
            }
        }
        limited
    }
}

impl Overflow {
    fn record(&mut self, source: impl std::hash::Hash, now: Instant, count: u16) {
        for bucket in self.buckets(source) {
            let entry = self.counters.entry(bucket).or_insert((now, 0));
            if now.duration_since(entry.0) >= WINDOW {
                *entry = (now, count);
            } else {
                entry.1 = entry.1.max(count);
            }
        }
    }

    // Three independently indexed counters bound memory and isolate single collisions.
    fn buckets(&self, source: impl std::hash::Hash) -> [(u8, u16); 3] {
        let hash = self.hash.hash_one(source);
        [0, 1, 2].map(|i| (i, ((hash >> (16 * i)) & 0x3fff) as u16))
    }

    fn estimate(&self, source: impl std::hash::Hash, now: Instant) -> u16 {
        if self.counters.is_empty() {
            return 0;
        }
        self.buckets(source)
            .into_iter()
            .map(|key| {
                self.counters
                    .get(&key)
                    .filter(|entry| now.duration_since(entry.0) < WINDOW)
                    .map_or(0, |entry| entry.1)
            })
            .min()
            .unwrap_or(0)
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
        assert!(limit.allow(source(MAX_SOURCES + 1), 1));
        assert!(limit.limited(source(MAX_SOURCES), 1));
        assert!(!limit.allow(source(MAX_SOURCES), 1));
        assert!(limit.limited(source(0), 1));
        assert!(limit.limited(source(MAX_SOURCES - 1), 1));
    }
}
