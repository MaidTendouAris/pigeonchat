//! Small independent layered windows on the GPUI thread. Windows retains the
//! last pixels; there is no swap chain, extra message pump or frame callback.
mod games;
pub(super) use games::Probe;
mod monitor;
use super::options::{Extra, Options};
use super::{
    Kind, Message, Tone, Voice,
    performance::{Frames, Sample},
};
use anyhow::{Result, ensure};
use monitor::Monitor;
use pigeon_client::{OverlayPosition, OverlayPreferences};
use windows::{
    Win32::{
        Foundation::{HWND, POINT, RECT, SIZE},
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::*,
        },
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::*,
        },
    },
    core::{Owned, w},
};

const VOICE_WIDTH: i32 = 246;
const MAX_VOICE_HEIGHT: i32 = 38 + 26 * super::MAX_SPEAKERS as i32;
const MESSAGE_WIDTH: i32 = 312;
const CANVAS_HEIGHT: i32 = 384;
const GAP: i32 = 6;
const MARGIN: i32 = 18;
const BG: u32 = 0x101c30;
const WHITE: u32 = 0xf4f8ff;
const MINT: u32 = 0x59efbe;
const VIOLET: u32 = 0xc1adff;
const BLUE: u32 = 0x91caff;
const CORAL: u32 = 0xff9da2;

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub(super) struct Target {
    window: HWND,
    pub(super) pid: u32,
    bounds: RECT,
    dpi: u32,
}

fn covers(client: RECT, screen: RECT) -> bool {
    client.left.abs_diff(screen.left) <= 2
        && client.top.abs_diff(screen.top) <= 2
        && client.right.abs_diff(screen.right) <= 2
        && client.bottom.abs_diff(screen.bottom) <= 2
}

