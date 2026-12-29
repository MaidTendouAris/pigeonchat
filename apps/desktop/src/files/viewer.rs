//! Media is opened only after a user gesture and local integrity verification.
use super::*;
use crate::appearance::rgb;
use crate::{
    subwindows::SubWindowKey,
    view::{BLUE, BLUE_BG, CLOUD, DIM, INK, LINE, MUTED, PAPER, WASH, icon},
};
use gpui_kit::{
    assets::IconName,
    component::{
        button::{Button, ButtonVariants},
        menu::{DropdownMenu, PopupMenuItem},
    },
};
use std::time::{Duration, Instant};

const HEADER_H: f32 = 44.;
const IMAGE_FOOTER_H: f32 = 54.;
const PLAYBACK_FOOTER_H: f32 = 76.;
const CANVAS_BG: u32 = 0xf2f4f8;
const MIN_SCALE: f32 = 0.05;
const MAX_SCALE: f32 = 12.0;

impl Workspace {
    pub(super) fn open_media(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(card) = self.files.cards.get(&id) else {
            return;
        };
        if !self.viewable(card) {
            return;
        }
        let title = format!("{} · PigeonChat", card.file.name);
        let entity = cx.entity();
        self.close_subwindow(&SubWindowKey::Media, cx);
        let default_size = gpui_kit::size(px(940.), px(680.));
        let min_size = gpui_kit::size(px(540.), px(380.));
        let options = WindowOptions {
            window_bounds: Some(self.subwindow_bounds(
                SubWindowKey::Media.size_slot(),
                default_size,
                min_size,
                cx,
            )),
            window_min_size: Some(min_size),
            app_id: Some("PigeonChat".into()),
            ..Default::default()
        };
        let opening = gpui_kit::open_window(options, cx, move |w, cx| {
            w.set_window_title(&title);
            entity.update(cx, |ws, cx| {
                ws.subwindows.insert(SubWindowKey::Media, w.window_handle());
                cx.notify();
            });
            cx.new(|cx| MediaViewer::new(entity, id, w, cx))
        });
        cx.spawn(async move |weak, cx| match opening.await {
            Ok((h, _)) => {
                let _ = h.update(cx, |_, w, _| w.activate_window());
            }
            Err(_) => {
                let _ = weak.update(cx, |ws, cx| {
                    ws.inform(crate::i18n::tr("无法打开媒体查看器").into());
                    cx.notify();
                });
            }
        })
        .detach();
    }
    fn viewable(&self, c: &Card) -> bool {
        c.unavailable.is_none()
            && (c.expires == 0 || c.expires > chrono::Utc::now().timestamp())
            && previewable(&c.file)
            && self
                .files
                .policy
                .as_ref()
                .is_some_and(|p| p.previews_for(&c.file))
            && self.files.local_media(c.file.id).is_some()
    }
}

struct MediaViewer {
    ws: Entity<Workspace>,
    focus: FocusHandle,
    id: Uuid,
    /// `None` means fit-to-window automatically; `Some(s)` is an explicit absolute scale factor.
    scale: Option<f32>,
    /// Offset of the image center relative to the canvas center in logical pixels.
    pan: (f32, f32),
    /// Active left-button drag state: `(press_window_pos, initial_pan)`.
    dragging: Option<(Point<Pixels>, (f32, f32))>,
    /// Clockwise 90-degree rotation count (`0..4`).
    rotation: u8,
    raw_frames: Option<Arc<Vec<image::Frame>>>,
    image: Option<Arc<RenderImage>>,
    loading: bool,
    failed: bool,
    toast: Option<(String, Instant)>,
    #[cfg(windows)]
    player: Option<super::player::Player>,
    #[cfg(windows)]
    volume: u8,
}

fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn rotate_rgba(src: &image::RgbaImage, turns: u8) -> image::RgbaImage {
    match turns % 4 {
        1 => image::imageops::rotate90(src),
        2 => image::imageops::rotate180(src),
        3 => image::imageops::rotate270(src),
        _ => src.clone(),
    }
}

fn rotate_frames(frames: &[image::Frame], turns: u8) -> Vec<image::Frame> {
    if turns.is_multiple_of(4) {
        return frames.to_vec();
    }
    frames
        .iter()
        .map(|frame| {
            image::Frame::from_parts(rotate_rgba(frame.buffer(), turns), 0, 0, frame.delay())
        })
        .collect()
}

