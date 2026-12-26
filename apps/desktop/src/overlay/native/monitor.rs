//! Build the geometry once per selection. Data availability changes only
//! the contents of the cells, including when the panel is bottom anchored.
use super::*;
use crate::overlay::performance::{Graph, STEP_US, VISIBLE};
use pigeon_client::OverlayMetrics;

const PAD: i32 = 12;
const HEADER: i32 = 26;
const PLOT: i32 = 36;
// Twice the logical width of a 100 ms sample (half-pixel precision).
const PITCH_X2: i32 = 11;
const INNER: i32 = VISIBLE as i32 * PITCH_X2 / 2;
const SUMMARY: i32 = 24;
const ROW: i32 = 23;
const MUTED: u32 = 0xc0cfe4;

#[derive(Clone, Copy)]
enum Field {
    Fps,
    Time,
    Average,
    Low1,
    Low01,
    Cpu,
    Gpu,
    Ram,
    Vram,
    Latency,
    Loss,
    CpuTemp,
    GpuTemp,
    CpuClock,
    GpuClock,
    CpuPower,
    GpuPower,
    MemoryClock,
    Fan,
    GameCpu,
    GameGpu,
    GameRam,
    GameVram,
}

pub(super) struct Monitor {
    pub width: i32,
    pub height: i32,
    heading: Vec<Field>,
    summary: Vec<Field>,
    details: Vec<Field>,
    plot: bool,
    columns: usize,
    cache: Option<MemoryDc>,
    pixel: std::cell::Cell<i32>,
    text: std::cell::RefCell<Vec<Option<(String, IDWriteTextLayout)>>>,
}

pub(super) fn plot_pixel(target: Target, offset: i64) -> i32 {
    ((offset * i64::from(target.dpi) * i64::from(PITCH_X2) + STEP_US * 96) / (STEP_US * 192)) as i32
}

impl Monitor {
    #[cfg(test)]
    pub fn new(m: OverlayMetrics) -> Self {
        Self::with_extra(m, Extra::default())
    }

    pub fn layout(m: OverlayMetrics, extra: Extra) -> (i32, i32) {
        let panel = Self::with_extra(m, extra);
        (panel.width, panel.height)
    }

    pub fn with_extra(m: OverlayMetrics, extra: Extra) -> Self {
        use Field::*;
        let selected = |items: &[(bool, Field)]| {
            items
                .iter()
                .filter_map(|&(enabled, item)| enabled.then_some(item))
                .collect::<Vec<_>>()
        };
        let heading = selected(&[(m.fps, Fps), (m.frame_time, Time)]);
        let summary = selected(&[(m.average, Average), (m.low_1, Low1), (m.low_01, Low01)]);
        let details = selected(&[
            (m.cpu, Cpu),
            (m.gpu, Gpu),
            (extra.cpu_temp, CpuTemp),
            (extra.gpu_temp, GpuTemp),
            (extra.cpu_frequency, CpuClock),
            (extra.gpu_frequency, GpuClock),
            (extra.cpu_power, CpuPower),
            (extra.gpu_power, GpuPower),
            (m.ram, Ram),
            (m.vram, Vram),
            (extra.vram_frequency, MemoryClock),
            (extra.gpu_fan, Fan),
            (extra.game_cpu, GameCpu),
            (extra.game_gpu, GameGpu),
            (extra.game_ram, GameRam),
            (extra.game_vram, GameVram),
            (m.latency, Latency),
            (m.loss, Loss),
        ]);
        let wide = m.graph || heading.len() > 1 || summary.len() > 1 || details.len() > 1;
        let columns = if wide { 2 } else { 1 };
        let height = 16
            + HEADER * i32::from(!heading.is_empty())
            + PLOT * i32::from(m.graph)
            + SUMMARY * i32::from(!summary.is_empty())
            + 6 * i32::from(m.frames() && !details.is_empty())
            + ROW * details.len().div_ceil(columns) as i32;
        Self {
            width: if wide { INNER + 2 * PAD } else { 160 },
            height,
            heading,
            summary,
            details,
            plot: m.graph,
            columns,
            cache: None,
            pixel: std::cell::Cell::new(-1),
            text: Default::default(),
        }
    }

