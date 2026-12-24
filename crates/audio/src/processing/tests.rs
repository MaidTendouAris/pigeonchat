use super::*;
use std::f32::consts::TAU;

type Frame = [f32; FRAME_SAMPLES];

fn energy(frame: &Frame) -> f32 {
    frame.iter().map(|x| x * x).sum()
}

fn noise(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
    (*seed as i32) as f32 / i32::MAX as f32
}

fn voiced() -> Frame {
    std::array::from_fn(|i| {
        let phase = TAU * i as f32 * 200.0 / RATE as f32;
        0.10 * phase.sin() + 0.025 * (phase * 3.0).sin()
    })
}

#[test]
fn disabled_processing_is_bit_exact() {
    let mut processor = Processor::new(ProcessingOptions::default(), EchoReference::Inactive);
    assert!(processor.apm.is_none());
    let mut frame = voiced();
    let input = frame;
    processor.capture(&mut frame, 0);
    assert_eq!(frame, input);
}

#[test]
fn noise_levels_progressively_attenuate_stationary_noise() {
    use NoiseSuppressionLevel::*;
    let mut previous = 1.0;
    for level in [Low, Moderate, High, VeryHigh] {
        let mut processor = Processor::new(
            ProcessingOptions {
                noise: Some(level),
                ..Default::default()
            },
            EchoReference::Inactive,
        );
        let mut seed = 123;
        let (mut before, mut after) = (0.0, 0.0);
        for i in 0..80 {
            let mut samples: Frame = std::array::from_fn(|_| noise(&mut seed) * 0.04);
            let input = energy(&samples);
            processor.capture(&mut samples, 0);
            if i >= 40 {
                before += input;
                after += energy(&samples);
            }
        }
        let ratio = after / before;
        eprintln!("{level:?}: {:.1} dB", 10.0 * ratio.log10());
        assert!(ratio > 0.0 && ratio < previous * 0.9, "{level:?} {ratio}");
        previous = ratio;
    }
}

#[test]
fn echo_canceller_tracks_delayed_playback_and_passes_local_voice() {
    for reference in [EchoReference::Playback, EchoReference::System] {
        check_mono_echo(reference);
    }
}

fn check_mono_echo(reference: EchoReference) {
    let mut processor = Processor::new(
        ProcessingOptions {
            echo_cancellation: true,
            ..Default::default()
        },
        reference,
    );
    let mut seed = 543;
    let mut history = [[0.0; FRAME_SAMPLES]; 3];
    let mut low = 0.0;
    let mut before = 0.0;
    let mut after = 0.0;
    let mut near = 0.0;
    for i in 0..260 {
        let mut mic = history[i % 3].map(|x| 0.4 * x);
        let render = std::array::from_fn(|_| {
            low += 0.24 * (noise(&mut seed) - low);
            low * 0.55
        });
        history[i % 3] = render;
        for sample in render {
            processor.render([sample; 2]);
        }
        if i >= 210 {
            for (sample, local) in mic.iter_mut().zip(voiced()) {
                *sample += local;
            }
        }
        let input = energy(&mic);
        processor.capture(&mut mic, 60);
        if (160..210).contains(&i) {
            before += input;
            after += energy(&mic);
        }
        if i >= 230 {
            near += energy(&mic);
        }
    }
    eprintln!(
        "{reference:?} 60 ms echo: {:.1} dB, double-talk power ratio: {:.2}",
        10.0 * (after / before).log10(),
        near / (30.0 * energy(&voiced()))
    );
    assert!(after < before * 0.10, "echo energy {after} vs {before}");
    assert!(near > 30.0 * energy(&voiced()) * 0.3);
}

#[test]
fn system_reference_alone_cannot_trigger_voice_activation() {
    let mut processor = Processor::new(
        ProcessingOptions {
            echo_cancellation: true,
            noise: Some(NoiseSuppressionLevel::Moderate),
            ..Default::default()
        },
        EchoReference::System,
    );
    let mut seed = 913;
    for _ in 0..80 {
        for _ in 0..FRAME_SAMPLES {
            processor.render([noise(&mut seed), noise(&mut seed)]);
        }
        let mut mic = [0.; FRAME_SAMPLES];
        let (_, after) = crate::process_mic_frame(&mut processor, &mut mic, 1.0, 10);
        assert!(after < -60, "silent mic with loud reference: {after} dBFS");
    }
}

#[test]
fn system_mix_cancels_independent_speakers_even_when_loopback_arrives_late() {
    let mut processor = Processor::new(
        ProcessingOptions {
            echo_cancellation: true,
            ..Default::default()
        },
        EchoReference::System,
    );
    // Local playback is silent. Independent sources at L/R reach the mic with
    // unequal gains and different delays. Loopback trails the mic by 4 ms.
    let mut seed = 457;
    let mut low = [0.0_f32; 2];
    let stereo: Vec<[f32; 2]> = (0..261 * FRAME_SAMPLES)
        .map(|_| {
            for sample in &mut low {
                *sample += 0.24 * (noise(&mut seed) - *sample);
            }
            low.map(|s| s * 0.45)
        })
        .collect();
    let (mut before, mut after, mut near) = (0.0, 0.0, 0.0);
    for i in 0..260 {
        let start = i * FRAME_SAMPLES;
        for &frame in &stereo[start..start + FRAME_SAMPLES] {
            processor.render(frame);
        }
        let mut mic: Frame = std::array::from_fn(|j| {
            0.38 * stereo[start + j + 192][0] + 0.18 * stereo[start + j + 147][1]
        });
        if i >= 210 {
            for (sample, voice) in mic.iter_mut().zip(voiced()) {
                *sample += voice;
            }
        }
        let input = energy(&mic);
        processor.capture(&mut mic, 0);
        if (160..210).contains(&i) {
            before += input;
            after += energy(&mic);
        }
        if i >= 230 {
            near += energy(&mic);
        }
    }
    eprintln!(
        "stereo echo: {:.1} dB, double-talk power ratio: {:.2}",
        10.0 * (after / before).log10(),
        near / (30.0 * energy(&voiced()))
    );
    assert!(after < before * 0.10, "echo energy {after} vs {before}");
    assert!(near > 30.0 * energy(&voiced()) * 0.3);
}

#[test]
fn key_strikes_are_reduced_but_voiced_segments_pass() {
    let mut processor = Processor::new(
        ProcessingOptions {
            keyboard_suppression: true,
            ..Default::default()
        },
        EchoReference::Inactive,
    );
    let mut seed = 873;
    let mut click: Frame = std::array::from_fn(|i| {
        if i < 161 {
            return 0.0;
        }
        noise(&mut seed) * 0.5 * (-(i as f32 - 161.0) / 95.0).exp()
    });
    let before = energy(&click);
    processor.capture(&mut click, 0);
    eprintln!(
        "key transient: {:.1} dB",
        10.0 * (energy(&click) / before).log10()
    );
    assert!(energy(&click) < before * 0.04);
    let mut voice = voiced();
    processor.capture(&mut voice, 0);
    assert_eq!(voice, voiced());
    // A click on the last sample should still suppress the tail in the next frame.
    voice[FRAME_SAMPLES - 1] += 0.7;
    processor.capture(&mut voice, 0);
    assert!(voice[FRAME_SAMPLES - 1].abs() < 0.2);
    let mut tail = voiced();
    tail[0] += 0.3;
    processor.capture(&mut tail, 0);
    assert!(tail[0].abs() < 0.15);
    assert!(energy(&tail) > 0.45 * energy(&voiced()));
}
