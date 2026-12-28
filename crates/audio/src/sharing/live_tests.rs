//! Run explicitly. The helper subprocesses only play generated, quiet tones.
use crate::{Audio, CaptureMode, FRAME_SAMPLES, RATE, Route, VoiceOptions, devices};
use anyhow::{Context, Result, ensure};
use std::{
    os::windows::process::CommandExt,
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};

#[test]
#[ignore = "helper process for process_loopback"]
fn tone_source() -> Result<()> {
    let Ok(hz) = std::env::var("PIGEON_TEST_TONE") else {
        return Ok(());
    };
    let hz: f32 = hz.parse()?;
    let cues = devices::CueBus::new(100);
    let mut speaker = devices::playback(&cpal::default_host(), None, Default::default(), &cues)?;
    let mut frame = [0.; FRAME_SAMPLES];
    for (i, s) in frame.iter_mut().enumerate() {
        *s = 0.004 * (std::f32::consts::TAU * hz * i as f32 / RATE as f32).sin();
    }
    println!("test player pid {}, output opened", std::process::id());
    let start = Instant::now();
    for i in 0..1000 {
        speaker.write(&frame, true);
        thread::sleep(
            (start + Duration::from_millis((i + 1) * 20)).saturating_duration_since(Instant::now()),
        );
    }
    Ok(())
}

