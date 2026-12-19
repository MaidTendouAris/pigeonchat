//! Build the geometry once per selection. Data availability changes only
//! the contents of the cells, including when the panel is bottom anchored.
use super::*;
use crate::overlay::performance::{Graph, STEP_US, VISIBLE};
use pigeon_client::OverlayMetrics;

const PAD: i32 = 12;
const HEADER: i32 = 26;
const PLOT: i32 = 36;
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
}

impl Monitor {
    pub fn new(m: OverlayMetrics) -> Self {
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
            (m.ram, Ram),
            (m.vram, Vram),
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
            width: if wide { 264 } else { 144 },
            height,
            heading,
            summary,
            details,
            plot: m.graph,
            columns,
            cache: None,
        }
    }

    pub fn paint(&mut self, canvas: &Canvas, sample: &Sample, offset: i64) -> Result<()> {
        if self.plot
            && let Frames::Live(t) = &sample.frames
        {
            self.cache_strip(canvas, &t.graph)?;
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

    // The top part of this bitmap keeps the rendered panel. Below it is
    // a wider time strip, rasterized only when a fresh sample arrives.
    fn cache_strip(&mut self, canvas: &Canvas, graph: &Graph) -> Result<()> {
        let target = canvas.target;
        let width = graph.peaks.len() as i32 * 5;
        if self.cache.is_none() {
            self.cache = Some(MemoryDc::new(
                target.px(width),
                target.px(self.height) + target.px(PLOT),
            )?);
        }
        canvas.draw(|| {
            canvas.box_at(
                rect(0., 0., (width + 1) as f32, (PLOT + 1) as f32),
                0.,
                BG,
                canvas.opacity,
            );
            canvas.box_at(rect(0., 32., width as f32, 1.), 0., MUTED, 0.42);
            canvas.box_at(rect(0., 18., width as f32, 1.), 0., MUTED, 0.2);
            for (i, &peak) in graph.peaks.iter().enumerate() {
                if peak == 0 {
                    continue;
                }
                let h = (f32::from(peak) * 28. / 200.).clamp(1.5, 28.);
                let color = if peak > 200 {
                    CORAL
                } else if peak > 100 {
                    0xffce78
                } else {
                    MINT
                };
                canvas.box_at(rect(i as f32 * 5., 32. - h, 3.5, h), 1., color, 0.95);
            }
        })?;
        unsafe {
            BitBlt(
                self.cache.as_ref().unwrap().0,
                0,
                target.px(self.height),
                target.px(width),
                target.px(PLOT),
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
        let width = target.px(VISIBLE as i32 * 5);
        let scale = i64::from(target.dpi) * 5;
        let start = ((offset * scale + STEP_US * 48) / (STEP_US * 96)) as i32;
        let copy = |dst, src, count| -> Result<()> {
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
                        target.px(self.height),
                        SRCCOPY,
                    )?;
                }
            }
            Ok(())
        };
        if preview {
            // Only synthetic samples loop. A live stream stops at the last
            // measured timestamp and never invents more frames.
            copy(0, start, width - start)?;
            copy(width - start, 0, start)
        } else {
            copy(0, start, width)
        }
    }

    pub fn scroll(&self, target: Target, offset: i64, preview: bool) -> Result<Option<HDC>> {
        let Some(cache) = &self.cache else {
            return Ok(None);
        };
        self.copy_viewport(target, cache.0, offset, preview)?;
        Ok(Some(cache.0))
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
                let gap = if cols == 3 { 12. } else { 20. };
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
                        Time | Vram => 40.,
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
                    canvas.text(label, &canvas.caption, label_rect, color);
                    let unavailable = if !self.plot
                        && matches!(field, Fps | Time | Average | Low1 | Low01)
                        && matches!(sample.frames, Frames::Denied)
                    {
                        crate::i18n::tr("无权限")
                    } else {
                        "—"
                    };
                    let font = match field {
                        Fps => &canvas.headline,
                        Average | Low1 | Low01 => &canvas.small_value,
                        _ => &canvas.value,
                    };
                    canvas.text(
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
                if timing.is_none() {
                    let bottom = y + 32.;
                    canvas.box_at(rect(PAD as f32, bottom, inner, 1.), 0., MUTED, 0.42);
                    for i in 0..24 {
                        if (5..19).contains(&i) {
                            continue;
                        }
                        canvas.box_at(
                            rect(PAD as f32 + i as f32 * 10., bottom - 14., 4., 1.),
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
