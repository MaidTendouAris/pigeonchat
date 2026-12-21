use bytes::Bytes;
use pigeon_protocol::{FRAME_SAMPLES, RATE, Voice};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

const START_DELAY: Duration = Duration::from_millis(36);
const MAX_AGE: Duration = Duration::from_millis(150);
const TALKING: Duration = Duration::from_millis(250);
const MAX_BUFFER: u32 = 6;

/// Independent gain envelope per remote voice. Input is one 20 ms mono frame.
/// Track speech peaks quickly, but don't chase word endings, PLC or room tone.
#[derive(Default)]
struct ReceiveGain {
    power: f32,
    db: f32,
    quiet_frames: u8,
}

impl ReceiveGain {
    fn update(&mut self, power: f32, concealed: bool) -> (f32, f32) {
        let before = 10f32.powf(self.db / 20.);
        if !concealed && power >= 0.00004 {
            // Below -44 dBFS we hold the estimate. Aim for -21 dBFS with
            // bounded gain and faster attenuation than amplification.
            self.quiet_frames = 0;
            self.power = power.max(self.power * 0.94);
            let target = (-21. - 10. * self.power.log10()).clamp(-15., 15.);
            let error = target - self.db;
            if error.abs() > 0.5 {
                self.db += (error * 0.3).clamp(-3., 0.35);
            }
        } else {
            self.quiet_frames = self.quiet_frames.saturating_add(1);
            if self.quiet_frames > 15 {
                self.db -= self.db.clamp(-0.5, 0.5);
                self.power *= 0.94;
            }
        }
        (before, 10f32.powf(self.db / 20.))
    }
}

#[derive(Default)]
pub struct Mixer {
    speech: HashMap<u64, Speaker>,
    pub concealed: u64,
    ducking: f32,
    mix_gain: Option<f32>,
    auto_gain: bool,
    attenuation: f32,
}

impl Mixer {
    pub fn set_auto_gain(&mut self, enabled: bool) {
        if self.auto_gain != enabled {
            self.auto_gain = enabled;
            for speaker in self.speech.values_mut() {
                speaker.gain = ReceiveGain::default();
            }
        }
    }
    pub fn retain(&mut self, speakers: &HashSet<u64>) {
        self.speech.retain(|speaker, _| speakers.contains(speaker));
    }

    pub fn reset(&mut self) {
        self.speech.clear();
        self.ducking = 0.0;
        self.mix_gain = None;
        self.attenuation = 0.;
    }