impl MediaViewer {
    fn new(ws: Entity<Workspace>, id: Uuid, w: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(w, cx);
        let slot = SubWindowKey::Media.size_slot();
        let default_size = gpui_kit::size(px(940.), px(680.));
        let min_size = gpui_kit::size(px(540.), px(380.));
        let ws_bounds = ws.clone();
        cx.observe_window_bounds(w, move |_, window, cx| {
            ws_bounds.update(cx, |ws, _| {
                ws.capture_subwindow_bounds(slot, default_size, min_size, window);
            });
        })
        .detach();
        let ws_close = ws.downgrade();
        w.on_window_should_close(cx, move |window, cx| {
            let _ = ws_close.update(cx, |ws, _| {
                ws.capture_subwindow_bounds(slot, default_size, min_size, window);
                ws.flush_window_bounds();
            });
            true
        });
        let ws_release = ws.downgrade();
        cx.on_release(move |_, cx| {
            let _ = ws_release.update(cx, |ws, _| {
                ws.flush_window_bounds();
            });
        })
        .detach();
        cx.observe_in(&ws, w, |this, ws, w, cx| {
            let ws = ws.read(cx);
            if !ws.files.cards.get(&this.id).is_some_and(|c| ws.viewable(c)) {
                w.remove_window();
            } else {
                cx.notify();
            }
        })
        .detach();
        let mut view = Self {
            ws,
            id,
            focus,
            scale: None,
            pan: (0., 0.),
            dragging: None,
            rotation: 0,
            raw_frames: None,
            image: None,
            loading: true,
            failed: false,
            toast: None,
            #[cfg(windows)]
            player: None,
            #[cfg(windows)]
            volume: 70,
        };
        view.load(w, cx);
        view
    }

    fn drop_owned_image(&mut self, w: &mut Window, cx: &mut App) {
        if let Some(old) = self.image.take()
            && self
                .ws
                .read(cx)
                .files
                .previews
                .values()
                .all(|shared| !Arc::ptr_eq(shared, &old))
        {
            cx.drop_image(old, Some(w));
        }
    }

    fn save_bounds_and_close(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.drop_owned_image(w, cx);
        self.ws.update(cx, |ws, _| {
            ws.capture_subwindow_bounds(
                SubWindowKey::Media.size_slot(),
                gpui_kit::size(px(940.), px(680.)),
                gpui_kit::size(px(540.), px(380.)),
                w,
            );
            ws.flush_window_bounds();
        });
        w.remove_window();
    }

