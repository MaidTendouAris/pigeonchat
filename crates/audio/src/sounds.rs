use pigeon_protocol::RATE;
use std::{
    f32::consts::{PI, TAU},
    sync::{Arc, OnceLock},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sound {
    ServerJoined,
    ServerLeft,
    PeerServerJoined,
    PeerServerLeft,
    ChannelJoined,
    ChannelSwitched,
    ChannelLeft,
    PeerChannelJoined,
    PeerChannelLeft,
    Poke,
    Direct,
    Mention,
    ChannelMessage,
    VoiceRequest,
    Whisper,
    MicOff,
    MicOn,
    Announcement,
    OutputTest,
}

#[derive(Clone, Copy)]
struct MidiNote {
    midi: u8,
    start_ms: u16,
    length_ms: u16,
    velocity: u8,
}

#[derive(Clone, Copy)]
enum Instrument {
    ElectricPiano,
    Marimba,
    SoftChime,
    TactileSwitch,
    Kalimba,
    WaterPluck,
    Celesta,
    Vibraphone,
    CommsPing,
    BroadcastChime,
}

struct CueScore {
    instrument: Instrument,
    target_peak: f32,
    room_mix: f32,
    tail_ms: u16,
    notes: &'static [MidiNote],
}

const fn note(midi: u8, start_ms: u16, length_ms: u16, velocity: u8) -> MidiNote {
    MidiNote {
        midi,
        start_ms,
        length_ms,
        velocity,
    }
}

impl Sound {
    pub const COUNT: usize = 19;

    pub const ALL: [Self; Self::COUNT] = [
        Self::ServerJoined,
        Self::ServerLeft,
        Self::PeerServerJoined,
        Self::PeerServerLeft,
        Self::ChannelJoined,
        Self::ChannelSwitched,
        Self::ChannelLeft,
        Self::PeerChannelJoined,
        Self::PeerChannelLeft,
        Self::Poke,
        Self::Direct,
        Self::Mention,
        Self::ChannelMessage,
        Self::VoiceRequest,
        Self::Whisper,
        Self::MicOff,
        Self::MicOn,
        Self::Announcement,
        Self::OutputTest,
    ];

    pub const fn key(self) -> &'static str {
        match self {
            Self::ServerJoined => "server_joined",
            Self::ServerLeft => "server_left",
            Self::PeerServerJoined => "peer_server_joined",
            Self::PeerServerLeft => "peer_server_left",
            Self::ChannelJoined => "channel_joined",
            Self::ChannelSwitched => "channel_switched",
            Self::ChannelLeft => "channel_left",
            Self::PeerChannelJoined => "peer_channel_joined",
            Self::PeerChannelLeft => "peer_channel_left",
            Self::Poke => "poke",
            Self::Direct => "direct",
            Self::Mention => "mention",
            Self::ChannelMessage => "channel_message",
            Self::VoiceRequest => "voice_request",
            Self::Whisper => "whisper",
            Self::MicOff => "mic_off",
            Self::MicOn => "mic_on",
            Self::Announcement => "announcement",
            Self::OutputTest => "output_test",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|sound| sound.key() == key)
    }

    pub const fn index(self) -> usize {
        match self {
            Self::ServerJoined => 0,
            Self::ServerLeft => 1,
            Self::PeerServerJoined => 2,
            Self::PeerServerLeft => 3,
            Self::ChannelJoined => 4,
            Self::ChannelSwitched => 5,
            Self::ChannelLeft => 6,
            Self::PeerChannelJoined => 7,
            Self::PeerChannelLeft => 8,
            Self::Poke => 9,
            Self::Direct => 10,
            Self::Mention => 11,
            Self::ChannelMessage => 12,
            Self::VoiceRequest => 13,
            Self::Whisper => 14,
            Self::MicOff => 15,
            Self::MicOn => 16,
            Self::Announcement => 17,
            Self::OutputTest => 18,
        }
    }

    // Polyphonic MIDI arrangements tailored by VoIP event family:
    // - Server presence: warm electric piano chords (self full, peer compact)
    // - Channel navigation: snappy rosewood marimba for self, airy soft chime for peers
    // - Mic controls: tight tactile switches
    // - Social alerts: distinct kalimba, water-drop harp and celesta motifs
    // - Tactical & broadcast: vibraphone, sleek FM comms ping and tubular chime
    const fn score(self) -> CueScore {
        match self {
            Self::ServerJoined => CueScore {
                instrument: Instrument::ElectricPiano,
                target_peak: 0.192,
                room_mix: 0.15,
                tail_ms: 24,
                notes: const {
                    &[
                        note(67, 0, 310, 52),    // G4 warm anchor
                        note(72, 0, 310, 88),    // C5
                        note(76, 56, 295, 94),   // E5
                        note(79, 112, 290, 100), // G5
                        note(84, 168, 278, 92),  // C6 bloom
                    ]
                },
            },
            Self::ServerLeft => CueScore {
                instrument: Instrument::ElectricPiano,
                target_peak: 0.192,
                room_mix: 0.15,
                tail_ms: 24,
                notes: const {
                    &[
                        note(79, 0, 215, 90),   // G5
                        note(76, 0, 195, 46),   // E5
                        note(74, 74, 215, 84),  // D5
                        note(72, 150, 286, 84), // C5
                        note(67, 150, 286, 58), // G4 warm close
                    ]
                },
            },
            Self::PeerServerJoined => CueScore {
                instrument: Instrument::ElectricPiano,
                target_peak: 0.176,
                room_mix: 0.13,
                tail_ms: 22,
                notes: const {
                    &[
                        note(72, 0, 130, 78),  // C5 subtle arrival
                        note(79, 64, 195, 92), // G5 open fifth lift
                        note(76, 64, 150, 36), // E5 light warmth
                    ]
                },
            },
            Self::PeerServerLeft => CueScore {
                instrument: Instrument::ElectricPiano,
                target_peak: 0.174,
                room_mix: 0.13,
                tail_ms: 22,
                notes: const {
                    &[
                        note(79, 0, 120, 78),  // G5
                        note(72, 64, 185, 86), // C5 gentle departure
                        note(74, 0, 100, 34),  // D5 soft colour
                    ]
                },
            },
            Self::ChannelJoined => CueScore {
                instrument: Instrument::Marimba,
                target_peak: 0.202,
                room_mix: 0.10,
                tail_ms: 22,
                notes: const {
                    &[
                        note(76, 0, 150, 88),   // E5
                        note(81, 60, 200, 106), // A5
                        note(69, 60, 155, 40),  // A4 body
                    ]
                },
            },
            Self::ChannelSwitched => CueScore {
                instrument: Instrument::Marimba,
                target_peak: 0.200,
                room_mix: 0.10,
                tail_ms: 22,
                notes: const {
                    &[
                        note(76, 0, 95, 84),    // E5 quick step-off
                        note(74, 46, 95, 82),   // D5 brief dip
                        note(81, 96, 195, 104), // A5 crisp arrival
                        note(74, 96, 150, 38),  // D5 open-fifth body
                    ]
                },
            },
            Self::ChannelLeft => CueScore {
                instrument: Instrument::Marimba,
                target_peak: 0.198,
                room_mix: 0.10,
                tail_ms: 22,
                notes: const {
                    &[
                        note(76, 0, 135, 88),  // E5
                        note(71, 60, 180, 96), // B4
                    ]
                },
            },
            Self::PeerChannelJoined => CueScore {
                instrument: Instrument::SoftChime,
                target_peak: 0.184,
                room_mix: 0.13,
                tail_ms: 22,
                notes: const {
                    &[
                        note(79, 0, 120, 80),  // G5 airy entry
                        note(83, 52, 185, 96), // B5 bright major third
                    ]
                },
            },
            Self::PeerChannelLeft => CueScore {
                instrument: Instrument::SoftChime,
                target_peak: 0.180,
                room_mix: 0.13,
                tail_ms: 22,
                notes: const {
                    &[
                        note(83, 0, 115, 80),  // B5
                        note(79, 52, 175, 88), // G5 soft step down
                    ]
                },
            },
            Self::Poke => CueScore {
                instrument: Instrument::Kalimba,
                target_peak: 0.205,
                room_mix: 0.11,
                tail_ms: 22,
                notes: const {
                    &[
                        note(83, 0, 110, 94),   // B5
                        note(76, 0, 92, 38),    // E5
                        note(86, 88, 212, 108), // D6 playful upward double-tap
                        note(83, 88, 170, 48),  // B5 harmonic support
                    ]
                },
            },
            Self::Direct => CueScore {
                instrument: Instrument::WaterPluck,
                target_peak: 0.200,
                room_mix: 0.14,
                tail_ms: 24,
                notes: const {
                    &[
                        note(77, 0, 195, 86),   // F5
                        note(81, 60, 230, 46),  // A5
                        note(84, 60, 260, 102), // C6 droplet bloom
                    ]
                },
            },
            Self::Mention => CueScore {
                instrument: Instrument::Celesta,
                target_peak: 0.202,
                room_mix: 0.16,
                tail_ms: 24,
                notes: const {
                    &[
                        note(74, 0, 210, 82),    // D5
                        note(79, 52, 235, 92),   // G5
                        note(83, 104, 245, 48),  // B5
                        note(86, 104, 266, 104), // D6 crystal callout
                    ]
                },
            },
            Self::ChannelMessage => CueScore {
                instrument: Instrument::WaterPluck,
                target_peak: 0.168,
                room_mix: 0.11,
                tail_ms: 20,
                notes: const {
                    &[
                        note(74, 0, 125, 76),  // D5 gentle onset
                        note(79, 44, 175, 92), // G5 soft channel pop
                    ]
                },
            },
            Self::VoiceRequest => CueScore {
                instrument: Instrument::Vibraphone,
                target_peak: 0.198,
                room_mix: 0.15,
                tail_ms: 24,
                notes: const {
                    &[
                        note(69, 0, 155, 80),   // A4
                        note(76, 84, 235, 90),  // E5
                        note(83, 164, 250, 98), // B5 open quintal hand-raise
                        note(76, 164, 230, 40), // E5 warm resonant fifth
                    ]
                },
            },
            Self::Whisper => CueScore {
                instrument: Instrument::CommsPing,
                target_peak: 0.202,
                room_mix: 0.08,
                tail_ms: 18,
                notes: const {
                    &[
                        note(84, 0, 88, 92),   // C6
                        note(79, 46, 168, 98), // G5
                        note(72, 46, 136, 36), // C5 tactical anchor
                    ]
                },
            },
            Self::MicOff => CueScore {
                instrument: Instrument::TactileSwitch,
                target_peak: 0.195,
                room_mix: 0.04,
                tail_ms: 14,
                notes: const {
                    &[
                        note(69, 0, 80, 94),    // A4
                        note(64, 48, 124, 104), // E4 damped close
                    ]
                },
            },
            Self::MicOn => CueScore {
                instrument: Instrument::TactileSwitch,
                target_peak: 0.200,
                room_mix: 0.04,
                tail_ms: 14,
                notes: const {
                    &[
                        note(64, 0, 80, 88),    // E4
                        note(71, 48, 128, 106), // B4 crisp open
                        note(76, 54, 108, 38),  // E5 airy sparkle
                    ]
                },
            },
            Self::Announcement => CueScore {
                instrument: Instrument::BroadcastChime,
                target_peak: 0.196,
                room_mix: 0.17,
                tail_ms: 24,
                notes: const {
                    &[
                        note(67, 0, 270, 88),    // G4
                        note(72, 74, 315, 94),   // C5
                        note(60, 148, 302, 48),  // C4 stately bass
                        note(76, 148, 302, 102), // E5
                        note(79, 148, 302, 62),  // G5
                    ]
                },
            },
            Self::OutputTest => CueScore {
                instrument: Instrument::ElectricPiano,
                target_peak: 0.195,
                room_mix: 0.16,
                tail_ms: 26,
                notes: const {
                    &[
                        note(60, 0, 540, 58),   // C4
                        note(67, 0, 540, 80),   // G4
                        note(72, 95, 465, 92),  // C5
                        note(76, 190, 380, 96), // E5
                        note(79, 190, 380, 72), // G5
                    ]
                },
            },
        }
    }

    pub(crate) fn samples(self) -> &'static Arc<[f32]> {
        static CACHE: [OnceLock<Arc<[f32]>>; Sound::COUNT] =
            [const { OnceLock::new() }; Sound::COUNT];
        CACHE[self.index()].get_or_init(|| render_cue(self.score()).into())
    }

    pub(crate) fn warm_all() {
        for sound in Self::ALL {
            let _ = sound.samples();
        }
    }
}

