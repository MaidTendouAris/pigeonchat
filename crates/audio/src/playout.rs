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

#[derive(Default)]
pub struct Mixer {
    speech: HashMap<u64, Speaker>,
    pub concealed: u64,
    ducking: f32,
}

impl Mixer {
    pub fn retain(&mut self, speakers: &HashSet<u64>) {
        self.speech.retain(|speaker, _| speakers.contains(speaker));
    }

    pub fn reset(&mut self) {
        self.speech.clear();
        self.ducking = 0.0;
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
                    pending: HashMap::new(),
                    next: voice.sequence,
                    latest: now,
                    audible: None,
                    start: now,
                    started: false,
                    missing: 0,
                })
            }
        };
        speaker.push(voice, now);
    }

    pub fn play(
        &mut self,
        now: Instant,
        priority: &HashSet<u64>,
        volume: impl Fn(u64) -> f32,
    ) -> [f32; FRAME_SAMPLES] {
        let mut mix = [0.0; FRAME_SAMPLES];
        let mut weight = 0.0_f32;
        let active = priority.iter().any(|id| {
            volume(*id) > 0.0
                && self
                    .speech
                    .get(id)
                    .is_some_and(|s| now.duration_since(s.latest) <= TALKING)
        });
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
                    continue;
                }
                let factor = if priority.contains(&id) { 0.0 } else { 0.72 };
                let gain = 1.0 - factor * start;
                let step = factor * (start - self.ducking) / FRAME_SAMPLES as f32;
                let mut power = 0.0;
                for (index, (mixed, sample)) in mix.iter_mut().zip(samples).enumerate() {
                    *mixed += sample * volume * (gain + step * index as f32);
                    power += sample * sample;
                }
                // -50 dBFS before playback gain. This never gates the audio.
                if power >= 0.00001 * FRAME_SAMPLES as f32 {
                    speaker.audible = Some(now);
                }
                weight += gain * gain;
            }
        }
        let gain = 1.0 / weight.max(1.0).sqrt();
        mix.iter_mut()
            .for_each(|value| *value = (*value * gain).clamp(-1.0, 1.0));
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
        ids.extend(self.speech.iter().filter_map(|(&id, speaker)| {
            speaker
                .audible
                .is_some_and(|at| now.duration_since(at) <= TALKING)
                .then_some(id)
        }));
    }
}

struct Speaker {
    decoder: opus::Decoder,
    pending: HashMap<u32, (Bytes, Instant)>,
    next: u32,
    latest: Instant,
    audible: Option<Instant>,
    start: Instant,
    started: bool,
    missing: u8,
}

impl Speaker {
    fn push(&mut self, voice: Voice, now: Instant) {
        let offset = voice.sequence.wrapping_sub(self.next) as i32;
        if self.pending.is_empty() && !self.started || offset >= MAX_BUFFER as i32 {
            self.next = voice.sequence;
            self.start = now;
            self.started = false;
            self.pending.clear();
            self.missing = 0;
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
                || (self.pending.len() < 2 && now.duration_since(self.start) < START_DELAY)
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
                if !self.pending.is_empty() {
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
        assert_eq!(mixer.ducking, 1.0);
        let mut audible = HashSet::new();
        mixer.audible(t + Duration::from_millis(40), &mut audible);
        assert!(
            audible.is_empty(),
            "silent packets must not light the overlay"
        );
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
