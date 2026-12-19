//! The GPUI thread only reads the latest sample. The sampler owns the PDH
//! query and ETW controller, and never borrows a window or calls into audio.
mod frames;
mod resources;
#[cfg(test)]
mod tests;
mod trace;

use frames::History;
use pigeon_client::{NetworkStats, OverlayMetrics, OverlayPreferences};
use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tokio::sync::watch;

const PERIOD: Duration = Duration::from_millis(250);
pub(super) const STEP_US: i64 = 100_000;
pub(super) const VISIBLE: usize = 48;
// Keep completed buckets ahead of the viewport for playback between samples.
const BARS: usize = VISIBLE + 8;
pub(super) const PLOT_TICK: Duration = Duration::from_millis(32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Graph {
    pub last: i64,
    pub chain: (u16, u64),
    // 0 = empty. One unit is 1/6 ms, with extra headroom above the plot.
    pub peaks: [u8; BARS],
}

impl Default for Graph {
    fn default() -> Self {
        Self {
            last: 0,
            chain: (0, 0),
            peaks: [0; BARS],
        }
    }
}

#[derive(Default)]
struct Playback {
    origin: Option<(Instant, i64, (u16, u64))>,
    next: Option<Instant>,
    cursor: i64,
    offset: i64,
}

impl Playback {
    fn tick(&mut self, graph: &Graph, preview: bool, now: Instant, changed: bool) -> bool {
        if !changed && self.next.is_none_or(|next| now < next) {
            return false;
        }
        // Draw a little behind the incoming stream. Old peaks keep their
        // original timestamps when the next 250 ms batch arrives.
        const DELAY: i64 = 350_000;
        let (start, base, chain) =
            *self
                .origin
                .get_or_insert((now, graph.last - DELAY, graph.chain));
        let elapsed = now.saturating_duration_since(start).as_micros() as i64;
        let mut cursor = base + elapsed;
        if !preview
            && (chain != graph.chain || (changed && (cursor - graph.last + DELAY).abs() > 300_000))
        {
            cursor = graph.last - DELAY;
            self.origin = Some((now, cursor, graph.chain));
        }
        let window = VISIBLE as i64 * STEP_US;
        let start_us = (graph.last / STEP_US + 1 - BARS as i64) * STEP_US;
        // An unrelated CPU or network update during a stall must not
        // rewind the graph to replay the last few buckets.
        if !preview {
            if chain == graph.chain {
                cursor = cursor.max(self.cursor);
            }
            self.cursor = cursor.min(graph.last);
        }
        let offset = if preview {
            elapsed % window
        } else {
            (self.cursor - window - start_us).clamp(0, (BARS - VISIBLE) as i64 * STEP_US)
        };
        self.next = (preview || cursor < graph.last).then_some(now + PLOT_TICK);
        let moved = self.offset != offset;
        self.offset = offset;
        moved
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Timing {
    pub fps: u32,
    pub last_us: u32,
    pub average: u32,
    pub low_1: Option<u32>,
    pub low_01: Option<u32>,
    pub graph: Graph,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Frames {
    #[default]
    Waiting,
    Denied,
    Unavailable,
    NoPresents,
    Lost,
    Live(Timing),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Load {
    pub cpu: Option<u8>,
    pub gpu: Option<u8>,
    pub ram_mib: Option<u64>,
    pub vram_mib: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Sample {
    pub frames: Frames,
    pub load: Load,
    pub chat: Option<(u64, Option<u32>)>,
    pub preview: bool,
}

impl Sample {
    pub(super) fn example() -> Self {
        Self {
            frames: Frames::Live(Timing {
                fps: 144,
                last_us: 6940,
                average: 138,
                low_1: Some(112),
                low_01: Some(82),
                graph: Graph {
                    peaks: std::array::from_fn(|i| match i {
                        13 => 110,
                        14 | 33 => 65,
                        _ => 41 + (i as u8 * 2 % 13),
                    }),
                    ..Default::default()
                },
            }),
            load: Load {
                cpu: Some(36),
                gpu: Some(82),
                ram_mib: Some(12900),
                vram_mib: Some(6420),
            },
            chat: Some((28, Some(0))),
            preview: true,
        }
    }
}

pub(super) struct Panel {
    playback: Playback,
    plot: bool,
    metrics: Option<OverlayMetrics>,
    pub(super) sample: Sample,
    pub(super) dirty: bool,
    rx: Option<watch::Receiver<Sample>>,
}

impl Panel {
    pub(super) fn new(prefs: OverlayPreferences, preview: bool) -> Self {
        let enabled = prefs.show_performance();
        Self {
            playback: Playback::default(),
            plot: enabled && prefs.metrics.graph,
            metrics: (enabled && !preview).then_some(prefs.metrics),
            sample: if enabled && preview {
                Sample::example()
            } else {
                Sample::default()
            },
            dirty: enabled,
            rx: None,
        }
    }

    pub(super) fn refresh(&mut self) {
        self.dirty |= self.sample.preview;
    }

    pub(super) fn scroll(&mut self, now: Instant) -> bool {
        if self.plot
            && let Frames::Live(t) = &self.sample.frames
        {
            return self
                .playback
                .tick(&t.graph, self.sample.preview, now, self.dirty);
        }
        if self.playback.origin.is_some() {
            self.playback = Playback::default();
        }
        false
    }

    pub(super) fn offset(&self) -> i64 {
        self.playback.offset
    }
    pub(super) fn animating(&self) -> bool {
        self.playback.next.is_some()
    }

    pub(super) fn connect(&mut self, sampler: &mut Option<Sampler>, pid: u32) {
        let Some(metrics) = self.metrics.filter(|m| m.frames() || m.resources()) else {
            return;
        };
        if sampler.is_none() {
            *sampler = Sampler::start().ok();
        }
        let (tx, rx) = watch::channel(Sample::default());
        if let Some(worker) = sampler
            && pid != 0
            && worker.requests.send(Some((pid, metrics, tx))).is_ok()
        {
            self.rx = Some(rx);
        } else {
            self.sample.frames = Frames::Unavailable;
        }
    }

    pub(super) fn update(&mut self, network: Option<NetworkStats>) {
        let Some(metrics) = self.metrics else { return };
        let mut next = self.sample;
        if let Some(rx) = &mut self.rx {
            match rx.has_changed() {
                Ok(false) => (),
                Ok(true) => next = *rx.borrow_and_update(),
                Err(_) => {
                    next = Sample {
                        frames: Frames::Unavailable,
                        ..Default::default()
                    };
                    self.rx = None;
                }
            }
        }
        if metrics.latency || metrics.loss {
            next.chat = network.map(|s| {
                let loss = (metrics.loss && s.sent_packets > 0).then(|| {
                    (1000. * s.lost_packets as f64 / s.sent_packets as f64).round() as u32
                });
                (if metrics.latency { s.rtt_ms } else { 0 }, loss)
            });
        }
        if self.sample != next {
            self.dirty = true;
            self.sample = next;
        }
    }
}

type Request = (u32, OverlayMetrics, watch::Sender<Sample>);

pub(super) struct Sampler {
    requests: mpsc::Sender<Option<Request>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Sampler {
    fn start() -> std::io::Result<Self> {
        let (requests, rx) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("pigeon-monitor".into())
            .spawn(move || {
                let mut request = rx.recv().ok().flatten();
                while let Some((pid, metrics, tx)) = request {
                    request = run(pid, metrics, tx, &rx);
                }
            })?;
        Ok(Self {
            requests,
            worker: Some(worker),
        })
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        let _ = self.requests.send(None);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

// A new fullscreen target gets its own receiver and fresh frame history.
// Switching targets cannot mix data, even if Windows is slow to close ETW.
fn run(
    pid: u32,
    metrics: OverlayMetrics,
    tx: watch::Sender<Sample>,
    rx: &mpsc::Receiver<Option<Request>>,
) -> Option<Request> {
    if !tx.is_closed() {
        let mut trace = metrics.frames().then(|| trace::Trace::start(pid));
        let mut history = History::new(metrics);
        let mut resources = resources::Resources::default();
        let mut sample = Sample::default();
        let mut next_load = Instant::now();
        while !tx.is_closed() {
            let now = Instant::now();
            sample.frames = match &mut trace {
                Some(Ok(trace)) => trace.read(&mut history),
                Some(Err(reason)) => *reason,
                None => Frames::Waiting,
            };
            if metrics.resources() && now >= next_load {
                sample.load = resources.sample(metrics);
                next_load = now + Duration::from_secs(1);
            }
            if tx.send(sample).is_err() {
                break;
            }
            let period = if matches!(trace, Some(Ok(_))) {
                PERIOD
            } else {
                Duration::from_secs(1)
            };
            match rx.recv_timeout(period) {
                Ok(next) => return next,
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }
    // No timer, trace, active PDH query, or retained sample while hidden.
    rx.recv().ok().flatten()
}
