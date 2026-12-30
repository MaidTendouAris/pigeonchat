use crate::{
    Device, EchoReference, Processor,
    sounds::{CueCommand, Sound, SoundPlayer},
};
use anyhow::{Context, Result};
use cpal::{
    ErrorKind, FromSample, I24, Sample, SampleFormat, SizedSample, StreamConfig, U24,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use pigeon_protocol::RATE;
use rtrb::{Consumer, Producer, RingBuffer};
use std::{
    f32::consts::PI,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering},
    },
    time::Instant,
};

/// Lock-free cue delivery bridge from UI/control callers directly to the active
/// output callback, decoupled from the 20 ms voice worker loop and voice flushes.
pub struct CueBus {
    overrides: Mutex<crate::SoundBank>,
    tx: Mutex<Option<Producer<CueCommand>>>,
    output_volume: Arc<AtomicU8>,
    deafened: Arc<AtomicBool>,
}

impl CueBus {
    pub fn new(output_volume: u8) -> Self {
        Self {
            tx: Mutex::new(None),
            overrides: Default::default(),
            output_volume: Arc::new(AtomicU8::new(output_volume)),
            deafened: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn set_bank(&self, sounds: crate::SoundBank) {
        *self.overrides.lock().expect("sound bank") = sounds;
    }

    pub fn has_override(&self, sound: Sound) -> bool {
        self.overrides
            .lock()
            .expect("sound bank")
            .contains_key(&sound)
    }

    pub fn attach(&self, producer: Producer<CueCommand>) {
        *self.tx.lock().expect("cue bus lock") = Some(producer);
    }

    pub fn detach(&self) {
        *self.tx.lock().expect("cue bus lock") = None;
    }

    pub fn set_output_volume(&self, volume: u8) {
        self.output_volume.store(volume, Ordering::Relaxed);
    }

    pub fn set_deafened(&self, deafened: bool) {
        let was = self.deafened.swap(deafened, Ordering::Release);
        if deafened && !was {
            self.stop_events();
        }
    }

    pub fn play(&self, sound: Sound, volume: u8, preview: bool) {
        if !preview && self.deafened.load(Ordering::Acquire) {
            return;
        }
        // Resolve the cached waveform off the real-time audio callback thread.
        let samples = self
            .overrides
            .lock()
            .expect("sound bank")
            .get(&sound)
            .cloned()
            .unwrap_or_else(|| sound.samples().clone());
        let mut slot = self.tx.lock().expect("cue bus lock");
        if let Some(tx) = slot.as_mut() {
            let _ = tx.push(CueCommand::Play {
                sound,
                samples,
                volume,
                preview,
            });
        }
    }

    pub fn stop_events(&self) {
        let mut slot = self.tx.lock().expect("cue bus lock");
        if let Some(tx) = slot.as_mut() {
            let _ = tx.push(CueCommand::StopEvents);
        }
    }
}

pub struct Resampler<const N: usize = 1> {
    previous: Option<[f32; N]>,
    step: f64,
    phase: f64,
}

impl<const N: usize> Resampler<N> {
    pub fn new(input_rate: u32, output_rate: u32) -> Self {
        Self {
            previous: None,
            step: f64::from(input_rate) / f64::from(output_rate),
            phase: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.previous = None;
        self.phase = 0.0;
    }

    fn push_frame(&mut self, sample: [f32; N], mut emit: impl FnMut([f32; N])) {
        if self.step == 1.0 {
            emit(sample);
            return;
        }
        if let Some(previous) = self.previous.replace(sample) {
            while self.phase < 1.0 {
                emit(std::array::from_fn(|i| {
                    previous[i] + (sample[i] - previous[i]) * self.phase as f32
                }));
                self.phase += self.step;
            }
            self.phase -= 1.0;
        }
    }
}

impl Resampler {
    pub fn push(&mut self, sample: f32, mut emit: impl FnMut(f32)) {
        self.push_frame([sample], |[value]| emit(value));
    }
}

pub struct Capture {
    _stream: Option<cpal::Stream>,
    pub device_id: Option<String>,
    pub samples: Consumer<f32>,
    pub resampler: Resampler,
    latency_ms: Arc<AtomicU32>,
}

impl Capture {
    #[cfg(test)]
    pub(crate) fn synthetic(samples: Consumer<f32>) -> Self {
        Self {
            _stream: None,
            device_id: None,
            samples,
            resampler: Resampler::new(RATE, RATE),
            latency_ms: Default::default(),
        }
    }

    pub fn latency_ms(&self) -> u32 {
        self.latency_ms.load(Ordering::Relaxed)
    }

    pub fn clear(&mut self) {
        while self.samples.pop().is_ok() {}
        self.resampler.reset();
    }
}

pub struct Playback {
    _stream: Option<cpal::Stream>,
    pub device_id: Option<String>,
    samples: Producer<f32>,
    resampler: Resampler,
    clear: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    underruns: Arc<AtomicU64>,
    max_queued: usize,
    reference: Reference,
    #[cfg(windows)]
    system: Option<loopback::SystemMix>,
}

// Tap the mono samples actually consumed by the device, after volume, queue
// limits, resampling and underruns. The worker converts them back to 48 kHz.
pub struct Reference {
    samples: Consumer<f32>,
    resampler: Resampler,
    enabled: Arc<AtomicBool>,
    latency_ms: Arc<AtomicU32>,
}

struct RenderTap {
    samples: Producer<f32>,
    enabled: Arc<AtomicBool>,
    latency_ms: Arc<AtomicU32>,
}

impl Reference {
    fn new(rate: u32) -> (Self, RenderTap) {
        let (producer, samples) = RingBuffer::new(rate as usize * 120 / 1000);
        let enabled = Arc::new(AtomicBool::new(false));
        let latency_ms = Arc::new(AtomicU32::new(0));
        let tap = RenderTap {
            samples: producer,
            enabled: enabled.clone(),
            latency_ms: latency_ms.clone(),
        };
        (
            Self {
                samples,
                resampler: Resampler::new(rate, RATE),
                enabled,
                latency_ms,
            },
            tap,
        )
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled.load(Ordering::Relaxed) != enabled {
            while self.samples.pop().is_ok() {}
            self.resampler.reset();
            self.enabled.store(enabled, Ordering::Relaxed);
        }
    }

    pub fn drain(&mut self, mut emit: impl FnMut(f32)) -> u32 {
        while let Ok(sample) = self.samples.pop() {
            self.resampler.push(sample, &mut emit);
        }
        self.latency_ms.load(Ordering::Relaxed)
    }
}

impl Playback {
    pub fn select_reference(&mut self, enabled: bool, _now: Instant) -> EchoReference {
        #[cfg(windows)]
        if let Some(system) = &mut self.system
            && system.poll(enabled, _now)
        {
            // The endpoint mix already includes our output. Never feed both.
            self.reference.set_enabled(false);
            return EchoReference::System;
        }
        self.reference.set_enabled(enabled);
        if enabled {
            EchoReference::Playback
        } else {
            EchoReference::Inactive
        }
    }

    pub fn analyze(&mut self, processor: &mut Processor, mic_delay_ms: u32) -> u32 {
        #[cfg(windows)]
        if processor.reference() == EchoReference::System
            && let Some(system) = &mut self.system
        {
            // Both callbacks timestamp captured samples in the past. In contrast,
            // the local render tap dates samples still queued for future playback.
            let age = system.drain(|sample| processor.render(sample));
            return mic_delay_ms.saturating_sub(age);
        }
        mic_delay_ms + self.reference.drain(|sample| processor.render([sample; 2]))
    }

    pub fn clear(&mut self) {
        self.active.store(false, Ordering::Relaxed);
        self.clear.store(true, Ordering::Release);
        self.resampler.reset();
    }

    pub fn write(&mut self, pcm: &[f32], audible: bool) {
        self.active.store(audible, Ordering::Relaxed);
        let mut allowance = self
            .max_queued
            .saturating_sub(self.samples.buffer().capacity() - self.samples.slots());
        for sample in pcm {
            self.resampler.push(*sample, |value| {
                if allowance > 0 {
                    let _ = self.samples.push(value);
                    allowance -= 1;
                }
            });
        }
    }

    pub fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }
}

pub fn list(host: &cpal::Host, input: bool) -> Vec<Device> {
    let Ok(devices) = host.devices() else {
        return Vec::new();
    };
    devices
        .filter_map(|device| {
            if input {
                device.default_input_config().ok()?;
            } else {
                device.default_output_config().ok()?;
            }
            Some(Device {
                id: device.id().ok()?.to_string(),
                name: device.description().ok()?.name().into(),
            })
        })
        .collect()
}

fn choose(host: &cpal::Host, id: Option<&str>, input: bool) -> Result<cpal::Device> {
    let label = if input { "麦克风" } else { "输出设备" };
    if let Some(id) = id {
        return host
            .devices()?
            .find(|device| device.id().is_ok_and(|value| value.to_string() == id))
            .with_context(|| format!("所选{label}不可用"));
    }
    default_device(host, input).with_context(|| format!("没有系统默认{label}"))
}

fn default_device(host: &cpal::Host, input: bool) -> Option<cpal::Device> {
    if input {
        host.default_input_device()
    } else {
        host.default_output_device()
    }
}

fn default_id(host: &cpal::Host, input: bool) -> Option<String> {
    default_device(host, input)
        .and_then(|device| device.id().ok())
        .map(|id| id.to_string())
}

pub(super) struct Inventory {
    pub inputs: Vec<Device>,
    pub outputs: Vec<Device>,
    pub default_input: Option<String>,
    pub default_output: Option<String>,
}

// Endpoint enumeration touches drivers and can block for multiple audio periods.
// Own the host on the scanner thread and pass only plain data to the mixer.
pub(super) fn monitor() -> std::sync::mpsc::Receiver<Inventory> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    // Even if enumeration is unavailable, keep the open streams and recovery loop alive.
    let _ = std::thread::Builder::new()
        .name("pigeon-audio-devices".into())
        .spawn(move || {
            let host = cpal::default_host();
            loop {
                let scan = Inventory {
                    inputs: list(&host, true),
                    outputs: list(&host, false),
                    default_input: default_id(&host, true),
                    default_output: default_id(&host, false),
                };
                if tx.send(scan).is_err() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        });
    rx
}

macro_rules! with_format {
    ($format:expr, $build:ident, $($argument:expr),+ $(,)?) => {
        match $format {
            SampleFormat::I8 => $build::<i8>($($argument),+),
            SampleFormat::I16 => $build::<i16>($($argument),+),
            SampleFormat::I24 => $build::<I24>($($argument),+),
            SampleFormat::I32 => $build::<i32>($($argument),+),
            SampleFormat::I64 => $build::<i64>($($argument),+),
            SampleFormat::U8 => $build::<u8>($($argument),+),
            SampleFormat::U16 => $build::<u16>($($argument),+),
            SampleFormat::U24 => $build::<U24>($($argument),+),
            SampleFormat::U32 => $build::<u32>($($argument),+),
            SampleFormat::U64 => $build::<u64>($($argument),+),
            SampleFormat::F32 => $build::<f32>($($argument),+),
            SampleFormat::F64 => $build::<f64>($($argument),+),
            other => anyhow::bail!("暂不支持音频采样格式 {other}"),
        }
    };
}

pub type StreamFault = Arc<OnceLock<cpal::Error>>;

#[cfg(windows)]
mod loopback;

fn record_fault(fault: &StreamFault, error: cpal::Error) {
    // WASAPI reports discontinuities separately from device loss. Its capture callback
    // continues to supply samples after an Xrun, so reopening would interrupt good audio.
    if !matches!(
        error.kind(),
        ErrorKind::Xrun | ErrorKind::RealtimeDenied | ErrorKind::DeviceChanged
    ) {
        let _ = fault.set(error);
    }
}

pub fn capture(host: &cpal::Host, id: Option<&str>, fault: StreamFault) -> Result<Capture> {
    let device = choose(host, id, true)?;
    let supported = device
        .default_input_config()
        .context("无法读取麦克风格式")?;
    let config = supported.config();
    let (producer, samples) = RingBuffer::new(config.sample_rate as usize * 120 / 1000);
    let latency_ms = Arc::new(AtomicU32::new(0));
    let stream = with_format!(
        supported.sample_format(),
        input_stream,
        &device,
        config,
        producer,
        latency_ms.clone(),
        fault
    )
    .context("无法打开麦克风")?;
    stream.play().context("无法启动麦克风")?;
    Ok(Capture {
        _stream: Some(stream),
        device_id: device.id().ok().map(|id| id.to_string()),
        samples,
        resampler: Resampler::new(config.sample_rate, RATE),
        latency_ms,
    })
}

fn capture_latency_ms(info: &cpal::InputCallbackInfo) -> u32 {
    let time = info.timestamp();
    time.callback
        .saturating_duration_since(time.capture)
        .as_millis()
        .min(500) as u32
}

fn input_stream<T: SizedSample>(
    device: &cpal::Device,
    config: StreamConfig,
    mut producer: Producer<f32>,
    latency_ms: Arc<AtomicU32>,
    fault: StreamFault,
) -> Result<cpal::Stream>
where
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels);
    Ok(device.build_input_stream(
        config,
        move |data: &[T], info| {
            latency_ms.store(capture_latency_ms(info), Ordering::Relaxed);
            for frame in data.chunks_exact(channels) {
                let sample = frame
                    .iter()
                    .map(|value| f32::from_sample(*value))
                    .sum::<f32>()
                    / f32::from(config.channels);
                if producer.push(sample).is_err() {
                    break;
                }
            }
        },
        move |error| record_fault(&fault, error),
        None,
    )?)
}