    pub fn receive(&mut self, voice: Voice, now: Instant) {
        let speaker = match self.speech.entry(voice.speaker) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let Ok(decoder) = opus::Decoder::new(RATE, opus::Channels::Mono) else {
                    return;
                };
                entry.insert(Speaker {
                    decoder,
                    gain: ReceiveGain::default(),
                    pending: HashMap::new(),
                    next: voice.sequence,
                    latest: now,
                    audible: None,
                    start: now,
                    started: false,
                    missing: 0,
                    unconfirmed: 0,
                })
            }
        };
        speaker.push(voice, now, &mut self.concealed);
    }

    pub fn play(
        &mut self,
        now: Instant,
        priority: &HashSet<u64>,
        volume: impl Fn(u64) -> f32,
    ) -> [f32; FRAME_SAMPLES] {
        let mut mix = [0.0; FRAME_SAMPLES];
        let mut weight = 0.0_f32;
        let active = priority
            .iter()
            .any(|id| volume(*id) > 0.0 && self.speech.get(id).is_some_and(|s| s.is_audible(now)));
        let start = self.ducking;
        self.ducking = if active {
            (start + 0.5).min(1.0)
        } else {
            (start - 0.1).max(0.0)
        };
        self.speech
            .retain(|_, speaker| now.duration_since(speaker.latest) <= Duration::from_secs(2));
        for (&id, speaker) in &mut self.speech {
            if let Some(samples) = speaker.play(now, &mut self.concealed) {
                let volume = volume(id);
                if volume <= 0.0 {
                    speaker.audible = None;
                    speaker.gain = ReceiveGain::default();
                    continue;
                }
                let factor = if priority.contains(&id) { 0.0 } else { 0.72 };
                let gain = 1.0 - factor * start;
                let step = factor * (start - self.ducking) / FRAME_SAMPLES as f32;
                let power = samples.iter().map(|x| x * x).sum::<f32>() / FRAME_SAMPLES as f32;
                let (from, to) = if self.auto_gain {
                    speaker.gain.update(power, speaker.missing != 0)
                } else {
                    (1., 1.)
                };
                let delta = (to - from) / FRAME_SAMPLES as f32;
                for (index, (mixed, sample)) in mix.iter_mut().zip(samples).enumerate() {
                    let level = from + delta * (index + 1) as f32;
                    *mixed += sample * level * volume * (gain + step * index as f32);
                }
                // -50 dBFS before playback gain. This never gates the audio.
                if power >= 0.00001 {
                    speaker.audible = Some(now);
                }
                // Continuous transmission includes silent packets. Never turn
                // down a conversation just because another mic is open.
                if speaker.is_audible(now) {
                    weight += gain * gain;
                }
            }
        }
        let gain = 1.0 / weight.max(1.0).sqrt();
        let before = self.mix_gain.replace(gain).unwrap_or(gain);
        // A 300% manual boost or a sudden shout can exceed full scale. Use
        // the already decoded frame for peak protection without more latency.
        let peak = mix.iter().fold(0f32, |p, v| p.max(v.abs())) * before.max(gain);
        let limit = 0.98 / peak.max(0.98);
        let start = (1. - self.attenuation).min(limit);
        let end = (start + (1. - start) * 0.12).min(limit);
        self.attenuation = 1. - end;
        for (i, value) in mix.iter_mut().enumerate() {
            let t = (i + 1) as f32 / FRAME_SAMPLES as f32;
            *value *= (before + (gain - before) * t) * (start + (end - start) * t);
        }
        mix
    }

    pub fn buffered_frames(&self) -> usize {
        self.speech
            .values()
            .map(|speaker| speaker.pending.len())
            .max()
            .unwrap_or(0)
    }

    pub fn talking(&self, now: Instant) -> HashSet<u64> {
        self.speech
            .iter()
            .filter(|(_, speaker)| now.duration_since(speaker.latest) <= TALKING)
            .map(|(id, _)| *id)
            .collect()
    }

    pub fn audible(&self, now: Instant, ids: &mut HashSet<u64>) {
        ids.clear();
        ids.extend(
            self.speech
                .iter()
                .filter_map(|(&id, speaker)| speaker.is_audible(now).then_some(id)),
        );
    }
}

struct Speaker {
    decoder: opus::Decoder,
    gain: ReceiveGain,
    pending: HashMap<u32, (Bytes, Instant)>,
    next: u32,
    latest: Instant,
    audible: Option<Instant>,
    start: Instant,
    started: bool,
    missing: u8,
    // PLC at the tail may just be push-to-talk ending. Count it only if
    // a packet for that slot (or a later one in this burst) arrives.
    unconfirmed: u8,
}

impl Speaker {
    fn is_audible(&self, now: Instant) -> bool {
        self.audible
            .is_some_and(|at| now.duration_since(at) <= TALKING)
    }

    fn push(&mut self, voice: Voice, now: Instant, concealed: &mut u64) {
        let offset = voice.sequence.wrapping_sub(self.next) as i32;
        if self.started && self.unconfirmed > 0 && offset < MAX_BUFFER as i32 {
            let still_unknown = (-1 - offset).clamp(0, i32::from(self.unconfirmed)) as u8;
            *concealed += u64::from(self.unconfirmed - still_unknown);
            self.unconfirmed = still_unknown;
        }
        if self.pending.is_empty() && !self.started || offset >= MAX_BUFFER as i32 {
            self.next = voice.sequence;
            self.start = now;
            self.started = false;
            self.pending.clear();
            self.missing = 0;
            self.unconfirmed = 0;
            self.gain = ReceiveGain::default();
            let _ = self.decoder.reset_state();
        } else if offset < 0 {
            if self.started || offset < -2 {
                return;
            }
            self.next = voice.sequence;
        }
        self.pending
            .retain(|sequence, _| sequence.wrapping_sub(self.next) < MAX_BUFFER);
        self.pending
            .entry(voice.sequence)
            .or_insert((voice.opus, now));
        self.latest = now;
    }

