//! Resource limits cover pending work only. Online capacity is an owner setting.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv6Addr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use tokio::sync::Semaphore;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Retry {
    #[default]
    Adaptive,
    Always,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Security {
    pub file_tcp: bool,
    pub trusted_proxies: Vec<IpAddr>,
    pub retry: Retry,
    pub handshakes: u32,
    pub connections_per_sec: u32,
    pub source_per_sec: u32,
    pub new_guests_per_minute: u32,
    pub egress_kbps: u32,
    pub disk_reserve_mib: u32,
    pub audit_rows: u32,
    pub guest_days: u16,
}

impl Default for Security {
    fn default() -> Self {
        Self {
            file_tcp: true,
            trusted_proxies: vec![],
            retry: Retry::Adaptive,
            handshakes: 32,
            connections_per_sec: 128,
            source_per_sec: 16,
            new_guests_per_minute: 120,
            egress_kbps: 12_000,
            disk_reserve_mib: 128,
            audit_rows: 100_000,
            guest_days: 0,
        }
    }
}

impl Security {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (4..=4096).contains(&self.handshakes)
                && (1..=100_000).contains(&self.connections_per_sec)
                && (1..=100_000).contains(&self.source_per_sec)
                && (1..=1_000_000).contains(&self.new_guests_per_minute)
                && (128..=10_000_000).contains(&self.egress_kbps)
                && (self.audit_rows == 0 || self.audit_rows >= 1000)
                && self.trusted_proxies.len() <= 256
                && self.trusted_proxies.iter().all(|ip| {
                    let ip = ip.to_canonical();
                    !ip.is_unspecified() && !ip.is_multicast()
                }),
            "Security settings in server.json are out of range"
        );
        Ok(())
    }

    pub fn proxied(&self) -> bool {
        !self.trusted_proxies.is_empty()
    }
}

pub(crate) struct Bucket {
    at: Instant,
    tokens: f64,
}

impl Default for Bucket {
    fn default() -> Self {
        Self {
            at: Instant::now(),
            tokens: f64::INFINITY,
        }
    }
}

impl Bucket {
    pub fn consume(&mut self, bytes: usize) {
        self.tokens -= bytes as f64;
    }
    pub fn available(&mut self, now: Instant, rate: f64, burst: f64) -> f64 {
        self.tokens =
            (self.tokens + now.saturating_duration_since(self.at).as_secs_f64() * rate).min(burst);
        self.at = self.at.max(now);
        self.tokens
    }

    pub fn take(&mut self, now: Instant, rate: f64, burst: f64, count: f64) -> bool {
        if self.available(now, rate, burst) < count {
            return false;
        }
        self.tokens -= count;
        true
    }
}

#[derive(Default)]
struct Source {
    attempts: Bucket,
    active: u32,
    last: Option<Instant>,
    failures: u32,
    last_failure: Option<Instant>,
    cooldown: Option<Instant>,
}

#[derive(Default)]
struct Gates {
    sources: HashMap<IpAddr, Source>,
    attempts: [Bucket; 2],
    responses: Bucket,
    active: [u32; 2],
    pressure: Option<Instant>,
}

#[derive(Default)]
pub(crate) struct Counters {
    pub rejected: AtomicU64,
    pub retried: AtomicU64,
    pub auth_errors: AtomicU64,
    pub control_limited: AtomicU64,
    pub media_limited: AtomicU64,
    pub queue_full: AtomicU64,
    pub accepted: AtomicU64,
    pub tcp_errors: AtomicU64,
    pub guest_limited: AtomicU64,
    pub voice_rx: AtomicU64,
    pub voice_tx: AtomicU64,
    pub control_rx: AtomicU64,
    pub control_tx: AtomicU64,
}

