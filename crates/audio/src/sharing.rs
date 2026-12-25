use super::{Arc, AtomicBool, FRAME_SAMPLES, Ordering, mpsc};
use anyhow::Result;
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::atomic::AtomicI8;

#[cfg(windows)]
mod native;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Application {
    pub name: String,
    pub pid: u32,
    pub created: u64,
    pub active: bool,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct ShareStatus {
    pub source: Option<Application>,
    pub ready: bool,
    pub level_db: Option<i8>,
    pub error: Option<String>,
}

#[cfg(windows)]
pub(crate) fn applications() -> Result<Vec<Application>> {
    native::applications()
}

#[cfg(test)]
pub(super) struct ProducerState {
    samples: Producer<f32>,
    level: Arc<AtomicI8>,
    stop: Arc<AtomicBool>,
    events: mpsc::Sender<Result<()>>,
}

#[cfg(not(test))]
struct ProducerState {
    samples: Producer<f32>,
    level: Arc<AtomicI8>,
    stop: Arc<AtomicBool>,
    events: mpsc::Sender<Result<()>>,
}

#[cfg(any(windows, test))]
impl ProducerState {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }
    fn ready(&self) {
        let _ = self.events.send(Ok(()));
    }
    #[cfg(test)]
    pub(super) fn ready_for_test(&self) {
        self.ready();
    }
    #[cfg(test)]
    pub(super) fn write_for_test(&mut self, packet: impl Iterator<Item = f32>) {
        self.write(packet);
    }
    fn write(&mut self, packet: impl Iterator<Item = f32>) {
        let mut energy = 0.;
        let mut n = 0;
        for sample in packet {
            let _ = self.samples.push(sample);
            energy += sample * sample;
            n += 1;
        }
        if n > 0 {
            self.level
                .store(super::power_db(energy / n as f32), Ordering::Relaxed);
        }
    }
}

pub(super) struct Source {
    samples: Consumer<f32>,
    level: Arc<AtomicI8>,
    stop: Arc<AtomicBool>,
    events: mpsc::Receiver<Result<()>>,
    primed: bool,
    enabled: bool,
}

impl Drop for Source {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl Source {
    #[cfg(test)]
    pub(super) fn pair_for_test() -> (Self, ProducerState) {
        Self::pair()
    }

    fn pair() -> (Self, ProducerState) {
        let (tx, rx) = mpsc::channel();
        let (producer, samples) = RingBuffer::new(6 * FRAME_SAMPLES);
        let stop = Arc::new(AtomicBool::new(false));
        let level = Arc::new(AtomicI8::new(-90));
        let sink = ProducerState {
            samples: producer,
            level: level.clone(),
            stop: stop.clone(),
            events: tx,
        };
        (
            Self {
                samples,
                level,
                stop,
                events: rx,
                primed: false,
                enabled: false,
            },
            sink,
        )
    }

    fn enable(&mut self, enabled: bool) {
        if !enabled || !self.enabled {
            for _ in 0..self.samples.slots() {
                let _ = self.samples.pop();
            }
            self.primed = false;
        }
        self.enabled = enabled;
    }

    /// Mix captured application audio into `frame` AFTER microphone DSP and gating.
    /// Returns `true` when non-silent application audio was mixed (based on pre-volume
    /// level so low share volumes are never chopped by the microphone VAD threshold).
    fn mix(&mut self, frame: &mut [f32], volume: u8) -> bool {
        if !self.enabled || volume == 0 {
            return false;
        }
        // Independent WASAPI clocks. Allow one half-frame of jitter and
        // bound the latency if the microphone clock falls behind.
        let queued = self.samples.slots();
        if !self.primed && queued < FRAME_SAMPLES * 3 / 2 {
            return false;
        }
        if queued > FRAME_SAMPLES * 3 {
            for _ in 0..queued - FRAME_SAMPLES * 2 {
                let _ = self.samples.pop();
            }
        }
        self.primed = true;
        let gain = f32::from(volume.min(200)) / 100.;
        let mut raw_energy = 0.0f32;
        let mut mixed = 0usize;
        for sample in frame {
            let Ok(app) = self.samples.pop() else {
                self.primed = false;
                break;
            };
            raw_energy += app * app;
            mixed += 1;
            *sample = (*sample + app * gain).clamp(-1., 1.);
        }
        mixed > 0 && (raw_energy / mixed as f32) >= 2.5e-7
    }
}

#[derive(Default)]
pub(super) struct Sharing {
    pub status: ShareStatus,
    source: Option<Source>,
}
impl Sharing {
    #[cfg(test)]
    pub(super) fn install_for_test(&mut self, source: Source) {
        self.source = Some(source);
    }

