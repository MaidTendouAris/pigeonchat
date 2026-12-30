mod devices;
mod mic_test;
mod sharing;
pub use mic_test::{MicTestStatus, TestPhase};
pub use sharing::{Application, ShareStatus};
mod playout;
mod processing;
mod sounds;

use anyhow::Result;
use bytes::Bytes;
use devices::{Capture, CueBus, Playback, StreamFault};
use pigeon_protocol::{FRAME_SAMPLES, RATE, Voice, WHISPER_BIT};
use playout::Mixer;
use processing::Processor;
pub use processing::{EchoReference, NoiseSuppressionLevel, ProcessingOptions};
pub use sounds::Sound;
/// Immutable mono cue overrides at the engine's 48 kHz sample rate.
/// The audio callback never opens files, parses packs, or locks the bank.
pub type SoundBank = std::collections::HashMap<Sound, std::sync::Arc<[f32]>>;
use std::{
    collections::HashSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Default)]
pub struct Route {
    pub epoch: u64,
    pub voice_kbps: Option<u16>,
    pub can_talk: bool,
    pub deafened: bool,
    pub speakers: HashSet<u64>,
    pub whisper_senders: HashSet<u64>,
    pub priority: HashSet<u64>,
    pub whisper_ready: bool,
    pub volumes: std::collections::HashMap<u64, u16>,
    pub outgoing: Option<tokio::sync::mpsc::Sender<Voice>>,
}

pub fn whisper_key(ptt: u16) -> u16 {
    if ptt == 0x78 { 0x79 } else { 0x78 }
}