impl Target {
    pub(super) fn foreground(
        preview: bool,
        probe: &mut Probe,
        options: &Options,
        prefs: OverlayPreferences,
    ) -> Option<Self> {
        unsafe {
            let window = GetForegroundWindow();
            if window.is_invalid()
                || window == GetShellWindow()
                || window == GetDesktopWindow()
                || !IsWindowVisible(window).as_bool()
                || IsIconic(window).as_bool()
            {
                return None;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(window, Some(&mut pid));
            if pid == 0 || (pid == std::process::id()) != preview {
                return None;
            }
            let target = Self::inspect_with(window, pid, preview, probe, options)?;
            target.fitted(options, prefs, probe)
        }
    }

    #[cfg(test)]
    fn inspect(window: HWND, preview: bool) -> Option<Self> {
        Self::inspect_with(
            window,
            0,
            preview,
            &mut Probe::default(),
            &Options::default(),
        )
    }

    fn inspect_with(
        window: HWND,
        pid: u32,
        preview: bool,
        probe: &mut Probe,
        options: &Options,
    ) -> Option<Self> {
        unsafe {
            let mut class = [0u16; 64];
            let n = GetClassNameW(window, &mut class) as usize;
            if n == 0
                || [
                    w!("Progman"),
                    w!("WorkerW"),
                    w!("Shell_TrayWnd"),
                    w!("Shell_SecondaryTrayWnd"),
                ]
                .iter()
                .any(|name| name.as_wide() == &class[..n])
            {
                return None;
            }
            let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONULL);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            GetMonitorInfoW(monitor, &mut info).ok().ok()?;
            let mut bounds = if preview { info.rcWork } else { info.rcMonitor };
            if !preview {
                let mut rect = RECT::default();
                GetClientRect(window, &mut rect).ok()?;
                let mut origin = POINT::default();
                ClientToScreen(window, &mut origin).ok().ok()?;
                let client = RECT {
                    left: origin.x,
                    top: origin.y,
                    right: origin.x + rect.right,
                    bottom: origin.y + rect.bottom,
                };
                let full = covers(client, bounds);
                if !probe.accepts(window, pid, &class[..n], full, options) {
                    return None;
                }
                // Follow only the visible client area on the main monitor.
                // Never cover title bars or the desktop across a monitor edge.
                if !full {
                    bounds.left = bounds.left.max(client.left);
                    bounds.top = bounds.top.max(client.top);
                    bounds.right = bounds.right.min(client.right);
                    bounds.bottom = bounds.bottom.min(client.bottom);
                }
            }
            let (mut dpi, mut y) = (96, 96);
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut y);
            Some(Self {
                window,
                pid,
                bounds,
                dpi: dpi.clamp(96, 384),
            })
        }
    }

    pub(super) fn same_window(self, other: Self) -> bool {
        self.window == other.window && self.pid == other.pid
    }

    fn fitted(
        mut self,
        options: &Options,
        prefs: OverlayPreferences,
        probe: &mut Probe,
    ) -> Option<Self> {
        let width = self.bounds.right - self.bounds.left;
        let height = self.bounds.bottom - self.bounds.top;
        if width < 320 || height < 200 {
            return None;
        }
        let panel = probe.dimensions(prefs, options.extra);
        // Reserve the largest transient stack, so the UI never resizes when a
        // speaker or notification appears. Opposite columns may share height.
        let mut left = if prefs.voice { VOICE_WIDTH } else { 0 };
        let mut right = if prefs.messages { MESSAGE_WIDTH } else { 0 };
        let mut left_height = if prefs.voice {
            MAX_VOICE_HEIGHT + GAP
        } else {
            0
        };
        let mut right_height = if prefs.messages {
            (62 + GAP) * super::MAX_MESSAGES as i32
        } else {
            0
        };
        if let Some((w, h)) = panel {
            if matches!(
                prefs.position,
                OverlayPosition::TopLeft | OverlayPosition::BottomLeft
            ) {
                left = left.max(w);
                left_height += h;
            } else {
                right = right.max(w);
                right_height += h;
            }
        }
        let desired = (self.dpi * u32::from(options.scale.clamp(60, 200)) + 50) / 100;
        let max_dpi = ((width - 4) * 96 / (left + right + GAP + 2 * MARGIN))
            .min((height - 4) * 96 / (left_height.max(right_height) + 2 * MARGIN));
        self.dpi = desired.min(max_dpi as u32);
        (self.dpi >= 48).then_some(self)
    }

    fn px(self, value: i32) -> i32 {
        (value * self.dpi as i32 + 48) / 96
    }

    fn position(
        self,
        size: SIZE,
        corner: Corner,
        position: OverlayPosition,
        monitor_height: i32,
    ) -> POINT {
        use OverlayPosition::*;
        let margin = self.px(MARGIN);
        let left = self.bounds.left + margin;
        let right = (self.bounds.right - margin - size.cx).max(left);
        let top = self.bounds.top + margin;
        let bottom = (self.bounds.bottom - margin - size.cy).max(top);
        let reserve = if monitor_height == 0 {
            0
        } else {
            self.px(monitor_height) + self.px(GAP)
        };
        match corner {
            Corner::Performance => POINT {
                x: if matches!(position, TopLeft | BottomLeft) {
                    left
                } else {
                    right
                },
                y: if matches!(position, TopLeft | TopRight) {
                    top
                } else {
                    bottom
                },
            },
            Corner::Messages => POINT {
                x: right,
                y: if position == BottomRight {
                    (bottom - reserve).max(top)
                } else {
                    bottom
                },
            },
            Corner::Voice => {
                // Pin the header, independent of how many speakers are listed.
                let min = top + if position == TopLeft { reserve } else { 0 };
                let max = self.bounds.bottom
                    - margin
                    - self.px(MAX_VOICE_HEIGHT)
                    - if position == BottomLeft { reserve } else { 0 };
                let y = self.bounds.top + (self.bounds.bottom - self.bounds.top) * 35 / 100;
                POINT {
                    x: left,
                    y: y.clamp(min, max.max(min)),
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Corner {
    Voice,
    Messages,
    Performance,
}

struct Layer(HWND);

impl Layer {
    fn show(
        slot: &mut Option<Self>,
        origin: POINT,
        size: SIZE,
        source: HDC,
        corner: Corner,
        alpha: u8,
    ) -> Result<()> {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // The STATIC class needs no Rust callback or external lifetime. The
        // layered + transparent pair also passes input to other processes.
        unsafe {
            let layer = match slot {
                Some(layer) => layer,
                None => slot.insert(Self(CreateWindowExW(
                    WS_EX_NOACTIVATE
                        | WS_EX_LAYERED
                        | WS_EX_TRANSPARENT
                        | WS_EX_TOPMOST
                        | WS_EX_TOOLWINDOW,
                    w!("STATIC"),
                    match corner {
                        Corner::Voice => w!("PigeonChat Voice"),
                        Corner::Messages => w!("PigeonChat Messages"),
                        Corner::Performance => w!("PigeonChat Performance"),
                    },
                    WS_POPUP,
                    origin.x,
                    origin.y,
                    size.cx,
                    size.cy,
                    None,
                    None,
                    None,
                    None,
                )?)),
            };
            UpdateLayeredWindow(
                layer.0,
                None,
                Some(&origin),
                Some(&size),
                Some(source),
                Some(&POINT::default()),
                Default::default(),
                Some(&blend),
                ULW_ALPHA,
            )?;
            if !IsWindowVisible(layer.0).as_bool() {
                SetWindowPos(
                    layer.0,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                )?;
            }
        }
        Ok(())
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        // Only destroyed by the GPUI thread which created this window.
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

pub(super) struct Display {
    canvas: Canvas,
    position: OverlayPosition,
    monitor: Option<Monitor>,
    voice_image: Option<MemoryDc>,
    top: Option<Layer>,
    bottom: Option<Layer>,
    stats: Option<Layer>,
}

impl Display {
    pub(super) fn reposition(&mut self, target: Target) -> bool {
        if target.dpi != self.canvas.target.dpi {
            return false;
        }
        for (corner, layer) in [
            (Corner::Voice, &self.top),
            (Corner::Messages, &self.bottom),
            (Corner::Performance, &self.stats),
        ] {
            let Some(layer) = layer else { continue };
            let mut bounds = RECT::default();
            unsafe {
                if GetWindowRect(layer.0, &mut bounds).is_err() {
                    return false;
                }
                let size = SIZE {
                    cx: bounds.right - bounds.left,
                    cy: bounds.bottom - bounds.top,
                };
                let pos = target.position(
                    size,
                    corner,
                    self.position,
                    self.monitor.as_ref().map_or(0, |m| m.height),
                );
                if SetWindowPos(
                    layer.0,
                    None,
                    pos.x,
                    pos.y,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
                )
                .is_err()
                {
                    return false;
                }
            }
        }
        self.canvas.target = target;
        true
    }

    pub(super) fn set_transparency(&mut self, percent: u8) {
        self.canvas.opacity = 1. - f32::from(percent.min(100)) / 100.;
    }

    pub(super) fn new(target: Target, prefs: OverlayPreferences, extra: Extra) -> Result<Self> {
        Ok(Self {
            canvas: Canvas::new(target)?,
            position: prefs.position,
            monitor: extra
                .enabled(prefs)
                .then(|| Monitor::with_extra(prefs.metrics, extra)),
            voice_image: None,
            top: None,
            bottom: None,
            stats: None,
        })
    }

    fn show(&mut self, corner: Corner, width: i32, height: i32, alpha: u8) -> Result<()> {
        let target = self.canvas.target;
        let size = SIZE {
            cx: target.px(width),
            cy: target.px(height),
        };
        let origin = target.position(
            size,
            corner,
            self.position,
            self.monitor.as_ref().map_or(0, |m| m.height),
        );
        let (slot, source) = match corner {
            Corner::Voice => (
                &mut self.top,
                self.voice_image.as_ref().expect("cached voice bitmap").0,
            ),
            Corner::Messages => (&mut self.bottom, self.canvas.dc.0),
            Corner::Performance => (&mut self.stats, self.canvas.dc.0),
        };
        Layer::show(slot, origin, size, source, corner, alpha)
    }

    pub(super) fn voice(&mut self, voice: &Voice, alpha: u8, repaint: bool) -> Result<()> {
        let height = 38 + voice.speakers.len() as i32 * 26;
        if repaint {
            self.paint_voice(voice, height)?;
        }
        if alpha == 0 {
            if let Some(layer) = &self.top {
                unsafe {
                    let _ = ShowWindow(layer.0, SW_HIDE);
                }
            }
            return Ok(());
        }
        self.show(Corner::Voice, VOICE_WIDTH, height, alpha)
    }

    fn paint_voice(&mut self, voice: &Voice, height: i32) -> Result<()> {
        let canvas = &self.canvas;
        let width = VOICE_WIDTH as f32;
        let color = match voice.tone {
            Tone::Ready => BLUE,
            Tone::Live => MINT,
            Tone::Whisper => VIOLET,
            Tone::Muted => CORAL,
        };
        canvas.draw(|| {
            canvas.box_at(rect(0., 0., width, height as f32), 10., BG, canvas.opacity);
            canvas.box_at(rect(12., 15., 8., 8.), 4., color, 1.);
            canvas.text(
                &voice.channel,
                &canvas.title,
                rect(29., 3., width - 131., 32.),
                WHITE,
            );
            canvas.box_at(
                rect(width - 94., 7., 84., 24.),
                6.,
                color,
                0.16 * canvas.opacity,
            );
            canvas.text(
                &voice.status,
                &canvas.label,
                rect(width - 94., 7., 84., 24.),
                color,
            );
            for (i, speaker) in voice.speakers.iter().enumerate() {
                let y = 36. + i as f32 * 26.;
                let color = if speaker.whisper { VIOLET } else { MINT };
                for (bar, h) in [6., 14., 10., 5.].into_iter().enumerate() {
                    canvas.box_at(
                        rect(11. + 4. * bar as f32, y + 12. - h / 2., 2.5, h),
                        1.25,
                        color,
                        1.,
                    );
                }
                canvas.text(
                    &speaker.name,
                    &canvas.body,
                    rect(34., y, width - 128., 24.),
                    WHITE,
                );
                if speaker.whisper {
                    canvas.text(
                        crate::i18n::tr("喊话"),
                        &canvas.label,
                        rect(width - 90., y, 44., 24.),
                        VIOLET,
                    );
                }
                if i + 1 == voice.speakers.len() && voice.more > 0 {
                    canvas.text(
                        &format!("+{}", voice.more),
                        &canvas.label,
                        rect(width - 44., y, 36., 24.),
                        BLUE,
                    );
                }
            }
        })?;
        // Other panels reuse the drawing surface during a fade. Cache only
        // the small voice rectangle and change constant alpha on later ticks.
        let target = canvas.target;
        let image = match &self.voice_image {
            Some(image) => image,
            None => self.voice_image.insert(MemoryDc::new(
                target.px(VOICE_WIDTH),
                target.px(MAX_VOICE_HEIGHT),
            )?),
        };
        unsafe {
            BitBlt(
                image.0,
                0,
                0,
                target.px(VOICE_WIDTH),
                target.px(height),
                Some(canvas.dc.0),
                0,
                0,
                SRCCOPY,
            )?;
        }
        Ok(())
    }

    pub(super) fn performance(&mut self, sample: &Sample, offset: i64) -> Result<()> {
        let Some(monitor) = self.monitor.as_mut() else {
            return Ok(());
        };
        monitor.paint(&self.canvas, sample, offset)?;
        let (width, height) = (monitor.width, monitor.height);
        self.show(Corner::Performance, width, height, 255)
    }

    pub(super) fn scroll(&mut self, offset: i64, preview: bool) -> Result<()> {
        let Some(monitor) = &self.monitor else {
            return Ok(());
        };
        let target = self.canvas.target;
        let Some(source) = monitor.scroll(target, offset, preview)? else {
            return Ok(());
        };
        let size = SIZE {
            cx: target.px(monitor.width),
            cy: target.px(monitor.height),
        };
        let origin = target.position(size, Corner::Performance, self.position, monitor.height);
        if let Some(layer) = &self.stats {
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let src = POINT::default();
            let dirty = monitor.dirty_rect(target);
            let update = UPDATELAYEREDWINDOWINFO {
                cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                pptDst: &origin,
                psize: &size,
                hdcSrc: source,
                pptSrc: &src,
                pblend: &blend,
                dwFlags: ULW_ALPHA,
                prcDirty: &dirty,
                ..Default::default()
            };
            // SAFETY: the backing bitmap and all pointed-to values live
            // throughout this synchronous call. Only the curve has changed.
            if unsafe { UpdateLayeredWindowIndirect(layer.0, &update) }.as_bool() {
                return Ok(());
            }
        }
        Layer::show(
            &mut self.stats,
            origin,
            size,
            source,
            Corner::Performance,
            255,
        )
    }

    pub(super) fn messages(&mut self, messages: &[Message]) -> Result<()> {
        if messages.is_empty() {
            self.bottom = None;
            return Ok(());
        }
        let canvas = &self.canvas;
        let width = MESSAGE_WIDTH as f32;
        let mut top = 0;
        canvas.draw(|| {
            for message in messages {
                let (label, color) = match message.kind {
                    Kind::Channel => (crate::i18n::tr("频道"), BLUE),
                    Kind::Notice => (crate::i18n::tr("通知"), MINT),
                };
                let y = top as f32;
                let height = if message.text.is_some() { 62 } else { 38 };
                canvas.box_at(rect(0., y, width, height as f32), 10., BG, canvas.opacity);
                canvas.box_at(
                    rect(11., y + 8., 52., 22.),
                    5.,
                    color,
                    0.16 * canvas.opacity,
                );
                canvas.text(label, &canvas.label, rect(11., y + 8., 52., 22.), color);
                canvas.text(
                    &message.name,
                    &canvas.title,
                    rect(72., y + 6., width - 86., 26.),
                    WHITE,
                );
                if let Some(body) = &message.text {
                    canvas.text(
                        body,
                        &canvas.body,
                        rect(14., y + 31., width - 28., 24.),
                        0xdce6f6,
                    );
                }
                top += height + GAP;
            }
        })?;
        self.show(Corner::Messages, MESSAGE_WIDTH, top - GAP, 255)
    }
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: x,
        top: y,
        right: x + width,
        bottom: y + height,
    }
}

struct MemoryDc(HDC, Owned<HBITMAP>);
impl Drop for MemoryDc {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

// One reusable software bitmap for all panels. DirectWrite handles font
// fallback and measures the ellipsis, including for mixed CJK and Latin text.
struct Canvas {
    opacity: f32,
    #[cfg(test)]
    draws: std::cell::Cell<usize>,
    target: Target,
    renderer: ID2D1DCRenderTarget,
    write: IDWriteFactory,
    brush: ID2D1SolidColorBrush,
    title: IDWriteTextFormat,
    label: IDWriteTextFormat,
    body: IDWriteTextFormat,
    caption: IDWriteTextFormat,
    value: IDWriteTextFormat,
    small_value: IDWriteTextFormat,
    headline: IDWriteTextFormat,
    dc: MemoryDc,
}

impl MemoryDc {
    fn new(width: i32, height: i32) -> Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        // No raw pixel access: Direct2D writes premultiplied BGRA to the
        // selected DIB and UpdateLayeredWindow copies only the requested rect.
        unsafe {
            let mut bits = std::ptr::null_mut();
            let bitmap = Owned::new(CreateDIBSection(
                None,
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                None,
                0,
            )?);
            let dc = MemoryDc(CreateCompatibleDC(None), bitmap);
            ensure!(
                !dc.0.is_invalid() && !SelectObject(dc.0, (*dc.1).into()).is_invalid(),
                crate::i18n::tr("无法创建覆盖层位图")
            );
            Ok(dc)
        }
    }
}

impl Canvas {
    fn new(target: Target) -> Result<Self> {
        let width = target.px(MESSAGE_WIDTH);
        let height = target.px(CANVAS_HEIGHT);
        let dc = MemoryDc::new(width, height)?;
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let renderer = factory.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: target.dpi as f32,
                dpiY: target.dpi as f32,
                ..Default::default()
            })?;
            renderer.BindDC(
                dc.0,
                &RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                },
            )?;
            renderer.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = renderer.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let font = |size, weight, align| -> Result<IDWriteTextFormat> {
                let format = write.CreateTextFormat(
                    w!("Microsoft YaHei UI"),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("zh-CN"),
                )?;
                format.SetTextAlignment(align)?;
                format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                let sign = write.CreateEllipsisTrimmingSign(&format)?;
                format.SetTrimming(
                    &DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                        ..Default::default()
                    },
                    &sign,
                )?;
                Ok(format)
            };
            Ok(Self {
                #[cfg(test)]
                draws: Default::default(),
                opacity: 1.,
                target,
                renderer,
                write: write.clone(),
                brush,
                dc,
                caption: font(
                    12.,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                )?,
                value: font(
                    13.,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                )?,
                small_value: font(
                    12.,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_TEXT_ALIGNMENT_TRAILING,
                )?,
                headline: font(18., DWRITE_FONT_WEIGHT_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
                title: font(
                    14.,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                )?,
                body: font(
                    14.,
                    DWRITE_FONT_WEIGHT_NORMAL,
                    DWRITE_TEXT_ALIGNMENT_LEADING,
                )?,
                label: font(
                    12.,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_TEXT_ALIGNMENT_CENTER,
                )?,
            })
        }
    }

    fn draw(&self, paint: impl FnOnce()) -> Result<()> {
        #[cfg(test)]
        self.draws.set(self.draws.get() + 1);
        unsafe {
            self.renderer.BeginDraw();
            self.renderer.Clear(Some(&D2D1_COLOR_F::default()));
            paint();
            self.renderer.EndDraw(None, None)?;
        }
        Ok(())
    }

    fn color(&self, rgb: u32, a: f32) {
        let [_, r, g, b] = rgb.to_be_bytes();
        unsafe {
            self.brush.SetColor(&D2D1_COLOR_F {
                r: f32::from(r) / 255.,
                g: f32::from(g) / 255.,
                b: f32::from(b) / 255.,
                a,
            });
        }
    }

    fn box_at(&self, rect: D2D_RECT_F, radius: f32, color: u32, alpha: f32) {
        self.color(color, alpha);
        unsafe {
            self.renderer.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect,
                    radiusX: radius,
                    radiusY: radius,
                },
                &self.brush,
            );
        }
    }

    fn text(&self, text: &str, format: &IDWriteTextFormat, rect: D2D_RECT_F, color: u32) {
        let utf16: Vec<_> = text.encode_utf16().collect();
        let draw = |area: D2D_RECT_F| unsafe {
            self.renderer.DrawText(
                &utf16,
                format,
                &area,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                DWRITE_MEASURING_MODE_NATURAL,
            );
        };
        self.draw_glyphs(rect, color, draw);
    }

    fn draw_glyphs(&self, rect: D2D_RECT_F, color: u32, draw: impl Fn(D2D_RECT_F)) {
        // On bright scenes keep the glyph edge legible even with no panel.
        if self.opacity < 0.85 {
            self.color(0x020711, 0.85);
            let d = 96. / self.target.dpi as f32;
            draw(D2D_RECT_F {
                top: rect.top + d,
                bottom: rect.bottom + d,
                ..rect
            });
            if self.opacity < 0.5 {
                draw(D2D_RECT_F {
                    top: rect.top - d,
                    bottom: rect.bottom - d,
                    ..rect
                });
                draw(D2D_RECT_F {
                    left: rect.left - d,
                    right: rect.right - d,
                    ..rect
                });
                draw(D2D_RECT_F {
                    left: rect.left + d,
                    right: rect.right + d,
                    ..rect
                });
            }
        }
        self.color(color, 1.);
        draw(rect);
    }
}

#[cfg(test)]
mod tests;