pub(crate) struct Tone(Child);
impl Tone {
    pub(crate) fn start(freq: u32) -> Result<Self> {
        Ok(Self(
            Command::new(std::env::current_exe()?)
                .args([
                    "--ignored",
                    "--exact",
                    "sharing::live_tests::tone_source",
                    "--nocapture",
                ])
                .env("PIGEON_TEST_TONE", freq.to_string())
                .creation_flags(0x08000000)
                .spawn()?,
        ))
    }
}
impl Drop for Tone {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(crate) fn strength(data: &[f32], freq: f32) -> f32 {
    // Short windows keep the comparison insensitive to device clock drift.
    let mut total = 0.;
    for frame in data.as_chunks::<FRAME_SAMPLES>().0 {
        let (mut x, mut y) = (0., 0.);
        for (i, &sample) in frame.iter().enumerate() {
            let (sin, cos) = (i as f32 * std::f32::consts::TAU * freq / RATE as f32).sin_cos();
            x += sample * cos;
            y += sample * sin;
        }
        total += x.hypot(y);
    }
    total * 2. / data.len() as f32
}

#[test]
#[ignore = "Windows WASAPI, plays two quiet synthetic signals on the default output"]
fn process_loopback() -> Result<()> {
    let mut a = Tone::start(650)?;
    let mut b = Tone::start(1450)?;
    let start = Instant::now();
    let (one, two) = loop {
        thread::sleep(Duration::from_millis(150));
        ensure!(
            a.0.try_wait()?.is_none() && b.0.try_wait()?.is_none(),
            "test playback failed"
        );
        let apps = super::applications()?;
        assert!(!apps.iter().any(|app| app.pid == std::process::id()));
        let find = |tone: &Tone| {
            apps.iter()
                .find(|app| app.pid == tone.0.id() && app.active)
                .cloned()
        };
        if let (Some(one), Some(two)) = (find(&a), find(&b)) {
            break (one, two);
        }
        ensure!(
            start.elapsed().as_secs() < 5,
            "no live sessions for test tones"
        );
    };
    let mut options = VoiceOptions {
        mode: CaptureMode::Continuous,
        input_gain: 0,
        output_volume: 0,
        activation_db: -42,
        receive_agc: true,
        application_volume: 100,
        processing: Default::default(),
    };
    // Explicitly invalid input and output prevent using a physical microphone.
    let audio = Audio::start(Some("no-mic".into()), Some("no-speaker".into()), 0, options)?;
    let (tx, mut rx) = tokio::sync::mpsc::channel(64);
    let mut route = Route {
        epoch: 9,
        can_talk: true,
        outgoing: Some(tx),
        ..Default::default()
    };
    audio.route(route.clone());
    let mut measure = |pid| -> Result<(f32, f32)> {
        let start = Instant::now();
        loop {
            let state = audio.status().sharing;
            ensure!(state.error.is_none(), "{:?}", state.error);
            if state.ready && state.source.as_ref().is_some_and(|s| s.pid == pid) {
                break;
            }
            ensure!(
                start.elapsed() < Duration::from_secs(9),
                "capture was not started"
            );
            thread::sleep(Duration::from_millis(20));
        }
        thread::sleep(Duration::from_millis(200));
        while rx.try_recv().is_ok() {}
        let mut decoder = opus::Decoder::new(RATE, opus::Channels::Mono)?;
        let mut samples = vec![];
        let mut frame = [0.; FRAME_SAMPLES];
        while samples.len() < 30 * FRAME_SAMPLES {
            if let Ok(voice) = rx.try_recv() {
                assert_eq!((voice.epoch, voice.speaker), (9, 0));
                let len = decoder.decode_float(&voice.opus, &mut frame, false)?;
                samples.extend_from_slice(&frame[..len]);
            }
            ensure!(
                start.elapsed() < Duration::from_secs(11),
                "no mixed voice received"
            );
            thread::sleep(Duration::from_millis(4));
        }
        let levels = (strength(&samples, 650.), strength(&samples, 1450.));
        println!("decoded 650 / 1450 Hz {levels:?}");
        Ok(levels)
    };
    audio.share_application(Some(one.clone()));
    let full = measure(one.pid)?;
    ensure!(
        full.0 > 0.00001 && full.0 > full.1 * 8.,
        "first application not isolated"
    );
    options.application_volume = 25;
    audio.configure(options);
    let low = measure(one.pid)?;
    ensure!(
        (0.10..0.5).contains(&(low.0 / full.0)),
        "live gain not applied"
    );
    options.application_volume = 100;
    audio.configure(options);
    audio.share_application(Some(two.clone()));
    let other = measure(two.pid)?;
    ensure!(
        other.1 > 0.00001 && other.1 > other.0 * 8.,
        "second application not isolated"
    );
    route.deafened = true;
    audio.route(route);
    thread::sleep(Duration::from_millis(160));
    while rx.try_recv().is_ok() {}
    thread::sleep(Duration::from_millis(160));
    assert!(rx.try_recv().is_err());
    drop(b);
    thread::sleep(Duration::from_millis(350));
    let end = audio.status().sharing;
    assert!(end.source.is_none());
    println!("source exit: {}", end.error.context("no exit status")?);
    Ok(())
}

#[test]
#[ignore = "Windows WASAPI, checks process loopback together with system-mix AEC"]
fn sharing_unaffected_by_system_echo_cancellation() -> Result<()> {
    use crate::{
        Command, EchoReference, NoiseSuppressionLevel, ProcessingOptions, Status, Streams, Worker,
        devices::{Capture, CueBus, playback},
    };
    use rtrb::RingBuffer;
    use std::sync::{Arc, Mutex, atomic::AtomicBool, mpsc};

    let mut tone = Tone::start(650)?;
    let start = Instant::now();
    let app = loop {
        thread::sleep(Duration::from_millis(150));
        ensure!(tone.0.try_wait()?.is_none(), "tone playback failed");
        let apps = super::applications()?;
        if let Some(found) = apps.into_iter().find(|a| a.pid == tone.0.id() && a.active) {
            break found;
        }
        ensure!(start.elapsed().as_secs() < 5, "no live session for tone");
    };

    let measure_case = |aec: bool| -> Result<(f32, bool)> {
        let host = cpal::default_host();
        let cues = Arc::new(CueBus::new(100));
        let speaker = playback(&host, None, Default::default(), &cues)?;
        let (mut mic_tx, mic_rx) = RingBuffer::new(FRAME_SAMPLES * 8);
        let (cmd_tx, commands) = mpsc::channel();
        let (outgoing, mut rx) = tokio::sync::mpsc::channel(128);
        let status = Arc::new(Mutex::new(Status::default()));
        let options = VoiceOptions {
            mode: CaptureMode::Continuous,
            input_gain: 100,
            output_volume: 100,
            activation_db: -42,
            receive_agc: true,
            application_volume: 100,
            processing: ProcessingOptions {
                noise: aec.then_some(NoiseSuppressionLevel::Moderate),
                echo_cancellation: aec,
                keyboard_suppression: aec,
            },
        };
        let worker = Worker {
            commands,
            incoming: None,
            shared_status: status.clone(),
            shared_route: Arc::new(Mutex::new(Arc::new(Route {
                epoch: 9,
                can_talk: true,
                outgoing: Some(outgoing),
                ..Default::default()
            }))),
            ptt: Arc::new(Mutex::new((0, false, false, 0))),
            monitor_input: Arc::new(AtomicBool::new(false)),
            cues: cues.clone(),
            input: Some("synthetic-mic".into()),
            output: None,
            options,
        };
        let task = thread::spawn(move || {
            let streams = Streams {
                capture: Some(Capture::synthetic(mic_rx)),
                playback: Some(speaker),
                input_fault: Default::default(),
                output_fault: Default::default(),
                input_error: None,
                output_error: None,
                inputs: vec![],
                outputs: vec![],
            };
            worker.run_with_streams(cpal::default_host(), streams, || true);
        });
        cmd_tx.send(Command::Share(Some(app.clone()))).unwrap();
        let mut decoder = opus::Decoder::new(RATE, opus::Channels::Mono)?;
        let mut samples = vec![];
        let mut frame = [0.; FRAME_SAMPLES];
        let mut saw_system = false;
        let t0 = Instant::now();
        let mut next_mic = t0;
        let deadline = t0 + Duration::from_secs(6);
        while samples.len() < 35 * FRAME_SAMPLES {
            ensure!(
                Instant::now() < deadline,
                "timed out waiting for shared audio"
            );
            let now = Instant::now();
            if now >= next_mic {
                next_mic += Duration::from_millis(20);
                for _ in 0..FRAME_SAMPLES {
                    let _ = mic_tx.push(0.0);
                }
            }
            let st = status.lock().unwrap().clone();
            saw_system |= st.echo_reference == EchoReference::System;
            if st.sharing.ready && (!aec || saw_system) {
                while let Ok(voice) = rx.try_recv() {
                    let len = decoder.decode_float(&voice.opus, &mut frame, false)?;
                    samples.extend_from_slice(&frame[..len]);
                }
            } else {
                while rx.try_recv().is_ok() {}
            }
            thread::sleep(Duration::from_millis(4));
        }
        drop(cmd_tx);
        task.join().unwrap();
        Ok((strength(&samples, 650.), saw_system))
    };

    let (sig_off, _) = measure_case(false)?;
    let (sig_on, saw_system) = measure_case(true)?;
    println!("650Hz AEC OFF={sig_off:.6}, AEC ON (System={saw_system})={sig_on:.6}");
    ensure!(saw_system, "SystemMix AEC did not activate");
    ensure!(
        sig_off > 0.002 && sig_on > sig_off * 0.75,
        "AEC degraded shared audio: off={sig_off}, on={sig_on}"
    );
    Ok(())
}