    pub fn paint(&mut self, canvas: &Canvas, sample: &Sample, offset: i64) -> Result<()> {
        if self.plot
            && let Some(graph) = sample.graph()
        {
            self.cache_strip(canvas, graph, sample.preview)?;
        } else {
            self.cache = None;
        }
        self.paint_panel(canvas, sample)?;
        if let Some(cache) = &self.cache {
            let target = canvas.target;
            self.copy_viewport(target, canvas.dc.0, offset, sample.preview)?;
            unsafe {
                BitBlt(
                    cache.0,
                    0,
                    0,
                    target.px(self.width),
                    target.px(self.height),
                    Some(canvas.dc.0),
                    0,
                    0,
                    SRCCOPY,
                )?;
            }
        }
        Ok(())
    }

    // Three non-overlapping regions: stable panel including text, sampled
    // strip, and a blank grid that scrolls in while presents are missing.
    fn cache_strip(&mut self, canvas: &Canvas, graph: &Graph, preview: bool) -> Result<()> {
        use windows_numerics::Vector2;
        let target = canvas.target;
        let width = graph.peaks.len() as i32 * PITCH_X2 / 2;
        let h = target.px(PLOT);
        if self.cache.is_none() {
            self.cache = Some(MemoryDc::new(
                target.px(width).max(target.px(self.width)) + 2,
                target.px(self.height) + h * 2,
            )?);
        }
        canvas.draw(|| {
            canvas.box_at(
                rect(0., 0., (width + 2) as f32, (PLOT * 2 + 2) as f32),
                0.,
                BG,
                canvas.opacity,
            );
            for base in [0., h as f32 * 96. / target.dpi as f32] {
                for (y, a) in [(32., 0.28), (19., 0.20), (6., 0.12)] {
                    canvas.box_at(rect(0., base + y, (width + 2) as f32, 0.8), 0., MUTED, a);
                }
            }
            let mut previous = None;
            // Connect measured buckets only. Thin antialiased strokes keep
            // slow-frame spikes legible without a picket fence of moving bars.
            for (i, &peak) in graph.peaks.iter().enumerate() {
                if peak == 0 {
                    previous = None;
                    continue;
                }
                let x = (i as f32 + 0.5) * PITCH_X2 as f32 / 2.;
                let y = 32. - (f32::from(peak) * 26. / 200.).clamp(1., 29.);
                let point = Vector2 { X: x, Y: y };
                let color = if peak > 200 {
                    CORAL
                } else if peak > 100 {
                    0xffce78
                } else {
                    MINT
                };
                canvas.color(color, 0.98);
                if let Some(prev) = previous {
                    unsafe {
                        canvas
                            .renderer
                            .DrawLine(prev, point, &canvas.brush, 1.55, None);
                    }
                } else if preview && i == 0 {
                    let last = graph.peaks[VISIBLE - 1];
                    let edge = Vector2 {
                        X: -x,
                        Y: 32. - f32::from(last) * 26. / 200.,
                    };
                    unsafe {
                        canvas
                            .renderer
                            .DrawLine(edge, point, &canvas.brush, 1.55, None);
                    }
                }
                let r = if peak > 100 { 1.45 } else { 0.84 };
                canvas.box_at(rect(x - r, y - r, 2. * r, 2. * r), r, color, 1.);
                previous = Some(point);
            }
        })?;
        unsafe {
            BitBlt(
                self.cache.as_ref().unwrap().0,
                0,
                target.px(self.height),
                target.px(width) + 2,
                h * 2,
                Some(canvas.dc.0),
                0,
                0,
                SRCCOPY,
            )?;
        }
        Ok(())
    }

