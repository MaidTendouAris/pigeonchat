//! Real-time, local-only microphone sidetone check.
use super::{Duration, FRAME_SAMPLES, Instant};
use std::collections::VecDeque;

const MAX_BUFFERED_FRAMES: usize = 3;
const STALL_TIMEOUT: Duration = Duration::from_secs(4);
const TAIL: Duration = Duration::from_millis(350);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TestPhase {
    #[default]
    Idle,
    Monitoring,
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct MicTestStatus {
    pub phase: TestPhase,
    pub peak_db: Option<i8>,
    pub error: Option<&'static str>,
}

impl MicTestStatus {
    pub fn active(&self) -> bool {
        self.phase == TestPhase::Monitoring
    }
}

#[derive(Default)]
pub(super) struct MicTest {
    pub status: MicTestStatus,
    queue: VecDeque<[f32; FRAME_SAMPLES]>,
    last_frame: Option<Instant>,
    resume_after: Option<Instant>,
}

impl MicTest {
    pub fn start(&mut self, now: Instant) {
        *self = Self {
            queue: VecDeque::with_capacity(MAX_BUFFERED_FRAMES),
            last_frame: Some(now),
            status: MicTestStatus {
                phase: TestPhase::Monitoring,
                peak_db: None,
                error: None,
            },
            resume_after: None,
        };
    }

    pub fn cancel(&mut self, now: Instant, error: Option<&'static str>) {
        let peak_db = error.is_none().then_some(self.status.peak_db).flatten();
        *self = Self {
            queue: VecDeque::new(),
            last_frame: None,
            resume_after: Some(now + TAIL),
            status: MicTestStatus {
                phase: TestPhase::Idle,
                peak_db,
                error,
            },
        };
    }

    pub fn local_only(&self, now: Instant) -> bool {
        self.status.active() || self.resume_after.is_some_and(|until| now < until)
    }

    pub fn monitoring(&self) -> bool {
        self.status.active()
    }

    pub fn check(&mut self, now: Instant, visible: bool, devices_ok: bool) -> bool {
        if !self.status.active() {
            return false;
        }
        let error = if !visible {
            None
        } else if !devices_ok {
            Some("测试中止，请检查输入、输出设备和播放音量")
        } else if self
            .last_frame
            .is_some_and(|last| now.duration_since(last) >= STALL_TIMEOUT)
        {
            Some("未能按时收到麦克风数据，请检查设备与录音权限")
        } else {
            return false;
        };
        self.cancel(now, error);
        true
    }

    pub fn push(&mut self, frame: &[f32], now: Instant) {
        if !self.monitoring() {
            return;
        }
        debug_assert_eq!(frame.len(), FRAME_SAMPLES);
        self.last_frame = Some(now);
        let db = super::frame_db(frame);
        self.status.peak_db = Some(self.status.peak_db.unwrap_or(-90).max(db));
        let mut copy = [0.0; FRAME_SAMPLES];
        copy.copy_from_slice(frame);
        while self.queue.len() >= MAX_BUFFERED_FRAMES {
            self.queue.pop_front();
        }
        self.queue.push_back(copy);
    }

    pub fn play(&mut self, output: &mut [f32]) {
        if !self.monitoring() {
            return;
        }
        debug_assert_eq!(output.len(), FRAME_SAMPLES);
        let Some(monitored) = self.queue.pop_front() else {
            return;
        };
        for (sample, value) in output.iter_mut().zip(monitored) {
            *sample = (*sample + value).clamp(-1., 1.);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_processed_mic_frames_in_real_time_with_bounded_latency() {
        let mut t = MicTest::default();
        let start = Instant::now();
        t.start(start);
        let mut processor = crate::Processor::new(
            crate::ProcessingOptions::default(),
            crate::EchoReference::Inactive,
        );

        let mut frame = [0.2; FRAME_SAMPLES];
        frame[0] = 0.8;
        crate::process_mic_frame(&mut processor, &mut frame, 0.5, 0);

        t.push(&frame, start + Duration::from_millis(20));
        assert_eq!(t.status.phase, TestPhase::Monitoring);
        assert_eq!(t.status.peak_db, Some(-20));
        assert!(t.local_only(start + Duration::from_millis(20)));

        let mut out = [0.0; FRAME_SAMPLES];
        t.play(&mut out);
        assert_eq!(out, frame);

        // Overflowing the bounded queue drops oldest frames so latency never grows unboundedly.
        for n in 1..=5 {
            let value = n as f32 * 0.1;
            t.push(
                &[value; FRAME_SAMPLES],
                start + Duration::from_millis(20 * n),
            );
        }
        assert_eq!(t.queue.len(), MAX_BUFFERED_FRAMES);
        let mut first = [0.0; FRAME_SAMPLES];
        t.play(&mut first);
        assert!((first[0] - 0.3).abs() < 1e-6);

        let stopped = start + Duration::from_millis(200);
        t.cancel(stopped, None);
        assert!(!t.status.active());
        assert!(t.queue.is_empty());
        assert_eq!(t.status.peak_db, Some(-6));
        assert!(t.local_only(stopped + Duration::from_millis(100)));
        assert!(!t.local_only(stopped + Duration::from_millis(400)));
    }

    #[test]
    fn cancel_page_exit_timeout_and_device_loss_stop_monitoring() {
        let now = Instant::now();
        for (visible, ok, secs) in [(false, true, 1), (true, false, 1), (true, true, 5)] {
            let mut t = MicTest::default();
            t.start(now);
            t.push(&[0.5; FRAME_SAMPLES], now);
            let end = now + Duration::from_secs(secs);
            assert!(t.check(end, visible, ok));
            assert!(t.local_only(end));
            assert!(!t.status.active() && t.queue.is_empty());
            assert_eq!(t.status.error.is_some(), visible);
            let mut out = [0.; FRAME_SAMPLES];
            t.play(&mut out);
            assert_eq!(out, [0.; FRAME_SAMPLES]);
        }
    }
}