fn midi_to_hz(midi: u8) -> f32 {
    440.0 * 2.0_f32.powf((f32::from(midi) - 69.0) / 12.0)
}

fn ms_to_samples(ms: u16) -> usize {
    (u64::from(RATE) * u64::from(ms) / 1000) as usize
}

struct Partial {
    ratio: f32,
    amp: f32,
    decay: f32,
}

struct Patch {
    partials: &'static [Partial],
    attack_ms: f32,
    detune_ratio: f32,
    detune_amp: f32,
    pitch_bend_ratio: f32,
    pitch_bend_decay: f32,
    vibrato_hz: f32,
    vibrato_depth: f32,
    fm_index: f32,
    fm_decay: f32,
    strike_amp: f32,
    strike_hz: f32,
    strike_decay: f32,
}

const fn partial(ratio: f32, amp: f32, decay: f32) -> Partial {
    Partial { ratio, amp, decay }
}

impl Instrument {
    const fn patch(self) -> Patch {
        match self {
            Self::ElectricPiano => Patch {
                partials: const {
                    &[
                        partial(1.0, 1.00, 5.2),
                        partial(2.0, 0.34, 8.5),
                        partial(3.0, 0.13, 13.5),
                        partial(4.0, 0.05, 20.0),
                        partial(7.01, 0.035, 42.0),
                    ]
                },
                attack_ms: 5.5,
                detune_ratio: 1.0016,
                detune_amp: 0.20,
                pitch_bend_ratio: 0.0,
                pitch_bend_decay: 1.0,
                vibrato_hz: 0.0,
                vibrato_depth: 0.0,
                fm_index: 0.0,
                fm_decay: 1.0,
                strike_amp: 0.020,
                strike_hz: 850.0,
                strike_decay: 240.0,
            },
            Self::Marimba => Patch {
                partials: const {
                    &[
                        partial(1.0, 1.00, 11.0),
                        partial(2.0, 0.12, 18.0),
                        partial(3.98, 0.19, 42.0),
                        partial(9.1, 0.02, 95.0),
                    ]
                },
                attack_ms: 3.8,
                detune_ratio: 1.0,
                detune_amp: 0.0,
                pitch_bend_ratio: 0.032,
                pitch_bend_decay: 260.0,
                vibrato_hz: 0.0,
                vibrato_depth: 0.0,
                fm_index: 0.0,
                fm_decay: 1.0,
                strike_amp: 0.032,
                strike_hz: 1050.0,
                strike_decay: 280.0,
            },
            Self::SoftChime => Patch {
                partials: const {
                    &[
                        partial(1.0, 1.00, 9.5),
                        partial(2.0, 0.24, 16.0),
                        partial(3.0, 0.08, 26.0),
                    ]
                },
                attack_ms: 4.5,
                detune_ratio: 1.0014,
                detune_amp: 0.14,
                pitch_bend_ratio: 0.0,
                pitch_bend_decay: 1.0,
                vibrato_hz: 0.0,
                vibrato_depth: 0.0,
                fm_index: 0.0,
                fm_decay: 1.0,
                strike_amp: 0.014,
                strike_hz: 1800.0,
                strike_decay: 320.0,
            },
            Self::TactileSwitch => Patch {
                partials: const {
                    &[
                        partial(1.0, 1.00, 18.0),
                        partial(2.0, 0.28, 28.0),
                        partial(2.98, 0.12, 48.0),
                        partial(4.42, 0.04, 85.0),
                    ]
                },
                attack_ms: 3.5,
                detune_ratio: 1.0,
                detune_amp: 0.0,
                pitch_bend_ratio: 0.055,
                pitch_bend_decay: 240.0,
                vibrato_hz: 0.0,
                vibrato_depth: 0.0,
                fm_index: 0.0,
                fm_decay: 1.0,
                strike_amp: 0.040,
                strike_hz: 1350.0,
                strike_decay: 360.0,
            },
            Self::Kalimba => Patch {
                partials: const {
                    &[
                        partial(1.0, 1.00, 10.0),
                        partial(2.0, 0.25, 16.0),
                        partial(2.92, 0.15, 29.0),
                        partial(5.40, 0.04, 54.0),
                    ]
                },
                attack_ms: 3.8,
                detune_ratio: 1.0,
                detune_amp: 0.0,
                pitch_bend_ratio: 0.018,
                pitch_bend_decay: 260.0,
                vibrato_hz: 0.0,
                vibrato_depth: 0.0,
                fm_index: 0.0,
                fm_decay: 1.0,
                strike_amp: 0.035,
                strike_hz: 2100.0,
                strike_decay: 340.0,
            },
            Self::WaterPluck => Patch {
                partials: const {
                    &[
                        partial(1.0, 1.00, 8.0),
                        partial(2.0, 0.30, 13.5),
                        partial(3.0, 0.10, 22.0),
                        partial(4.0, 0.035, 32.0),
                    ]
                },
                attack_ms: 6.0,
                detune_ratio: 1.0012,
                detune_amp: 0.15,
                pitch_bend_ratio: -0.036,
                pitch_bend_decay: 80.0,
                vibrato_hz: 0.0,
                vibrato_depth: 0.0,
                fm_index: 0.0,
                fm_decay: 1.0,
                strike_amp: 0.012,
                strike_hz: 1300.0,
                strike_decay: 260.0,
            },
            Self::Celesta => Patch {
                partials: const {
                    &[
                        partial(1.0, 1.00, 6.8),
                        partial(2.0, 0.36, 10.5),
                        partial(3.01, 0.15, 17.0),
                        partial(4.03, 0.075, 25.0),
                        partial(6.05, 0.022, 44.0),
                    ]
                },
                attack_ms: 4.5,
                detune_ratio: 1.0020,
                detune_amp: 0.16,
                pitch_bend_ratio: 0.0,
                pitch_bend_decay: 1.0,
                vibrato_hz: 0.0,
                vibrato_depth: 0.0,
                fm_index: 0.0,
                fm_decay: 1.0,
                strike_amp: 0.028,
                strike_hz: 2600.0,
                strike_decay: 380.0,
            },
            Self::Vibraphone => Patch {
                partials: const {
                    &[
                        partial(1.0, 1.00, 5.6),
                        partial(2.0, 0.19, 11.0),
                        partial(3.99, 0.19, 20.0),
                        partial(8.02, 0.022, 46.0),
                    ]
                },
                attack_ms: 6.5,
                detune_ratio: 1.0,
                detune_amp: 0.0,
                pitch_bend_ratio: 0.0,
                pitch_bend_decay: 1.0,
                vibrato_hz: 5.5,
                vibrato_depth: 0.07,
                fm_index: 0.0,
                fm_decay: 1.0,
                strike_amp: 0.022,
                strike_hz: 950.0,
                strike_decay: 220.0,
            },
            Self::CommsPing => Patch {
                partials: const {
                    &[
                        partial(1.0, 1.00, 14.0),
                        partial(2.0, 0.22, 22.0),
                        partial(4.0, 0.045, 52.0),
                    ]
                },
                attack_ms: 4.0,
                detune_ratio: 1.0,
                detune_amp: 0.0,
                pitch_bend_ratio: 0.012,
                pitch_bend_decay: 320.0,
                vibrato_hz: 0.0,
                vibrato_depth: 0.0,
                fm_index: 0.36,
                fm_decay: 32.0,
                strike_amp: 0.018,
                strike_hz: 2100.0,
                strike_decay: 420.0,
            },
            Self::BroadcastChime => Patch {
                partials: const {
                    &[
                        partial(1.0, 1.00, 5.0),
                        partial(2.0, 0.40, 7.8),
                        partial(2.76, 0.11, 18.0),
                        partial(3.0, 0.18, 11.5),
                        partial(4.0, 0.08, 18.5),
                        partial(5.40, 0.03, 34.0),
                    ]
                },
                attack_ms: 6.0,
                detune_ratio: 1.0015,
                detune_amp: 0.20,
                pitch_bend_ratio: 0.0,
                pitch_bend_decay: 1.0,
                vibrato_hz: 0.0,
                vibrato_depth: 0.0,
                fm_index: 0.0,
                fm_decay: 1.0,
                strike_amp: 0.022,
                strike_hz: 1500.0,
                strike_decay: 260.0,
            },
        }
    }
}