pub(crate) struct Protection {
    pub config: Security,
    gates: Mutex<Gates>,
    pub counters: Counters,
    pub passwords: Arc<Semaphore>,
    pub changes: Arc<Semaphore>,
    pub searches: Arc<Semaphore>,
    pub queued_bytes: Arc<Semaphore>,
    pub snapshots: Arc<Semaphore>,
    pub snapshot_bytes: Semaphore,
    pub file_grants: AtomicBool,
    pub egress: Egress,
}

pub(crate) struct Admission {
    pub guard: Arc<Protection>,
    ip: Option<IpAddr>,
    kind: usize,
}

impl Drop for Admission {
    fn drop(&mut self) {
        let mut gates = self.guard.gates.lock().unwrap();
        gates.active[self.kind] -= 1;
        if let Some(ip) = self.ip {
            gates.sources.get_mut(&ip).unwrap().active -= 1;
        }
    }
}

impl Admission {
    // Only count failures after a completed transport handshake. Never lock out
    // a whole reverse proxy or penalize a version mismatch / a full community.
    pub fn failed(&self) {
        self.guard.counters.auth_errors.fetch_add(1, Relaxed);
        if let Some(ip) = self.ip {
            let mut gates = self.guard.gates.lock().unwrap();
            let s = gates.sources.get_mut(&ip).unwrap();
            let now = Instant::now();
            if s.last_failure
                .is_none_or(|t| now.duration_since(t) > Duration::from_secs(60))
            {
                s.failures = 0;
            }
            s.last_failure = Some(now);
            s.failures = s.failures.saturating_add(1);
            if s.failures >= 8 {
                s.cooldown = Some(now + Duration::from_secs(2 << (s.failures - 8).min(4)));
            }
        }
    }
}

pub(crate) enum Decision {
    Allow(Admission),
    Retry,
    Drop,
}

fn prefix(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(ip) => IpAddr::V6(Ipv6Addr::from(u128::from(ip) & (u128::MAX << 64))),
        v4 => v4,
    }
}

impl Protection {
    pub fn new(config: Security) -> Arc<Self> {
        Arc::new(Self {
            egress: Egress::new(config.egress_kbps),
            config,
            gates: Mutex::default(),
            counters: Counters::default(),
            passwords: Arc::new(Semaphore::new(3)),
            changes: Arc::new(Semaphore::new(1)),
            searches: Arc::new(Semaphore::new(4)),
            queued_bytes: Arc::new(Semaphore::new(64 * 1024 * 1024)),
            snapshots: Arc::new(Semaphore::new(8)),
            snapshot_bytes: Semaphore::new(32 * 1024 * 1024),
            file_grants: AtomicBool::new(false),
        })
    }

    pub fn begin(self: &Arc<Self>, ip: IpAddr, tcp: bool, validated: bool) -> Decision {
        let now = Instant::now();
        let c = &self.config;
        let mut gates = self.gates.lock().unwrap();
        let kind = usize::from(tcp);
        let rate = c.connections_per_sec as f64;
        let reject = || {
            self.counters.rejected.fetch_add(1, Relaxed);
            Decision::Drop
        };
        if c.proxied()
            && !c
                .trusted_proxies
                .iter()
                .any(|a| a.to_canonical() == ip.to_canonical())
        {
            return reject();
        }
        if gates.active[kind] >= c.handshakes
            || !gates.attempts[kind].take(now, rate, rate * 2., 1.)
        {
            gates.pressure = Some(now + Duration::from_secs(5));
            return reject();
        }
        let mut retry = c.retry == Retry::Always
            || gates.active[0] >= c.handshakes / 2
            || gates.pressure.is_some_and(|t| now < t);
        let source = (!c.proxied()).then(|| prefix(ip));
        if let Some(key) = source {
            if gates.sources.len() >= 4096 && !gates.sources.contains_key(&key) {
                if !tcp && !validated {
                    if !gates.responses.take(now, rate, rate, 1.) {
                        return reject();
                    }
                    self.counters.retried.fetch_add(1, Relaxed);
                    return Decision::Retry;
                }
                if gates.sources.len() >= 8192 {
                    return reject();
                }
            }
            let s = gates.sources.entry(key).or_default();
            s.last = Some(now);
            let r = c.source_per_sec as f64;
            if s.active >= (c.handshakes / 3).max(2)
                || s.cooldown.is_some_and(|t| now < t)
                || !s.attempts.take(now, r, r * 6., 1.)
            {
                return reject();
            }
            retry |= s.active >= 3;
        }
        if !tcp && !validated && retry {
            if !gates.responses.take(now, rate, rate, 1.) {
                return reject();
            }
            self.counters.retried.fetch_add(1, Relaxed);
            return Decision::Retry;
        }
        if let Some(key) = source {
            gates.sources.get_mut(&key).unwrap().active += 1;
        }
        gates.active[kind] += 1;
        Decision::Allow(Admission {
            guard: self.clone(),
            ip: source,
            kind,
        })
    }