struct PlaybackSignals {
    clear: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    underruns: Arc<AtomicU64>,
    tap: RenderTap,
}

struct OutputRenderer {
    cues: SoundPlayer,
    cue_commands: Consumer<CueCommand>,
    output_volume: Arc<AtomicU8>,
    deafened: Arc<AtomicBool>,
    cue_gain: f32,
    gain_step: f32,
    last_voice: f32,
    voice_fade_level: f32,
    voice_fade_left: u16,
    voice_fade_total: u16,
    voice_missing: bool,
    voice_recover_left: u16,
    voice_recover_total: u16,
}

impl OutputRenderer {
    fn new(
        sample_rate: u32,
        cue_commands: Consumer<CueCommand>,
        output_volume: Arc<AtomicU8>,
        deafened: Arc<AtomicBool>,
    ) -> Self {
        let rate = sample_rate.max(8_000);
        let initial_gain = f32::from(output_volume.load(Ordering::Relaxed)) / 100.0;
        let gain_ramp = (rate as f32 * 0.006).max(16.0);
        let voice_fade_total = ((u64::from(rate) * 4 / 1000) as u16).max(16);
        let voice_recover_total = ((u64::from(rate) * 2 / 1000) as u16).max(8);
        Self {
            cues: SoundPlayer::new(rate),
            cue_commands,
            output_volume,
            deafened,
            cue_gain: initial_gain,
            gain_step: 1.0 / gain_ramp,
            last_voice: 0.0,
            voice_fade_level: 0.0,
            voice_fade_left: 0,
            voice_fade_total,
            voice_missing: false,
            voice_recover_left: 0,
            voice_recover_total,
        }
    }

