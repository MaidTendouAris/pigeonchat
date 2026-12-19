//! Native, real-time DXGI/D3D9 Present telemetry. No game handles, injected
//! modules, trace files or system-wide fallback if PID filtering fails.
use super::{Frames, History};
#[cfg(test)]
mod tests;
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{ERROR_ACCESS_DENIED, ERROR_PRIVILEGE_NOT_HELD, ERROR_SUCCESS, WIN32_ERROR},
        System::{
            Diagnostics::Etw::*,
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        },
    },
    core::{GUID, PCWSTR, PWSTR},
};

const DXGI: GUID = GUID::from_u128(0xca11c036_0102_4a2d_a6ad_f03cfed5d3c9);
const D3D9: GUID = GUID::from_u128(0x783aca0a_790e_4d7f_8451_aa850511c6b9);
const QUEUE: usize = 4096;

fn check(result: WIN32_ERROR) -> Result<(), Frames> {
    match result {
        ERROR_SUCCESS => Ok(()),
        ERROR_ACCESS_DENIED | ERROR_PRIVILEGE_NOT_HELD => Err(Frames::Denied),
        _ => Err(Frames::Unavailable),
    }
}

#[repr(C)]
struct Properties {
    base: EVENT_TRACE_PROPERTIES,
    name: [u16; 128],
    file: [u16; 128],
}

impl Properties {
    fn new() -> Self {
        Self {
            base: EVENT_TRACE_PROPERTIES {
                Wnode: WNODE_HEADER {
                    BufferSize: size_of::<Self>() as u32,
                    Flags: WNODE_FLAG_TRACED_GUID,
                    ClientContext: 1, // QPC, paired with PROCESS_TRACE_MODE_RAW_TIMESTAMP
                    ..Default::default()
                },
                BufferSize: 16, // KiB
                MinimumBuffers: 4,
                MaximumBuffers: 16,
                // Isolate Present events from write failures in other ETW
                // sessions. PID filtering keeps a shared buffer sufficient.
                LogFileMode: EVENT_TRACE_REAL_TIME_MODE
                    | EVENT_TRACE_NO_PER_PROCESSOR_BUFFERING
                    | EVENT_TRACE_INDEPENDENT_SESSION_MODE,
                FlushTimer: 1,
                LoggerNameOffset: std::mem::offset_of!(Self, name) as u32,
                ..Default::default()
            },
            name: [0; 128],
            file: [0; 128],
        }
    }
}

struct Controller(CONTROLTRACE_HANDLE);

impl Controller {
    fn start(name: PCWSTR) -> Result<Self, Frames> {
        let mut handle = CONTROLTRACE_HANDLE::default();
        let mut props = Properties::new();
        check(unsafe { StartTraceW(&mut handle, name, &mut props.base) })?;
        Ok(Self(handle))
    }

    fn enable<const N: usize>(
        &self,
        provider: &GUID,
        pid: u32,
        ids: [u16; N],
    ) -> Result<(), Frames> {
        // EVENT_FILTER_EVENT_ID ends in a variable-length array of u16 IDs.
        #[repr(C)]
        struct Ids<const N: usize> {
            include: u8,
            reserved: u8,
            count: u16,
            ids: [u16; N],
        }
        let filter = Ids {
            include: 1,
            reserved: 0,
            count: N as u16,
            ids,
        };
        let mut filters = [
            EVENT_FILTER_DESCRIPTOR {
                Ptr: (&raw const pid) as u64,
                Size: size_of::<u32>() as u32,
                Type: EVENT_FILTER_TYPE_PID,
            },
            EVENT_FILTER_DESCRIPTOR {
                Ptr: (&raw const filter) as u64,
                Size: size_of_val(&filter) as u32,
                Type: EVENT_FILTER_TYPE_EVENT_ID,
            },
        ];
        let params = ENABLE_TRACE_PARAMETERS {
            Version: ENABLE_TRACE_PARAMETERS_VERSION_2,
            EnableProperty: EVENT_ENABLE_PROPERTY_IGNORE_KEYWORD_0,
            EnableFilterDesc: filters.as_mut_ptr(),
            FilterDescCount: filters.len() as u32,
            ..Default::default()
        };
        // Both native manifests put Present events under the Events keyword.
        check(unsafe {
            EnableTraceEx2(
                self.0,
                provider,
                EVENT_CONTROL_CODE_ENABLE_PROVIDER.0,
                TRACE_LEVEL_INFORMATION as u8,
                2,
                0,
                1000,
                Some(&params),
            )
        })
    }
}

