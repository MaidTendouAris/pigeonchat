//! Local AEC reference only. This stream has no connection to application sharing.
use super::*;
use std::{sync::mpsc, time::Duration};

const RETRY: Duration = Duration::from_secs(2);
const STALL: Duration = Duration::from_millis(150);

pub(super) struct SystemMix {
    device: cpal::Device,
    format: cpal::SupportedStreamConfig,
    session: Option<Session>,
    retry_at: Option<Instant>,
}

struct Session {
    // Disconnecting the channel stops the stream on its owning thread.
    _stop: mpsc::Sender<()>,
    fault: StreamFault,
    samples: Consumer<[f32; 2]>,
    latency_ms: Arc<AtomicU32>,
    resampler: Resampler<2>,
    started: Instant,
    last_packet: Option<Instant>,
}

impl SystemMix {
    pub(super) fn new(device: cpal::Device, format: cpal::SupportedStreamConfig) -> Option<Self> {
        matches!(device.as_inner(), cpal::platform::DeviceInner::Wasapi(_)).then_some(Self {
            device,
            format,
            session: None,
            retry_at: None,
        })
    }

    pub(super) fn poll(&mut self, enabled: bool, now: Instant) -> bool {
        if !enabled {
            self.session = None;
            self.retry_at = None;
            return false;
        }
        if self.session.is_none() && self.retry_at.is_none_or(|at| now >= at) {
            self.session = Session::start(self.device.clone(), self.format, now).ok();
            self.retry_at = Some(now + RETRY);
        }
        let Some(session) = &mut self.session else {
            return false;
        };
        if !session.alive(now) {
            self.session = None;
            self.retry_at = Some(now + RETRY);
            return false;
        }
        session.last_packet.is_some()
    }

    pub(super) fn drain(&mut self, mut emit: impl FnMut([f32; 2])) -> u32 {
        let Some(session) = &mut self.session else {
            return 0;
        };
        while let Ok(frame) = session.samples.pop() {
            session.resampler.push_frame(frame, &mut emit);
        }
        session.latency_ms.load(Ordering::Relaxed)
    }
}

impl Session {
    fn alive(&mut self, now: Instant) -> bool {
        if self.fault.get().is_some() || self.samples.is_abandoned() {
            return false;
        }
        // A silent packet is valid. Only missing callbacks imply a stalled stream.
        if !self.samples.is_empty() {
            self.last_packet = Some(now);
        }
        match self.last_packet {
            Some(last) => now.duration_since(last) < STALL,
            None => now.duration_since(self.started) < RETRY,
        }
    }

    fn start(
        device: cpal::Device,
        format: cpal::SupportedStreamConfig,
        now: Instant,
    ) -> Result<Self> {
        let config = format.config();
        let (producer, samples) = RingBuffer::new(config.sample_rate as usize * 120 / 1000);
        let (stop, stopped) = mpsc::channel();
        let fault = StreamFault::default();
        let latency_ms = Arc::new(AtomicU32::new(0));
        let session = Self {
            _stop: stop,
            fault: fault.clone(),
            samples,
            latency_ms: latency_ms.clone(),
            resampler: Resampler::new(config.sample_rate, RATE),
            started: now,
            last_packet: None,
        };
        // Driver activation and teardown must not block the 20 ms voice worker.
        // CPAL sets AUDCLNT_STREAMFLAGS_LOOPBACK for an input stream built on
        // the WASAPI *render* device. Use the exact device and format of playback.
        std::thread::Builder::new()
            .name("pigeon-aec-loopback".into())
            .spawn(move || -> Result<()> {
                let stream = with_format!(
                    format.sample_format(),
                    open,
                    &device,
                    config,
                    producer,
                    latency_ms,
                    fault
                )?;
                if stopped.try_recv() == Err(mpsc::TryRecvError::Empty) {
                    stream.play()?;
                    let _ = stopped.recv();
                }
                Ok(())
            })?;
        Ok(session)
    }
}

fn open<T: SizedSample>(
    device: &cpal::Device,
    config: StreamConfig,
    mut samples: Producer<[f32; 2]>,
    latency_ms: Arc<AtomicU32>,
    fault: StreamFault,
) -> Result<cpal::Stream>
where
    f32: FromSample<T>,
{
    Ok(device.build_input_stream(
        config,
        move |data: &[T], info| {
            latency_ms.store(capture_latency_ms(info), Ordering::Relaxed);
            for frame in data.chunks_exact(usize::from(config.channels)) {
                if samples.push(stereo(frame)).is_err() {
                    break;
                }
            }
        },
        move |error| record_fault(&fault, error),
        Some(Duration::from_secs(1)),
    )?)
}

fn stereo<T: SizedSample>(frame: &[T]) -> [f32; 2]
where
    f32: FromSample<T>,
{
    let convert = |s: T| {
        let s = f32::from_sample(s);
        if s.is_finite() {
            s.clamp(-1.0, 1.0)
        } else {
            0.0
        }
    };
    let left = convert(frame[0]);
    if frame.len() == 1 {
        return [left; 2];
    }
    let right = convert(frame[1]);
    if frame.len() == 2 {
        return [left, right];
    }
    // Include center and surround content even when the endpoint has no channel mask.
    let extra = frame[2..].iter().copied().map(convert).sum::<f32>() * 0.5;
    [left, right].map(|s| (s + extra) * (2.0 / frame.len() as f32))
}

#[cfg(test)]
mod tests;