fn render_cue(score: CueScore) -> Vec<f32> {
    let end_ms = score
        .notes
        .iter()
        .map(|n| n.start_ms + n.length_ms)
        .max()
        .unwrap_or(0);
    let total_samples = ms_to_samples(end_ms + score.tail_ms).max(1);
    let mut buffer = vec![0.0_f32; total_samples];
    let patch = score.instrument.patch();

    for (voice_index, midi_note) in score.notes.iter().enumerate() {
        render_voice(&mut buffer, *midi_note, &patch, voice_index as u32);
    }

    if score.room_mix > 0.0 {
        apply_studio_air(&mut buffer, score.room_mix);
    }
    remove_dc(&mut buffer);

    // Pure linear headroom with smooth raised-cosine boundaries (no pre-norm saturation).
    let head_samples = ms_to_samples(5).min(buffer.len() / 4);
    for (index, sample) in buffer.iter_mut().take(head_samples).enumerate() {
        let progress = index as f32 / head_samples as f32;
        let window = 0.5 * (1.0 - (PI * progress).cos());
        *sample *= window;
    }
    let fade_samples = ms_to_samples(20).min(buffer.len() / 3);
    let fade_start = buffer.len() - fade_samples;
    for index in 0..fade_samples {
        let progress = (index + 1) as f32 / fade_samples as f32;
        let window = 0.5 * (1.0 + (PI * progress).cos());
        buffer[fade_start + index] *= window;
    }
    buffer[0] = 0.0;
    if let Some(last) = buffer.last_mut() {
        *last = 0.0;
    }

    let peak = buffer
        .iter()
        .fold(0.0_f32, |acc, &value| acc.max(value.abs()));
    if peak > 1e-6 {
        let scale = score.target_peak / peak;
        for sample in &mut buffer {
            *sample *= scale;
        }
    }
    buffer
}