impl Route {
    fn accepts(&self, packet: &Voice) -> bool {
        if self.deafened || packet.epoch != self.epoch {
            return false;
        }
        if packet.speaker & WHISPER_BIT != 0 {
            self.whisper_senders
                .contains(&(packet.speaker & !WHISPER_BIT))
        } else {
            self.speakers.contains(&packet.speaker)
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    PushToTalk,
    VoiceActivation,
    Continuous,
}

#[derive(Clone, Copy)]
pub struct VoiceOptions {
    pub mode: CaptureMode,
    pub input_gain: u16,
    pub application_volume: u8,
    pub output_volume: u8,
    pub receive_agc: bool,
    pub activation_db: i8,
    pub processing: ProcessingOptions,
}

fn configure_encoder(encoder: &mut opus::Encoder, kbps: Option<u16>) -> opus::Result<u16> {
    let rate = kbps
        .filter(|rate| pigeon_protocol::VOICE_KBPS.contains(rate))
        .unwrap_or(pigeon_protocol::DEFAULT_VOICE_KBPS);
    encoder.set_bitrate(opus::Bitrate::Bits(i32::from(rate) * 1000))?;
    encoder.set_complexity(if rate > pigeon_protocol::DEFAULT_VOICE_KBPS {
        10
    } else {
        5
    })?;
    Ok(rate)
}

#[derive(Default)]
struct TransmitGate {
    armed: bool,
    voice_until: Option<Instant>,
}

impl TransmitGate {
    fn capture(&mut self, available: bool, mode: CaptureMode, pressed: bool) -> bool {
        if !available {
            *self = Self::default();
            return false;
        }
        if mode != CaptureMode::PushToTalk {
            return true;
        }
        self.armed |= !pressed;
        self.armed && pressed
    }

    fn voice_frame(&mut self, db: i8, threshold: i8, now: Instant) -> bool {
        if db >= threshold {
            self.voice_until = Some(now + Duration::from_millis(280));
        }
        self.voice_open(now)
    }

    fn voice_open(&self, now: Instant) -> bool {
        self.voice_until.is_some_and(|until| now < until)
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub inputs: Vec<Device>,
    pub outputs: Vec<Device>,
    pub input_error: Option<String>,
    pub output_error: Option<String>,
    pub microphone_db: Option<i8>,
    pub mic_test: MicTestStatus,
    pub sharing: ShareStatus,
    #[cfg(windows)]
    pub applications: Vec<Application>,
    #[cfg(windows)]
    pub scanning: bool,
    #[cfg(windows)]
    pub scan_error: Option<String>,
    pub unprocessed_db: Option<i8>,
    pub echo_reference: EchoReference,
    pub transmitting: bool,
    pub whispering: bool,
    pub incoming_whispers: HashSet<u64>,
    pub speakers: HashSet<u64>,
    /// Target applied to the encoder, distinct from measured network usage.
    pub encoder_kbps: Option<u16>,
    pub concealed_frames: u64,
    // Open microphones can send packets throughout a silent interval.
    // Keep display activity separate from the transport and mixer controls.
    pub microphone_active: bool,
    pub audible_speakers: HashSet<u64>,
    pub output_underruns: u64,
    pub jitter_frames: usize,
}

/// The directed key always takes precedence, even with no available recipients.
/// Leave a short gap before re-enabling voice activation or an open microphone.
#[derive(Default)]
struct WhisperGate {
    key: TransmitGate,
    resume: Option<Instant>,
}

impl WhisperGate {
    fn update(&mut self, now: Instant, available: bool, down: bool) -> (bool, bool) {
        if down {
            self.resume = Some(now + Duration::from_millis(300));
        }
        let send = self.key.capture(available, CaptureMode::PushToTalk, down);
        (send, down || self.resume.is_some_and(|at| now < at))
    }
}

enum Command {
    Attach(tokio::sync::mpsc::Receiver<Voice>),
    Devices(Option<String>, Option<String>),
    Options(VoiceOptions),
    TestMicrophone(bool),
    Share(Option<Application>),
}

pub struct Audio {
    control: mpsc::Sender<Command>,
    route: Arc<Mutex<Arc<Route>>>,
    status: Arc<Mutex<Status>>,
    ptt: Arc<Mutex<(u16, bool, bool, u16)>>,
    monitor_input: Arc<AtomicBool>,
    cues: Arc<CueBus>,
}

impl Audio {
    pub fn start(
        input: Option<String>,
        output: Option<String>,
        key: u16,
        options: VoiceOptions,
    ) -> Result<Self> {
        let (control, commands) = mpsc::channel();
        let route = Arc::new(Mutex::new(Arc::new(Route::default())));
        let status = Arc::new(Mutex::new(Status::default()));
        let ptt = Arc::new(Mutex::new((key, false, false, whisper_key(key))));
        let monitor_input = Arc::new(AtomicBool::new(false));
        let cues = Arc::new(CueBus::new(options.output_volume));
        let worker = Worker {
            commands,
            incoming: None,
            shared_route: route.clone(),
            shared_status: status.clone(),
            ptt: ptt.clone(),
            monitor_input: monitor_input.clone(),
            cues: cues.clone(),
            input,
            output,
            options,
        };
        std::thread::Builder::new()
            .name("pigeon-audio".into())
            .spawn(move || worker.run())?;
        Ok(Self {
            control,
            route,
            status,
            ptt,
            monitor_input,
            cues,
        })
    }

    pub fn devices(&self, input: Option<String>, output: Option<String>) {
        let _ = self.control.send(Command::Devices(input, output));
    }

    pub fn test_microphone(&self, start: bool) {
        let _ = self.control.send(Command::TestMicrophone(start));
    }

    /// Start or stop sharing a specific application's audio. Continues across voice
    /// channel switches and stops when leaving voice, locking desktop, or closing the sharing window.
    pub fn share_application(&self, selection: Option<Application>) {
        let _ = self.control.send(Command::Share(selection));
    }

    #[cfg(windows)]
    pub fn refresh_applications(&self) {
        {
            let mut status = self.status.lock().expect("audio status lock");
            if status.scanning {
                return;
            }
            status.scanning = true;
            status.scan_error = None;
        }
        let status = self.status.clone();
        let task = std::thread::Builder::new()
            .name("pigeon-audio-sessions".into())
            .spawn(move || {
                let result = sharing::applications();
                let mut s = status.lock().expect("audio status lock");
                s.scanning = false;
                match result {
                    Ok(apps) => s.applications = apps,
                    Err(e) => {
                        s.applications.clear();
                        s.scan_error = Some(format!("无法获取播放应用，{e:#}"));
                    }
                }
            });
        if let Err(e) = task {
            let mut s = self.status.lock().expect("audio status lock");
            s.scanning = false;
            s.scan_error = Some(e.to_string());
        }
    }

    pub fn set_sound_bank(&self, sounds: SoundBank) {
        self.cues.set_bank(sounds);
    }

    pub fn is_sound_overridden(&self, sound: Sound) -> bool {
        self.cues.has_override(sound)
    }

    pub fn test_output(&self) {
        self.preview_sound(Sound::OutputTest, 100);
    }

    pub fn play_sound(&self, sound: Sound, volume: u8) {
        self.cues.play(sound, volume, false);
    }

    pub fn preview_sound(&self, sound: Sound, volume: u8) {
        self.cues.play(sound, volume, true);
    }

    pub fn stop_event_sounds(&self) {
        self.cues.stop_events();
    }

    pub fn configure(&self, options: VoiceOptions) {
        self.cues.set_output_volume(options.output_volume);
        let _ = self.control.send(Command::Options(options));
    }

    /// Enable local level comparison while the settings page is visible.
    pub fn monitor_input(&self, enabled: bool) {
        self.monitor_input.store(enabled, Ordering::Relaxed);
    }

    pub fn set_ptt(&self, key: u16, focused_key_down: bool) {
        let mut keys = self.ptt.lock().expect("PTT lock");
        *keys = (key, focused_key_down, keys.0 == key && keys.2, keys.3);
    }

    pub fn set_voice_keys(&self, ptt: u16, whisper: u16) {
        *self.ptt.lock().expect("PTT lock") = (ptt, false, false, whisper);
    }
    pub fn set_whisper(&self, down: bool) {
        self.ptt.lock().expect("PTT lock").2 = down;
    }

    pub fn route(&self, route: Route) {
        self.cues.set_deafened(route.deafened);
        *self.route.lock().expect("audio route lock") = Arc::new(route);
    }

    /// Preview while dragging. The normal route snapshot takes over on release.
    pub fn preview_member_volume(&self, voice_id: u64, volume: u16) {
        let mut route = self.route.lock().expect("audio route lock");
        Arc::make_mut(&mut route)
            .volumes
            .insert(voice_id, volume.min(300));
    }

    pub fn status(&self) -> Status {
        self.status.lock().expect("audio status lock").clone()
    }
    pub fn changed_status(&self, previous: &Status) -> Option<Status> {
        let current = self.status.lock().expect("audio status lock");
        (*current != *previous).then(|| current.clone())
    }

    pub fn attach(&self, packets: tokio::sync::mpsc::Receiver<Voice>) {
        let _ = self.control.send(Command::Attach(packets));
    }
}

struct Worker {
    commands: Receiver<Command>,
    incoming: Option<tokio::sync::mpsc::Receiver<Voice>>,
    shared_route: Arc<Mutex<Arc<Route>>>,
    shared_status: Arc<Mutex<Status>>,
    ptt: Arc<Mutex<(u16, bool, bool, u16)>>,
    monitor_input: Arc<AtomicBool>,
    cues: Arc<CueBus>,
    input: Option<String>,
    output: Option<String>,
    options: VoiceOptions,
}

impl Worker {
    fn next_command(&self, active: bool) -> Result<Command, mpsc::RecvTimeoutError> {
        const PERIOD: Duration = Duration::from_millis(4);
        if cfg!(windows) && active {
            // Windows channel timeouts can round 4 ms up to a full system tick.
            // Thread sleep uses a high resolution wait without changing system timers.
            match self.commands.try_recv() {
                Ok(command) => return Ok(command),
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err(mpsc::RecvTimeoutError::Disconnected);
                }
                Err(mpsc::TryRecvError::Empty) => std::thread::sleep(PERIOD),
            }
            self.commands.try_recv().map_err(|e| match e {
                mpsc::TryRecvError::Disconnected => mpsc::RecvTimeoutError::Disconnected,
                mpsc::TryRecvError::Empty => mpsc::RecvTimeoutError::Timeout,
            })
        } else {
            self.commands.recv_timeout(PERIOD)
        }
    }

    fn run(self) {
        let host = cpal::default_host();
        let streams = Streams::new(
            &host,
            self.input.as_deref(),
            self.output.as_deref(),
            &self.cues,
        );
        // Pre-synthesize all 13 notification waveforms off the UI and real-time audio threads.
        Sound::warm_all();
        self.run_with_streams(host, streams, desktop_unlocked);
    }

    fn run_with_streams(mut self, host: cpal::Host, mut streams: Streams, unlocked: fn() -> bool) {
        let Ok(mut encoder) =
            opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip)
        else {
            self.shared_status
                .lock()
                .expect("audio status lock")
                .input_error = Some("无法初始化 Opus 编码器".into());
            return;
        };
        let mut encoder_kbps = configure_encoder(&mut encoder, None).ok();
        let mut encoder_music = false;
        let mut pcm = Vec::with_capacity(FRAME_SAMPLES * 2);
        let mut sequence = 0u32;
        let mut last_route = Arc::new(Route::default());
        let mut whisper = WhisperGate::default();
        let mut directed = false;
        let mut incoming_whispers = std::collections::HashMap::<u64, Instant>::new();
        let mut mixer = Mixer::default();
        mixer.set_auto_gain(self.options.receive_agc);
        let mut next_playout = Instant::now();
        let mut next_publish = Instant::now();
        let mut next_desktop_check = Instant::now();
        let mut next_recovery = Instant::now();
        let mut desktop = true;
        let mut previous_keys = (0, 0);
        let mut gate = TransmitGate::default();
        let mut app_gate_until: Option<Instant> = None;
        let mut capture_enabled = false;
        let mut encoding = false;
        let mut microphone_db = None;
        let mut last_audible = None;
        let mut unprocessed_db = None;
        let mut processor: Option<Processor> = None;
        let mut check = mic_test::MicTest::default();
        let mut sharing = sharing::Sharing::default();
        let inventory = devices::monitor();

        loop {
            let mut reset_processing = false;
            let mut stop_test = false;
            let mut start_test = false;
            match self.next_command(last_route.epoch != 0 || check.status.active()) {
                Ok(Command::Attach(packets)) => {
                    self.incoming = Some(packets);
                    mixer.reset();
                    incoming_whispers.clear();
                    if let Some(output) = &mut streams.playback {
                        output.clear();
                    }
                }
                Ok(Command::TestMicrophone(start)) => {
                    start_test = start;
                    stop_test = !start;
                }
                Ok(Command::Share(selection)) => {
                    sharing.select(selection);
                    encoding = false;
                    gate.voice_until = None;
                    app_gate_until = None;
                }
                Ok(Command::Devices(input, output)) => {
                    stop_test = true;
                    reset_processing = true;
                    if self.input != input {
                        streams.reopen_input(&host, input.as_deref());
                        microphone_db = None;
                    } else if let Some(capture) = &mut streams.capture {
                        capture.clear();
                    }
                    if self.output != output {
                        streams.reopen_output(&host, output.as_deref(), &self.cues);
                        mixer.reset();
                    }
                    self.input = input;
                    self.output = output;
                    gate = TransmitGate::default();
                    whisper.key = TransmitGate::default();
                    capture_enabled = false;
                    encoding = false;
                }
                Ok(Command::Options(options)) => {
                    if self.options.processing != options.processing {
                        gate.voice_until = None;
                        reset_processing = true;
                    }
                    if self.options.mode != options.mode
                        || self.options.activation_db != options.activation_db
                    {
                        reset_processing = true;
                        gate = TransmitGate::default();
                        capture_enabled = false;
                        encoding = false;
                    }
                    if self.options.application_volume != 0 && options.application_volume == 0 {
                        encoding = false;
                        gate.voice_until = None;
                        app_gate_until = None;
                    }
                    self.cues.set_output_volume(options.output_volume);
                    mixer.set_auto_gain(options.receive_agc);
                    self.options = options;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            let now = Instant::now();
            if now >= next_desktop_check {
                desktop = unlocked();
                next_desktop_check = now + Duration::from_millis(80);
            }
            let mut input_change = false;
            let mut output_change = false;
            if let Ok(scan) = inventory.try_recv() {
                input_change = self.input.is_none()
                    && scan.default_input.is_some()
                    && streams
                        .capture
                        .as_ref()
                        .is_some_and(|capture| scan.default_input != capture.device_id);
                output_change = self.output.is_none()
                    && scan.default_output.is_some()
                    && streams
                        .playback
                        .as_ref()
                        .is_some_and(|playback| scan.default_output != playback.device_id);
                streams.inputs = scan.inputs;
                streams.outputs = scan.outputs;
            }
            if input_change || output_change || now >= next_recovery {
                next_recovery = now + Duration::from_secs(2);
                if input_change || streams.capture.is_none() || streams.input_fault.get().is_some()
                {
                    stop_test |= check.status.active();
                    let had_input = streams.capture.is_some();
                    streams.reopen_input(&host, self.input.as_deref());
                    // A failed periodic retry must not disarm PTT for a
                    // continuing application-only stream.
                    if had_input || streams.capture.is_some() {
                        reset_processing = true;
                        gate = TransmitGate::default();
                        whisper.key = TransmitGate::default();
                        capture_enabled = false;
                        encoding = false;
                        microphone_db = None;
                    }
                }
                if output_change
                    || streams.playback.is_none()
                    || streams.output_fault.get().is_some()
                {
                    stop_test |= check.status.active();
                    streams.reopen_output(&host, self.output.as_deref(), &self.cues);
                    reset_processing |=
                        self.options.processing.echo_cancellation && streams.playback.is_some();
                    mixer.reset();
                }
            }

            let route = self.shared_route.lock().expect("audio route lock").clone();
            if last_route.voice_kbps != route.voice_kbps {
                encoder_kbps = configure_encoder(&mut encoder, route.voice_kbps).ok();
            }
            if last_route.epoch != route.epoch
                || last_route.deafened != route.deafened
                || (!Arc::ptr_eq(&last_route, &route)
                    && (last_route.speakers != route.speakers
                        || last_route.whisper_senders != route.whisper_senders))
            {
                mixer.retain(
                    &route
                        .speakers
                        .union(&route.whisper_senders)
                        .copied()
                        .collect(),
                );
                incoming_whispers.retain(|id, _| route.whisper_senders.contains(id));
                if last_route.epoch != route.epoch || route.deafened {
                    last_audible = None;
                    mixer.reset();
                    incoming_whispers.clear();
                }
                if let Some(output) = &mut streams.playback {
                    output.clear();
                }
            }
            let was_ready = sharing.status.ready;
            sharing.poll(route.epoch != 0, desktop);
            if was_ready && !sharing.status.ready {
                encoding = false;
                gate.voice_until = None;
                app_gate_until = None;
            }
            let mic_ok = streams.capture.is_some() && streams.input_fault.get().is_none();
            let monitor = self.monitor_input.load(Ordering::Relaxed);
            let playback_ok = streams.playback.is_some()
                && streams.output_fault.get().is_none()
                && self.options.output_volume > 0;
            if start_test {
                check.start(now);
            }
            let interrupted = stop_test && check.status.active();
            if interrupted {
                check.cancel(now, None);
            }
            let aborted = check.check(now, desktop && monitor, mic_ok && playback_ok);
            if start_test || interrupted || aborted {
                reset_processing = true;
                if let Some(capture) = &mut streams.capture {
                    capture.clear();
                }
                if let Some(output) = &mut streams.playback {
                    output.clear();
                }
            }

            let (key, focused, whisper_focused, whisper_code) = *self.ptt.lock().expect("PTT lock");
            let route_changed = last_route.epoch != route.epoch
                || last_route.can_talk != route.can_talk
                || last_route.whisper_ready != route.whisper_ready
                || (key, whisper_code) != previous_keys;
            if route_changed {
                gate = TransmitGate::default();
                whisper.key = TransmitGate::default();
                app_gate_until = None;
            }
            last_route = route.clone();
            previous_keys = (key, whisper_code);
            let pressed = desktop && key != 0 && key_pressed(key, focused);
            let available = desktop
                && route.can_talk
                && route.epoch != 0
                && !route.deafened
                && route.outgoing.is_some()
                && !check.local_only(now);
            let app_ready = sharing.status.ready && self.options.application_volume > 0;
            let (send_direct, block_room) = whisper.update(
                now,
                available && mic_ok && route.whisper_ready,
                desktop && whisper_code != 0 && key_pressed(whisper_code, whisper_focused),
            );
            let regular = gate.capture(
                available && (mic_ok || app_ready) && !block_room,
                self.options.mode,
                pressed,
            );
            // Directed speech is always microphone-only.
            sharing.enable(regular && app_ready);
            let mode = if send_direct {
                CaptureMode::PushToTalk
            } else {
                self.options.mode
            };
            let capture_allowed = send_direct || regular;
            if capture_allowed != capture_enabled || route_changed || directed != send_direct {
                reset_processing = true;
                directed = send_direct;
                capture_enabled = capture_allowed;
                encoding = false;
                if let Some(capture) = &mut streams.capture {
                    capture.clear();
                }
            }

            // Never carry buffered microphone samples (including the filter's own
            // lookahead) from a preview, a previous channel or a whisper into a send.
            let mut effects = self.options.processing;
            effects.echo_cancellation &= !check.monitoring()
                && streams.playback.is_some()
                && streams.output_fault.get().is_none();
            let process = effects.enabled() && desktop && mic_ok && (capture_enabled || monitor);
            let reference = streams
                .playback
                .as_mut()
                .map_or(EchoReference::Inactive, |output| {
                    output.select_reference(process && effects.echo_cancellation, now)
                });
            if reset_processing
                || processor.as_ref().map(Processor::options) != process.then_some(effects)
            {
                pcm.clear();
                if let Some(capture) = &mut streams.capture {
                    capture.resampler.reset();
                }
                unprocessed_db = None;
                processor = process.then(|| Processor::new(effects, reference));
            } else if processor
                .as_ref()
                .is_some_and(|p| p.reference() != reference)
            {
                // Switching between loopback and the local tap changes the time
                // base and channel layout. Keep unsent raw mic samples intact.
                processor = Some(Processor::new(effects, reference));
            }
            let mut delay_ms = streams.capture.as_ref().map_or(0, Capture::latency_ms);
            if reference != EchoReference::Inactive
                && let (Some(output), Some(processor)) = (&mut streams.playback, &mut processor)
            {
                delay_ms = output.analyze(processor, delay_ms);
            }
            let gain = f32::from(self.options.input_gain) / 100.0;
            if let Some(capture) = &mut streams.capture {
                let mut sum = 0.0;
                let mut count = 0;
                while let Ok(sample) = capture.samples.pop() {
                    if process {
                        capture
                            .resampler
                            .push(sample.clamp(-1.0, 1.0), |value| pcm.push(value));
                        continue;
                    }
                    let sample = (sample * gain).clamp(-1.0, 1.0);
                    sum += sample * sample;
                    count += 1;
                    if capture_enabled || check.monitoring() {
                        capture.resampler.push(sample, |value| pcm.push(value));
                    }
                }
                if count > 0 {
                    microphone_db = Some(power_db(sum / count as f32));
                }
            }
            // Without an input device, pace application-only audio using the
            // existing 20 ms playout clock. Never substitute stale microphone PCM.
            if !mic_ok {
                pcm.clear();
                if regular && app_ready && now >= next_playout {
                    pcm.resize(FRAME_SAMPLES, 0.);
                }
            }
            if pcm.len() > FRAME_SAMPLES * 3 {
                pcm.drain(..pcm.len() - FRAME_SAMPLES);
            }
            let want_music = regular && app_ready;
            if want_music != encoder_music {
                let app_mode = if want_music {
                    opus::Application::Audio
                } else {
                    opus::Application::Voip
                };
                if let Ok(next_encoder) = opus::Encoder::new(RATE, opus::Channels::Mono, app_mode) {
                    encoder = next_encoder;
                    encoder_kbps = configure_encoder(&mut encoder, route.voice_kbps).ok();
                    encoder_music = want_music;
                    encoding = false;
                }
            }
            while pcm.len() >= FRAME_SAMPLES {
                let frame = &mut pcm[..FRAME_SAMPLES];
                if let Some(processor) = processor.as_mut() {
                    let (before, after) = process_mic_frame(processor, frame, gain, delay_ms);
                    unprocessed_db = Some(before);
                    microphone_db = Some(after);
                }
                if check.monitoring() {
                    check.push(frame, now);
                }
                if !capture_enabled {
                    pcm.drain(..FRAME_SAMPLES);
                    continue;
                }
                // Gate the microphone bus strictly BEFORE mixing shared application audio so
                // AEC3, noise suppression, click suppression, and mic VAD never suppress or
                // chop shared application audio (even at low share volumes).
                let mic_open = if !mic_ok {
                    false
                } else if mode != CaptureMode::VoiceActivation {
                    true
                } else {
                    let mic_db = frame_db(frame);
                    gate.voice_frame(mic_db, self.options.activation_db, now)
                };
                if !mic_open {
                    frame.fill(0.0);
                }
                let app_active = sharing.mix(frame, self.options.application_volume);
                let app_open = if app_active {
                    app_gate_until = Some(now + Duration::from_millis(350));
                    true
                } else {
                    app_gate_until.is_some_and(|until| now < until)
                };
                let transmit = (mic_ok && mic_open)
                    || (regular && app_ready && (mode != CaptureMode::VoiceActivation || app_open));
                let db = frame_db(frame);
                if transmit && (db >= self.options.activation_db.min(-46) || app_active) {
                    last_audible = Some(now);
                }
                if transmit && !encoding {
                    let _ = encoder.reset_state();
                }
                encoding = transmit;
                let mut packet = [0; 480];
                if transmit
                    && let Some(outgoing) = &route.outgoing
                    && let Ok(size) = encoder.encode_float(frame, &mut packet)
                {
                    let _ = outgoing.try_send(Voice {
                        epoch: route.epoch,
                        speaker: if directed { WHISPER_BIT } else { 0 },
                        sequence,
                        opus: Bytes::copy_from_slice(&packet[..size]),
                    });
                    sequence = sequence.wrapping_add(1);
                }
                pcm.drain(..FRAME_SAMPLES);
            }
            let transmitting = capture_enabled
                && (mode != CaptureMode::VoiceActivation
                    || (mic_ok && gate.voice_open(now))
                    || (regular && app_ready && app_gate_until.is_some_and(|until| now < until)));

            while let Some(mut packet) = self.incoming.as_mut().and_then(|rx| rx.try_recv().ok()) {
                if route.accepts(&packet) {
                    if packet.speaker & WHISPER_BIT != 0 {
                        packet.speaker &= !WHISPER_BIT;
                        incoming_whispers.insert(packet.speaker, now);
                    }
                    mixer.receive(packet, now);
                }
            }
            if now >= next_playout {
                let tick = Duration::from_millis(20);
                next_playout += tick;
                if next_playout <= now {
                    next_playout = now + tick;
                }
                let mut samples = mixer.play(now, &route.priority, |speaker| {
                    f32::from(route.volumes.get(&speaker).copied().unwrap_or(100)) / 100.0
                });
                if streams.playback.is_some() {
                    check.play(&mut samples);
                }
                let output_gain = f32::from(self.options.output_volume) / 100.0;
                samples
                    .iter_mut()
                    .for_each(|sample| *sample = (*sample * output_gain).clamp(-1.0, 1.0));
                let audible = samples.iter().any(|sample| sample.abs() > 0.0001);
                if let Some(output) = &mut streams.playback {
                    output.write(&samples, audible);
                }
            }
            if now >= next_publish
                || transmitting
                    != self
                        .shared_status
                        .lock()
                        .expect("audio status lock")
                        .transmitting
            {
                next_publish = now + Duration::from_millis(80);
                let mut status = self.shared_status.lock().expect("audio status lock");
                status.inputs.clone_from(&streams.inputs);
                status.outputs.clone_from(&streams.outputs);
                status.input_error = streams.error(true);
                status.output_error = streams.error(false);
                status.microphone_db = microphone_db;
                status.mic_test.clone_from(&check.status);
                status.sharing.clone_from(&sharing.status);
                status.unprocessed_db = unprocessed_db;
                status.echo_reference = reference;
                status.transmitting = transmitting;
                if !transmitting {
                    last_audible = None;
                }
                status.microphone_active = last_audible
                    .is_some_and(|at| now.duration_since(at) < Duration::from_millis(250));
                mixer.audible(now, &mut status.audible_speakers);
                status.whispering = directed && transmitting;
                incoming_whispers
                    .retain(|_, last| now.duration_since(*last) < Duration::from_millis(450));
                status.incoming_whispers = incoming_whispers.keys().copied().collect();
                status.speakers = mixer.talking(now);
                status.encoder_kbps = if route.epoch == 0 { None } else { encoder_kbps };
                status.concealed_frames = mixer.concealed;
                status.output_underruns = streams.playback.as_ref().map_or(0, Playback::underruns);
                status.jitter_frames = mixer.buffered_frames();
            }
        }
    }
}

fn frame_db(frame: &[f32]) -> i8 {
    power_db(frame.iter().map(|sample| sample * sample).sum::<f32>() / frame.len() as f32)
}

fn process_mic_frame(
    processor: &mut Processor,
    frame: &mut [f32],
    gain: f32,
    delay_ms: u32,
) -> (i8, i8) {
    // Compare at the same gain, but keep gain/clipping out of the adaptive filter.
    let before = power_db(
        frame
            .iter()
            .map(|sample| (sample * gain).clamp(-1.0, 1.0).powi(2))
            .sum::<f32>()
            / frame.len() as f32,
    );
    processor.capture(frame, delay_ms);
    for sample in frame.iter_mut() {
        *sample = (*sample * gain).clamp(-1.0, 1.0);
    }
    (before, frame_db(frame))
}

fn power_db(mean_square: f32) -> i8 {
    (10.0 * mean_square.max(1e-9).log10())
        .clamp(-90.0, 0.0)
        .round() as i8
}

struct Streams {
    capture: Option<Capture>,
    playback: Option<Playback>,
    input_fault: StreamFault,
    output_fault: StreamFault,
    input_error: Option<String>,
    output_error: Option<String>,
    inputs: Vec<Device>,
    outputs: Vec<Device>,
}

impl Streams {
    fn new(host: &cpal::Host, input: Option<&str>, output: Option<&str>, cues: &CueBus) -> Self {
        let input_fault = StreamFault::default();
        let output_fault = StreamFault::default();
        let (capture, input_error) = split(devices::capture(host, input, input_fault.clone()));
        let (playback, output_error) =
            split(devices::playback(host, output, output_fault.clone(), cues));
        Self {
            capture,
            playback,
            input_fault,
            output_fault,
            input_error,
            output_error,
            inputs: Vec::new(),
            outputs: Vec::new(),
        }
    }

    fn reopen_input(&mut self, host: &cpal::Host, selected: Option<&str>) {
        self.capture = None;
        self.input_fault = StreamFault::default();
        (self.capture, self.input_error) =
            split(devices::capture(host, selected, self.input_fault.clone()));
    }

    fn reopen_output(&mut self, host: &cpal::Host, selected: Option<&str>, cues: &CueBus) {
        cues.detach();
        self.playback = None;
        self.output_fault = StreamFault::default();
        (self.playback, self.output_error) = split(devices::playback(
            host,
            selected,
            self.output_fault.clone(),
            cues,
        ));
    }

    fn error(&self, input: bool) -> Option<String> {
        let (error, fault, label) = if input {
            (&self.input_error, &self.input_fault, "麦克风")
        } else {
            (&self.output_error, &self.output_fault, "输出设备")
        };
        if let Some(error) = fault.get() {
            Some(format!("{label}流中断，正在尝试恢复：{error}"))
        } else {
            error.clone()
        }
    }
}

fn split<T>(result: Result<T>) -> (Option<T>, Option<String>) {
    match result {
        Ok(value) => (Some(value), None),
        Err(error) => (None, Some(format!("{error:#}"))),
    }
}

/// Low byte is the virtual key. Higher bits require Ctrl, Shift or Alt.
/// Unmodified hold-to-talk bindings remain usable while running or crouching.
#[cfg(windows)]
pub fn shortcut_down(key: u16) -> bool {
    let down = |vk: i32| unsafe {
        windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(vk) < 0
    };
    key & 255 != 0
        && down(i32::from(key & 255))
        && [(0x100, 17), (0x200, 16), (0x400, 18)]
            .into_iter()
            .all(|(mask, vk)| key & mask == 0 || down(vk))
}
#[cfg(windows)]
fn key_pressed(key: u16, _: bool) -> bool {
    shortcut_down(key)
}

#[cfg(not(windows))]
fn key_pressed(_: u16, focused: bool) -> bool {
    focused
}

#[cfg(windows)]
fn desktop_unlocked() -> bool {
    use windows_sys::Win32::System::StationsAndDesktops::{
        CloseDesktop, DESKTOP_READOBJECTS, GetUserObjectInformationW, OpenInputDesktop, UOI_NAME,
    };
    unsafe {
        let desktop = OpenInputDesktop(0, 0, DESKTOP_READOBJECTS);
        if desktop.is_null() {
            return false;
        }
        let mut name = [0u16; 128];
        let mut needed = 0;
        let success = GetUserObjectInformationW(
            desktop,
            UOI_NAME,
            name.as_mut_ptr().cast(),
            size_of_val(&name) as u32,
            &mut needed,
        );
        CloseDesktop(desktop);
        if success == 0 {
            return false;
        }
        let end = name
            .iter()
            .position(|value| *value == 0)
            .unwrap_or(name.len());
        String::from_utf16_lossy(&name[..end]).eq_ignore_ascii_case("default")
    }
}

#[cfg(not(windows))]
fn desktop_unlocked() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_quality_can_change_without_restarting_the_stream() {
        let mut encoder =
            opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let mut decoder = opus::Decoder::new(RATE, opus::Channels::Mono).unwrap();
        let mut pcm = [0.1; FRAME_SAMPLES];
        let mut packet = [0; 480];
        for (kbps, rate, complexity) in [
            (None, 28_000, 5),
            (Some(8), 8_000, 5),
            (Some(40), 40_000, 10),
            (Some(128), 128_000, 10),
            (Some(129), 28_000, 5),
        ] {
            assert_eq!(
                i32::from(configure_encoder(&mut encoder, kbps).unwrap()) * 1000,
                rate
            );
            assert_eq!(encoder.get_bitrate().unwrap(), opus::Bitrate::Bits(rate));
            assert_eq!(encoder.get_complexity().unwrap(), complexity);
            let len = encoder.encode_float(&pcm, &mut packet).unwrap();
            assert_eq!(
                decoder
                    .decode_float(&packet[..len], &mut pcm, false)
                    .unwrap(),
                FRAME_SAMPLES
            );
        }
    }

    #[test]
    fn directed_key_never_falls_through_to_open_mic() {
        let now = Instant::now();
        let mut gate = WhisperGate::default();
        assert_eq!(gate.update(now, false, true), (false, true));
        assert_eq!(gate.update(now, true, true), (false, true));
        assert_eq!(gate.update(now, true, false), (false, true));
        assert_eq!(gate.update(now, true, true), (true, true));
        assert_eq!(gate.update(now, true, false), (false, true));
        assert_eq!(
            gate.update(now + Duration::from_millis(301), true, false),
            (false, false)
        );
        assert_ne!(whisper_key(0x78), 0x78);
    }

    #[test]
    fn off_channel_packets_require_whisper_flag_and_visible_sender() {
        let mut route = Route {
            epoch: 4,
            whisper_senders: HashSet::from([6]),
            ..Default::default()
        };
        let mut packet = Voice {
            epoch: 4,
            speaker: 6,
            sequence: 0,
            opus: Bytes::new(),
        };
        assert!(!route.accepts(&packet));
        packet.speaker |= WHISPER_BIT;
        assert!(route.accepts(&packet));
        route.deafened = true;
        assert!(!route.accepts(&packet));
        route.deafened = false;
        route.whisper_senders.clear();
        assert!(!route.accepts(&packet));
    }

    #[test]
    fn ptt_requires_release_after_route_loss() {
        let mut gate = TransmitGate::default();
        let mode = CaptureMode::PushToTalk;
        assert!(!gate.capture(true, mode, true));
        assert!(!gate.capture(true, mode, false));
        assert!(gate.capture(true, mode, true));
        assert!(!gate.capture(false, mode, true));
        assert!(!gate.capture(true, mode, true));
    }

    #[test]
    fn processing_precedes_voice_activation_and_respects_zero_gain() {
        let mut processor = Processor::new(
            ProcessingOptions {
                keyboard_suppression: true,
                ..Default::default()
            },
            EchoReference::Inactive,
        );
        let mut click = [0.0; FRAME_SAMPLES];
        click[90] = 0.5;
        let (before, after) = process_mic_frame(&mut processor, &mut click, 1.0, 0);
        let mut gate = TransmitGate::default();
        assert!(before > -42);
        assert_eq!(after, frame_db(&click));
        assert!(!gate.voice_frame(after, -42, Instant::now()));
        let mut voice = [0.15; FRAME_SAMPLES];
        assert_eq!(
            process_mic_frame(&mut processor, &mut voice, 0.0, 0),
            (-90, -90)
        );
        assert_eq!(voice, [0.0; FRAME_SAMPLES]);
    }

    #[test]
    fn voice_activation_uses_db_threshold_and_expires() {
        let mut gate = TransmitGate::default();
        let mode = CaptureMode::VoiceActivation;
        let time = Instant::now();
        assert_eq!(power_db(0.0001), -40);
        assert!(!gate.voice_frame(power_db(0.0), -60, time));
        assert!(!gate.voice_frame(-50, -42, time));
        assert!(gate.voice_frame(-40, -42, time));
        assert!(gate.voice_frame(-60, -42, time + Duration::from_millis(100)));
        assert!(!gate.voice_frame(-60, -42, time + Duration::from_millis(281)));
        assert!(!gate.capture(false, mode, false));
        assert!(!gate.voice_open(time));
    }

    #[test]
    fn app_sharing_bypasses_mic_dsp_and_voice_activation_under_system_aec() {
        // Simulate acoustic echo of the shared signal entering the mic while SystemMix AEC
        // + VeryHigh NS + Keyboard suppression + VoiceActivation (-42 dBFS) are all enabled.
        // Shared app audio at 20% volume (-48 dBFS post-scale, below -42 dBFS mic threshold)
        // must remain completely uncancelled and ungated.
        let mut processor = Processor::new(
            ProcessingOptions {
                echo_cancellation: true,
                noise: Some(NoiseSuppressionLevel::VeryHigh),
                keyboard_suppression: true,
            },
            EchoReference::System,
        );
        let mut gate = TransmitGate::default();
        let now = Instant::now();
        let app_sample = 0.02f32; // -34 dBFS raw; at 20% share volume = 0.004 (-48 dBFS < -42 dBFS)
        let mut mic_frame = [0.0; FRAME_SAMPLES];
        for (i, sample) in mic_frame.iter_mut().enumerate() {
            let tone = (std::f32::consts::TAU * 650.0 * i as f32 / RATE as f32).sin();
            processor.render([tone * 0.4, tone * 0.4]);
            *sample = tone * 0.001; // quiet acoustic bleed
        }
        let (_, mic_after) = process_mic_frame(&mut processor, &mut mic_frame, 1.0, 10);
        let mic_open = gate.voice_frame(mic_after, -42, now);
        assert!(!mic_open, "mic gate should stay closed without speech");
        mic_frame.fill(0.0);

        let (mut sharing, mut pipe) = {
            let mut s = sharing::Sharing::default();
            let (source, pipe) = sharing::Source::pair_for_test();
            s.install_for_test(source);
            pipe.ready_for_test();
            s.poll(true, true);
            s.enable(true);
            (s, pipe)
        };
        pipe.write_for_test(std::iter::repeat_n(app_sample, FRAME_SAMPLES * 2));
        let app_active = sharing.mix(&mut mic_frame, 20);
        assert!(
            app_active,
            "shared app audio must remain active even below mic VAD threshold after share scaling"
        );
        for &v in &mic_frame {
            assert!((v - app_sample * 0.2).abs() < 1e-5);
        }
    }
}