    fn begin_voice_fade(&mut self) {
        let current = self.voice_fade_tail() + self.last_voice;
        if current.abs() > 1e-5 {
            self.voice_fade_level = current;
            self.voice_fade_left = self.voice_fade_total;
        }
        self.last_voice = 0.0;
    }

    #[inline]
    fn voice_fade_tail(&self) -> f32 {
        if self.voice_fade_left == 0 {
            return 0.0;
        }
        let ratio = f32::from(self.voice_fade_left) / f32::from(self.voice_fade_total);
        self.voice_fade_level * 0.5 * (1.0 - (PI * ratio).cos())
    }

    fn render<T: SizedSample + FromSample<f32>>(
        &mut self,
        data: &mut [T],
        channels: usize,
        voice_samples: &mut Consumer<f32>,
        clear_voice: bool,
        mut tap: Option<&mut RenderTap>,
    ) -> bool {
        let deafened = self.deafened.load(Ordering::Acquire);
        if deafened {
            self.cues.stop_events();
        }
        while let Ok(command) = self.cue_commands.pop() {
            self.cues.apply(command, deafened);
        }

        if clear_voice {
            while voice_samples.pop().is_ok() {}
            self.begin_voice_fade();
            self.voice_missing = true;
            self.voice_recover_left = 0;
        }

        let target_gain = f32::from(self.output_volume.load(Ordering::Relaxed)) / 100.0;
        let mut missing = false;
        for frame in data.chunks_mut(channels) {
            let mut voice = match voice_samples.pop() {
                Ok(mut value) => {
                    if self.voice_missing {
                        self.voice_missing = false;
                        if value.abs() > 1e-4 {
                            self.voice_recover_left = self.voice_recover_total;
                        }
                    }
                    if self.voice_recover_left > 0 {
                        let progress = 1.0
                            - f32::from(self.voice_recover_left)
                                / f32::from(self.voice_recover_total);
                        value *= 0.5 * (1.0 - (PI * progress).cos());
                        self.voice_recover_left -= 1;
                    }
                    self.last_voice = value;
                    value
                }
                Err(_) => {
                    missing = true;
                    if !self.voice_missing {
                        self.begin_voice_fade();
                        self.voice_missing = true;
                    }
                    0.0
                }
            };
            if self.voice_fade_left > 0 {
                voice += self.voice_fade_tail();
                self.voice_fade_left -= 1;
            }

            let delta = target_gain - self.cue_gain;
            if delta.abs() <= self.gain_step {
                self.cue_gain = target_gain;
            } else {
                self.cue_gain += self.gain_step.copysign(delta);
            }
            let cue = self.cues.next_sample() * self.cue_gain;
            let sample = soft_limit(voice + cue);
            frame.fill(T::from_sample(sample));
            if let Some(tap) = &mut tap {
                let _ = tap.samples.push(sample);
            }
        }
        missing
    }
}