    fn play(&mut self, now: Instant, concealed: &mut u64) -> Option<[f32; FRAME_SAMPLES]> {
        self.pending
            .retain(|_, (_, at)| now.duration_since(*at) <= MAX_AGE);
        if !self.started {
            if self.pending.is_empty()
                || (self.pending.len() < 3 && now.duration_since(self.start) < START_DELAY)
            {
                return None;
            }
            self.started = true;
        }
        let packet = self.pending.remove(&self.next);
        self.next = self.next.wrapping_add(1);
        let mut samples = [0.0; FRAME_SAMPLES];
        match packet {
            Some((packet, _)) => {
                self.missing = 0;
                if self.decoder.decode_float(&packet, &mut samples, false).ok()
                    != Some(FRAME_SAMPLES)
                {
                    return None;
                }
            }
            None if self.missing < 2 => {
                self.missing += 1;
                if self.pending.is_empty() {
                    self.unconfirmed += 1;
                } else {
                    *concealed += 1;
                }
                self.decoder.decode_float(&[], &mut samples, false).ok()?;
            }
            None => {
                self.started = false;
                return None;
            }
        }
        Some(samples)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receive_agc_tracks_each_speaker_and_respects_manual_volume() {
        fn measure(amplitude: f32, automatic: bool, volume: f32) -> (f32, f32) {
            let mut mixer = Mixer::default();
            mixer.set_auto_gain(automatic);
            let mut enc =
                opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip).unwrap();
            enc.set_bitrate(opus::Bitrate::Bits(40_000)).unwrap();
            let t = Instant::now();
            let mut peak = 0f32;
            let mut power = 0f32;
            for sequence in 0..100u32 {
                let at = t + Duration::from_millis(20 * u64::from(sequence));
                let samples: [f32; FRAME_SAMPLES] = std::array::from_fn(|i| {
                    amplitude * (std::f32::consts::TAU * i as f32 / 120.).sin()
                });
                let mut buf = [0; 480];
                let n = enc.encode_float(&samples, &mut buf).unwrap();
                mixer.receive(
                    Voice {
                        epoch: 1,
                        speaker: 1,
                        sequence,
                        opus: Bytes::copy_from_slice(&buf[..n]),
                    },
                    at,
                );
                let frame = mixer.play(at, &HashSet::new(), |_| volume);
                for x in frame {
                    peak = peak.max(x.abs());
                    if sequence >= 75 {
                        power += x * x;
                    }
                }
            }
            (10. * (power / (25 * FRAME_SAMPLES) as f32).log10(), peak)
        }
        let quiet = measure(0.03, false, 1.).0;
        let loud = measure(0.6, false, 1.).0;
        let balanced_quiet = measure(0.03, true, 1.).0;
        let balanced_loud = measure(0.6, true, 1.).0;
        let boosted = measure(0.03, true, 3.).0;
        let peak = measure(0.9, true, 3.).1;
        println!(
            "RMS dBFS: quiet {quiet:.2}, loud {loud:.2}, balanced {balanced_quiet:.2}/{balanced_loud:.2}, 300% {boosted:.2}, max sample {peak:.3}"
        );
        assert!(loud - quiet > 23.);
        assert!((balanced_loud - balanced_quiet).abs() < 2.);
        assert!((boosted - balanced_quiet - 9.54).abs() < 0.1);
        assert!(peak <= 0.981);
        assert_eq!(measure(0.3, true, 0.).1, 0.);
    }