    fn copy_viewport(&self, target: Target, dest: HDC, offset: i64, preview: bool) -> Result<()> {
        let source = self.cache.as_ref().unwrap().0;
        let x = target.px(PAD);
        let y = target.px(8 + if self.heading.is_empty() { 0 } else { HEADER });
        let width = target.px(INNER);
        let start = plot_pixel(target, offset);
        self.pixel.set(start);
        let copy = |dst, src, count, blank| -> Result<()> {
            if count > 0 {
                unsafe {
                    BitBlt(
                        dest,
                        x + dst,
                        y,
                        count,
                        target.px(PLOT),
                        Some(source),
                        src,
                        target.px(self.height) + if blank { target.px(PLOT) } else { 0 },
                        SRCCOPY,
                    )?;
                }
            }
            Ok(())
        };
        let available = if preview {
            width
        } else {
            target.px(crate::overlay::performance::BARS as i32 * PITCH_X2 / 2)
        };
        let count = (available - start).clamp(0, width);
        copy(0, start, count, false)?;
        copy(count, 0, width - count, !preview)
    }

    pub fn dirty_rect(&self, target: Target) -> RECT {
        let left = target.px(PAD);
        let top = target.px(8 + if self.heading.is_empty() { 0 } else { HEADER });
        RECT {
            left,
            top,
            right: left + target.px(INNER),
            bottom: top + target.px(PLOT),
        }
    }

    pub fn scroll(&self, target: Target, offset: i64, preview: bool) -> Result<Option<HDC>> {
        if plot_pixel(target, offset) == self.pixel.get() {
            return Ok(None);
        }
        let Some(cache) = &self.cache else {
            return Ok(None);
        };
        self.copy_viewport(target, cache.0, offset, preview)?;
        Ok(Some(cache.0))
    }

