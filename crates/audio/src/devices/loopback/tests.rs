use super::*;
use crate::sharing::live_tests::{Tone, strength};
use anyhow::ensure;

#[test]
fn reference_keeps_stereo_and_resamples_both_channels_in_sync() {
    assert_eq!(stereo(&[16384_i16]), [0.5; 2]);
    assert_eq!(stereo(&[-0.5_f32, 0.75]), [-0.5, 0.75]);
    assert_eq!(stereo(&[f32::NAN, f32::INFINITY]), [0.; 2]);
    assert_eq!(stereo(&[0_f32, 0., 0.75, 0., 0., 0.]), [0.125; 2]);
    let mut resampler = Resampler::new(44_100, RATE);
    let mut count = 0;
    for i in 0..=4410 {
        let x = (i as f32 * 0.01).sin();
        resampler.push_frame([x, -x], |[l, r]| {
            assert_eq!(l, -r);
            count += 1;
        });
    }
    assert!((4800..=4801).contains(&count));
}

#[test]
fn silent_packets_keep_loopback_alive_but_stalls_failures_and_closed_streams_do_not() {
    let now = Instant::now();
    let (mut writer, samples) = RingBuffer::new(10);
    let mut session = Session {
        _stop: mpsc::channel().0,
        samples,
        fault: StreamFault::default(),
        latency_ms: Default::default(),
        resampler: Resampler::new(RATE, RATE),
        started: now,
        last_packet: None,
    };
    assert!(session.alive(now));
    assert!(session.last_packet.is_none());
    assert!(!session.alive(now + RETRY));
    writer.push([0.; 2]).unwrap();
    assert!(session.alive(now + RETRY));
    session.samples.pop().unwrap();
    assert!(session.alive(now + RETRY + STALL / 2));
    assert!(!session.alive(now + RETRY + STALL));
    writer.push([0.; 2]).unwrap();
    record_fault(&session.fault, ErrorKind::Xrun.into());
    assert!(session.alive(now + RETRY + STALL));
    record_fault(&session.fault, ErrorKind::DeviceNotAvailable.into());
    assert!(!session.alive(now + RETRY + STALL));
    session.fault = StreamFault::default();
    drop(writer);
    assert!(!session.alive(now + RETRY + STALL));
}

#[test]
#[ignore = "Windows WASAPI, plays a quiet test tone from a separate process"]
fn endpoint_mix_includes_another_process() -> Result<()> {
    let host = cpal::default_host();
    let cues = CueBus::new(100);
    let _tone = Tone::start(1450)?;
    let mut id = None;
    // Exercise both Windows default routing and an explicitly selected device.
    for _ in 0..2 {
        let mut output = playback(&host, id.as_deref(), Default::default(), &cues)?;
        id = output.device_id.clone();
        ensure!(id.is_some(), "no render endpoint ID");
        let start = Instant::now();
        let mut samples = Vec::new();
        while samples.len() < RATE as usize {
            let now = Instant::now();
            ensure!(
                now.duration_since(start) < Duration::from_secs(5),
                "no WASAPI loopback"
            );
            if output.select_reference(true, now) == EchoReference::System {
                assert!(!output.reference.enabled.load(Ordering::Relaxed));
                output
                    .system
                    .as_mut()
                    .unwrap()
                    .drain(|[l, r]| samples.push((l + r) * 0.5));
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        let signal = strength(&samples, 1450.);
        let control = strength(&samples, 1350.);
        eprintln!("external tone / control: {signal:.6} / {control:.6}");
        ensure!(
            signal > 0.00001 && signal > 3. * control,
            "external tone missing"
        );
        // A loopback failure must not kill playback or immediately reopen a bad stream.
        let fault = &output
            .system
            .as_ref()
            .unwrap()
            .session
            .as_ref()
            .unwrap()
            .fault;
        record_fault(fault, ErrorKind::DeviceNotAvailable.into());
        let now = Instant::now();
        assert_eq!(output.select_reference(true, now), EchoReference::Playback);
        assert!(output.reference.enabled.load(Ordering::Relaxed));
        assert_eq!(
            output.select_reference(true, now + RETRY / 2),
            EchoReference::Playback
        );
        assert!(output.system.as_ref().unwrap().session.is_none());
        output.select_reference(true, now + RETRY);
        assert!(output.system.as_ref().unwrap().session.is_some());
        assert_eq!(
            output.select_reference(false, Instant::now()),
            EchoReference::Inactive
        );
        assert!(output.system.unwrap().session.is_none());
    }
    Ok(())
}
