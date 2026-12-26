use super::*;

#[test]
fn absolute_buckets_do_not_move_spikes_when_a_batch_arrives() {
    let mut history = History::default();
    for end in [
        1_000_000, 1_020_000, 1_031_000, 1_061_000, 1_081_000, 1_099_000,
    ] {
        history.push((10, 1), end);
    }
    let Frames::Live(first) = history.sample(1_099_000) else {
        panic!()
    };
    for i in 1..=25 {
        history.push((10, 1), 1_099_000 + i * 10_000);
    }
    let Frames::Live(next) = history.sample(1_349_000) else {
        panic!()
    };
    assert_eq!(first.graph.peaks[BARS - 1], 180);
    assert_eq!(first.graph.peaks[BARS - 1], next.graph.peaks[BARS - 4]);
}

#[test]
fn graph_scroll_is_continuous_across_batches_and_stalls() {
    let t = Instant::now();
    let mut playback = Playback::default();
    let mut graph = Graph {
        last: 10_000_000,
        chain: (10, 2),
        ..Default::default()
    };
    let mut previous = None;
    for i in 0..=100 {
        let ms = i * 10;
        let arrived = ms % 250 == 0;
        if arrived {
            graph.last = 10_000_000 + ms as i64 * 1000;
        }
        let now = t + Duration::from_millis(ms);
        if playback.tick(&graph, false, now, arrived) {
            let position = (graph.last / STEP_US) * STEP_US + playback.offset;
            if let Some((before, at)) = previous {
                assert_eq!(position - before, (ms - at) as i64 * 1000);
            }
            previous = Some((position, ms));
        }
    }
    let before = playback.offset;
    assert!(playback.tick(&graph, false, t + Duration::from_millis(1400), false));
    assert!(playback.offset >= before + 400_000 && playback.next.is_some());
    let last = playback.offset;
    playback.tick(&graph, false, t + Duration::from_secs(2), true);
    assert_eq!(playback.offset, last + 600_000);
    assert!(playback.next.is_some());
    playback.tick(&graph, false, t + Duration::from_secs(8), false);
    assert!(playback.next.is_none());
}

#[test]
fn latency_only_and_empty_layouts_do_not_start_a_sampler() {
    let mut prefs = OverlayPreferences {
        performance: true,
        metrics: OverlayMetrics {
            fps: false,
            frame_time: false,
            graph: false,
            average: false,
            low_1: false,
            low_01: false,
            cpu: false,
            gpu: false,
            ram: false,
            vram: false,
            latency: true,
            loss: false,
        },
        ..Default::default()
    };
    let mut panel = Panel::new(prefs, false);
    let mut worker = None;
    panel.connect(&mut worker, 123);
    assert!(worker.is_none() && panel.dirty);
    assert!(!panel.scroll(Instant::now()));
    prefs.metrics.latency = false;
    let mut empty = Panel::new(prefs, false);
    assert!(!empty.dirty);
    empty.connect(&mut worker, 123);
    assert!(worker.is_none());
}

#[test]
fn timing_uses_one_chain_and_waits_for_enough_low_samples() {
    let mut history = History::default();
    for i in 0..=999 {
        history.push((10, 1), i * 10_000);
        if i % 2 == 0 {
            history.push((10, 2), i * 10_000);
        }
        if i == 99 {
            let Frames::Live(t) = history.sample(i * 10_000) else {
                panic!()
            };
            assert_eq!((t.fps, t.low_1, t.low_01), (100, None, None));
        }
    }
    let Frames::Live(t) = history.sample(9_990_000) else {
        panic!()
    };
    assert_eq!((t.fps, t.low_1, t.low_01), (100, Some(100), None));
    history.push((10, 1), 10_040_000);
    let Frames::Live(t) = history.sample(10_040_000) else {
        panic!()
    };
    assert_eq!((t.fps, t.last_us, t.average), (96, 50_000, 100));
    assert_eq!((t.low_1, t.low_01), (Some(71), Some(20)));
    assert_eq!(t.graph.peaks[BARS - 1], 255);
    assert_eq!(t.graph.peaks[0], 60);
    assert_eq!(history.sample(12_000_000), Frames::NoPresents);
}

#[test]
fn interrupted_and_reordered_frames_do_not_pollute_a_new_window() {
    let mut history = History::default();
    for t in [500, 1_000, 2_001_000, 2_001_000, 2_000_500] {
        history.push((9, 1), t);
    }
    assert_eq!(history.sample(2_001_000), Frames::NoPresents);
    history.push((9, 1), 2_021_000);
    let Frames::Live(t) = history.sample(2_021_000) else {
        panic!()
    };
    assert_eq!((t.fps, t.average, t.low_1), (50, 50, None));
    assert_eq!(history.lost(), Frames::Lost);
    history.push((9, 1), 2_041_000);
    assert_eq!(history.sample(2_041_000), Frames::NoPresents);
}

#[test]
fn preview_is_local_and_chat_is_optional() {
    let prefs = OverlayPreferences {
        performance: true,
        ..Default::default()
    };
    let preview = Panel::new(prefs, true);
    assert!(preview.sample.preview && preview.rx.is_none());
    let mut panel = Panel::new(prefs, false);
    let (tx, rx) = watch::channel(Sample::default());
    panel.rx = Some(rx);
    let fallback = Sample {
        frames: Frames::Denied,
        load: Load {
            cpu: Some(20),
            ram_mib: Some(16000),
            ..Default::default()
        },
        ..Default::default()
    };
    tx.send(fallback).unwrap();
    panel.update(Some(NetworkStats {
        rtt_ms: 22,
        sent_packets: 200,
        lost_packets: 1,
        voice_received: 0,
        voice_sent: 0,
    }));
    assert_eq!(panel.sample.chat, Some((22, Some(5))));
    tx.send(fallback).unwrap();
    panel.update(None);
    assert_eq!(panel.sample, fallback);
    panel.dirty = false;
    tx.send(fallback).unwrap();
    panel.update(None);
    assert!(!panel.dirty);
    drop(panel);
    assert!(tx.is_closed());
}