    #[test]
    fn agc_ignores_room_tone_and_concealment_and_releases_in_silence() {
        let mut quiet = ReceiveGain::default();
        let mut loud = ReceiveGain::default();
        for _ in 0..100 {
            assert_eq!(quiet.update(0.000001, false), (1., 1.));
            assert_eq!(quiet.update(0.001, true), (1., 1.));
        }
        for _ in 0..80 {
            quiet.update(0.0004, false);
            loud.update(0.25, false);
        }
        assert!(quiet.db > 10. && loud.db < -10.);
        for _ in 0..60 {
            quiet.update(0., false);
            loud.update(0., false);
        }
        assert_eq!((quiet.db, loud.db), (0., 0.));
    }

    #[test]
    fn open_silent_mics_do_not_reduce_voice_level_or_trigger_priority() {
        let t = Instant::now();
        let mut reference = Mixer::default();
        let mut mixed = Mixer::default();
        let mut enc =
            opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let input: Vec<_> = (0..FRAME_SAMPLES)
            .map(|i| (i as f32 * 0.1).sin() * 0.3)
            .collect();
        let mut data = [0; 480];
        let mut peak = 0.0_f32;
        for sequence in 0..18 {
            let now = t + Duration::from_millis(20 * u64::from(sequence));
            let n = enc.encode_float(&input, &mut data).unwrap();
            let packet = Voice {
                epoch: 1,
                speaker: 1,
                sequence,
                opus: Bytes::copy_from_slice(&data[..n]),
            };
            reference.receive(packet.clone(), now);
            mixed.receive(packet, now);
            for speaker in 2..=4 {
                mixed.receive(
                    Voice {
                        epoch: 1,
                        speaker,
                        sequence,
                        opus: Bytes::from_static(&[0xf8, 0xff, 0xfe]),
                    },
                    now,
                );
            }
            let a = reference.play(now, &HashSet::new(), |_| 1.0);
            let b = mixed.play(now, &HashSet::from([2]), |_| 1.0);
            for (x, y) in a.into_iter().zip(b) {
                assert!((x - y).abs() < 0.0001);
                peak = peak.max(x.abs());
            }
            if sequence == 1 {
                assert_eq!(mixed.buffered_frames(), 2);
            }
        }
        assert!(peak > 0.05);
        assert_eq!(mixed.ducking, 0.0);
    }

    #[test]
    fn priority_attack_and_release_respect_local_volume() {
        let mut mixer = Mixer::default();
        let priority = HashSet::from([7]);
        let t = Instant::now();
        mixer.receive(
            Voice {
                epoch: 1,
                speaker: 7,
                sequence: 0,
                opus: Bytes::from_static(&[0xf8, 0xff, 0xfe]),
            },
            t,
        );
        mixer.play(t, &priority, |_| 0.0);
        assert_eq!(mixer.ducking, 0.0);
        for i in 1..=2 {
            mixer.play(t + Duration::from_millis(20 * i), &priority, |_| 1.0);
        }
        assert_eq!(mixer.ducking, 0.0);
        let mut audible = HashSet::new();
        mixer.audible(t + Duration::from_millis(40), &mut audible);
        assert!(
            audible.is_empty(),
            "silent packets must not light the overlay"
        );
        let t = t + Duration::from_millis(60);
        // Muting a priority speaker must clear their activity. Restoring
        // volume alone must not duck anyone until new speech is decoded.
        mixer.speech.get_mut(&7).unwrap().audible = Some(t);
        mixer.play(t, &priority, |_| 0.0);
        assert_eq!(mixer.ducking, 0.0);
        mixer.play(t + Duration::from_millis(20), &priority, |_| 1.0);
        assert_eq!(mixer.ducking, 0.0);
        let mut enc =
            opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let samples: [f32; FRAME_SAMPLES] = std::array::from_fn(|i| 0.3 * (0.1 * i as f32).sin());
        let mut data = [0; 480];
        let n = enc.encode_float(&samples, &mut data).unwrap();
        let t = t + Duration::from_millis(100);
        mixer.receive(
            Voice {
                epoch: 1,
                speaker: 7,
                sequence: 3,
                opus: Bytes::copy_from_slice(&data[..n]),
            },
            t,
        );
        let t = t + Duration::from_millis(40);
        for i in 0..=2 {
            mixer.play(t + Duration::from_millis(20 * i), &priority, |_| 1.0);
        }
        assert_eq!(mixer.ducking, 1.0);
        let t = t + Duration::from_millis(40);
        for i in 0..=10 {
            mixer.play(
                t + TALKING + Duration::from_millis(20 * i + 1),
                &priority,
                |_| 1.0,
            );
        }
        assert_eq!(mixer.ducking, 0.0);
    }