    // Each field has one label and one value with fixed bounds and font
    // for this monitor's lifetime. Reuse shaping even for the shadow passes.
    fn metric(
        &self,
        canvas: &Canvas,
        key: usize,
        text: &str,
        font: &IDWriteTextFormat,
        area: D2D_RECT_F,
        color: u32,
    ) {
        let mut layouts = self.text.borrow_mut();
        if layouts.len() <= key {
            layouts.resize_with(key + 1, || None);
        }
        let slot = &mut layouts[key];
        if slot.as_ref().is_none_or(|(old, _)| old != text) {
            let units: Vec<_> = text.encode_utf16().collect();
            let Ok(layout) = (unsafe {
                canvas.write.CreateTextLayout(
                    &units,
                    font,
                    area.right - area.left,
                    area.bottom - area.top,
                )
            }) else {
                canvas.text(text, font, area, color);
                return;
            };
            *slot = Some((text.to_owned(), layout));
        }
        let layout = &slot.as_ref().unwrap().1;
        canvas.draw_glyphs(area, color, |rect| unsafe {
            canvas.renderer.DrawTextLayout(
                windows_numerics::Vector2 {
                    X: rect.left,
                    Y: rect.top,
                },
                layout,
                &canvas.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        });
    }

    fn paint_panel(&self, canvas: &Canvas, sample: &Sample) -> Result<()> {
        use Field::*;
        let timing = match &sample.frames {
            Frames::Live(t) => Some(t),
            _ => None,
        };
        let status = match sample.frames {
            Frames::Waiting => crate::i18n::tr("等待提交"),
            Frames::Denied => crate::i18n::tr("缺少性能日志权限"),
            Frames::Lost => crate::i18n::tr("事件丢失，重新统计"),
            Frames::Unavailable => crate::i18n::tr("采集不可用"),
            Frames::NoPresents => crate::i18n::tr("暂无提交"),
            Frames::Live(_) => "",
        };
        let width = self.width as f32;
        let inner = width - (2 * PAD) as f32;
        let mut y = 8.;
        canvas.draw(|| {
            canvas.box_at(
                rect(0., 0., width, self.height as f32),
                10.,
                BG,
                canvas.opacity,
            );
            let cells = |fields: &[Field], cols: usize, top: f32, height: i32| {
                let gap = if cols == 3 { 14. } else { 16. };
                let stride = (inner + gap) / cols as f32;
                for (i, field) in fields.iter().enumerate() {
                    let x = PAD as f32 + (i % cols) as f32 * stride;
                    let area = rect(
                        x,
                        top + (i / cols * height as usize) as f32,
                        stride - gap,
                        height as f32,
                    );
                    let (label, color, value) = match field {
                        Fps => (
                            if sample.preview {
                                crate::i18n::tr("示例 FPS")
                            } else {
                                crate::i18n::tr("提交 FPS")
                            },
                            MINT,
                            timing.map(|t| t.fps.to_string()),
                        ),
                        Time => (
                            crate::i18n::tr("帧时间"),
                            MUTED,
                            timing.map(|t| {
                                let ms = t.last_us as f64 / 1000.;
                                if ms < 100. {
                                    format!("{ms:.2} ms")
                                } else {
                                    format!("{ms:.0} ms")
                                }
                            }),
                        ),
                        Average => (
                            crate::i18n::tr("均值"),
                            MUTED,
                            timing.map(|t| t.average.to_string()),
                        ),
                        Low1 => (
                            "1%",
                            MUTED,
                            timing.and_then(|t| t.low_1).map(|n| n.to_string()),
                        ),
                        Low01 => (
                            "0.1%",
                            MUTED,
                            timing.and_then(|t| t.low_01).map(|n| n.to_string()),
                        ),
                        CpuTemp => ("CPU", BLUE, sample.load.cpu_temp.map(|v| format!("{v} °C"))),
                        GpuTemp => (
                            "GPU",
                            VIOLET,
                            sample.load.gpu_temp.map(|v| format!("{v} °C")),
                        ),
                        CpuClock => ("CPU", BLUE, sample.load.cpu_mhz.map(|v| format!("{v} MHz"))),
                        GpuClock => (
                            "GPU",
                            VIOLET,
                            sample.load.gpu_mhz.map(|v| format!("{v} MHz")),
                        ),
                        CpuPower => ("CPU", BLUE, sample.load.cpu_w.map(|v| format!("{v} W"))),
                        GpuPower => ("GPU", VIOLET, sample.load.gpu_w.map(|v| format!("{v} W"))),
                        MemoryClock => (
                            "VRAM",
                            VIOLET,
                            sample.load.mem_mhz.map(|v| format!("{v} MHz")),
                        ),
                        Fan => (
                            crate::i18n::tr("风扇"),
                            VIOLET,
                            sample.load.fan_rpm.map(|v| format!("{v} RPM")),
                        ),
                        GameCpu => (
                            crate::i18n::tr("游戏 CPU"),
                            BLUE,
                            sample.load.game_cpu.map(|v| format!("{v}%")),
                        ),
                        GameGpu => (
                            crate::i18n::tr("游戏 GPU"),
                            VIOLET,
                            sample.load.game_gpu.map(|v| format!("{v}%")),
                        ),
                        GameRam => (
                            crate::i18n::tr("游戏 RAM"),
                            BLUE,
                            sample
                                .load
                                .game_ram_mib
                                .map(|v| format!("{:.1} GiB", v as f64 / 1024.)),
                        ),
                        GameVram => (
                            crate::i18n::tr("游戏 VRAM"),
                            VIOLET,
                            sample
                                .load
                                .game_vram_mib
                                .map(|v| format!("{:.1} GiB", v as f64 / 1024.)),
                        ),
                        Cpu => ("CPU", BLUE, sample.load.cpu.map(|v| format!("{v}%"))),
                        Gpu => ("GPU", VIOLET, sample.load.gpu.map(|v| format!("{v}%"))),
                        Ram => (
                            "RAM",
                            BLUE,
                            sample
                                .load
                                .ram_mib
                                .map(|v| format!("{:.1} GiB", v as f64 / 1024.)),
                        ),
                        Vram => (
                            "VRAM",
                            VIOLET,
                            sample
                                .load
                                .vram_mib
                                .map(|v| format!("{:.1} GiB", v as f64 / 1024.)),
                        ),
                        Latency => (
                            crate::i18n::tr("通话"),
                            MINT,
                            sample.chat.map(|(v, _)| format!("{v} ms")),
                        ),
                        Loss => (
                            crate::i18n::tr("丢包"),
                            MINT,
                            sample
                                .chat
                                .and_then(|(_, v)| v)
                                .map(|v| format!("{:.1}%", f64::from(v) / 10.)),
                        ),
                    };
                    let label_width = match field {
                        Fps => 53.,
                        Time | Vram | MemoryClock => 43.,
                        GameCpu | GameGpu | GameRam | GameVram => 68.,
                        Low01 => 33.,
                        _ => 30.,
                    };
                    let label_rect = D2D_RECT_F {
                        right: area.left + label_width,
                        ..area
                    };
                    let value_rect = D2D_RECT_F {
                        left: label_rect.right + 2.,
                        ..area
                    };
                    if cols == 3 && i != 0 {
                        canvas.box_at(rect(x - gap / 2., top + 6., 1., 12.), 0., MUTED, 0.38);
                    }
                    let key = *field as usize * 2;
                    self.metric(canvas, key, label, &canvas.caption, label_rect, color);
                    let unavailable = if !self.plot
                        && matches!(field, Fps | Time | Average | Low1 | Low01)
                        && matches!(sample.frames, Frames::Denied)
                    {
                        crate::i18n::tr("无权限")
                    } else {
                        match field {
                            CpuTemp | GpuTemp => "— °C",
                            CpuClock | GpuClock | MemoryClock => "— MHz",
                            CpuPower | GpuPower => "— W",
                            Fan => "— RPM",
                            _ => "—",
                        }
                    };
                    let font = match field {
                        Fps => &canvas.headline,
                        Average | Low1 | Low01 | GameRam | GameVram => &canvas.small_value,
                        _ => &canvas.value,
                    };
                    self.metric(
                        canvas,
                        key + 1,
                        value.as_deref().unwrap_or(unavailable),
                        font,
                        value_rect,
                        if matches!(field, Fps) { MINT } else { WHITE },
                    );
                }
            };
            if !self.heading.is_empty() {
                cells(&self.heading, self.heading.len(), y, HEADER);
                y += HEADER as f32;
            }
            if self.plot {
                if sample.graph().is_none() {
                    let bottom = y + 32.;
                    canvas.box_at(rect(PAD as f32, bottom, inner, 1.), 0., MUTED, 0.42);
                    for i in 0..24 {
                        if (5..19).contains(&i) {
                            continue;
                        }
                        canvas.box_at(
                            rect(PAD as f32 + i as f32 * (inner / 24.), bottom - 14., 4., 1.),
                            0.,
                            MUTED,
                            0.25,
                        );
                    }
                    canvas.text(
                        status,
                        &canvas.label,
                        rect(PAD as f32, y, inner, 32.),
                        MUTED,
                    );
                }
                y += PLOT as f32;
            }
            if !self.summary.is_empty() {
                cells(&self.summary, self.summary.len(), y, SUMMARY);
                y += SUMMARY as f32;
            }
            if !self.details.is_empty() {
                if y > 8. {
                    canvas.box_at(
                        rect(PAD as f32, y + 2., inner, 1.),
                        0.,
                        MUTED,
                        0.3 * canvas.opacity,
                    );
                    y += 6.;
                }
                cells(&self.details, self.columns, y, ROW);
            }
        })
    }
}