    pub fn select(&mut self, selection: Option<Application>) {
        *self = Self::default();
        let Some(app) = selection else {
            return;
        };
        let (source, sink) = Source::pair();
        self.status.source = Some(app.clone());
        self.source = Some(source);
        let events = sink.events.clone();
        if let Err(e) = std::thread::Builder::new()
            .name("pigeon-app-audio".into())
            .spawn(move || {
                #[cfg(windows)]
                let result = native::capture(&app, sink);
                #[cfg(not(windows))]
                let result: Result<()> = {
                    drop((app, sink.samples, sink.level, sink.stop));
                    Err(anyhow::anyhow!("当前平台不支持按应用共享声音"))
                };
                if let Err(e) = result {
                    let _ = events.send(Err(e));
                }
            })
        {
            self.fail(format!("无法启动应用音频线程，{e}"));
        }
    }

    fn fail(&mut self, error: String) {
        self.source = None;
        self.status = ShareStatus {
            error: Some(error),
            ..Default::default()
        };
    }

    pub fn poll(&mut self, in_voice: bool, desktop: bool) {
        let Some(source) = &self.source else { return };
        if !in_voice {
            *self = Self::default();
            return;
        }
        if !desktop {
            self.fail("桌面已锁定，应用声音共享已停止".into());
            return;
        }
        match source.events.try_recv() {
            Ok(Ok(())) => self.status.ready = true,
            Ok(Err(error)) => {
                self.fail(format!("{error:#}"));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.fail("共享已结束，请重新选择应用".into());
                return;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        if self.status.ready {
            self.status.level_db = Some(source.level.load(Ordering::Relaxed));
        }
    }

    pub fn enable(&mut self, allowed: bool) {
        if let Some(s) = &mut self.source {
            s.enable(allowed && self.status.ready);
        }
    }

    pub fn mix(&mut self, frame: &mut [f32], volume: u8) -> bool {
        self.source.as_mut().is_some_and(|s| s.mix(frame, volume))
    }
}

#[cfg(all(test, windows))]
pub(crate) mod live_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn start() -> (Sharing, ProducerState) {
        let (source, pipe) = Source::pair();
        let mut mix = Sharing {
            source: Some(source),
            ..Default::default()
        };
        pipe.ready();
        mix.poll(true, true);
        mix.enable(true);
        (mix, pipe)
    }
    #[test]
    fn microphone_and_application_have_independent_gain_and_safe_peaks() {
        let (mut mix, mut pipe) = start();
        for (mic, app, gain, expected) in [
            (0.25, 0.5, 50, 0.5),
            (0.125, 0.5, 0, 0.125),
            (0., -0.5, 50, -0.25),
            (0.5, 0.6, 200, 1.),
            (-0.5, -0.6, 200, -1.),
        ] {
            mix.enable(false);
            mix.enable(true);
            pipe.write(std::iter::repeat_n(app, FRAME_SAMPLES * 2));
            let mut frame = [mic; FRAME_SAMPLES];
            let active = mix.mix(&mut frame, gain);
            assert_eq!(active, gain > 0);
            assert_eq!(frame, [expected; FRAME_SAMPLES]);
        }
    }

    #[test]
    fn closed_gate_never_buffers_content_for_reopen_or_whispers() {
        let (mut mix, mut pipe) = start();
        pipe.write(std::iter::repeat_n(0.25, FRAME_SAMPLES * 2));
        mix.enable(false);
        pipe.write(std::iter::repeat_n(0.5, FRAME_SAMPLES * 2));
        let mut mic = [0.1; FRAME_SAMPLES];
        assert!(!mix.mix(&mut mic, 100));
        assert_eq!(mic, [0.1; FRAME_SAMPLES]);
        mix.enable(true);
        assert!(!mix.mix(&mut mic, 100));
        assert_eq!(mic, [0.1; FRAME_SAMPLES]);
        pipe.write(std::iter::repeat_n(0.25, FRAME_SAMPLES * 2));
        let mut frame = [0.; FRAME_SAMPLES];
        assert!(mix.mix(&mut frame, 100));
        assert!(crate::TransmitGate::default().voice_frame(
            crate::frame_db(&frame),
            -42,
            crate::Instant::now()
        ));
    }

    #[test]
    fn lock_leave_and_stop_revoke_capture_but_channel_switch_continues() {
        // Switching voice channels keeps in_voice=true, so sharing continues uninterrupted.
        let (mut mix, pipe) = start();
        mix.poll(true, true);
        assert!(!pipe.stopped() && mix.status.ready);

        // Locking desktop or leaving voice stops capture.
        for (in_voice, desktop) in [(true, false), (false, true)] {
            let (mut mix, pipe) = start();
            mix.poll(in_voice, desktop);
            assert!(pipe.stopped() && !mix.status.ready);
        }
        let (mut mix, pipe) = start();
        mix.select(None);
        assert!(pipe.stopped() && mix.status == ShareStatus::default());
    }
}