    #[test]
    fn late_packets_confirm_concealment_but_push_to_talk_tails_do_not() {
        let mut mixer = Mixer::default();
        let t = Instant::now();
        let packet = |sequence| Voice {
            epoch: 1,
            speaker: 1,
            sequence,
            opus: Bytes::from_static(&[0xf8, 0xff, 0xfe]),
        };
        mixer.receive(packet(0), t);
        for ms in [40, 60, 80] {
            mixer.play(t + Duration::from_millis(ms), &HashSet::new(), |_| 1.0);
        }
        assert_eq!(mixer.concealed, 0);
        for seq in [1, 1, 2] {
            mixer.receive(packet(seq), t + Duration::from_millis(85));
            assert_eq!(mixer.concealed, u64::from(seq));
        }
        mixer.receive(packet(3), t + Duration::from_millis(95));
        for ms in [100, 120, 140, 160] {
            mixer.play(t + Duration::from_millis(ms), &HashSet::new(), |_| 1.0);
        }
        mixer.receive(packet(4), t + Duration::from_secs(1));
        assert_eq!(mixer.concealed, 2);
    }

    #[test]
    fn opus_mixer_reorders_packets_and_conceals_short_loss() {
        let mut mixer = Mixer::default();
        let mut encoder =
            opus::Encoder::new(RATE, opus::Channels::Mono, opus::Application::Voip).unwrap();
        let pcm: Vec<f32> = (0..FRAME_SAMPLES)
            .map(|index| (index as f32 * 0.09).sin() * 0.3)
            .collect();
        let frames: Vec<_> = (0..5)
            .map(|sequence| {
                let mut encoded = [0; 480];
                let size = encoder.encode_float(&pcm, &mut encoded).unwrap();
                Voice {
                    epoch: 3,
                    speaker: 1,
                    sequence,
                    opus: Bytes::copy_from_slice(&encoded[..size]),
                }
            })
            .collect();
        let t = Instant::now();
        mixer.receive(frames[1].clone(), t);
        mixer.receive(frames[0].clone(), t + Duration::from_millis(2));
        mixer.receive(frames[3].clone(), t + Duration::from_millis(4));
        let out = mixer.play(t + Duration::from_millis(20), &HashSet::new(), |_| 1.0);
        assert!(out.iter().any(|sample| sample.abs() > 0.05));
        let mut audible = HashSet::new();
        mixer.audible(t + Duration::from_millis(20), &mut audible);
        assert!(audible.contains(&1));
        mixer.audible(t + Duration::from_millis(300), &mut audible);
        assert!(audible.is_empty());
        mixer.play(t + Duration::from_millis(40), &HashSet::new(), |_| 1.0);
        mixer.play(t + Duration::from_millis(60), &HashSet::new(), |_| 1.0);
        assert_eq!(mixer.concealed, 1);
        let last = mixer.play(t + Duration::from_millis(80), &HashSet::new(), |_| 1.0);
        assert!(
            last.iter()
                .all(|sample| sample.is_finite() && sample.abs() <= 1.0)
        );
        mixer.retain(&HashSet::new());
        assert!(
            mixer
                .play(t + Duration::from_millis(100), &HashSet::new(), |_| 1.0)
                .iter()
                .all(|sample| *sample == 0.0)
        );
    }
}