fn render_voice(buffer: &mut [f32], midi_note: MidiNote, patch: &Patch, seed_index: u32) {
    let sr = RATE as f32;
    let start = ms_to_samples(midi_note.start_ms);
    let duration = ms_to_samples(midi_note.length_ms);
    if duration == 0 || start >= buffer.len() {
        return;
    }
    let count = duration.min(buffer.len() - start);
    let base_freq = midi_to_hz(midi_note.midi);
    let velocity = (f32::from(midi_note.velocity) / 127.0).clamp(0.05, 1.0);
    let amp = velocity.powf(1.35);
    let brightness = 0.55 + 0.50 * velocity;
    let attack_samples = (sr * patch.attack_ms / 1000.0).max(1.0);
    let release_samples = (sr * 0.036).min(count as f32 * 0.45).max(1.0);

    // True 2-pole, 2-zero bandpass filter (exact 0 gain at DC and Nyquist, bounded peak).
    let mut rng = 0x9E37_79B9_u32
        ^ (u32::from(midi_note.midi) << 16)
        ^ (u32::from(midi_note.start_ms) << 4)
        ^ seed_index.wrapping_mul(0x85EB_CA6B);
    let omega = TAU * patch.strike_hz.min(sr * 0.35) / sr;
    let r = 0.82_f32;
    let a1 = -2.0 * r * omega.cos();
    let a2 = r * r;
    let bp_gain = (1.0 - r) * 0.5;
    let mut x1 = 0.0_f32;
    let mut x2 = 0.0_f32;
    let mut y1 = 0.0_f32;
    let mut y2 = 0.0_f32;
    let mut phase = 0.0_f32;

    for pos in 0..count {
        let t = pos as f32 / sr;
        let attack = if (pos as f32) < attack_samples {
            0.5 * (1.0 - (PI * pos as f32 / attack_samples).cos())
        } else {
            1.0
        };
        let remaining = (count - 1 - pos) as f32;
        let release = if remaining < release_samples {
            0.5 * (1.0 - (PI * remaining / release_samples).cos())
        } else {
            1.0
        };

        let bend = if patch.pitch_bend_ratio != 0.0 {
            1.0 + patch.pitch_bend_ratio * (-t * patch.pitch_bend_decay).exp()
        } else {
            1.0
        };
        let freq = base_freq * bend;
        let mut tone = 0.0_f32;

        if patch.fm_index > 0.0 {
            let mod_env = patch.fm_index * velocity * (-t * patch.fm_decay).exp();
            let fundamental_decay = (-t * patch.partials[0].decay).exp();
            tone += (phase + mod_env * (phase * 2.0).sin()).sin() * fundamental_decay;
            for (idx, p) in patch.partials[1..].iter().enumerate() {
                if freq * p.ratio < sr * 0.45 {
                    let spread = (idx as f32 + 1.0) * 0.65;
                    tone += (phase * p.ratio + spread).sin()
                        * p.amp
                        * brightness
                        * (-t * p.decay).exp();
                }
            }
        } else {
            for (idx, p) in patch.partials.iter().enumerate() {
                if freq * p.ratio >= sr * 0.45 {
                    continue;
                }
                let partial_amp = if idx == 0 { p.amp } else { p.amp * brightness };
                let spread = if idx >= 2 { idx as f32 * 0.7 } else { 0.0 };
                tone += (phase * p.ratio + spread).sin() * partial_amp * (-t * p.decay).exp();
            }
            if patch.detune_amp > 0.0 {
                let d_decay = (-t * (patch.partials[0].decay * 1.08)).exp();
                tone += (phase * patch.detune_ratio + 0.4).sin() * patch.detune_amp * d_decay;
            }
        }

        if patch.vibrato_depth > 0.0 {
            tone *= 1.0 - patch.vibrato_depth * (TAU * patch.vibrato_hz * t).sin();
        }

        // Zero-DC bandpass mallet/pluck strike transient shaped by the smooth attack envelope.
        let strike = if patch.strike_amp > 0.0 && t < 0.025 {
            rng ^= rng << 13;
            rng ^= rng >> 17;
            rng ^= rng << 5;
            let white = (rng as f32 / u32::MAX as f32) * 2.0 - 1.0;
            let y0 = bp_gain * (white - x2) - a1 * y1 - a2 * y2;
            x2 = x1;
            x1 = white;
            y2 = y1;
            y1 = y0;
            y0 * patch.strike_amp * brightness * (-t * patch.strike_decay).exp()
        } else {
            0.0
        };

        buffer[start + pos] += (tone + strike) * amp * attack * release;
        phase += TAU * freq / sr;
    }
}

