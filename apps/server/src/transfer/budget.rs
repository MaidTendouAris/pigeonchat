use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
pub(super) type Meter = Arc<[AtomicU64; 2]>;
use rusqlite::{OptionalExtension, params};

#[derive(Default)]
struct Sample {
    rx: u64,
    tx: u64,
    lost: u64,
    sent: u64,
    baseline: u64,
}

pub(super) struct Budget {
    pub guard: Option<Arc<crate::protection::Protection>>,
    pub meter: Meter,
    day: i64,
    usage: [u64; 2],
    paid: u64,
    previous: [u64; 2],
    measured: [u64; 2],
    pub voice: [u64; 2],
    last_voice: [u64; 2],
    active_until: Instant,
    voice_rate: [u64; 2],
    samples: HashMap<u64, Sample>,
    last: Instant,
    grant: Instant,
    other: u32,
    congested: bool,
    blocked: Option<Instant>,
    rates: [u32; 2],
    pub reason: String,
    revision: Option<u64>,
}
fn limits(p: &Policy, other: u32, protect: bool) -> [u32; 2] {
    let available = (p.uplink_kbps * (100 - p.reserve_percent) / 100).saturating_sub(other);
    if !protect {
        [p.in_kbps, p.out_kbps]
    } else if available < 64 {
        [0, 0]
    } else {
        [p.in_kbps.min(available), p.out_kbps.min(available)]
    }
}
impl Budget {
    pub fn new(v: &Vault) -> Result<Self> {
        let day = now() / 86400;
        let (incoming, out, paid) =
            v.db.query_row(
                "SELECT incoming,outgoing,paid FROM file_usage WHERE day=?1",
                [day],
                |r| Ok((r.get(0)?, r.get::<_, u64>(1)?, r.get::<_, u64>(2)?)),
            )
            .optional()?
            .unwrap_or_default();
        // An interrupted checkpoint can only consume the remaining prepaid block.
        let usage = [incoming, out.max(paid)];
        Ok(Self {
            guard: None,
            meter: Default::default(),
            day,
            usage,
            paid,
            previous: usage,
            measured: [0; 2],
            voice: [0; 2],
            last_voice: [0; 2],
            active_until: Instant::now(),
            voice_rate: [0; 2],
            samples: HashMap::new(),
            last: Instant::now(),
            grant: Instant::now(),
            other: 0,
            congested: false,
            blocked: None,
            rates: [0; 2],
            reason: String::new(),
            revision: None,
        })
    }
    pub fn remaining(&self, p: &Policy) -> u64 {
        mib(p.day_mib).saturating_sub(self.usage[1])
    }
    pub fn settle(&mut self, v: &Vault) {
        self.paid = self.usage[1];
        let _ = self.save(v);
    }
    pub fn save(&self, v: &Vault) -> Result<()> {
        v.db.execute(
            "INSERT OR REPLACE INTO file_usage VALUES(?1,?2,?3,?4)",
            params![self.day, self.usage[0], self.usage[1], self.paid],
        )?;
        Ok(())
    }
    pub fn activity(&self, v: &Vault) -> Activity {
        let (a,b)=v.db.query_row("SELECT coalesce(sum(incoming),0),coalesce(sum(outgoing),0) FROM file_usage WHERE day<?1 AND strftime('%Y-%m',day*86400,'unixepoch')=strftime('%Y-%m',?1*86400,'unixepoch')",[self.day],|r|Ok((r.get::<_,u64>(0)?,r.get::<_,u64>(1)?))).unwrap_or_default();
        Activity {
            voice_in: self.voice_rate[0],
            voice_out: self.voice_rate[1],
            file_in: self.measured[0],
            file_out: self.measured[1],
            day_in: self.usage[0],
            day_out: self.usage[1],
            month_in: a + self.usage[0],
            month_out: b + self.usage[1],
            effective_in: self.rates[0],
            effective_out: self.rates[1],
            reason: self.reason.clone(),
            ..Default::default()
        }
    }
    pub fn voice_active(&self) -> bool {
        Instant::now() < self.active_until
    }
    pub fn voice_blocked(&self) -> bool {
        self.voice_active() && (self.rates.contains(&0) || self.congested)
    }
    pub fn sample(&mut self, view: &View, v: &Vault, p: &Policy, quic_files: bool) -> bool {
        // Sampling runs on the file scheduler, independently of UI events.
        if self.voice != self.last_voice {
            self.active_until = Instant::now() + Duration::from_secs(1);
        }
        let protect = p.protect_voice || (quic_files && self.voice_active());
        let changed = self.revision != Some(p.revision);
        self.revision = Some(p.revision);
        if self.last.elapsed() >= Duration::from_secs(1) {
            let elapsed = self.last.elapsed().as_secs_f64();
            self.last = Instant::now();
            let mut udp = [0, 0];
            let mut degraded = false;
            let mut severe = false;
            let mut samples = HashMap::new();
            for u in view.users.values() {
                let s = u.connection.stats();
                let rtt = s.path.rtt.as_millis() as u64;
                let prev = self.samples.remove(&u.session).unwrap_or(Sample {
                    baseline: rtt,
                    ..Default::default()
                });
                let sent = s.path.sent_packets.saturating_sub(prev.sent);
                let lost = s.path.lost_packets.saturating_sub(prev.lost);
                let baseline = rtt.min(prev.baseline);
                severe |= u.tx.capacity() < 8
                    || rtt > baseline + 180
                    || (sent >= 20 && lost * 100 >= sent * 8);
                degraded |= rtt > baseline + 60 || (sent >= 20 && lost * 100 >= sent * 2);
                udp[0] += s.udp_rx.bytes.saturating_sub(prev.rx);
                udp[1] += s.udp_tx.bytes.saturating_sub(prev.tx);
                samples.insert(
                    u.session,
                    Sample {
                        rx: s.udp_rx.bytes,
                        tx: s.udp_tx.bytes,
                        lost: s.path.lost_packets,
                        sent: s.path.sent_packets,
                        baseline,
                    },
                );
            }
            self.samples = samples;
            for i in 0..2 {
                self.measured[i] =
                    (self.meter[i].swap(0, Ordering::Relaxed) as f64 / elapsed) as u64;
                self.voice_rate[i] = ((self.voice[i] - self.last_voice[i]) as f64 / elapsed) as u64;
            }
            self.other = if severe {
                u32::MAX
            } else {
                (((udp[1] as f64 / elapsed) as u64).max(self.voice_rate[1]) / 125)
                    .min(u64::from(u32::MAX)) as u32
            };
            self.congested = degraded;
            self.last_voice = self.voice;
            if self.previous != self.usage && self.save(v).is_ok() {
                self.previous = self.usage;
            }
            if now() / 86400 > self.day && self.previous == self.usage {
                self.usage = [0; 2];
                self.previous = [0; 2];
                self.paid = 0;
                self.day = now() / 86400;
            }
        }
        // The call's QUIC statistics no longer include any file payload.
        let mut rates = limits(p, self.other, protect);
        if quic_files && self.voice_active() {
            // Leave headroom immediately, before the next one-second RTT sample.
            let cap = (p.uplink_kbps / 5).max(1);
            rates = rates.map(|n| n.min(cap));
        }
        let mut reason = "";
        if rates[1] == 0 {
            self.blocked = Some(Instant::now());
            reason = "语音保护暂停，网络稳定后恢复";
        } else if protect && let Some(since) = self.blocked {
            let seconds = since.elapsed().as_secs();
            if seconds < u64::from(p.recovery_secs) {
                reason = "语音保护等待网络稳定";
                rates = [0, 0];
            } else if seconds < u64::from(p.recovery_secs) + 5 {
                rates = rates.map(|n| n * (seconds as u32 - p.recovery_secs + 1) / 5);
            } else {
                self.blocked = None;
            }
        }
        if protect && self.congested && reason.is_empty() {
            rates = rates.map(|n| (n / 2).max(1));
        }
        if self.guard.as_ref().is_some_and(|g| g.egress.congested()) {
            self.blocked = Some(Instant::now());
            rates = [0, 0];
            reason = "语音保护暂停，网络稳定后恢复";
        }
        if p.paused {
            rates = [0, 0];
            reason = "服主已暂停，等待恢复";
        }
        self.rates = rates;
        self.reason = reason.into();
        changed
    }
    // A slow consumer holds at most one credit. Divide each interval first by
    // identity, then by task. Unused shares expire, including while paused.
    pub fn allocate(
        &mut self,
        tasks: &mut VecDeque<Task>,
        active: &HashSet<Uuid>,
        v: &Vault,
        p: &Policy,
        user_window: &mut HashMap<String, [u64; 2]>,
        user_total: &mut HashMap<String, [u64; 2]>,
    ) -> std::result::Result<(), Uuid> {
        let elapsed = self.grant.elapsed().as_secs_f64().min(0.1);
        self.grant = Instant::now();
        if !self.reason.is_empty() {
            return Ok(());
        }
        let mut counts = [HashMap::new(), HashMap::new()];
        for t in tasks
            .iter()
            .filter(|t| active.contains(&t.ticket) && t.route != Route::Direct)
        {
            for (i, id) in [t.up_id(), t.down_id()].into_iter().enumerate() {
                if let Some(id) = id {
                    *counts[i].entry(id.to_owned()).or_insert(0u32) += 1;
                }
            }
        }
        for t in tasks
            .iter_mut()
            .filter(|t| active.contains(&t.ticket) && t.credit.is_some())
        {
            let mut rate = f64::MAX;
            for (i, id) in [t.up_id(), t.down_id()].into_iter().enumerate() {
                if let Some(id) = id {
                    let per_user = [p.user_up_kbps, p.user_down_kbps][i];
                    let fair = (self.rates[i] as f64 / counts[i].len() as f64).min(per_user as f64);
                    rate = rate.min(fair / f64::from(counts[i][id]));
                }
            }
            t.fraction += rate * 125.0 * elapsed;
            let n = t.fraction as usize;
            t.fraction = t.fraction.fract();
            if n == 0 {
                continue;
            }
            let n = t.credit.as_ref().unwrap().0.min(n).min(CHUNK);
            let n = if t.down_id().is_some()
                && let Some(guard) = &self.guard
            {
                let n = n.min((guard.config.egress_kbps as usize * 125 / 40).clamp(512, CHUNK));
                if !guard.egress.reliable(n, true) {
                    continue;
                }
                n
            } else {
                n
            };
            let (_, reply) = t.credit.take().unwrap();
            if t.down_id().is_some() {
                if (n as u64) > self.remaining(p) {
                    return Err(t.ticket);
                }
                if self.usage[1] + n as u64 > self.paid {
                    let old = self.paid;
                    self.paid = (self.usage[1] + 65536).min(mib(p.day_mib));
                    if self.save(v).is_err() {
                        self.paid = old;
                        return Err(t.ticket);
                    }
                }
            }
            if reply.send(n).is_ok() {
                if let Some(up) = t.up_id() {
                    self.usage[0] += n as u64;
                    // Client uploading to server = client outgoing (`[1]`)
                    user_window.entry(up.to_owned()).or_default()[1] += n as u64;
                    user_total.entry(up.to_owned()).or_default()[1] += n as u64;
                }
                if let Some(down) = t.down_id() {
                    self.usage[1] += n as u64;
                    // Client downloading from server = client incoming (`[0]`)
                    user_window.entry(down.to_owned()).or_default()[0] += n as u64;
                    user_total.entry(down.to_owned()).or_default()[0] += n as u64;
                }
                t.progress += n as u64;
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prepayment_survives_restart_without_reopening_daily_quota() -> Result<()> {
        let dir = tempfile::tempdir()?;
        crate::Store::open(&dir.path().join("community.sqlite3"), 7)?;
        let (v, mut p) = Vault::open(dir.path(), 7)?;
        p.day_mib = 1;
        let mut b = Budget::new(&v)?;
        b.usage = [8192, MIB - 12];
        b.paid = MIB;
        b.save(&v)?;
        assert_eq!(Budget::new(&v)?.remaining(&p), 0);
        b.settle(&v);
        assert_eq!(Budget::new(&v)?.remaining(&p), 12);
        Ok(())
    }
    #[test]
    fn quic_files_yield_even_if_optional_voice_protection_is_off() -> Result<()> {
        let dir = tempfile::tempdir()?;
        crate::Store::open(&dir.path().join("community.sqlite3"), 7)?;
        let (v, mut p) = Vault::open(dir.path(), 7)?;
        p.protect_voice = false;
        p.uplink_kbps = 3000;
        p.in_kbps = 3000;
        p.out_kbps = 3000;
        let mut b = Budget::new(&v)?;
        let view = View::default();
        b.sample(&view, &v, &p, true);
        assert_eq!(b.rates, [3000; 2]);
        b.voice = [100, 200];
        b.sample(&view, &v, &p, true);
        assert_eq!(b.rates, [600; 2]);
        b.congested = true;
        b.sample(&view, &v, &p, true);
        assert_eq!(b.rates, [300; 2]);
        assert!(b.voice_blocked());
        b.other = 2350;
        b.sample(&view, &v, &p, true);
        assert_eq!(b.rates, [0; 2]);
        b.other = 0;
        b.congested = false;
        b.sample(&view, &v, &p, true);
        assert_eq!(b.rates, [0; 2]);
        assert!(b.voice_blocked());
        Ok(())
    }

    #[test]
    fn voice_has_priority() {
        let p = Policy::default();
        assert_eq!(limits(&p, 3472, false), [512, 256]);
        let limits = |p: &Policy, other| limits(p, other, true);
        assert_eq!(limits(&p, 0), [512, 256]);
        assert_eq!(limits(&p, 2300), [100, 100]);
        assert_eq!(limits(&p, 2337), [0, 0]);
        assert_eq!(limits(&p, 2400), [0, 0]);
        assert_eq!(limits(&p, 3472), [0, 0]);
    }
}