impl Drop for Controller {
    fn drop(&mut self) {
        let mut props = Properties::new();
        // Never stop another application's session by name.
        unsafe {
            let _ = ControlTraceW(self.0, None, &mut props.base, EVENT_TRACE_CONTROL_STOP);
        }
    }
}

#[derive(Clone, Copy)]
struct Present {
    key: (u16, u64),
    qpc: i64,
}

struct Consumer {
    pid: u32,
    pending: HashMap<(u32, u16), Present>,
    tx: mpsc::SyncSender<Present>,
    overflow: Arc<AtomicBool>,
}

impl Consumer {
    fn record(&mut self, h: &EVENT_HEADER, bytes: &[u8]) {
        if h.ProcessId != self.pid || h.EventDescriptor.Version != 0 {
            return;
        }
        let id = h.EventDescriptor.Id;
        let start = match (h.ProviderId, id) {
            (DXGI, 42 | 43) => 42,
            (DXGI, 55 | 56) => 55,
            (D3D9, 1 | 2) => 1,
            _ => return,
        };
        let key = (h.ThreadId, start);
        if id == start {
            self.pending.remove(&key);
            let narrow = h.Flags & EVENT_HEADER_FLAG_32_BIT_HEADER as u16 != 0;
            let width = if narrow { 4 } else { 8 };
            // Manifest v0: swap-chain pointer, flags, optional fields.
            if bytes.len() < width + 4 {
                return;
            }
            let mut ptr = [0; 8];
            ptr[..width].copy_from_slice(&bytes[..width]);
            let chain = u64::from_le_bytes(ptr);
            // DXGI_PRESENT_TEST only probes whether Present would succeed.
            if chain == 0 || (h.ProviderId == DXGI && bytes[width] & 1 != 0) {
                return;
            }
            if self.pending.len() >= 128 {
                self.pending.clear();
                self.overflow.store(true, Ordering::Relaxed);
            }
            self.pending.insert(
                key,
                Present {
                    key: (if start == 1 { 9 } else { 10 }, chain),
                    qpc: h.TimeStamp,
                },
            );
        } else if let Some(present) = self.pending.remove(&key)
            && bytes.starts_with(&0u32.to_le_bytes()) // S_OK only. Skip occluded and failed calls.
            && h.TimeStamp >= present.qpc
            && self.tx.try_send(present).is_err()
        {
            self.overflow.store(true, Ordering::Relaxed);
        }
    }
}

unsafe extern "system" fn callback(record: *mut EVENT_RECORD) {
    // ETW supplies the event bytes for this synchronous call. One ProcessTrace
    // thread owns the boxed context until all callbacks have returned.
    unsafe {
        let Some(record) = record.as_ref() else {
            return;
        };
        if record.UserData.is_null() || record.UserContext.is_null() {
            return;
        }
        let consumer = &mut *record.UserContext.cast::<Consumer>();
        let bytes = std::slice::from_raw_parts(
            record.UserData.cast::<u8>(),
            usize::from(record.UserDataLength),
        );
        consumer.record(&record.EventHeader, bytes);
    }
}

pub(super) struct Trace {
    controller: Controller,
    handle: PROCESSTRACE_HANDLE,
    worker: Option<thread::JoinHandle<()>>,
    rx: mpsc::Receiver<Present>,
    overflow: Arc<AtomicBool>,
    lost: (u32, u32),
    frequency: i64,
    started: Instant,
}