fn apply_studio_air(buffer: &mut [f32], mix: f32) {
    let len = buffer.len();
    // Low-pass filtered source for warm, non-metallic early reflections.
    let mut lp = vec![0.0_f32; len];
    let mut state = 0.0_f32;
    let alpha = 0.34_f32;
    for (dst, &src) in lp.iter_mut().zip(buffer.iter()) {
        state += alpha * (src - state);
        *dst = state;
    }

    const TAPS: [(usize, f32); 3] = [(538, 0.52), (946, -0.36), (1502, 0.22)];
    let mut wet = vec![0.0_f32; len];
    for (i, out) in wet.iter_mut().enumerate() {
        let mut sum = 0.0_f32;
        for (delay, gain) in TAPS {
            if i >= delay {
                sum += lp[i - delay] * gain;
            }
        }
        *out = sum;
    }

    // Short Schroeder allpass diffuser (~5.3 ms) smears taps into cohesive air.
    const AP_DELAY: usize = 254;
    const AP_GAIN: f32 = 0.45;
    let mut ap_in = [0.0_f32; AP_DELAY];
    let mut ap_out = [0.0_f32; AP_DELAY];
    let mut cursor = 0;
    for (dry, w) in buffer.iter_mut().zip(wet) {
        let delayed_in = ap_in[cursor];
        let delayed_out = ap_out[cursor];
        let diffused = -AP_GAIN * w + delayed_in + AP_GAIN * delayed_out;
        ap_in[cursor] = w;
        ap_out[cursor] = diffused;
        cursor = (cursor + 1) % AP_DELAY;
        *dry += diffused * mix;
    }
}

fn remove_dc(buffer: &mut [f32]) {
    let mut prev_in = 0.0_f32;
    let mut prev_out = 0.0_f32;
    for sample in buffer.iter_mut() {
        let current = *sample;
        let filtered = current - prev_in + 0.995 * prev_out;
        prev_in = current;
        prev_out = filtered;
        *sample = filtered;
    }
}

pub(crate) enum CueCommand {
    Play {
        sound: Sound,
        samples: Arc<[f32]>,
        volume: u8,
        preview: bool,
    },
    StopEvents,
}

struct Clip {
    sound: Sound,
    samples: Arc<[f32]>,
    volume: f32,
    preview: bool,
    phase: f64,
    step: f64,
}

