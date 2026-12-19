//! Per-process WASAPI loopback. Never fall back to a render endpoint's system mix.
use super::{Application, ProducerState};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{HashMap, HashSet},
    mem::ManuallyDrop,
    sync::mpsc,
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, FILETIME, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Media::Audio::*,
        System::{
            Com::{
                BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize, StructuredStorage::PROPVARIANT,
            },
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            Threading::{
                CreateEventW, GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
                WaitForSingleObject,
            },
            Variant::VT_BLOB,
        },
    },
    core::{HRESULT, Interface, PWSTR, Ref, implement},
};

struct Apartment;
impl Apartment {
    fn enter() -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        }
        Ok(Self)
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

// The loopback API includes descendants. Do not offer an ancestor which
// would capture the chat client itself along with unrelated children.
fn excluded() -> Result<HashSet<u32>> {
    let mut parents = HashMap::new();
    unsafe {
        let snapshot = Handle(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?);
        let mut p = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        Process32FirstW(snapshot.0, &mut p)?;
        loop {
            parents.insert(p.th32ProcessID, p.th32ParentProcessID);
            if Process32NextW(snapshot.0, &mut p).is_err() {
                break;
            }
        }
    }
    let mut banned = HashSet::from([0]);
    let mut pid = std::process::id();
    while banned.insert(pid) {
        let Some(&parent) = parents.get(&pid) else {
            break;
        };
        pid = parent;
    }
    Ok(banned)
}

fn process(pid: u32) -> Result<(Handle, Application)> {
    unsafe {
        let handle = Handle(OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        )?);
        let mut created = FILETIME::default();
        GetProcessTimes(
            handle.0,
            &mut created,
            &mut FILETIME::default(),
            &mut FILETIME::default(),
            &mut FILETIME::default(),
        )?;
        let mut path = [0u16; 2048];
        let mut len = path.len() as u32;
        QueryFullProcessImageNameW(
            handle.0,
            PROCESS_NAME_WIN32,
            PWSTR(path.as_mut_ptr()),
            &mut len,
        )?;
        let path = String::from_utf16_lossy(&path[..len as usize]);
        let name = path.rsplit('\\').next().unwrap_or(&path).to_owned();
        ensure!(
            !name.eq_ignore_ascii_case("pigeon-desktop.exe"),
            "不能共享通话客户端自身"
        );
        let created = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        Ok((
            handle,
            Application {
                pid,
                created,
                name,
                active: false,
            },
        ))
    }
}

pub(super) fn applications() -> Result<Vec<Application>> {
    let _com = Apartment::enter()?;
    let banned = excluded()?;
    let mut found = HashMap::<u32, Application>::new();
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let devices = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        for i in 0..devices.GetCount()? {
            let Ok(device) = devices.Item(i) else {
                continue;
            };
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else {
                continue;
            };
            let Ok(sessions) = manager.GetSessionEnumerator() else {
                continue;
            };
            for j in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(control) = sessions.GetSession(j) else {
                    continue;
                };
                let Ok(pid) = control
                    .cast::<IAudioSessionControl2>()
                    .and_then(|c| c.GetProcessId())
                else {
                    continue;
                };
                let Ok(state) = control.GetState() else {
                    continue;
                };
                if state == AudioSessionStateExpired || banned.contains(&pid) {
                    continue;
                }
                let Ok((_, app)) = process(pid) else { continue };
                found.entry(pid).or_insert(app).active |= state == AudioSessionStateActive;
            }
        }
    }
    let mut list: Vec<_> = found.into_values().collect();
    list.sort_by_cached_key(|app| (!app.active, app.name.to_lowercase(), app.pid));
    Ok(list)
}

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Activated(mpsc::Sender<()>);
impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(
        &self,
        _: Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows_core::Result<()> {
        let _ = self.0.send(());
        Ok(())
    }
}

fn activate(pid: u32) -> Result<IAudioClient> {
    let (tx, rx) = mpsc::channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Activated(tx).into();
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // VT_BLOB borrows the stack value for activation. PropVariantClear would
    // incorrectly attempt to free this memory with CoTaskMemFree.
    let mut prop = ManuallyDrop::new(PROPVARIANT::default());
    unsafe {
        let fields = &mut *prop.Anonymous.Anonymous;
        fields.vt = VT_BLOB;
        fields.Anonymous.blob = BLOB {
            cbSize: size_of_val(&params) as u32,
            pBlobData: std::ptr::from_mut(&mut params).cast(),
        };
        let operation = ActivateAudioInterfaceAsync(
            VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
            &IAudioClient::IID,
            Some(&*prop),
            &handler,
        )?;
        rx.recv_timeout(Duration::from_secs(8))
            .context("应用音频设备响应超时")?;
        let mut hr = HRESULT::default();
        let mut object = None;
        operation.GetActivateResult(&mut hr, &mut object)?;
        hr.ok()?;
        Ok(object.context("系统未返回音频接口")?.cast()?)
    }
}

pub(super) fn capture(app: &Application, mut pipe: ProducerState) -> Result<()> {
    let _com = Apartment::enter()?;
    ensure!(
        !excluded()?.contains(&app.pid),
        "不能共享通话客户端或其父进程"
    );
    let (process, actual) = process(app.pid).context("应用已关闭或无权访问，请刷新")?;
    ensure!(
        actual.created == app.created && actual.name == app.name,
        "应用已重启，请重新选择"
    );
    let event = Handle(unsafe { CreateEventW(None, false, false, None)? });
    let audio = activate(app.pid).context("无法启动应用捕获，请检查 Windows 版本与应用权限")?;
    if pipe.stopped() {
        return Ok(());
    }
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: 2,
        nSamplesPerSec: crate::RATE,
        nAvgBytesPerSec: crate::RATE * 4,
        nBlockAlign: 4,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    unsafe {
        audio.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK
                | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
            0,
            0,
            &format,
            None,
        )?;
        audio.SetEventHandle(event.0)?;
        let reader: IAudioCaptureClient = audio.GetService()?;
        ensure!(
            WaitForSingleObject(process.0, 0) == WAIT_TIMEOUT,
            "应用已退出"
        );
        audio.Start()?;
        pipe.ready();
        while !pipe.stopped() {
            let wait = WaitForSingleObject(event.0, 50);
            ensure!(
                WaitForSingleObject(process.0, 0) == WAIT_TIMEOUT,
                "应用已退出，共享已停止"
            );
            if wait == WAIT_TIMEOUT {
                continue;
            }
            ensure!(wait == WAIT_OBJECT_0, "无法等待应用音频");
            while !pipe.stopped() && reader.GetNextPacketSize()? != 0 {
                let mut data = std::ptr::null_mut();
                let mut frames = 0;
                let mut flags = 0;
                reader.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                if frames == 0 {
                    break;
                }
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    pipe.write(std::iter::repeat_n(0., frames as usize));
                } else {
                    // The shared stream above is interleaved, stereo PCM16.
                    // Consume the borrowed buffer before releasing it to WASAPI.
                    let samples =
                        std::slice::from_raw_parts(data.cast::<[i16; 2]>(), frames as usize);
                    pipe.write(
                        samples
                            .iter()
                            .map(|pair| (f32::from(pair[0]) + f32::from(pair[1])) / 65536.),
                    );
                }
                reader.ReleaseBuffer(frames)?;
            }
        }
        audio.Stop()?;
    }
    Ok(())
}
