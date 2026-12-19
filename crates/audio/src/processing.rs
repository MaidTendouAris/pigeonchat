//! The worker owns all DSP state. Neither device callback runs a filter.
use pigeon_protocol::{FRAME_SAMPLES, RATE};
pub use sonora::config::NoiseSuppressionLevel;
use sonora::{
    AudioProcessing, Config, StreamConfig,
    config::{EchoCanceller, NoiseSuppression},
};

const BLOCK: usize = RATE as usize / 100;
const _: () = assert!(FRAME_SAMPLES == BLOCK * 2);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProcessingOptions {
    pub noise: Option<NoiseSuppressionLevel>,
    pub echo_cancellation: bool,
    pub keyboard_suppression: bool,
}

impl ProcessingOptions {
    pub fn enabled(self) -> bool {
        self != Self::default()
    }
}

pub(crate) struct Processor {
    options: ProcessingOptions,
    apm: Option<Box<AudioProcessing>>,
    render: [f32; BLOCK],
    filled: usize,
    clicks: ClickSuppressor,
}

impl Processor {
    pub fn options(&self) -> ProcessingOptions {
        self.options
    }

    pub fn new(options: ProcessingOptions) -> Self {
        let apm = (options.echo_cancellation || options.noise.is_some()).then(|| {
            let config = Config {
                echo_canceller: options.echo_cancellation.then(EchoCanceller::default),
                noise_suppression: options.noise.map(|level| NoiseSuppression {
                    level,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let format = StreamConfig::new(RATE, 1);
            Box::new(
                AudioProcessing::builder()
                    .config(config)
                    .capture_config(format)
                    .render_config(format)
                    .build(),
            )
        });
        Self {
            options,
            apm,
            render: [0.0; BLOCK],
            filled: 0,
            clicks: ClickSuppressor::default(),
        }
    }

    // Sample-accurate reference including any silence inserted by the playback callback.
    pub fn render(&mut self, sample: f32) {
        self.render[self.filled] = sample;
        self.filled += 1;
        if self.filled == BLOCK {
            self.filled = 0;
            if let Some(apm) = self.apm.as_mut() {
                // Output has already been sent to the device. Only the analysis is needed.
                let _ = apm.process_render_f32(&[&self.render], &mut [&mut [0.0; BLOCK]]);
            }
        }
    }

    pub fn capture(&mut self, frame: &mut [f32], delay_ms: u32) {
        debug_assert_eq!(frame.len(), FRAME_SAMPLES);
        if let Some(apm) = self.apm.as_mut() {
            if self.options.echo_cancellation {
                let _ = apm.set_stream_delay_ms(delay_ms.min(500) as i32);
            }
            let mut out = [0.0; BLOCK];
            for block in frame.as_chunks_mut::<BLOCK>().0 {
                if apm.process_capture_f32(&[block], &mut [&mut out]).is_ok() {
                    for (sample, value) in block.iter_mut().zip(out) {
                        *sample = if value.is_finite() {
                            value.clamp(-1.0, 1.0)
                        } else {
                            0.0
                        };
                    }
                }
            }
        }
        if self.options.keyboard_suppression {
            self.clicks.process(frame);
        }
    }
}

// Look ahead within the existing Opus frame. Key strikes tend to have a steep
// broadband attack and a short tail. Compare first-difference power to its recent
// envelope so sustained fricatives and steady noise do not keep retriggering.
const SLICE: usize = RATE as usize / 400; // 2.5 ms
#[derive(Default)]
struct ClickSuppressor {
    last: f32,
    recent_brightness: f32,
    recent_power: f32,
    low: f32,
    hold: usize,
    reduction: f32,
    preserve_low: f32,
}

impl ClickSuppressor {
    fn process(&mut self, frame: &mut [f32]) {
        for block in frame.as_chunks_mut::<SLICE>().0 {
            let mut power = 0.0;
            let mut brightness = 0.0;
            let mut peak = 0.0_f32;
            for &sample in block.iter() {
                let diff = sample - self.last;
                self.last = sample;
                power += sample * sample;
                brightness += diff * diff;
                peak = peak.max(diff.abs());
            }
            power /= SLICE as f32;
            brightness /= SLICE as f32;
            let strike = peak > 0.006
                && brightness > 0.065 * power
                && brightness > 9.0 * self.recent_brightness.max(1e-7)
                && (peak * peak > 7.0 * brightness || power > 4.0 * self.recent_power);
            if strike {
                // Keep the body of an ongoing voice when a click overlaps it.
                self.preserve_low = if self.recent_power > 1e-5 { 0.82 } else { 0.0 };
                self.hold = SLICE * 3;
                self.reduction = 0.93;
            }
            self.recent_brightness = brightness.max(self.recent_brightness * 0.75);
            self.recent_power = 0.8 * self.recent_power + 0.2 * power;
            for sample in block {
                self.low += 0.10 * (*sample - self.low);
                if self.hold > 0 {
                    self.hold -= 1;
                } else {
                    // Smooth release over the next few milliseconds.
                    self.reduction = (self.reduction - 1.0 / 480.0).max(0.0);
                }
                *sample += self.reduction * (self.low * self.preserve_low - *sample);
            }
        }
    }
}

#[cfg(test)]
mod tests;
