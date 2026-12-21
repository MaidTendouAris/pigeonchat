//! One MFPlay instance per viewer. Only verified local files enter the native
//! player. The child HWND and all player calls live on the UI thread.
use anyhow::{Context as _, Result, bail};
use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{mem::ManuallyDrop, path::Path};
use windows::{
    Win32::{
        Foundation::HWND,
        Media::MediaFoundation::*,
        System::{
            Com::StructuredStorage::{
                PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0, PropVariantClear,
                PropVariantToInt64,
            },
            Variant::VT_I8,
        },
        UI::WindowsAndMessaging::*,
    },
    core::{HSTRING, w},
};

pub(super) struct Player {
    media: IMFPMediaPlayer,
    surface: Option<HWND>,
    layout: (i32, i32, i32),
}

fn seconds(mut value: PROPVARIANT) -> u64 {
    // SAFETY: owned PROPVARIANT returned by MFPlay, cleared exactly once.
    unsafe {
        let time = PropVariantToInt64(&value).unwrap_or_default();
        let _ = PropVariantClear(&mut value);
        time.max(0) as u64 / 10_000_000
    }
}

impl Player {
    pub fn open(path: &Path, video: bool, w: &Window) -> Result<Self> {
        let RawWindowHandle::Win32(handle) = HasWindowHandle::window_handle(w)
            .map_err(|_| anyhow::anyhow!("No video window"))?
            .as_raw()
        else {
            bail!("No video window")
        };
        let parent = HWND(handle.hwnd.get() as *mut _);
        let mut player = Self::on_surface(path, video, parent)?;
        player.resize(w, 44., 76.);
        Ok(player)
    }
    fn on_surface(path: &Path, video: bool, parent: HWND) -> Result<Self> {
        let mut instance = None;
        let file = HSTRING::from(path.as_os_str());
        // SAFETY: parent is the live GPUI viewer window. The child has no
        // application window procedure and is destroyed on the same thread.
        unsafe {
            let child = if video {
                Some(CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    w!(""),
                    WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
                    0,
                    0,
                    1,
                    1,
                    Some(parent),
                    None,
                    None,
                    None,
                )?)
            } else {
                None
            };
            if let Err(err) = MFPCreateMediaPlayer(
                &file,
                true,
                MFP_OPTION_NONE,
                None,
                child,
                Some(&mut instance),
            ) {
                if let Some(hwnd) = child {
                    let _ = DestroyWindow(hwnd);
                }
                return Err(err.into());
            }
            let result = Self {
                media: instance.context("No media player")?,
                surface: child,
                layout: (0, 0, 0),
            };
            Ok(result)
        }
    }
    pub fn resize(&mut self, w: &Window, top: f32, bottom: f32) {
        let Some(child) = self.surface else {
            return;
        };
        let scale = w.scale_factor();
        let size = w.viewport_size();
        let layout = (
            (top * scale).round() as i32,
            (f32::from(size.width) * scale).round() as i32,
            ((f32::from(size.height) - top - bottom).max(1.) * scale).round() as i32,
        );
        if self.layout != layout {
            self.layout = layout;
            // SAFETY: child is owned by this viewer. MFPlay redraws after resizing.
            unsafe {
                let _ = MoveWindow(child, 0, layout.0, layout.1, layout.2, true);
                let _ = self.media.UpdateVideo();
            }
        }
    }
    pub fn playing(&self) -> bool {
        // SAFETY: self holds the player reference until shutdown.
        unsafe { self.media.GetState() == Ok(MFP_MEDIAPLAYER_STATE_PLAYING) }
    }
    pub fn toggle(&self) -> Result<()> {
        // SAFETY: called from the owning UI thread only.
        unsafe {
            if self.playing() {
                self.media.Pause()?;
            } else {
                self.media.Play()?;
            }
        }
        Ok(())
    }
    pub fn times(&self) -> (u64, u64) {
        // SAFETY: MFPlay returns owned variants for the supported 100ns format.
        unsafe {
            (
                self.media
                    .GetPosition(&MFP_POSITIONTYPE_100NS)
                    .map(seconds)
                    .unwrap_or_default(),
                self.media
                    .GetDuration(&MFP_POSITIONTYPE_100NS)
                    .map(seconds)
                    .unwrap_or_default(),
            )
        }
    }
    pub fn seek(&self, time: u64) -> Result<()> {
        let position = PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_I8,
                    Anonymous: PROPVARIANT_0_0_0 {
                        hVal: (time as i64).saturating_mul(10_000_000),
                    },
                    ..Default::default()
                }),
            },
        };
        // SAFETY: position is an inline signed integer tagged VT_I8, valid for the call.
        unsafe {
            self.media.SetPosition(&MFP_POSITIONTYPE_100NS, &position)?;
        }
        Ok(())
    }
    pub fn volume(&self, volume: u8) {
        // SAFETY: live interface, gain clamped to MFPlay's [0,1] interval.
        unsafe {
            let _ = self.media.SetVolume(f32::from(volume.min(100)) / 100.);
        }
    }
}
impl Drop for Player {
    fn drop(&mut self) {
        // SAFETY: release playback before tearing down the child surface.
        unsafe {
            let _ = self.media.Shutdown();
            if let Some(hwnd) = self.surface.take() {
                let _ = DestroyWindow(hwnd);
            }
        }
    }
}

#[test]
#[ignore = "Requires a local silent MP4 test fixture and Windows Media Foundation"]
fn native_media_viewer_plays_and_seeks() -> Result<()> {
    use std::time::{Duration, Instant};
    use windows::Win32::System::Com::*;
    let path = std::path::PathBuf::from(
        std::env::var_os("PIGEON_TEST_VIDEO").context("PIGEON_TEST_VIDEO")?,
    );
    // SAFETY: use an invisible test-only parent on this COM thread.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let host = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            w!(""),
            WS_POPUP,
            0,
            0,
            480,
            270,
            None,
            None,
            None,
            None,
        )?;
        let result = (|| -> Result<()> {
            let player = Player::on_surface(
                &path,
                super::media(&path.to_string_lossy()) == super::Media::Video,
                host,
            )?;
            player.volume(0);
            let pump = |ready: &dyn Fn() -> bool| -> Result<()> {
                let start = Instant::now();
                while !ready() {
                    let mut msg = MSG::default();
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&msg);
                    }
                    if start.elapsed() > Duration::from_secs(6) {
                        bail!("player timed out at {:?}", player.times());
                    }
                    std::thread::sleep(Duration::from_millis(16));
                }
                Ok(())
            };
            pump(&|| player.playing() && player.times().0 >= 1)?;
            assert!(player.times().1 >= 3);
            player.toggle()?;
            pump(&|| !player.playing())?;
            player.seek(2)?;
            pump(&|| player.times().0 >= 2)?;
            player.toggle()?;
            pump(&|| player.playing())?;
            Ok(())
        })();
        DestroyWindow(host)?;
        CoUninitialize();
        result
    }
}