#[inline]
fn soft_limit(sample: f32) -> f32 {
    const KNEE: f32 = 0.90;
    let abs = sample.abs();
    if abs <= KNEE {
        sample
    } else {
        let over = (abs - KNEE) / (1.0 - KNEE);
        let shaped = KNEE + (1.0 - KNEE) * (over / (1.0 + over));
        shaped.copysign(sample)
    }
}

pub fn playback(
    host: &cpal::Host,
    id: Option<&str>,
    fault: StreamFault,
    cues: &CueBus,
) -> Result<Playback> {
    let device = choose(host, id, false)?;
    let supported = device
        .default_output_config()
        .context("无法读取输出设备格式")?;
    let config = supported.config();
    let (samples, consumer) = RingBuffer::new(config.sample_rate as usize * 80 / 1000);
    let (cue_tx, cue_rx) = RingBuffer::new(32);
    let clear = Arc::new(AtomicBool::new(false));
    let active = Arc::new(AtomicBool::new(false));
    let underruns = Arc::new(AtomicU64::new(0));
    let (reference, tap) = Reference::new(config.sample_rate);
    let signals = PlaybackSignals {
        tap,
        clear: clear.clone(),
        active: active.clone(),
        underruns: underruns.clone(),
    };
    let renderer = OutputRenderer::new(
        config.sample_rate,
        cue_rx,
        cues.output_volume.clone(),
        cues.deafened.clone(),
    );
    let stream = with_format!(
        supported.sample_format(),
        output_stream,
        &device,
        config,
        consumer,
        renderer,
        fault,
        signals
    )
    .context("无法打开输出设备")?;
    stream.play().context("无法启动输出设备")?;
    cues.attach(cue_tx);
    Ok(Playback {
        _stream: Some(stream),
        device_id: device.id().ok().map(|id| id.to_string()),
        samples,
        resampler: Resampler::new(RATE, config.sample_rate),
        clear,
        active,
        underruns,
        max_queued: config.sample_rate as usize * 48 / 1000,
        reference,
        #[cfg(windows)]
        system: loopback::SystemMix::new(device, supported),
    })
}

