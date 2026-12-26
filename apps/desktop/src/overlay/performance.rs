//! The GPUI thread only reads the latest sample. The sampler owns the PDH
//! query and ETW controller, and never borrows a window or calls into audio.
mod frames;
mod resources;
#[cfg(test)]
mod tests;
mod trace;

use super::options::Extra;
use frames::History;
use pigeon_client::{NetworkStats, OverlayMetrics, OverlayPreferences};
use std::{
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tokio::sync::watch;

const PERIOD: Duration = Duration::from_millis(250);

// A manual, one-shot diagnostic, independent of preview and ETW. Two reads
// let PDH pick the busy adapter, just as it does during gameplay.
pub(super) fn check_sensors() -> Load {
    let mut resources = resources::Resources::default();
    let extra = Extra {
        cpu_temp: true,
        gpu_temp: true,
        cpu_frequency: true,
        gpu_frequency: true,
        cpu_power: true,
        gpu_power: true,
        ..Default::default()
    };
    resources.sample_for(Default::default(), extra, 0);
    thread::sleep(Duration::from_secs(1));
    resources.sample_for(Default::default(), extra, 0)
}
pub(super) const STEP_US: i64 = 100_000;
pub(super) const VISIBLE: usize = 48;
// Keep completed buckets ahead of the viewport for playback between samples.
pub(super) const BARS: usize = VISIBLE + 8;
pub(super) const PLOT_TICK: Duration = Duration::from_millis(16);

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
        if self.origin.is_some_and(|(_, _, key)| key != graph.chain) {
            *self = Self::default();
        }
        let (start, base, _) = *self
            .origin
            .get_or_insert((now, graph.last - DELAY, graph.chain));
        let elapsed = now.saturating_duration_since(start).as_micros() as i64;
        let window = VISIBLE as i64 * STEP_US;
        let start_us = (graph.last / STEP_US + 1 - BARS as i64) * STEP_US;
        // Sample timestamps and Instant are both monotonic. A delayed/empty
        // ETW batch must never pull the playhead back or stop its movement.
        self.cursor = base + elapsed;
        let offset = if preview {
            elapsed % window
        } else {
            (self.cursor - window - start_us).clamp(0, BARS as i64 * STEP_US)
        };
        self.next = (preview || offset < BARS as i64 * STEP_US).then_some(now + PLOT_TICK);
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
    pub cpu_temp: Option<u16>,
    pub gpu_temp: Option<u16>,
    pub cpu_mhz: Option<u32>,
    pub gpu_mhz: Option<u32>,
    pub mem_mhz: Option<u32>,
    pub fan_rpm: Option<u32>,
    pub cpu_w: Option<u32>,
    pub gpu_w: Option<u32>,
    pub game_cpu: Option<u8>,
    pub game_gpu: Option<u8>,
    pub game_ram_mib: Option<u64>,
    pub game_vram_mib: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Sample {
    pub frames: Frames,
    pub load: Load,
    pub chat: Option<(u64, Option<u32>)>,
    pub preview: bool,
    pub trail: Option<Graph>,
}

impl Sample {
    pub(super) fn graph(&self) -> Option<&Graph> {
        match &self.frames {
            Frames::Live(t) => Some(&t.graph),
            Frames::NoPresents => self.trail.as_ref(),
            _ => None,
        }
    }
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
                cpu_temp: Some(68),
                gpu_temp: Some(72),
                cpu_mhz: Some(4210),
                gpu_mhz: Some(1890),
                mem_mhz: Some(7000),
                fan_rpm: Some(1650),
                cpu_w: Some(45),
                gpu_w: Some(108),
                game_cpu: Some(24),
                game_gpu: Some(78),
                game_ram_mib: Some(5230),
                game_vram_mib: Some(4870),
            },
            chat: Some((28, Some(0))),
            preview: true,
            trail: None,
        }
    }
}

pub(super) struct Panel {
    playback: Playback,
    plot: bool,
    extra: Extra,
    metrics: Option<OverlayMetrics>,
    pub(super) sample: Sample,
    pub(super) dirty: bool,
    rx: Option<watch::Receiver<Sample>>,
}