impl Trace {
    pub(super) fn start(pid: u32) -> Result<Self, Frames> {
        if pid == 0 {
            return Err(Frames::Unavailable);
        }
        let mut frequency = 0;
        if unsafe { QueryPerformanceFrequency(&mut frequency) }.is_err() || frequency <= 0 {
            return Err(Frames::Unavailable);
        }
        let mut name: Vec<u16> = format!("PigeonChat-Frames-{}\0", std::process::id())
            .encode_utf16()
            .collect();
        let controller = Controller::start(PCWSTR(name.as_ptr()))?;
        controller.enable(&DXGI, pid, [42, 43, 55, 56])?;
        controller.enable(&D3D9, pid, [1, 2])?;
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let overflow = Arc::new(AtomicBool::new(false));
        let mut context = Box::new(Consumer {
            pid,
            pending: HashMap::new(),
            tx,
            overflow: overflow.clone(),
        });
        let mut log = EVENT_TRACE_LOGFILEW {
            LoggerName: PWSTR(name.as_mut_ptr()),
            Context: std::ptr::from_mut(context.as_mut()).cast(),
            Anonymous1: EVENT_TRACE_LOGFILEW_0 {
                ProcessTraceMode: PROCESS_TRACE_MODE_REAL_TIME
                    | PROCESS_TRACE_MODE_EVENT_RECORD
                    | PROCESS_TRACE_MODE_RAW_TIMESTAMP,
            },
            Anonymous2: EVENT_TRACE_LOGFILEW_1 {
                EventRecordCallback: Some(callback),
            },
            ..Default::default()
        };
        let handle = unsafe { OpenTraceW(&mut log) };
        if handle.Value == u64::MAX {
            return Err(
                match unsafe { windows::Win32::Foundation::GetLastError() } {
                    ERROR_ACCESS_DENIED | ERROR_PRIVILEGE_NOT_HELD => Frames::Denied,
                    _ => Frames::Unavailable,
                },
            );
        }
        let worker = thread::Builder::new()
            .name("pigeon-presents".into())
            .spawn(move || {
                unsafe {
                    let _ = ProcessTrace(&[handle], None, None);
                }
                drop(context);
                drop(name);
            })
            .map_err(|_| {
                unsafe {
                    let _ = CloseTrace(handle);
                }
                Frames::Unavailable
            })?;
        Ok(Self {
            controller,
            handle,
            worker: Some(worker),
            rx,
            overflow,
            frequency,
            lost: (0, 0),
            started: Instant::now(),
        })
    }

    fn micros(&self, qpc: i64) -> i64 {
        (i128::from(qpc) * 1_000_000 / i128::from(self.frequency)) as i64
    }

    pub(super) fn read(&mut self, history: &mut History) -> Frames {
        let mut props = Properties::new();
        let mut now = 0;
        if self
            .worker
            .as_ref()
            .is_some_and(thread::JoinHandle::is_finished)
            || unsafe {
                ControlTraceW(
                    self.controller.0,
                    None,
                    &mut props.base,
                    EVENT_TRACE_CONTROL_FLUSH,
                )
            } != ERROR_SUCCESS
            || unsafe { QueryPerformanceCounter(&mut now) }.is_err()
        {
            return Frames::Unavailable;
        }
        let lost = (props.base.EventsLost, props.base.RealTimeBuffersLost);
        if self.overflow.swap(false, Ordering::Relaxed) || self.lost != lost {
            self.lost = lost;
            self.rx.try_iter().take(QUEUE).for_each(drop);
            return history.lost();
        }
        for present in self.rx.try_iter().take(QUEUE) {
            history.push(present.key, self.micros(present.qpc));
        }
        match history.sample(self.micros(now)) {
            Frames::NoPresents if self.started.elapsed() < Duration::from_secs(2) => {
                Frames::Waiting
            }
            frames => frames,
        }
    }
}

impl Drop for Trace {
    fn drop(&mut self) {
        // CloseTrace interrupts the blocking ProcessTrace. Controller::drop
        // stops our session after the consumer has finished.
        unsafe {
            let _ = CloseTrace(self.handle);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