    pub fn report(&self, online: usize, disk_low: bool) {
        let mut g = self.gates.lock().unwrap();
        g.sources
            .retain(|_, s| s.active != 0 || s.last.is_some_and(|at| at.elapsed().as_secs() < 120));
        let active = g.active;
        let sources = g.sources.len();
        let pressure = g.pressure.is_some_and(|until| Instant::now() < until);
        drop(g);
        let c = &self.counters;
        let event = serde_json::json!({
            "event": "protection", "unix": crate::store::now(), "online": online,
            "pending_quic": active[0], "pending_tcp": active[1], "source_buckets": sources,
            "pressure": pressure, "disk_low": disk_low,
            "accepted": c.accepted.swap(0, Relaxed), "rejected": c.rejected.swap(0, Relaxed),
            "retry": c.retried.swap(0, Relaxed), "auth_errors": c.auth_errors.swap(0, Relaxed),
            "control_limited": c.control_limited.swap(0, Relaxed),
            "media_limited": c.media_limited.swap(0, Relaxed), "queue_full": c.queue_full.swap(0, Relaxed),
            "guest_limited": c.guest_limited.swap(0, Relaxed), "tcp_errors": c.tcp_errors.swap(0, Relaxed),
            "voice_rx_bytes": c.voice_rx.swap(0, Relaxed), "voice_tx_bytes": c.voice_tx.swap(0, Relaxed),
            "control_rx_bytes": c.control_rx.swap(0, Relaxed), "control_tx_bytes": c.control_tx.swap(0, Relaxed),
        });
        eprintln!("{event}");
    }
}