impl Panel {
    #[cfg(test)]
    pub(super) fn new(prefs: OverlayPreferences, preview: bool) -> Self {
        Self::with_extra(prefs, Extra::default(), preview)
    }

    pub(super) fn with_extra(prefs: OverlayPreferences, extra: Extra, preview: bool) -> Self {
        let enabled = extra.enabled(prefs);
        Self {
            playback: Playback::default(),
            extra,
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
            && let Some(graph) = self.sample.graph()
        {
            let moved = self
                .playback
                .tick(graph, self.sample.preview, now, self.dirty);
            if self.playback.next.is_none() && self.sample.trail.is_some() {
                self.sample.trail = None;
                self.dirty = true;
            }
            return moved;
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
        let Some(metrics) = self
            .metrics
            .filter(|m| m.frames() || m.resources() || self.extra != Extra::default())
        else {
            return;
        };
        if sampler.is_none() {
            *sampler = Sampler::start().ok();
        }
        let (tx, rx) = watch::channel(Sample::default());
        if let Some(worker) = sampler
            && pid != 0
            && worker
                .requests
                .send(Some((pid, metrics, self.extra, tx)))
                .is_ok()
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
        if self.plot && matches!(next.frames, Frames::NoPresents) {
            next.trail = self.sample.graph().copied();
        }
        if self.sample != next {
            self.dirty = true;
            self.sample = next;
        }
    }
}

type Request = (u32, OverlayMetrics, Extra, watch::Sender<Sample>);

pub(super) struct Sampler {
    requests: mpsc::Sender<Option<Request>>,
    worker: Option<thread::JoinHandle<()>>,
}

// Lower the priority of our own background sampling threads only.
fn background_priority() {
    use windows::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

impl Sampler {
    fn start() -> std::io::Result<Self> {
        let (requests, rx) = mpsc::channel::<Option<Request>>();
        let worker = thread::Builder::new()
            .name("pigeon-monitor".into())
            .spawn(move || {
                background_priority();
                let mut loads = None;
                let mut request = rx.recv().ok().flatten();
                while let Some((pid, metrics, extra, tx)) = request {
                    if (metrics.resources() || extra != Extra::default()) && !tx.is_closed() {
                        loads = loads.or_else(|| resource_worker().ok());
                        if let Some(worker) = &loads {
                            let _ = worker.send((pid, metrics, extra, tx.clone()));
                        }
                    }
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

// Optional COM providers and GPU drivers can take hundreds of milliseconds
// to answer, especially on a hybrid laptop. They must never hold up ETW,
// the application thread or teardown. Only one resource worker can run.
fn resource_worker() -> std::io::Result<mpsc::Sender<Request>> {
    let (sender, rx) = mpsc::channel::<Request>();
    thread::Builder::new()
        .name("pigeon-sensors".into())
        .spawn(move || {
            background_priority();
            let mut pending = rx.recv().ok();
            while let Some((pid, metrics, extra, tx)) = pending.take() {
                let mut resources = resources::Resources::default();
                while !tx.is_closed() {
                    let load = resources.sample_for(metrics, extra, pid);
                    tx.send_modify(|s| s.load = load);
                    match rx.recv_timeout(Duration::from_secs(1)) {
                        Ok(next) => {
                            pending = Some(next);
                            break;
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
                drop(resources);
                pending = pending.or_else(|| rx.recv().ok());
            }
        })?;
    Ok(sender)
}

// A new foreground target gets its own receiver and fresh frame history.
// Switching targets cannot mix data, even if Windows is slow to close ETW.
fn run(
    pid: u32,
    metrics: OverlayMetrics,
    tx: watch::Sender<Sample>,
    rx: &mpsc::Receiver<Option<Request>>,
) -> Option<Request> {
    if metrics.frames() && !tx.is_closed() {
        match trace::Trace::start(pid) {
            Ok(mut trace) => {
                let mut history = History::new(metrics);
                while !tx.is_closed() {
                    let frames = trace.read(&mut history);
                    tx.send_modify(|s| s.frames = frames);
                    match rx.recv_timeout(PERIOD) {
                        Ok(next) => return next,
                        Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
            }
            Err(reason) => tx.send_modify(|s| s.frames = reason),
        }
    }
    // No timer, trace, active PDH query, or retained sample while hidden.
    rx.recv().ok().flatten()
}