impl Clip {
    fn sample(&mut self) -> Option<f32> {
        let len = self.samples.len();
        if self.step == 1.0 {
            let index = self.phase as usize;
            let &value = self.samples.get(index)?;
            self.phase += 1.0;
            return Some(value * self.volume);
        }
        let idx = self.phase.floor() as usize;
        if idx >= len {
            return None;
        }
        let frac = (self.phase - idx as f64) as f32;
        let at = |offset: isize| -> f32 {
            let pos = idx as isize + offset;
            if pos >= 0 && (pos as usize) < len {
                self.samples[pos as usize]
            } else {
                0.0
            }
        };
        let value = catmull_rom(at(-1), at(0), at(1), at(2), frac);
        self.phase += self.step;
        Some(value * self.volume)
    }
}

#[inline]
fn catmull_rom(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * y1)
        + (-y0 + y2) * t
        + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t2
        + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t3)
}

const MAX_CLIPS: usize = 6;

pub(crate) struct SoundPlayer {
    clips: [Option<Clip>; MAX_CLIPS],
    len: usize,
    step: f64,
    fade_samples: u16,
    last_output: f32,
    fade_level: f32,
    fade_left: u16,
}

impl Default for SoundPlayer {
    fn default() -> Self {
        Self::new(RATE)
    }
}

impl SoundPlayer {
    pub(crate) fn new(output_rate: u32) -> Self {
        let rate = output_rate.max(8_000);
        let fade_samples = ((u64::from(rate) * 6 / 1000) as u16).max(16);
        Self {
            clips: [const { None }; MAX_CLIPS],
            len: 0,
            step: f64::from(RATE) / f64::from(rate),
            fade_samples,
            last_output: 0.0,
            fade_level: 0.0,
            fade_left: 0,
        }
    }

    fn begin_interrupt_fade(&mut self) {
        if self.last_output.abs() > 1e-5 {
            self.fade_level = self.last_output;
            self.fade_left = self.fade_samples;
        }
    }

    fn clear_clips(&mut self) {
        self.clips = [const { None }; MAX_CLIPS];
        self.len = 0;
    }

    fn pop_front(&mut self) {
        if self.len == 0 {
            return;
        }
        for i in 1..self.len {
            self.clips[i - 1] = self.clips[i].take();
        }
        self.len -= 1;
        self.clips[self.len] = None;
    }

    fn remove_at(&mut self, index: usize) {
        if index >= self.len {
            return;
        }
        for i in (index + 1)..self.len {
            self.clips[i - 1] = self.clips[i].take();
        }
        self.len -= 1;
        self.clips[self.len] = None;
    }

    fn push_back(&mut self, clip: Clip) {
        if self.len < MAX_CLIPS {
            self.clips[self.len] = Some(clip);
            self.len += 1;
        }
    }

    pub(crate) fn apply(&mut self, command: CueCommand, deafened: bool) {
        match command {
            CueCommand::Play {
                sound,
                samples,
                volume,
                preview,
            } => {
                if !preview && deafened {
                    return;
                }
                self.play_samples(sound, samples, volume, preview);
            }
            CueCommand::StopEvents => self.stop_events(),
        }
    }

    #[cfg(test)]
    pub fn play(&mut self, sound: Sound, volume: u8, preview: bool) {
        self.play_samples(sound, sound.samples().clone(), volume, preview);
    }

    pub(crate) fn play_samples(
        &mut self,
        sound: Sound,
        samples: Arc<[f32]>,
        volume: u8,
        preview: bool,
    ) {
        if preview {
            if self.len > 0 {
                self.begin_interrupt_fade();
            }
            self.clear_clips();
        } else if self.len > 0
            && self.clips[self.len - 1]
                .as_ref()
                .is_some_and(|last| last.sound == sound)
        {
            return;
        }
        if self.len >= MAX_CLIPS {
            self.remove_at(1);
        }
        self.push_back(Clip {
            sound,
            samples,
            volume: f32::from(volume.min(100)) / 100.0,
            preview,
            phase: 0.0,
            step: self.step,
        });
    }

    pub(crate) fn stop_events(&mut self) {
        if self.len == 0 {
            return;
        }
        if self.clips[0].as_ref().is_some_and(|clip| !clip.preview) {
            self.begin_interrupt_fade();
        }
        let mut write = 0;
        for read in 0..self.len {
            if let Some(clip) = self.clips[read].take()
                && clip.preview
            {
                self.clips[write] = Some(clip);
                write += 1;
            }
        }
        for slot in &mut self.clips[write..self.len] {
            *slot = None;
        }
        self.len = write;
    }

    #[inline]
    pub(crate) fn next_sample(&mut self) -> f32 {
        let mut out = 0.0_f32;
        if self.fade_left > 0 {
            let ratio = f32::from(self.fade_left) / f32::from(self.fade_samples);
            let window = 0.5 * (1.0 - (PI * ratio).cos());
            out += self.fade_level * window;
            self.fade_left -= 1;
        }
        let clip_value = loop {
            let Some(clip) = self.clips[0].as_mut() else {
                break 0.0;
            };
            if let Some(value) = clip.sample() {
                break value;
            }
            self.pop_front();
        };
        let total = out + clip_value;
        self.last_output = total;
        total
    }