fn output_stream<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: StreamConfig,
    mut samples: Consumer<f32>,
    mut renderer: OutputRenderer,
    fault: StreamFault,
    mut signals: PlaybackSignals,
) -> Result<cpal::Stream> {
    let channels = usize::from(config.channels);
    Ok(device.build_output_stream(
        config,
        move |data: &mut [T], info| {
            let clear_voice = signals.clear.swap(false, Ordering::Acquire);
            let tapped = signals.tap.enabled.load(Ordering::Relaxed);
            if tapped {
                let time = info.timestamp();
                signals.tap.latency_ms.store(
                    time.playback
                        .saturating_duration_since(time.callback)
                        .as_millis()
                        .min(500) as u32,
                    Ordering::Relaxed,
                );
            }
            let missing = renderer.render(
                data,
                channels,
                &mut samples,
                clear_voice,
                tapped.then_some(&mut signals.tap),
            );
            if missing && signals.active.load(Ordering::Relaxed) {
                signals.underruns.fetch_add(1, Ordering::Relaxed);
            }
        },
        move |error| record_fault(&fault, error),
        None,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_switch_keeps_queued_clips_and_falls_back_per_event() {
        let bus = CueBus::new(100);
        let (tx, mut rx) = RingBuffer::new(8);
        bus.attach(tx);
        let custom: Arc<[f32]> = vec![0.25; 256].into();
        bus.set_bank([(Sound::Mention, custom.clone())].into());
        bus.play(Sound::Mention, 70, false);
        bus.play(Sound::Poke, 80, true);
        bus.set_bank(Default::default());
        bus.play(Sound::Mention, 90, true);
        for expected in [&custom, Sound::Poke.samples(), Sound::Mention.samples()] {
            let CueCommand::Play { samples, .. } = rx.pop().unwrap() else {
                panic!("missing play")
            };
            assert!(Arc::ptr_eq(expected, &samples));
        }
    }

    #[test]
    fn echo_reference_matches_played_mono_with_underruns_and_resampling() {
        let (mut input, mut queue) = RingBuffer::new(8);
        let (_cue_tx, cue_rx) = RingBuffer::new(4);
        let cues = CueBus::new(100);
        let mut renderer = OutputRenderer::new(
            RATE / 2,
            cue_rx,
            cues.output_volume.clone(),
            cues.deafened.clone(),
        );
        let (mut reference, mut tap) = Reference::new(RATE / 2);
        assert!(!tap.enabled.load(Ordering::Relaxed));
        reference.set_enabled(true);
        input.push(0.5).unwrap();
        input.push(-0.25).unwrap();
        input.push(0.0).unwrap();
        let mut stereo = [0.0; 8];
        assert!(renderer.render(&mut stereo, 2, &mut queue, false, Some(&mut tap)));
        assert_eq!(stereo, [0.5, 0.5, -0.25, -0.25, 0.0, 0.0, 0.0, 0.0]);
        let mut actual = Vec::new();
        reference.drain(|sample| actual.push(sample));
        assert_eq!(actual, [0.5, 0.125, -0.25, -0.125, 0.0, 0.0]);
        tap.samples.push(0.5).unwrap();
        reference.set_enabled(false);
        reference.set_enabled(true);
        tap.samples.push(0.0).unwrap();
        reference.drain(|_| panic!("stale audio from the old reference"));
    }

    #[test]
    fn cue_playback_is_decoupled_from_voice_clear_underruns_and_resampling() {
        let rate = 44_100u32;
        let (mut voice_tx, mut voice_rx) = RingBuffer::new(2048);
        let (cue_tx, cue_rx) = RingBuffer::new(16);
        let cues = CueBus::new(100);
        cues.attach(cue_tx);
        let mut renderer = OutputRenderer::new(
            rate,
            cue_rx,
            cues.output_volume.clone(),
            cues.deafened.clone(),
        );
        let (mut reference, mut tap) = Reference::new(rate);
        reference.set_enabled(true);

        // Push active voice samples and start a notification cue simultaneously.
        for i in 0..882 {
            voice_tx.push((i as f32 * 0.04).sin() * 0.35).unwrap();
        }
        cues.play(Sound::ChannelJoined, 100, false);

        // Render first 10 ms (441 frames): voice + head of cue play together.
        let mut block1 = vec![0.0_f32; 441 * 2];
        assert!(!renderer.render(&mut block1, 2, &mut voice_rx, false, Some(&mut tap)));
        let end_block1 = block1[block1.len() - 1];

        // Trigger a route-change voice clear RIGHT at t = 10 ms (head of cue!) while leaving
        // the voice queue empty (underrun) for the rest of the cue.
        let mut block2 = vec![0.0_f32; 441 * 2];
        assert!(renderer.render(&mut block2, 2, &mut voice_rx, true, Some(&mut tap)));

        // Seam between block1 and block2 must have no click jump despite voice clear + underrun!
        assert!(
            (block2[0] - end_block1).abs() < 0.06,
            "voice clear caused head click: {}",
            (block2[0] - end_block1).abs()
        );
        // The cue must keep playing cleanly through block2 and block3 with zero dropouts.
        let mut block3 = vec![0.0_f32; 2205 * 2];
        assert!(renderer.render(&mut block3, 2, &mut voice_rx, false, Some(&mut tap)));
        let mono_after: Vec<f32> = block2
            .as_chunks::<2>()
            .0
            .iter()
            .chain(block3.as_chunks::<2>().0.iter())
            .map(|frame| frame[0])
            .collect();
        let cue_peak = mono_after.iter().fold(0.0_f32, |acc, &v| acc.max(v.abs()));
        assert!(
            cue_peak > 0.12,
            "cue was silenced or truncated by voice clear: peak={cue_peak}"
        );
        let max_step = mono_after
            .windows(2)
            .fold(0.0_f32, |acc, p| acc.max((p[1] - p[0]).abs()));
        assert!(
            max_step < 0.06,
            "discontinuity after voice clear during cue: {max_step}"
        );

        // AEC reference tap must have received the combined output including the cue.
        let mut echoed = Vec::new();
        reference.drain(|s| echoed.push(s));
        assert!(echoed.iter().any(|s| s.abs() > 0.1));

        // Output volume change must ramp smoothly without zipper steps.
        cues.set_output_volume(30);
        let mut block4 = vec![0.0_f32; 441 * 2];
        renderer.render(&mut block4, 2, &mut voice_rx, false, None);
        let mono4: Vec<f32> = block4.as_chunks::<2>().0.iter().map(|f| f[0]).collect();
        let vol_step = mono4
            .windows(2)
            .fold(0.0_f32, |acc, p| acc.max((p[1] - p[0]).abs()));
        assert!(
            vol_step < 0.05,
            "volume ramp caused zipper step: {vol_step}"
        );

        // Deafening must smoothly stop event sounds while still allowing previews.
        cues.set_output_volume(100);
        cues.set_deafened(true);
        cues.play(Sound::ChannelLeft, 100, false);
        let mut muted_block = vec![0.0_f32; 2205 * 2];
        renderer.render(&mut muted_block, 2, &mut voice_rx, false, None);
        assert!(
            muted_block[muted_block.len() - 200..]
                .iter()
                .all(|s| s.abs() < 1e-4),
            "event cue must stay silent when deafened"
        );
        cues.play(Sound::OutputTest, 100, true);
        let mut preview_block = vec![0.0_f32; 4410 * 2];
        renderer.render(&mut preview_block, 2, &mut voice_rx, false, None);
        assert!(
            preview_block.iter().any(|s| s.abs() > 0.1),
            "preview cue must still play while deafened"
        );
    }

    #[test]
    fn stream_warnings_do_not_request_device_recovery() {
        let fault = StreamFault::default();
        for kind in [
            ErrorKind::Xrun,
            ErrorKind::RealtimeDenied,
            ErrorKind::DeviceChanged,
        ] {
            record_fault(&fault, kind.into());
        }
        assert!(fault.get().is_none());
        record_fault(&fault, ErrorKind::DeviceNotAvailable.into());
        assert_eq!(fault.get().unwrap().kind(), ErrorKind::DeviceNotAvailable);
    }
}

#[cfg(test)]
mod loopback_tests {
    use super::*;
    use crate::{
        CaptureMode, Command, FRAME_SAMPLES, Route, Status, Streams, TestPhase, VoiceOptions,
        Worker,
    };
    use std::{
        sync::{Mutex, mpsc},
        thread,
        time::{Duration, Instant},
    };

    // Drive the same worker as the desktop with in-memory device rings.
    // No real microphone, speakers, or server connection are used.
    #[test]
    fn microphone_test_streams_realtime_sidetone_and_blocks_continuous_uplink() {
        let (mut mic, input) = RingBuffer::new(FRAME_SAMPLES * 6);
        let (output, mut speaker) = RingBuffer::new(FRAME_SAMPLES * 10);
        let (tx, commands) = mpsc::channel();
        let (outgoing, mut voice) = tokio::sync::mpsc::channel(128);
        let status = Arc::new(Mutex::new(Status::default()));
        let worker = Worker {
            commands,
            incoming: None,
            shared_status: status.clone(),
            shared_route: Arc::new(Mutex::new(Arc::new(Route {
                epoch: 5,
                can_talk: true,
                outgoing: Some(outgoing),
                ..Default::default()
            }))),
            ptt: Arc::new(Mutex::new((0, false, false, 0))),
            monitor_input: Arc::new(AtomicBool::new(true)),
            cues: Arc::new(CueBus::new(50)),
            input: Some("synthetic-mic".into()),
            output: Some("synthetic-out".into()),
            options: VoiceOptions {
                mode: CaptureMode::Continuous,
                input_gain: 50,
                output_volume: 50,
                application_volume: 100,
                activation_db: -42,
                receive_agc: true,
                processing: Default::default(),
            },
        };
        let route = worker.shared_route.clone();
        tx.send(Command::TestMicrophone(true)).unwrap();
        let task = thread::spawn(move || {
            let streams = Streams {
                capture: Some(Capture {
                    _stream: None,
                    device_id: None,
                    samples: input,
                    resampler: Resampler::new(RATE, RATE),
                    latency_ms: Default::default(),
                }),
                playback: Some(Playback {
                    _stream: None,
                    device_id: None,
                    samples: output,
                    resampler: Resampler::new(RATE, RATE),
                    clear: Default::default(),
                    active: Default::default(),
                    underruns: Default::default(),
                    max_queued: FRAME_SAMPLES * 10,
                    reference: Reference::new(RATE).0,
                    #[cfg(windows)]
                    system: None,
                }),
                input_fault: Default::default(),
                output_fault: Default::default(),
                input_error: None,
                output_error: None,
                inputs: vec![],
                outputs: vec![],
            };
            worker.run_with_streams(cpal::default_host(), streams, || true);
        });
        let start = Instant::now();
        let mut positive_rendered = 0usize;
        let mut negative_rendered = 0usize;
        let mut monitoring = false;
        let mut switched_signal = false;
        // Phase 1: feed +0.4 -> expect +0.1 live locally.
        // Phase 2: switch live to -0.8 -> expect -0.2 live locally, proving real-time sidetone.
        loop {
            let current = status.lock().unwrap().clone();
            assert!(start.elapsed() < Duration::from_secs(6));
            assert!(!current.transmitting && voice.try_recv().is_err());
            assert!(current.mic_test.error.is_none());
            monitoring |= current.mic_test.phase == TestPhase::Monitoring;
            while let Ok(value) = speaker.pop() {
                if (value - 0.1f32).abs() < 1e-5 {
                    positive_rendered += 1;
                } else if (value + 0.2f32).abs() < 1e-5 {
                    negative_rendered += 1;
                } else if value != 0.0 {
                    panic!("unexpected sidetone sample {value}");
                }
            }
            if !switched_signal && positive_rendered >= FRAME_SAMPLES * 2 {
                switched_signal = true;
            }
            if switched_signal && negative_rendered >= FRAME_SAMPLES * 2 {
                break;
            }
            if mic.slots() >= FRAME_SAMPLES {
                let sample = if switched_signal { -0.8 } else { 0.4 };
                for _ in 0..FRAME_SAMPLES {
                    mic.push(sample).unwrap();
                }
            }
            thread::sleep(Duration::from_millis(12));
        }
        assert!(monitoring);

        // Stop real-time ear-return and confirm continuous uplink resumes after privacy tail.
        tx.send(Command::TestMicrophone(false)).unwrap();
        let end = Instant::now();
        while voice.try_recv().is_err() {
            assert!(end.elapsed() < Duration::from_secs(3));
            for _ in 0..FRAME_SAMPLES {
                let _ = mic.push(0.25);
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(!status.lock().unwrap().mic_test.active());
        assert_eq!(status.lock().unwrap().encoder_kbps, Some(28));
        // A live channel edit updates the encoder without reattaching the transport.
        Arc::make_mut(&mut *route.lock().unwrap()).voice_kbps = Some(48);
        let deadline = Instant::now() + Duration::from_secs(2);
        while status.lock().unwrap().encoder_kbps != Some(48) {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        drop(tx);
        task.join().unwrap();
    }
}