// Shared by the file worker, voice fan-out and reliable control writers.
// Charge wire estimates for voice, application bytes for reliable streams.
// Never wait for capacity while holding the community lock.
pub(crate) struct Egress {
    rate: f64,
    state: Mutex<Output>,
}
#[derive(Default)]
struct Output {
    total: Bucket,
    media: Bucket,
    background: Bucket,
    voice: Option<Instant>,
    congested: Option<Instant>,
}
impl Egress {
    fn new(kbps: u32) -> Self {
        Self {
            rate: f64::from(kbps) * 125.,
            state: Mutex::default(),
        }
    }
    pub fn media(&self, now: Instant, packet: usize, wanted: usize) -> usize {
        let mut s = self.state.lock().unwrap();
        s.voice = Some(now);
        let rate = self.rate;
        let media = s
            .media
            .available(now, rate * 0.94, (rate * 0.08).max(1600.));
        let total = s.total.available(now, rate, (rate * 0.12).max(8192.));
        let n = wanted.min((media.min(total) / packet as f64) as usize);
        if n < wanted {
            s.congested = Some(now);
        }
        let cost = (n * packet) as f64;
        s.media.tokens -= cost;
        s.total.tokens -= cost;
        n
    }
    pub fn congested(&self) -> bool {
        self.state
            .lock()
            .unwrap()
            .congested
            .is_some_and(|t| t.elapsed().as_secs() < 2)
    }
    pub fn reliable(&self, bytes: usize, background: bool) -> bool {
        let mut s = self.state.lock().unwrap();
        let now = Instant::now();
        let rate = self.rate;
        let burst = (rate * 0.12).max(8192.);
        let amount = bytes as f64;
        // Keep a short burst available to the first voice frame after a large sync.
        if s.total.available(now, rate, burst) < amount + rate * 0.025 {
            return false;
        }
        if background && s.voice.is_some_and(|t| t.elapsed().as_secs() < 1) {
            let fraction = if s.congested.is_some_and(|t| t.elapsed().as_secs() < 2) {
                0.04
            } else {
                0.22
            };
            if !s
                .background
                .take(now, rate * fraction, (burst * 0.25).max(4096.), amount)
            {
                return false;
            }
        }
        s.total.tokens -= amount;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn bounded_source_permits_and_cooldown_recover() {
        let guard = Protection::new(Security {
            handshakes: 6,
            ..Default::default()
        });
        let ip = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let a = guard.begin(ip, false, true);
        let b = guard.begin(ip, false, true);
        assert!(matches!(a, Decision::Allow(_)) && matches!(b, Decision::Allow(_)));
        assert!(matches!(guard.begin(ip, true, true), Decision::Drop));
        drop((a, b));
        for _ in 0..8 {
            let Decision::Allow(permit) = guard.begin(ip, false, true) else {
                panic!()
            };
            permit.failed();
        }
        assert!(matches!(guard.begin(ip, false, true), Decision::Drop));
        assert!(matches!(
            guard.begin("192.0.2.1".parse().unwrap(), false, true),
            Decision::Allow(_)
        ));
        guard
            .gates
            .lock()
            .unwrap()
            .sources
            .get_mut(&ip)
            .unwrap()
            .cooldown = Some(Instant::now());
        assert!(matches!(guard.begin(ip, false, true), Decision::Allow(_)));
        assert_eq!(guard.gates.lock().unwrap().active, [0, 0]);
    }

    #[test]
    fn proxy_does_not_trust_unlisted_sources_or_group_all_users() {
        let ip: IpAddr = "192.0.2.15".parse().unwrap();
        let guard = Protection::new(Security {
            trusted_proxies: vec![ip],
            retry: Retry::Always,
            ..Default::default()
        });
        for tcp in [false, true] {
            assert!(matches!(
                guard.begin(Ipv4Addr::LOCALHOST.into(), tcp, true),
                Decision::Drop
            ));
        }
        assert!(matches!(guard.begin(ip, false, false), Decision::Retry));
        assert!(matches!(guard.begin(ip, false, true), Decision::Allow(_)));
        assert!(matches!(guard.begin(ip, true, false), Decision::Allow(_)));
        assert!(guard.gates.lock().unwrap().sources.is_empty());
        assert_eq!(prefix("::ffff:192.0.2.15".parse().unwrap()), ip);
        assert_eq!(
            prefix("2001:db8::1".parse().unwrap()),
            prefix("2001:db8::2".parse().unwrap())
        );
        assert_ne!(
            prefix("2001:db8::1".parse().unwrap()),
            prefix("2001:db8:0:1::1".parse().unwrap())
        );
    }

    #[test]
    fn small_link_preserves_control_and_replenishes_voice_credit() {
        let link = Egress::new(128);
        let at = Instant::now();
        assert_eq!(link.media(at, 160, 20), 10);
        assert!(link.congested());
        assert_eq!(link.media(at, 160, 1), 0);
        assert!(link.reliable(256, false));
        assert_eq!(link.media(at + Duration::from_secs(1), 160, 1), 1);
        let mut bucket = Bucket::default();
        let at = bucket.at;
        assert!(bucket.take(at, 10., 20., 20.));
        assert!(!bucket.take(at, 10., 20., 1.));
        assert!(bucket.take(at + Duration::from_millis(100), 10., 20., 1.));
    }
}