    #[cfg(test)]
    pub fn mix(&mut self, buffer: &mut [f32]) {
        for sample in buffer {
            *sample += self.next_sample();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVENT_SOUNDS: [Sound; 18] = [
        Sound::ServerJoined,
        Sound::ServerLeft,
        Sound::PeerServerJoined,
        Sound::PeerServerLeft,
        Sound::ChannelJoined,
        Sound::ChannelSwitched,
        Sound::ChannelLeft,
        Sound::PeerChannelJoined,
        Sound::PeerChannelLeft,
        Sound::Poke,
        Sound::Direct,
        Sound::Mention,
        Sound::ChannelMessage,
        Sound::VoiceRequest,
        Sound::Whisper,
        Sound::MicOff,
        Sound::MicOn,
        Sound::Announcement,
    ];

    const ALL_SOUNDS: [(Sound, &str); Sound::COUNT] = [
        (Sound::ServerJoined, "01-server-joined"),
        (Sound::ServerLeft, "02-server-left"),
        (Sound::PeerServerJoined, "03-peer-server-joined"),
        (Sound::PeerServerLeft, "04-peer-server-left"),
        (Sound::ChannelJoined, "05-channel-joined"),
        (Sound::ChannelSwitched, "06-channel-switched"),
        (Sound::ChannelLeft, "07-channel-left"),
        (Sound::PeerChannelJoined, "08-peer-channel-joined"),
        (Sound::PeerChannelLeft, "09-peer-channel-left"),
        (Sound::Poke, "10-poke"),
        (Sound::Direct, "11-direct"),
        (Sound::Mention, "12-mention"),
        (Sound::ChannelMessage, "13-channel-message"),
        (Sound::VoiceRequest, "14-voice-request"),
        (Sound::Whisper, "15-whisper"),
        (Sound::MicOff, "16-mic-off"),
        (Sound::MicOn, "17-mic-on"),
        (Sound::Announcement, "18-announcement"),
        (Sound::OutputTest, "19-output-test"),
    ];

    impl Instrument {
        const fn gm_program(self) -> u8 {
            match self {
                Self::ElectricPiano => 4,
                Self::Marimba => 12,
                Self::SoftChime => 9,
                Self::TactileSwitch => 115,
                Self::Kalimba => 108,
                Self::WaterPluck => 46,
                Self::Celesta => 8,
                Self::Vibraphone => 11,
                Self::CommsPing => 98,
                Self::BroadcastChime => 14,
            }
        }
    }

    #[test]
    fn sound_keys_and_indices_are_bijective() {
        let mut keys = std::collections::HashSet::new();
        for (idx, sound) in Sound::ALL.into_iter().enumerate() {
            assert_eq!(sound.index(), idx);
            assert!(keys.insert(sound.key()));
            assert_eq!(Sound::from_key(sound.key()), Some(sound));
        }
        assert_eq!(Sound::from_key("unknown"), None);
    }

    #[test]
    fn event_cues_are_distinct_and_end_in_silence() {
        let rendered = EVENT_SOUNDS.map(|sound| {
            let mut player = SoundPlayer::default();
            player.play(sound, 100, false);
            let mut samples = vec![0.0; RATE as usize / 2];
            player.mix(&mut samples);
            assert!(samples.iter().any(|value| value.abs() > 0.1));
            assert!(
                samples
                    .iter()
                    .all(|value| value.is_finite() && value.abs() <= 0.23)
            );
            assert_eq!(samples[0], 0.0);
            assert_eq!(*samples.last().unwrap(), 0.0);
            samples
        });
        for (index, samples) in rendered.iter().enumerate() {
            assert!(rendered[..index].iter().all(|previous| previous != samples));
        }
    }

    #[test]
    fn output_test_is_clean_balanced_and_ends_in_silence() {
        let mut player = SoundPlayer::default();
        player.play(Sound::OutputTest, 100, true);
        let mut samples = vec![0.0; RATE as usize];
        player.mix(&mut samples);
        let peak = samples
            .iter()
            .fold(0.0_f32, |acc, &value| acc.max(value.abs()));
        assert!(peak > 0.15 && peak <= 0.23);
        assert!(samples.iter().all(|value| value.is_finite()));
        assert_eq!(samples[0], 0.0);
        assert_eq!(*samples.last().unwrap(), 0.0);
    }

    #[test]
    fn cues_have_negligible_dc_offset_and_smooth_transitions() {
        for (sound, name) in ALL_SOUNDS {
            let samples = sound.samples();
            let mean = samples.iter().sum::<f32>() / samples.len() as f32;
            assert!(mean.abs() < 1e-3, "{name} has excessive DC offset: {mean}");
            let max_step = samples
                .windows(2)
                .fold(0.0_f32, |acc, pair| acc.max((pair[1] - pair[0]).abs()));
            assert!(
                max_step < 0.08,
                "{name} has click-like discontinuity: {max_step}"
            );
            let head_1ms = samples[..48]
                .iter()
                .fold(0.0_f32, |acc, &value| acc.max(value.abs()));
            assert!(
                head_1ms < 0.03,
                "{name} has harsh head transient in first 1ms: {head_1ms}"
            );
        }
    }

    #[test]
    fn interrupting_preview_fades_smoothly_without_click() {
        let mut player = SoundPlayer::default();
        player.play(Sound::Announcement, 100, true);
        let mut first = vec![0.0; 1200];
        player.mix(&mut first);
        let last_before = *first.last().unwrap();
        player.play(Sound::Poke, 100, true);
        let mut second = vec![0.0; 480];
        player.mix(&mut second);
        let seam_step = (second[0] - last_before).abs();
        assert!(
            seam_step < 0.05,
            "preview interruption produced click step: {seam_step}"
        );
    }

    #[test]
    fn notification_queue_is_bounded_and_preview_survives_event_mute() {
        let mut player = SoundPlayer::default();
        for _ in 0..20 {
            player.play(Sound::ChannelJoined, 70, false);
            player.play(Sound::ChannelLeft, 70, false);
        }
        assert_eq!(player.len, 6);
        player.stop_events();
        assert_eq!(player.len, 0);
        player.play(Sound::Poke, 65, true);
        player.play(Sound::ServerJoined, 65, false);
        player.stop_events();
        assert_eq!(player.len, 1);
        assert!(player.clips[0].as_ref().unwrap().preview);
    }

    #[test]
    fn resampling_to_44100_and_96000_preserves_smooth_head_and_tail() {
        for rate in [44_100u32, 96_000] {
            for (sound, name) in ALL_SOUNDS {
                let mut player = SoundPlayer::new(rate);
                player.play(sound, 100, true);
                let mut out = vec![0.0_f32; rate as usize];
                player.mix(&mut out);
                let peak = out.iter().fold(0.0_f32, |acc, &v| acc.max(v.abs()));
                assert!(peak > 0.14 && peak <= 0.24, "{name}@{rate} bad peak {peak}");
                assert_eq!(out[0], 0.0, "{name}@{rate} non-zero start");
                assert_eq!(*out.last().unwrap(), 0.0, "{name}@{rate} non-zero end");
                let max_step = out
                    .windows(2)
                    .fold(0.0_f32, |acc, pair| acc.max((pair[1] - pair[0]).abs()));
                assert!(
                    max_step < 0.08,
                    "{name}@{rate} click discontinuity: {max_step}"
                );
            }
        }
    }

    #[test]
    fn rapid_preview_spam_never_discontinues_waveform() {
        let mut player = SoundPlayer::new(44_100);
        let mut prev = 0.0_f32;
        for sound in [
            Sound::Announcement,
            Sound::Poke,
            Sound::ChannelJoined,
            Sound::OutputTest,
            Sound::MicOn,
        ] {
            player.play(sound, 100, true);
            let mut chunk = vec![0.0_f32; 180]; // ~4 ms — interrupts mid-fade and mid-head
            player.mix(&mut chunk);
            assert!(
                (chunk[0] - prev).abs() < 0.045,
                "seam click interrupting into {sound:?}: {}",
                (chunk[0] - prev).abs()
            );
            for pair in chunk.windows(2) {
                assert!(
                    (pair[1] - pair[0]).abs() < 0.045,
                    "internal click in {sound:?}: {}",
                    (pair[1] - pair[0]).abs()
                );
            }
            prev = *chunk.last().unwrap();
        }
    }

    fn write_vlq(out: &mut Vec<u8>, mut value: u32) {
        let mut bytes = [0u8; 5];
        let mut count = 0;
        bytes[count] = (value & 0x7F) as u8;
        count += 1;
        value >>= 7;
        while value > 0 {
            bytes[count] = ((value & 0x7F) as u8) | 0x80;
            count += 1;
            value >>= 7;
        }
        for i in (0..count).rev() {
            out.push(bytes[i]);
        }
    }

    fn encode_midi(score: CueScore) -> Vec<u8> {
        // 120 BPM with 500 ticks/quarter => 1 tick = 1 millisecond exactly.
        let mut events: Vec<(u32, u8, u8, u8)> = Vec::new();
        for n in score.notes {
            events.push((u32::from(n.start_ms), 0x90, n.midi, n.velocity));
            events.push((u32::from(n.start_ms + n.length_ms), 0x80, n.midi, 0));
        }
        events.sort_by_key(|&(tick, status, midi, _)| (tick, status, midi));

        let mut track = Vec::new();
        // Tempo meta-event: 500_000 us/quarter = 120 BPM.
        track.extend_from_slice(&[0x00, 0xFF, 0x51, 0x03, 0x07, 0xA1, 0x20]);
        // General MIDI Program Change on channel 0.
        track.extend_from_slice(&[0x00, 0xC0, score.instrument.gm_program()]);

        let mut last_tick = 0u32;
        for (tick, status, data1, data2) in events {
            write_vlq(&mut track, tick - last_tick);
            last_tick = tick;
            track.extend_from_slice(&[status, data1, data2]);
        }
        // End of track.
        track.extend_from_slice(&[0x00, 0xFF, 0x2F, 0x00]);

        let mut smf = Vec::with_capacity(22 + track.len());
        smf.extend_from_slice(b"MThd");
        smf.extend_from_slice(&6u32.to_be_bytes());
        smf.extend_from_slice(&0u16.to_be_bytes()); // Format 0
        smf.extend_from_slice(&1u16.to_be_bytes()); // 1 track
        smf.extend_from_slice(&500u16.to_be_bytes()); // 500 ticks/quarter
        smf.extend_from_slice(b"MTrk");
        smf.extend_from_slice(&(track.len() as u32).to_be_bytes());
        smf.extend_from_slice(&track);
        smf
    }

    fn write_wav(path: &std::path::Path, samples: &[f32], gain: f32) {
        let data_bytes = (samples.len() * 2) as u32;
        let mut wav = Vec::with_capacity(44 + data_bytes as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // Mono
        wav.extend_from_slice(&RATE.to_le_bytes());
        wav.extend_from_slice(&(RATE * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        for &s in samples {
            let clamped = (s * gain).clamp(-1.0, 1.0);
            let pcm = (clamped * 32767.0).round() as i16;
            wav.extend_from_slice(&pcm.to_le_bytes());
        }
        std::fs::write(path, wav).expect("write wav");
    }

    #[test]
    #[ignore = "exports MIDI scores and audition WAVs into .test-artifacts/sounds"]
    fn export_midi_and_audition_wavs() {
        let root =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.test-artifacts/sounds");
        let midi_dir = root.join("midi");
        let wav_dir = root.join("cues");
        std::fs::create_dir_all(&midi_dir).expect("create midi dir");
        std::fs::create_dir_all(&wav_dir).expect("create wav dir");

        let gap = vec![0.0_f32; (RATE as usize) * 45 / 100];
        let mut all_12 = Vec::new();
        let mut all_13 = Vec::new();

        for (sound, name) in ALL_SOUNDS {
            let smf = encode_midi(sound.score());
            std::fs::write(midi_dir.join(format!("{name}.mid")), smf).expect("write midi");

            let samples = sound.samples();
            write_wav(&wav_dir.join(format!("{name}.wav")), samples, 3.2);
            all_13.extend_from_slice(samples);
            all_13.extend_from_slice(&gap);
            if sound != Sound::OutputTest {
                all_12.extend_from_slice(samples);
                all_12.extend_from_slice(&gap);
            }
        }
        write_wav(&root.join("PigeonChat-cues.wav"), &all_12, 3.2);
        write_wav(&root.join("PigeonChat-cues-after.wav"), &all_13, 3.2);
    }
}