    fn load(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.drop_owned_image(w, cx);
        let ws = self.ws.read(cx);
        let id = self.id;
        let Some(c) = ws.files.cards.get(&id) else {
            return;
        };
        let Some(path) = ws.files.local_media(id).cloned() else {
            return;
        };
        let f = c.file.clone();
        w.set_window_title(&format!("{} · PigeonChat", f.name));
        let kind = media(&f.name);
        self.scale = None;
        self.pan = (0., 0.);
        self.dragging = None;
        self.rotation = 0;
        self.raw_frames = None;
        self.failed = false;
        self.loading = true;
        self.toast = None;
        self.image = ws.files.previews.get(&id).cloned();
        #[cfg(windows)]
        {
            self.player = None;
        }
        let job = ws.runtime.spawn(async move {
            if regular(&path).ok()? != f.size || f.size > 64 * MIB {
                return None;
            }
            let mut file = tokio::fs::File::open(&path).await.ok()?;
            if !matches_hash(prefix(&mut file, f.size).await.ok()?, &f.sha256) {
                return None;
            }
            if kind == Media::Image {
                let slot = PREVIEWS.acquire().await.ok()?;
                let src = path.clone();
                let decoded = tokio::task::spawn_blocking(move || {
                    let _guard = slot;
                    let frames = decode_frames(
                        std::io::BufReader::new(std::fs::File::open(src).ok()?),
                        false,
                        4096,
                        4096,
                        1280,
                        1280,
                        VIEWER_ANIM_BUDGET,
                    )?;
                    let render = frames_to_render(&frames);
                    Some((Arc::new(frames), render))
                })
                .await
                .ok()??;
                Some((path, Some(decoded)))
            } else {
                Some((path, None))
            }
        });
        cx.spawn_in(w, async move |weak, cx| {
            let result = job.await.ok().flatten();
            let _ = weak.update_in(cx, |this, w, cx| {
                if this.id != id {
                    return;
                }
                this.loading = false;
                this.failed = true;
                if let Some((path, image)) = result
                    && this.ws.read(cx).files.local_media(id) == Some(&path)
                {
                    if let Some((frames, render)) = image {
                        this.drop_owned_image(w, cx);
                        this.raw_frames = Some(frames);
                        this.image = Some(render);
                        this.rotation = 0;
                        this.failed = false;
                    }
                    #[cfg(windows)]
                    if matches!(kind, Media::Video | Media::Audio)
                        && let Ok(player) =
                            super::player::Player::open(&path, kind == Media::Video, w)
                    {
                        player.volume(this.volume);
                        this.player = Some(player);
                        this.failed = false;
                        let executor = cx.background_executor().clone();
                        cx.spawn(async move |weak, cx| {
                            loop {
                                executor.timer(Duration::from_millis(300)).await;
                                if weak
                                    .update(cx, |v, cx| {
                                        if v.id != id || v.player.is_none() {
                                            return false;
                                        }
                                        cx.notify();
                                        true
                                    })
                                    .ok()
                                    != Some(true)
                                {
                                    break;
                                }
                            }
                        })
                        .detach();
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show_toast(&mut self, text: impl Into<String>, w: &mut Window, cx: &mut Context<Self>) {
        let at = Instant::now();
        self.toast = Some((text.into(), at));
        let executor = cx.background_executor().clone();
        cx.spawn_in(w, async move |weak, cx| {
            executor.timer(Duration::from_millis(1400)).await;
            let _ = weak.update(cx, |this, cx| {
                if this.toast.as_ref().is_some_and(|(_, t)| *t == at) {
                    this.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn gallery(&self, cx: &App) -> Vec<Uuid> {
        let ws = self.ws.read(cx);
        let Some(card) = ws.files.cards.get(&self.id) else {
            return vec![];
        };
        let peer = |c: &Card| match &c.file.target {
            Target::User(id) => Some(if ws.me().is_some_and(|u| u.id == *id) {
                c.sender.clone()
            } else {
                id.clone()
            }),
            Target::Room(_) => None,
        };
        let conversation = peer(card);
        let mut items: Vec<_> = ws
            .files
            .cards
            .values()
            .filter(|other| {
                ws.viewable(other)
                    && other.file.target.room() == card.file.target.room()
                    && peer(other) == conversation
            })
            .map(|other| (other.created, other.file.id))
            .collect();
        items.sort_unstable();
        items.into_iter().map(|(_, id)| id).collect()
    }

    fn step(&mut self, delta: isize, w: &mut Window, cx: &mut Context<Self>) {
        let items = self.gallery(cx);
        if let Some(index) = items.iter().position(|id| *id == self.id)
            && let Some(next) = index.checked_add_signed(delta).and_then(|i| items.get(i))
        {
            self.id = *next;
            self.load(w, cx);
            cx.notify();
        }
    }

    fn canvas_size(&self, w: &Window, footer_h: f32) -> (f32, f32) {
        let area = w.viewport_size();
        (
            f32::from(area.width).max(1.),
            (f32::from(area.height) - HEADER_H - footer_h).max(1.),
        )
    }

    fn image_dims(&self) -> Option<(f32, f32)> {
        let img = self.image.as_ref()?;
        let size = img.size(0);
        Some((size.width.0.max(1) as f32, size.height.0.max(1) as f32))
    }

    fn fit_scale(&self, canvas_w: f32, canvas_h: f32) -> f32 {
        let Some((iw, ih)) = self.image_dims() else {
            return 1.;
        };
        let pad = 28.;
        let avail_w = (canvas_w - pad * 2.).max(1.);
        let avail_h = (canvas_h - pad * 2.).max(1.);
        (avail_w / iw).min(avail_h / ih).clamp(MIN_SCALE, 1.)
    }

    fn effective_scale(&self, canvas_w: f32, canvas_h: f32) -> f32 {
        self.scale
            .unwrap_or_else(|| self.fit_scale(canvas_w, canvas_h))
            .clamp(MIN_SCALE, MAX_SCALE)
    }

    fn clamp_pan(&self, pan: (f32, f32), canvas_w: f32, canvas_h: f32, scale: f32) -> (f32, f32) {
        let Some((iw, ih)) = self.image_dims() else {
            return (0., 0.);
        };
        let disp_w = iw * scale;
        let disp_h = ih * scale;
        // Always keep at least 64px (or half the image) reachable inside the viewport.
        let keep_x = (disp_w * 0.5).min(64.);
        let keep_y = (disp_h * 0.5).min(64.);
        let max_x = ((canvas_w + disp_w) * 0.5 - keep_x).max(0.);
        let max_y = ((canvas_h + disp_h) * 0.5 - keep_y).max(0.);
        (pan.0.clamp(-max_x, max_x), pan.1.clamp(-max_y, max_y))
    }

    fn zoom_by_factor(
        &mut self,
        factor: f32,
        anchor: Option<(f32, f32)>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.image.is_none() {
            return;
        }
        let (cw, ch) = self.canvas_size(w, IMAGE_FOOTER_H);
        let old_scale = self.effective_scale(cw, ch);
        let new_scale = (old_scale * factor).clamp(MIN_SCALE, MAX_SCALE);
        let ratio = new_scale / old_scale;
        let (ax, ay) = anchor.unwrap_or((0., 0.));
        let next_pan = (
            ax - (ax - self.pan.0) * ratio,
            ay - (ay - self.pan.1) * ratio,
        );
        self.scale = Some(new_scale);
        self.pan = self.clamp_pan(next_pan, cw, ch, new_scale);
        self.show_toast(format!("{:.0}%", new_scale * 100.), w, cx);
    }

    fn reset_fit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.scale = None;
        self.pan = (0., 0.);
        self.dragging = None;
        let (cw, ch) = self.canvas_size(w, IMAGE_FOOTER_H);
        let pct = self.fit_scale(cw, ch) * 100.;
        self.show_toast(localized!("适应窗口 · {pct:.0}%", "Fit · {pct:.0}%"), w, cx);
    }

    fn toggle_actual_size(
        &mut self,
        anchor: Option<(f32, f32)>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (cw, ch) = self.canvas_size(w, IMAGE_FOOTER_H);
        let current = self.effective_scale(cw, ch);
        if (current - 1.0).abs() < 0.02 && self.scale.is_some() {
            self.reset_fit(w, cx);
        } else {
            let ratio = 1.0 / current;
            let (ax, ay) = anchor.unwrap_or((0., 0.));
            let next_pan = (
                ax - (ax - self.pan.0) * ratio,
                ay - (ay - self.pan.1) * ratio,
            );
            self.scale = Some(1.0);
            self.pan = self.clamp_pan(next_pan, cw, ch, 1.0);
            self.show_toast("100% (1:1)", w, cx);
        }
    }

    fn rotate(&mut self, delta: i8, w: &mut Window, cx: &mut Context<Self>) {
        let Some(raw) = self.raw_frames.clone() else {
            return;
        };
        self.rotation = (self.rotation as i8 + delta).rem_euclid(4) as u8;
        let rotated = rotate_frames(&raw, self.rotation);
        self.drop_owned_image(w, cx);
        self.image = Some(frames_to_render(&rotated));
        self.scale = None;
        self.pan = (0., 0.);
        self.dragging = None;
        self.show_toast(format!("{}°", u16::from(self.rotation) * 90), w, cx);
    }

    fn copy_image(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(raw) = self
            .raw_frames
            .as_ref()
            .and_then(|frames| frames.first())
            .map(|frame| frame.buffer().clone())
        else {
            return;
        };
        let turns = self.rotation;
        let ws = self.ws.read(cx);
        let job = ws.runtime.spawn_blocking(move || {
            let rotated = rotate_rgba(&raw, turns);
            encode_png(&rotated)
        });
        cx.spawn_in(w, async move |weak, cx| {
            let png = job.await.ok().flatten();
            let _ = weak.update_in(cx, |this, w, cx| {
                if let Some(bytes) = png {
                    let clip = Image::from_bytes(ImageFormat::Png, bytes);
                    cx.write_to_clipboard(ClipboardItem::new_image(&clip));
                    this.show_toast(crate::i18n::tr("已复制图片"), w, cx);
                } else {
                    this.show_toast(crate::i18n::tr("复制图片失败"), w, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn tool_icon(
        &self,
        id: &'static str,
        symbol: IconName,
        tip: &'static str,
        active: bool,
        cx: &Context<Self>,
        f: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Button {
        Button::new(id)
            .ghost()
            .small()
            .rounded_md()
            .when(active, |b| b.secondary())
            .icon(icon(symbol, if active { BLUE } else { INK }, 17.))
            .accessibility_label(tip)
            .tooltip(tip)
            .on_click(cx.listener(move |this, _, w, cx| {
                f(this, w, cx);
                cx.notify();
            }))
    }

    fn command(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        cx: &Context<Self>,
        f: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Button {
        Button::new(id)
            .secondary()
            .small()
            .label(label)
            .on_click(cx.listener(move |this, _, w, cx| {
                f(this, w, cx);
                cx.notify();
            }))
    }

    #[cfg(windows)]
    fn playback(&self, cx: &Context<Self>) -> Div {
        let Some(p) = &self.player else {
            return row();
        };
        let (time, len) = p.times();
        let pct = if len == 0 {
            0.
        } else {
            (time as f32 / len as f32).min(1.)
        };
        let mut controls = row()
            .gap_2()
            .child(self.command(
                "play-pause",
                if p.playing() {
                    crate::i18n::tr("暂停")
                } else {
                    crate::i18n::tr("播放")
                },
                cx,
                |this, _, _| {
                    if let Some(p) = &this.player {
                        let _ = p.toggle();
                    }
                },
            ))
            .child(secondary(format!("{} / {}", clock(time), clock(len))));
        for (id, label, at) in [
            ("rewind", "−10s", time.saturating_sub(10)),
            ("forward", "+10s", (time + 10).min(len)),
        ] {
            controls = controls.child(self.command(id, label, cx, move |this, _, _| {
                if let Some(p) = &this.player {
                    let _ = p.seek(at);
                }
            }));
        }
        controls = controls
            .child(div().flex_1())
            .child(icon(IconName::Volume2, BLUE, 16.));
        for (id, label, gain) in [
            ("quieter", "−", self.volume.saturating_sub(10)),
            ("louder", "+", (self.volume + 10).min(100)),
        ] {
            if id == "louder" {
                controls = controls.child(secondary(format!("{}%", self.volume)));
            }
            controls = controls.child(self.command(id, label, cx, move |this, _, _| {
                this.volume = gain;
                if let Some(p) = &this.player {
                    p.volume(gain);
                }
            }));
        }
        column()
            .w_full()
            .gap_2()
            .child(
                div()
                    .id("media-seek")
                    .w_full()
                    .py(px(5.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, e: &ClickEvent, w, cx| {
                        if len > 0
                            && let Some(player) = this.player.as_ref()
                        {
                            let track = (f32::from(w.viewport_size().width) - 32.).max(1.);
                            let position =
                                ((f32::from(e.position().x) - 16.) / track).clamp(0., 1.);
                            let _ = player.seek((position * len as f32) as u64);
                            cx.notify();
                        }
                    }))
                    .child(
                        div().w_full().h(px(4.)).rounded_full().bg(rgb(LINE)).child(
                            div()
                                .w(relative(pct))
                                .h_full()
                                .bg(crate::appearance::ColorRole::Slider.color())
                                .rounded_full(),
                        ),
                    ),
            )
            .child(controls)
    }
}

impl Render for MediaViewer {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ws = self.ws.read(cx);
        let Some(c) = ws.files.cards.get(&self.id) else {
            return column();
        };
        let id = self.id;
        let kind = media(&c.file.name);
        let is_image = kind == Media::Image;
        let footer_h = if is_image {
            IMAGE_FOOTER_H
        } else {
            PLAYBACK_FOOTER_H
        };
        let items = self.gallery(cx);
        let at = items.iter().position(|x| *x == id).unwrap_or_default();
        let dims_text = self
            .image_dims()
            .filter(|_| is_image)
            .map(|(iw, ih)| format!("{} × {}", iw as u32, ih as u32));
        let meta_detail = match dims_text {
            Some(dims) => format!("{} · {} · {dims}", c.author, size(c.file.size)),
            None => format!("{} · {}", c.author, size(c.file.size)),
        };

        let header = row()
            .h(px(HEADER_H))
            .flex_shrink_0()
            .px_3()
            .gap_2()
            .bg(rgb(PAPER))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(icon(
                match kind {
                    Media::Image => IconName::Image,
                    Media::Video => IconName::Video,
                    Media::Audio => IconName::AudioLines,
                    Media::File => IconName::File,
                },
                BLUE,
                16.,
            ))
            .child(
                row()
                    .min_w_0()
                    .flex_1()
                    .gap_2()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(INK))
                            .child(c.file.name.clone()),
                    )
                    .child(secondary(meta_detail).truncate()),
            )
            .children((items.len() > 1).then(|| {
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_full()
                    .bg(rgb(CLOUD))
                    .text_size(px(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(MUTED))
                    .child(format!("{} / {}", at + 1, items.len()))
            }))
            .children((!is_image).then(|| {
                ws_action(
                    "viewer-save",
                    crate::i18n::tr("另存为"),
                    Look::Soft,
                    &self.ws,
                    move |ws, w, cx| ws.save_file(id, w, cx),
                )
                .icon(IconName::Download)
                .small()
            }));

        let mut footer = row()
            .h(px(footer_h))
            .flex_shrink_0()
            .px_4()
            .gap_1p5()
            .justify_center()
            .bg(rgb(PAPER))
            .border_t_1()
            .border_color(rgb(LINE));

        let mut content = column()
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .items_center()
            .justify_center()
            .bg(rgb(CANVAS_BG))
            .text_color(rgb(INK));

        if self.failed {
            content = content
                .gap_2()
                .child(icon(IconName::ImageOff, DIM, 32.))
                .child(secondary(crate::i18n::tr(
                    "无法查看媒体，请检查文件、格式或系统解码器",
                )));
        } else if is_image && let Some(image) = &self.image {
            let (cw, ch) = self.canvas_size(w, footer_h);
            let (iw, ih) = self.image_dims().unwrap_or((1., 1.));
            let scale = self.effective_scale(cw, ch);
            let (pan_x, pan_y) = self.clamp_pan(self.pan, cw, ch, scale);
            let disp_w = iw * scale;
            let disp_h = ih * scale;
            let left = (cw - disp_w) * 0.5 + pan_x;
            let top = (ch - disp_h) * 0.5 + pan_y;
            let is_actual = (scale - 1.0).abs() < 0.02 && self.scale.is_some();
            let dragging = self.dragging.is_some();
            let caption = c.file.caption.clone();
            let more_viewer = cx.weak_entity();
            let more_ws = self.ws.clone();
            let has_raw = self.raw_frames.is_some();

            content = content.child(
                div()
                    .id("viewer-canvas")
                    .test_support()
                    .relative()
                    .size_full()
                    .overflow_hidden()
                    .cursor(if dragging {
                        CursorStyle::ClosedHand
                    } else {
                        CursorStyle::OpenHand
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, e: &MouseDownEvent, w, cx| {
                            if e.click_count >= 2 {
                                let (cw, ch) = this.canvas_size(w, IMAGE_FOOTER_H);
                                let ax = f32::from(e.position.x) - cw * 0.5;
                                let ay = (f32::from(e.position.y) - HEADER_H) - ch * 0.5;
                                this.toggle_actual_size(Some((ax, ay)), w, cx);
                            } else {
                                this.dragging = Some((e.position, this.pan));
                            }
                            cx.notify();
                        }),
                    )
                    .on_scroll(cx.listener(|this, e: &ScrollEvent, w, cx| {
                        let dy = match e.delta {
                            ScrollDelta::Lines(p) => p.y,
                            ScrollDelta::Pixels(p) => f32::from(p.y) / 40.,
                        };
                        if dy.abs() < 0.001 {
                            return;
                        }
                        let (cw, ch) = this.canvas_size(w, IMAGE_FOOTER_H);
                        let ax = f32::from(e.position.x) - cw * 0.5;
                        let ay = (f32::from(e.position.y) - HEADER_H) - ch * 0.5;
                        let factor = 1.14_f32.powf(dy.clamp(-6., 6.));
                        this.zoom_by_factor(factor, Some((ax, ay)), w, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .child(
                        div()
                            .id("viewer-image")
                            .test_support()
                            .absolute()
                            .left(px(left))
                            .top(px(top))
                            .w(px(disp_w))
                            .h(px(disp_h))
                            .rounded(px(2.))
                            .shadow_sm()
                            .border_1()
                            .border_color(rgba(0x17264118))
                            .overflow_hidden()
                            .child(crate::motion::fade_in(
                                img(image.clone())
                                    .object_fit(ObjectFit::Fill)
                                    .id(SharedString::from(format!(
                                        "viewer-img-{}-{}",
                                        id, self.rotation
                                    )))
                                    .size_full(),
                                id,
                            )),
                    )
                    .children((!caption.is_empty()).then(|| {
                        row()
                            .absolute()
                            .bottom(px(12.))
                            .left(px(16.))
                            .right(px(16.))
                            .justify_center()
                            .child(
                                div()
                                    .max_w(px(560.))
                                    .px_3()
                                    .py_1()
                                    .rounded_full()
                                    .bg(rgba(0xffffffe8))
                                    .border_1()
                                    .border_color(rgb(LINE))
                                    .text_size(px(12.))
                                    .text_color(rgb(INK))
                                    .truncate()
                                    .child(caption),
                            )
                    }))
                    .children(self.toast.as_ref().map(|(msg, _)| {
                        row()
                            .id("viewer-toast")
                            .test_support()
                            .absolute()
                            .top(px(14.))
                            .left_0()
                            .right_0()
                            .justify_center()
                            .child(crate::motion::fade_in(
                                div()
                                    .px_3()
                                    .py_1()
                                    .rounded_full()
                                    .bg(rgba(0xfffffff0))
                                    .border_1()
                                    .border_color(rgb(LINE))
                                    .shadow_sm()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(rgb(INK))
                                    .child(msg.clone()),
                                "viewer-toast-enter",
                            ))
                    })),
            );

            footer = footer
                .child(self.tool_icon(
                    "zoom-out",
                    IconName::ZoomOut,
                    crate::i18n::tr("缩小 (-)"),
                    false,
                    cx,
                    |v, w, cx| v.zoom_by_factor(1. / 1.25, None, w, cx),
                ))
                .child(
                    Button::new("zoom-fit")
                        .ghost()
                        .small()
                        .min_w(px(54.))
                        .px_1p5()
                        .rounded_md()
                        .label(format!("{:.0}%", scale * 100.))
                        .tooltip(crate::i18n::tr("适应窗口 (0)"))
                        .on_click(cx.listener(|v, _, w, cx| {
                            v.reset_fit(w, cx);
                            cx.notify();
                        })),
                )
                .child(self.tool_icon(
                    "zoom-in",
                    IconName::ZoomIn,
                    crate::i18n::tr("放大 (+)"),
                    false,
                    cx,
                    |v, w, cx| v.zoom_by_factor(1.25, None, w, cx),
                ))
                .child(
                    Button::new("zoom-actual")
                        .ghost()
                        .small()
                        .px_1p5()
                        .rounded_md()
                        .when(is_actual, |b| b.bg(rgb(BLUE_BG)))
                        .accessibility_label(crate::i18n::tr("实际大小 1:1"))
                        .tooltip(crate::i18n::tr("切换 1:1 实际大小 / 适应窗口"))
                        .child(
                            div()
                                .px_1()
                                .py(px(1.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(rgb(if is_actual { BLUE } else { MUTED }))
                                .text_size(px(11.))
                                .line_height(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(if is_actual { BLUE } else { INK }))
                                .child("1:1"),
                        )
                        .on_click(cx.listener(|v, _, w, cx| {
                            v.toggle_actual_size(None, w, cx);
                            cx.notify();
                        })),
                )
                .child(div().w(px(1.)).h(px(18.)).mx_1().bg(rgb(LINE)))
                .child(
                    self.tool_icon(
                        "media-rotate",
                        IconName::RotateCwSquare,
                        crate::i18n::tr("顺时针旋转 90° (R)"),
                        false,
                        cx,
                        |v, w, cx| v.rotate(1, w, cx),
                    )
                    .disabled(!has_raw),
                )
                .child(
                    self.tool_icon(
                        "media-copy",
                        IconName::Copy,
                        crate::i18n::tr("复制图片 (Ctrl + C)"),
                        false,
                        cx,
                        |v, w, cx| v.copy_image(w, cx),
                    )
                    .disabled(!has_raw),
                )
                .child(
                    Button::new("viewer-save")
                        .ghost()
                        .small()
                        .rounded_md()
                        .icon(icon(IconName::Download, INK, 17.))
                        .accessibility_label(crate::i18n::tr("另存为"))
                        .tooltip(crate::i18n::tr("另存为 (Ctrl + S)"))
                        .on_click({
                            let ws = self.ws.clone();
                            move |_, w, cx| {
                                ws.update(cx, |this, cx| {
                                    this.save_file(id, w, cx);
                                    cx.notify();
                                });
                            }
                        }),
                )
                .child(
                    Button::new("media-more")
                        .ghost()
                        .small()
                        .rounded_md()
                        .icon(icon(IconName::Ellipsis, INK, 17.))
                        .accessibility_label(crate::i18n::tr("更多操作"))
                        .tooltip(crate::i18n::tr("更多操作"))
                        .on_click(crate::menus::activate_dropdown)
                        .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                            let v1 = more_viewer.clone();
                            let v2 = more_viewer.clone();
                            let v3 = more_viewer.clone();
                            let v4 = more_viewer.clone();
                            let v5 = more_viewer.clone();
                            let ws_save = more_ws.clone();
                            menu.item(
                                PopupMenuItem::new(crate::i18n::tr("适应窗口"))
                                    .icon(icon(IconName::Maximize2, DIM, 15.))
                                    .on_click(move |_, w, cx| {
                                        let _ = v1.update(cx, |v, cx| {
                                            v.reset_fit(w, cx);
                                            cx.notify();
                                        });
                                    }),
                            )
                            .item(
                                PopupMenuItem::new(crate::i18n::tr("实际大小 1:1"))
                                    .icon(icon(IconName::Expand, DIM, 15.))
                                    .on_click(move |_, w, cx| {
                                        let _ = v2.update(cx, |v, cx| {
                                            v.toggle_actual_size(None, w, cx);
                                            cx.notify();
                                        });
                                    }),
                            )
                            .item(
                                PopupMenuItem::new(crate::i18n::tr("顺时针旋转 90°"))
                                    .icon(icon(IconName::RotateCw, DIM, 15.))
                                    .disabled(!has_raw)
                                    .on_click(move |_, w, cx| {
                                        let _ = v3.update(cx, |v, cx| {
                                            v.rotate(1, w, cx);
                                            cx.notify();
                                        });
                                    }),
                            )
                            .item(
                                PopupMenuItem::new(crate::i18n::tr("逆时针旋转 90°"))
                                    .icon(icon(IconName::RotateCcw, DIM, 15.))
                                    .disabled(!has_raw)
                                    .on_click(move |_, w, cx| {
                                        let _ = v4.update(cx, |v, cx| {
                                            v.rotate(-1, w, cx);
                                            cx.notify();
                                        });
                                    }),
                            )
                            .separator()
                            .item(
                                PopupMenuItem::new(crate::i18n::tr("复制图片"))
                                    .icon(icon(IconName::Copy, DIM, 15.))
                                    .disabled(!has_raw)
                                    .on_click(move |_, w, cx| {
                                        let _ = v5.update(cx, |v, cx| {
                                            v.copy_image(w, cx);
                                            cx.notify();
                                        });
                                    }),
                            )
                            .item(
                                PopupMenuItem::new(crate::i18n::tr("另存为"))
                                    .icon(icon(IconName::Download, DIM, 15.))
                                    .on_click(move |_, w, cx| {
                                        ws_save.update(cx, |ws, cx| {
                                            ws.save_file(id, w, cx);
                                            cx.notify();
                                        });
                                    }),
                            )
                        }),
                );
        } else if self.loading {
            content = content.child(secondary(crate::i18n::tr("正在加载媒体…")));
        } else {
            if kind == Media::Audio {
                content = content
                    .gap_3()
                    .bg(rgb(WASH))
                    .child(
                        row()
                            .size(px(88.))
                            .justify_center()
                            .rounded_2xl()
                            .bg(rgb(BLUE_BG))
                            .child(icon(IconName::AudioLines, BLUE, 44.)),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(INK))
                            .child(c.file.name.clone()),
                    );
            }
            #[cfg(windows)]
            if let Some(p) = &mut self.player {
                p.resize(w, HEADER_H, footer_h);
                footer = footer.child(self.playback(cx));
            }
        }

        if items.len() > 1 {
            content = content
                .children((at > 0).then(|| {
                    div()
                        .absolute()
                        .left(px(14.))
                        .top(relative(0.5))
                        .mt(px(-18.))
                        .child(
                            Button::new("media-prev")
                                .ghost()
                                .size(px(36.))
                                .rounded_full()
                                .bg(rgba(0xffffffdc))
                                .border_1()
                                .border_color(rgb(LINE))
                                .shadow_sm()
                                .icon(icon(IconName::ChevronLeft, INK, 18.))
                                .accessibility_label(crate::i18n::tr("上一个媒体"))
                                .tooltip(crate::i18n::tr("上一个媒体"))
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.step(-1, w, cx);
                                })),
                        )
                }))
                .children((at + 1 < items.len()).then(|| {
                    div()
                        .absolute()
                        .right(px(14.))
                        .top(relative(0.5))
                        .mt(px(-18.))
                        .child(
                            Button::new("media-next")
                                .ghost()
                                .size(px(36.))
                                .rounded_full()
                                .bg(rgba(0xffffffdc))
                                .border_1()
                                .border_color(rgb(LINE))
                                .shadow_sm()
                                .icon(icon(IconName::ChevronRight, INK, 18.))
                                .accessibility_label(crate::i18n::tr("下一个媒体"))
                                .tooltip(crate::i18n::tr("下一个媒体"))
                                .on_click(cx.listener(|this, _, w, cx| {
                                    this.step(1, w, cx);
                                })),
                        )
                }));
        }

        column()
            .size_full()
            .bg(rgb(PAPER))
            .text_color(rgb(INK))
            .text_size(px(14.))
            .track_focus(&self.focus)
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, w, cx| {
                let Some((start_pos, start_pan)) = this.dragging else {
                    return;
                };
                if e.pressed_button != Some(MouseButton::Left) {
                    this.dragging = None;
                    cx.notify();
                    return;
                }
                let (cw, ch) = this.canvas_size(w, IMAGE_FOOTER_H);
                let scale = this.effective_scale(cw, ch);
                let dx = f32::from(e.position.x - start_pos.x);
                let dy = f32::from(e.position.y - start_pos.y);
                this.pan = this.clamp_pan((start_pan.0 + dx, start_pan.1 + dy), cw, ch, scale);
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.dragging.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.dragging.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, w, cx| {
                let key = e.keystroke.key.as_str();
                if e.keystroke.modifiers.control && !e.keystroke.modifiers.alt && !e.is_held {
                    match key {
                        "c" if is_image => this.copy_image(w, cx),
                        "s" => {
                            let ws = this.ws.clone();
                            let file_id = this.id;
                            ws.update(cx, |ws, cx| {
                                ws.save_file(file_id, w, cx);
                                cx.notify();
                            });
                        }
                        _ => return,
                    }
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                match key {
                    "escape" => this.save_bounds_and_close(w, cx),
                    "left" => this.step(-1, w, cx),
                    "right" => this.step(1, w, cx),
                    "+" | "=" if is_image => this.zoom_by_factor(1.25, None, w, cx),
                    "-" if is_image => this.zoom_by_factor(1. / 1.25, None, w, cx),
                    "0" if is_image => this.reset_fit(w, cx),
                    "1" if is_image => this.toggle_actual_size(None, w, cx),
                    "r" if is_image && !e.is_held => this.rotate(1, w, cx),
                    #[cfg(windows)]
                    "space" if !e.is_held => {
                        if let Some(p) = &this.player {
                            let _ = p.toggle();
                        }
                    }
                    _ => return,
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .child(header)
            .child(content)
            .child(footer)
    }
}