#[test]
#[ignore = "reads live Windows system counters"]
fn live_resources() {
    let mut counters = resources::Resources::default();
    let extra = Extra {
        cpu_temp: true,
        gpu_temp: true,
        cpu_frequency: true,
        gpu_frequency: true,
        cpu_power: true,
        gpu_power: true,
        vram_frequency: true,
        gpu_fan: true,
        game_cpu: true,
        game_gpu: true,
        game_ram: true,
        game_vram: true,
    };
    let first = counters.sample_for(Default::default(), extra, std::process::id());
    thread::sleep(Duration::from_secs(1));
    let started = Instant::now();
    let next = counters.sample_for(Default::default(), extra, std::process::id());
    eprintln!("Warm physical counter sample: {:?}", started.elapsed());
    eprintln!("Windows counters {first:?} -> {next:?}");
    assert!(next.cpu.is_some_and(|p| p <= 100) && next.ram_mib.is_some_and(|v| v > 0));
    assert!(next.gpu.is_none_or(|p| p <= 100));
}

#[test]
#[ignore = "requires ETW permissions, traces only the test worker's offscreen D3D11 swap chain"]
fn live_present_stats() -> anyhow::Result<()> {
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    use windows::Win32::System::Threading::CREATE_NO_WINDOW;
    if std::env::var_os("PIGEONCHAT_DXGI_TEST_CHILD").is_some() {
        return submit_frames();
    }
    let mut child = Command::new(std::env::current_exe()?)
        .creation_flags(CREATE_NO_WINDOW.0)
        .args(["live_present_stats", "--ignored", "--nocapture"])
        .env("PIGEONCHAT_DXGI_TEST_CHILD", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let open =
        |pid| trace::Trace::start(pid).map_err(|error| anyhow::anyhow!("ETW start: {error:?}"));
    let mut trace = open(child.id())?;
    // Closing the pipe releases the test worker once the PID filter is ready.
    drop(child.stdin.take());
    let mut history = History::default();
    while child.try_wait()?.is_none() {
        thread::sleep(PERIOD);
        assert_ne!(trace.read(&mut history), Frames::Lost);
    }
    let result = child.wait_with_output()?;
    anyhow::ensure!(result.status.success(), "test worker failed");
    let output = String::from_utf8(result.stdout)?;
    let expected = output
        .lines()
        .find_map(|line| line.strip_prefix("submitted="))
        .ok_or_else(|| anyhow::anyhow!("missing test worker measurement"))?;
    let (rate, last) = expected.split_once(',').unwrap();
    let rate = rate.parse::<f64>()?;
    let last = last.parse::<u32>()?;
    for _ in 0..10 {
        if let Frames::Live(t) = trace.read(&mut history)
            && history.interval_count() == 120
        {
            eprintln!(
                "121 submissions, 120 intervals. Worker {rate:.2} FPS / {last} us, measured {} FPS / {} us",
                t.average, t.last_us
            );
            assert!((f64::from(t.average) - rate).abs() < 2.);
            assert!(t.last_us.abs_diff(last) < 2_000);
            assert!(t.low_1.is_some() && t.low_01.is_none());
            drop(trace);
            // A second session with the same name must open after teardown.
            drop(open(std::process::id())?);
            return Ok(());
        }
        thread::sleep(Duration::from_millis(60));
    }
    anyhow::bail!(
        "Expected 120 intervals, measured {}",
        history.interval_count()
    )
}

fn submit_frames() -> anyhow::Result<()> {
    use windows::Win32::Graphics::{
        Direct3D::D3D_DRIVER_TYPE_HARDWARE,
        Direct3D11::*,
        Dxgi::{Common::*, *},
    };
    let chain = unsafe {
        let mut device = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            Default::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
        let factory: IDXGIFactory2 = CreateDXGIFactory2(Default::default())?;
        factory.CreateSwapChainForComposition(
            &device.unwrap(),
            &DXGI_SWAP_CHAIN_DESC1 {
                Width: 64,
                Height: 64,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                Scaling: DXGI_SCALING_STRETCH,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            },
            None,
        )?
    };
    std::io::stdin().read_line(&mut String::new())?;
    let started = Instant::now();
    let mut previous = started;
    let count = if std::env::var_os("PIGEONCHAT_DXGI_BUDGET").is_some() {
        850
    } else {
        120
    };
    for i in 0..=count {
        if i != 0 {
            thread::sleep(Duration::from_millis(if i == count / 2 && count > 120 {
                600
            } else if i == count {
                34
            } else {
                10
            }));
        }
        let now = Instant::now();
        let result = unsafe { chain.Present(0, DXGI_PRESENT(0)) };
        anyhow::ensure!(result.0 == 0, "Present returned {result:?}");
        if i == count {
            let expected = count as f64 / (now - started).as_secs_f64();
            println!("\nsubmitted={expected},{}", (now - previous).as_micros());
        }
        previous = now;
    }
    Ok(())
}
