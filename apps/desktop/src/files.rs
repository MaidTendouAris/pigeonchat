use crate::{
    view::{BLUE, GREEN, LINE, Look, RED, card, column, local_time, row, secondary, ws_action},
    workspace::{FollowUp, PrivateChat, Workspace, set},
};
use anyhow::{Context as _, Result, ensure};
use gpui_kit::{
    component::{Disableable, Sizable, input::Input, menu::ContextMenuExt},
    prelude::FluentBuilder,
    *,
};
use pigeon_client::transfer::{Progress, Transfers, describe, upload_key};
use pigeon_protocol::files::*;
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;
#[cfg(windows)]
mod media_windows;
#[cfg(windows)]
mod player;
mod viewer;

// Bound the number of rendered cards independently from the 20-item network page.
const CHAT_CARDS: usize = PAGE * 5;
const MAX_ANIM_FRAMES: usize = 300;
pub(super) const PREVIEW_ANIM_BUDGET: usize = 96 * MIB as usize;
pub(super) const VIEWER_ANIM_BUDGET: usize = 192 * MIB as usize;

pub(crate) struct Draft {
    pub(crate) file: Offer,
    pub(crate) path: PathBuf,
}
#[derive(Default)]
pub(crate) struct Files {
    pub control: Option<Transfers>,
    pub policy: Option<Policy>,
    pub problem: Option<String>,
    pub unread: HashMap<i64, u16>,
    pub marker: Uuid,
    pub listed: Option<i64>,
    pub(crate) chat_offset: usize,
    pub(crate) activity: Option<Activity>,
    pub requests: HashMap<Uuid, Uuid>,
    pub states: HashMap<Uuid, String>,
    pub(crate) cards: BTreeMap<Uuid, Card>,
    pub(crate) tickets: HashMap<Uuid, Uuid>,
    pub(crate) progress: HashMap<Uuid, Progress>,
    pub(crate) drafts: Vec<Draft>,
    pub(crate) sources: HashMap<Uuid, PathBuf>,
    targets: HashMap<Uuid, PathBuf>,
    pub(crate) previews: HashMap<Uuid, Arc<RenderImage>>,
    preview_order: VecDeque<Uuid>,
    pub(crate) preview_dims: HashMap<Uuid, (u32, u32)>,
    queue: VecDeque<Uuid>,
    pub(crate) auto: HashSet<Uuid>,
    decoding: HashSet<Uuid>,
    attempts: HashSet<Uuid>,
    pub(crate) view_after: Option<Uuid>,
    auto_bytes: u64,
    relay_confirm: Option<Uuid>,
    to_preview: Vec<Uuid>,
    pub(crate) temporary: HashMap<Uuid, Arc<tempfile::TempDir>>,
    temp_order: VecDeque<Uuid>,
    screens: Vec<tempfile::TempPath>,
    route: Option<Route>,
    pub(crate) busy: usize,
    pub(crate) sort_size: bool,
    pub(crate) channel_only: bool,
    pub(crate) cursor: [Option<(i64, Uuid)>; 2],
    pub(crate) list_requested: Option<i64>,
    pub(crate) edit: Option<Policy>,
    pub(crate) finish_existing: bool,
    pub(crate) limit: Option<&'static str>,
    pub(crate) clean: Option<Vec<(Uuid, u64)>>,
}
impl Files {
    pub(crate) fn local_media(&self, id: Uuid) -> Option<&PathBuf> {
        self.targets
            .get(&id)
            .filter(|_| self.progress.get(&id).is_some_and(|p| p.saved))
            .or_else(|| self.sources.get(&id))
    }
    fn next_preview(&mut self, room: Option<i64>) -> Option<Uuid> {
        // Let a second item resolve its cache or start downloading while the
        // first waits for R2. Respect smaller owner limits and the byte budget.
        let parallel = self
            .policy
            .as_ref()
            .map_or(1, |p| p.downloads_max.clamp(1, 2)) as usize;
        while self.auto.len() < parallel
            && let Some(id) = self.queue.pop_front()
        {
            let Some(c) = self.cards.get(&id) else {
                continue;
            };
            if !preview_candidate(c, &self.policy)
                || c.file.target.room() != room
                || self.targets.contains_key(&id)
                || self.tickets.contains_key(&id)
                || self.temporary.len() >= 20
                || !self.attempts.insert(id)
            {
                continue;
            }
            self.auto.insert(id);
            return Some(id);
        }
        None
    }
    fn preview_source(&self, id: Uuid) -> Option<&PathBuf> {
        let (offer, path) = if let Some(draft) = self.drafts.iter().find(|d| d.file.id == id) {
            (&draft.file, &draft.path)
        } else {
            let card = self.cards.get(&id)?;
            if card.unavailable.is_some() {
                return None;
            }
            (&card.file, self.local_media(id)?)
        };
        (matches!(media(&offer.name), Media::Image | Media::Video)
            && self.policy.as_ref()?.previews_for(offer))
        .then_some(path)
    }
    pub(crate) fn preview_failed(&mut self, id: Uuid, message: &str) -> bool {
        if self.view_after == Some(id) {
            self.view_after = None;
        }
        if !self.auto.remove(&id) {
            return false;
        }
        self.states.insert(id, message.to_owned());
        self.targets.remove(&id);
        self.temporary.remove(&id);
        true
    }
    fn purge_preview(&mut self, id: Uuid) {
        self.previews.remove(&id);
        self.preview_order.retain(|x| *x != id);
        self.temp_order.retain(|x| *x != id);
        self.queue.retain(|x| *x != id);
        self.attempts.remove(&id);
        if self.temporary.remove(&id).is_some() {
            self.targets.remove(&id);
            self.progress.remove(&id);
        }
        self.auto.remove(&id);
        if self.view_after == Some(id) {
            self.view_after = None;
        }
    }
    pub(crate) fn cache_dims(&mut self, id: Uuid, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        if self.preview_dims.len() >= 512
            && !self.preview_dims.contains_key(&id)
            && let Some(old) = self
                .preview_dims
                .keys()
                .copied()
                .find(|key| !self.cards.contains_key(key) && !self.previews.contains_key(key))
                .or_else(|| self.preview_dims.keys().next().copied())
        {
            self.preview_dims.remove(&old);
        }
        self.preview_dims.insert(id, (width, height));
    }
    fn touch_preview(&mut self, id: Uuid) {
        if self.previews.contains_key(&id) {
            self.preview_order.retain(|x| *x != id);
            self.preview_order.push_back(id);
        }
    }
    fn touch_temp(&mut self, id: Uuid) {
        if self.temporary.contains_key(&id) {
            self.temp_order.retain(|x| *x != id);
            self.temp_order.push_back(id);
        }
    }
    fn cache_preview(
        &mut self,
        id: Uuid,
        image: Arc<RenderImage>,
        active_room: Option<i64>,
    ) -> Option<Arc<RenderImage>> {
        let dims = image.size(0);
        self.cache_dims(id, dims.width.0.max(1) as u32, dims.height.0.max(1) as u32);
        // Bound memory for sent and received media together. Keep staged thumbnails
        // and prefer keeping the active room's previews on LRU eviction.
        let mut evicted = None;
        if self.previews.len() >= 24 && !self.previews.contains_key(&id) {
            let is_draft = |key: Uuid| self.drafts.iter().any(|draft| draft.file.id == key);
            let is_active = |key: Uuid| {
                active_room.is_some()
                    && self
                        .cards
                        .get(&key)
                        .is_some_and(|c| c.file.target.room() == active_room)
            };
            let victim = self
                .preview_order
                .iter()
                .copied()
                .find(|key| !is_draft(*key) && !is_active(*key))
                .or_else(|| {
                    self.preview_order
                        .iter()
                        .copied()
                        .find(|key| !is_draft(*key))
                })
                .or_else(|| self.previews.keys().copied().find(|key| !is_draft(*key)));
            if let Some(old) = victim {
                evicted = self.previews.remove(&old);
                self.preview_order.retain(|x| *x != old);
            }
        }
        let replaced = self.previews.insert(id, image);
        self.touch_preview(id);
        replaced.or(evicted)
    }
    fn unstage(&mut self, id: Uuid) {
        if let Some(index) = self.drafts.iter().position(|d| d.file.id == id) {
            let removed = self.drafts.remove(index);
            self.screens.retain(|tmp| tmp.to_path_buf() != removed.path);
            self.previews.remove(&id);
            self.preview_order.retain(|x| *x != id);
        }
    }
}

pub(crate) fn size(bytes: u64) -> String {
    if bytes >= 1024 * MIB {
        format!("{:.2} GiB", bytes as f64 / (1024 * MIB) as f64)
    } else if bytes >= MIB {
        format!("{:.2} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.)
    } else {
        format!("{bytes} B")
    }
}
fn duration(seconds: u64) -> String {
    if seconds > 3600 {
        localized!(
            "{} 小时 {} 分",
            "{}h {}m",
            seconds / 3600,
            seconds / 60 % 60
        )
    } else if seconds >= 60 {
        localized!("{} 分 {} 秒", "{}m {}s", seconds / 60, seconds % 60)
    } else {
        localized!("{seconds} 秒", "{seconds}s")
    }
}
fn progress_line_for(p: &Progress, total: u64, active: Option<Uuid>, detailed: bool) -> String {
    let prefix = format!("{} / {}", size(p.bytes), size(total));
    let status = if p.saved {
        crate::i18n::tr("已保存")
    } else if p.error.is_some() {
        crate::i18n::tr("传输失败")
    } else if active != Some(p.ticket) {
        crate::i18n::tr("已结束")
    } else if p.bytes >= total {
        if detailed {
            crate::i18n::tr("校验中")
        } else {
            crate::i18n::tr("即将完成")
        }
    } else if p.speed == 0 || p.bytes == 0 {
        if detailed {
            crate::i18n::tr("等待传输")
        } else {
            crate::i18n::tr("准备中")
        }
    } else if !detailed {
        return prefix;
    } else {
        let eta = duration((total - p.bytes).div_ceil(p.speed));
        let speed = p.speed as f64 / 1024.;
        return localized!(
            "{prefix} · {speed:.1} KiB/s · 约 {eta}",
            "{prefix} · {speed:.1} KiB/s · About {eta}"
        );
    };
    format!("{prefix} · {status}")
}
#[cfg(test)]
fn progress_line(p: &Progress, total: u64, active: Option<Uuid>) -> String {
    progress_line_for(p, total, active, true)
}
fn relay_estimate(p: &Policy, bytes: u64) -> String {
    let cap = p
        .out_kbps
        .min(p.in_kbps)
        .min(p.user_up_kbps)
        .min(p.user_down_kbps)
        .max(1);
    let estimate = duration(bytes.div_ceil(u64::from(cap) * 125));
    localized!(
        "仅一对一，服务器流式中转，不留存。最高 {cap} kbps，至少约 {estimate}。需要对方确认。",
        "One recipient only. Relay without storage at up to {cap} kbps. Allow at least {estimate}. Requires acceptance."
    )
}

fn preview(path: &Path) -> Option<Arc<RenderImage>> {
    #[cfg(windows)]
    if media(path.to_str()?) == Media::Video {
        if regular(path).ok()? > 64 * MIB {
            return None;
        }
        let bytes = media_windows::poster(path).ok()?;
        return decode_preview(std::io::Cursor::new(bytes), true);
    }
    if regular(path).ok()? > 32 * MIB {
        return None;
    }
    decode_preview(
        std::io::BufReader::new(std::fs::File::open(path).ok()?),
        false,
    )
}
fn decode_preview(
    input: impl std::io::BufRead + std::io::Seek,
    poster: bool,
) -> Option<Arc<RenderImage>> {
    let frames = decode_frames(input, poster, 720, 480, 720, 480, PREVIEW_ANIM_BUDGET)?;
    Some(frames_to_render(&frames))
}
fn normalize_frame_delay(delay: image::Delay) -> image::Delay {
    let dur = std::time::Duration::from(delay);
    // Match browser GIF timing: 0ms and 10ms frame delays default to 100ms.
    if dur < std::time::Duration::from_millis(20) {
        image::Delay::from_numer_denom_ms(100, 1)
    } else {
        delay
    }
}
fn fit_dimensions(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if w <= max_w && h <= max_h {
        return (w.max(1), h.max(1));
    }
    let scale = (max_w as f64 / w.max(1) as f64).min(max_h as f64 / h.max(1) as f64);
    (
        ((w as f64 * scale).round() as u32).clamp(1, max_w),
        ((h as f64 * scale).round() as u32).clamp(1, max_h),
    )
}
fn collect_animated_frames<'a>(
    decoder: impl image::AnimationDecoder<'a>,
    tw: u32,
    th: u32,
    max_bytes: usize,
) -> Option<Vec<image::Frame>> {
    let mut frames = Vec::new();
    let mut total_bytes = 0usize;
    for frame_res in decoder.into_frames() {
        if frames.len() >= MAX_ANIM_FRAMES {
            break;
        }
        let Ok(frame) = frame_res else {
            break;
        };
        let delay = normalize_frame_delay(frame.delay());
        let buf = frame.into_buffer();
        let buf = if buf.width() != tw || buf.height() != th {
            image::imageops::resize(&buf, tw, th, image::imageops::FilterType::Triangle)
        } else {
            buf
        };
        let frame_bytes = buf.as_raw().len();
        if !frames.is_empty() && total_bytes.saturating_add(frame_bytes) > max_bytes {
            break;
        }
        total_bytes = total_bytes.saturating_add(frame_bytes);
        frames.push(image::Frame::from_parts(buf, 0, 0, delay));
    }
    (!frames.is_empty()).then_some(frames)
}
fn image_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * MIB);
    limits
}
pub(super) fn decode_frames(
    mut input: impl std::io::BufRead + std::io::Seek,
    poster: bool,
    max_w: u32,
    max_h: u32,
    anim_max_w: u32,
    anim_max_h: u32,
    max_bytes: usize,
) -> Option<Vec<image::Frame>> {
    use image::ImageDecoder as _;
    let format = image::ImageReader::new(&mut input)
        .with_guessed_format()
        .ok()?
        .format()?;
    // Windows may return BMP for a new video and JPEG for its cached poster.
    if !(poster && format == image::ImageFormat::Bmp)
        && !matches!(
            format,
            image::ImageFormat::Png
                | image::ImageFormat::Jpeg
                | image::ImageFormat::WebP
                | image::ImageFormat::Gif
        )
    {
        return None;
    }
    input.seek(std::io::SeekFrom::Start(0)).ok()?;
    let limits = image_limits();
    if format == image::ImageFormat::Gif {
        let mut decoder = image::codecs::gif::GifDecoder::new(&mut input).ok()?;
        decoder.set_limits(limits).ok()?;
        let (w, h) = decoder.dimensions();
        if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) {
            return None;
        }
        let (tw, th) = fit_dimensions(w, h, anim_max_w, anim_max_h);
        return collect_animated_frames(decoder, tw, th, max_bytes);
    }
    if format == image::ImageFormat::WebP {
        let mut decoder = image::codecs::webp::WebPDecoder::new(&mut input).ok()?;
        decoder.set_limits(limits.clone()).ok()?;
        if decoder.has_animation() {
            let (w, h) = decoder.dimensions();
            if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) {
                return None;
            }
            let _ = decoder.set_background_color(image::Rgba([0, 0, 0, 0]));
            let (tw, th) = fit_dimensions(w, h, anim_max_w, anim_max_h);
            return collect_animated_frames(decoder, tw, th, max_bytes);
        }
        input.seek(std::io::SeekFrom::Start(0)).ok()?;
    }
    let mut reader = image::ImageReader::with_format(input, format);
    reader.limits(limits);
    let decoded = reader.decode().ok()?;
    let pic = if decoded.width() > max_w || decoded.height() > max_h {
        decoded.thumbnail(max_w, max_h)
    } else {
        decoded
    }
    .into_rgba8();
    Some(vec![image::Frame::new(pic)])
}
pub(super) fn decode_rgba(
    input: impl std::io::BufRead + std::io::Seek,
    poster: bool,
    width: u32,
    height: u32,
) -> Option<image::RgbaImage> {
    let mut reader = image::ImageReader::new(input).with_guessed_format().ok()?;
    // Windows may return BMP for a new video and JPEG for its cached poster.
    let format = reader.format()?;
    if !(poster && format == image::ImageFormat::Bmp)
        && !matches!(
            format,
            image::ImageFormat::Png
                | image::ImageFormat::Jpeg
                | image::ImageFormat::WebP
                | image::ImageFormat::Gif
        )
    {
        return None;
    }
    reader.limits(image_limits());
    let decoded = reader.decode().ok()?;
    let pic = if decoded.width() > width || decoded.height() > height {
        decoded.thumbnail(width, height)
    } else {
        decoded
    }
    .into_rgba8();
    Some(pic)
}
pub(super) fn frames_to_render(frames: &[image::Frame]) -> Arc<RenderImage> {
    let converted: Vec<image::Frame> = frames
        .iter()
        .map(|frame| {
            let mut pic = frame.buffer().clone();
            for p in pic.pixels_mut() {
                p.0.swap(0, 2);
            }
            image::Frame::from_parts(pic, 0, 0, frame.delay())
        })
        .collect();
    Arc::new(RenderImage::new(converted))
}
pub(super) fn encode_png(rgba: &image::RgbaImage) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut bytes);
    image::DynamicImage::ImageRgba8(rgba.clone())
        .write_to(&mut cursor, image::ImageFormat::Png)
        .ok()?;
    Some(bytes)
}
pub(crate) fn previewable(f: &Offer) -> bool {
    match media(&f.name) {
        Media::Image => {
            f.size <= 32 * MIB
                && matches!(
                    f.name
                        .rsplit('.')
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .as_str(),
                    "png" | "jpg" | "jpeg" | "webp" | "gif"
                )
        }
        Media::Video => cfg!(windows) && f.size <= 64 * MIB,
        Media::Audio => cfg!(windows) && f.size <= 64 * MIB,
        Media::File => false,
    }
}
fn preview_candidate(c: &Card, policy: &Option<Policy>) -> bool {
    c.file.route == Route::Upload
        && c.file.target.room().is_some()
        && c.unavailable.is_none()
        && c.expires > chrono::Utc::now().timestamp()
        && previewable(&c.file)
        && safe_name(&c.file.name)
        && policy.as_ref().is_some_and(|p| {
            p.channel && !p.paused && p.can_download(&c.file) && p.previews_for(&c.file)
        })
        && matches!(media(&c.file.name), Media::Image | Media::Video)
}
fn auto_candidate(c: &Card, policy: &Option<Policy>) -> bool {
    preview_candidate(c, policy)
        && match media(&c.file.name) {
            Media::Image => c.file.size <= 8 * MIB,
            Media::Video => c.file.size <= 2 * MIB,
            _ => false,
        }
}
fn copy_checked(src: &Path, dest: &Path, f: &Offer) -> Result<()> {
    use std::io::{Read, Write};
    ensure!(regular(src)? == f.size, "source changed");
    let mut input = std::fs::File::open(src)?.take(f.size + 1);
    let mut out = tempfile::NamedTempFile::new_in(
        dest.parent()
            .ok_or_else(|| anyhow::anyhow!("missing parent"))?,
    )?;
    let mut buf = [0u8; 32768];
    let mut digest = hasher();
    let mut bytes = 0;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        digest.update(&buf[..n]);
        out.write_all(&buf[..n])?;
        bytes += n as u64;
    }
    ensure!(
        bytes == f.size && matches_hash(digest, &f.sha256),
        "source changed"
    );
    out.persist_noclobber(dest)?;
    Ok(())
}
static PREVIEWS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
async fn thumbnail(path: PathBuf) -> Option<Arc<RenderImage>> {
    let slot = PREVIEWS.acquire().await.ok()?;
    tokio::task::spawn_blocking(move || {
        let _slot = slot;
        preview(&path)
    })
    .await
    .ok()
    .flatten()
}
impl Workspace {
    pub(crate) fn file_scope(&self) -> String {
        format!(
            "{}:{}",
            self.profile
                .pins
                .get(&self.profile.address)
                .map(String::as_str)
                .unwrap_or(""),
            self.identity.fingerprint()
        )
    }
    pub(crate) fn privacy(&self) -> u8 {
        self.profile
            .file_privacy
            .get(&self.file_scope())
            .copied()
            .unwrap_or_default()
    }
    pub(crate) fn direct_allowed(&self, target: &Target) -> bool {
        match self.privacy() {
            0 => true,
            1 => matches!(target,Target::User(id) if self.contact(id).is_some_and(|c|c.favorite)),
            _ => false,
        }
    }
    pub(crate) fn file_request(&mut self, r: FileRequest) {
        self.request(r.into(), Some(FollowUp::Quiet));
    }
    pub(crate) fn file_list(&mut self, inbox: bool, next: bool) {
        if !inbox && self.text_room().is_none() {
            return;
        }
        let before = if next {
            self.files.cursor[usize::from(inbox)]
        } else {
            None
        };
        self.file_request(FileRequest::List { inbox, before });
    }
    pub fn clear_inaccessible_files(&mut self) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let allowed = |room: i64| snapshot.unread.iter().any(|state| state.channel == room);
        let role = self.me().map(|me| me.role);
        let lost: Vec<_> = self
            .files
            .cards
            .iter()
            .filter_map(|(&id, c)| {
                let f = &c.file;
                let room = f.target.room();
                let allowed_here = room.is_none_or(allowed)
                    && self.files.policy.as_ref().is_none_or(|p| {
                        p.enabled
                            && (if room.is_some() { p.channel } else { p.private })
                            && p.classify(&f.name, f.size, room.is_some()).is_ok()
                            && (c.sender == snapshot.me
                                || role.is_some_and(|role| {
                                    p.allows(Right::Receive, &snapshot.me, role, room)
                                }))
                    });
                (!allowed_here).then_some(id)
            })
            .collect();
        self.files.unread.retain(|room, _| allowed(*room));
        for id in lost {
            self.forget_media(id);
            self.files.purge_preview(id);
            self.files.preview_dims.remove(&id);
            self.files.cards.remove(&id);
        }
    }
    pub fn switch_room_files(&mut self) {
        let room = self.text_room();
        for id in self.files.auto.iter().copied().collect::<Vec<_>>() {
            if self
                .files
                .cards
                .get(&id)
                .is_some_and(|c| c.file.target.room() == room)
            {
                continue;
            }
            self.cache.cancel_media(id);
            if let Some(&ticket) = self.files.tickets.get(&id) {
                self.file_request(FileRequest::Cancel { ticket });
            }
            self.files.auto.remove(&id);
            self.files.attempts.remove(&id);
            if self.files.temporary.remove(&id).is_some() {
                self.files.temp_order.retain(|x| *x != id);
                self.files.targets.remove(&id);
                self.files.progress.remove(&id);
            }
        }
        self.files.auto_bytes = 0;
        self.files.queue.clear();
        let kept_targets = &self.files.targets;
        let kept_previews = &self.files.previews;
        self.files
            .attempts
            .retain(|id| kept_targets.contains_key(id) || kept_previews.contains_key(id));
        self.files.problem = None;
        self.files.chat_offset = 0;
        self.files.cursor[0] = None;
        self.files.listed = None;
        self.files.list_requested = None;
    }
    pub(crate) fn pipeline_room_file_list(&mut self, room: i64) {
        if self.text_room() == Some(room)
            && self.files.list_requested != Some(room)
            && self
                .files
                .policy
                .as_ref()
                .is_some_and(|p| p.enabled && p.channel)
        {
            self.files.list_requested = Some(room);
            self.request(
                FileRequest::List {
                    inbox: false,
                    before: None,
                }
                .into(),
                Some(FollowUp::Silent),
            );
        }
    }
    #[cfg(test)]
    pub fn clear_room_cards(&mut self) {
        let room = self.text_room();
        let expired: Vec<_> = self
            .files
            .cards
            .iter()
            .filter_map(|(id, c)| {
                c.file
                    .target
                    .room()
                    .filter(|r| Some(*r) != room)
                    .map(|_| *id)
            })
            .collect();
        for id in expired {
            if self.files.auto.contains(&id)
                && let Some(&ticket) = self.files.tickets.get(&id)
            {
                self.file_request(FileRequest::Cancel { ticket });
            }
            self.files.purge_preview(id);
        }
        if self.files.listed != room {
            self.files.auto_bytes = 0;
            self.files.queue.clear();
            self.files.attempts.clear();
        }
        self.files
            .cards
            .retain(|_, c| c.file.target.room().is_none_or(|r| Some(r) == room));
        self.files.problem = None;
        self.files.chat_offset = 0;
        self.files.cursor[0] = None;
        self.files.listed = None;
        self.files.list_requested = None;
    }
    pub fn room_files_changed(&mut self) {
        self.switch_room_files();
        if let Some(room) = self.text_room()
            && self
                .files
                .policy
                .as_ref()
                .is_some_and(|p| p.enabled && p.channel)
        {
            self.files.list_requested = Some(room);
            self.file_list(false, false);
        }
    }
    pub fn file_block(&self) -> Option<&'static str> {
        let Some(s) = &self.snapshot else {
            return Some(crate::i18n::tr("请先连接服务器"));
        };
        let Some(supported) = &s.files else {
            return Some(crate::i18n::tr("服务器版本不支持文件"));
        };
        let Some(p) = &self.files.policy else {
            return Some(crate::i18n::tr("等待文件策略"));
        };
        if !p.enabled {
            return Some(crate::i18n::tr("服主尚未开启文件传输"));
        }
        let room = if let Some(peer) = &self.private_active {
            if self.member(peer).is_some() && !supported.contains(peer) {
                return Some(crate::i18n::tr("对方版本不支持附件"));
            }
            if !p.private {
                return Some(crate::i18n::tr("服主已关闭私聊附件"));
            }
            if self.member(peer).is_none() && !(p.store && p.offline) {
                return Some(crate::i18n::tr("对方离线，未启用离线附件"));
            }
            None
        } else {
            let Some(room) = self.text_room() else {
                return Some(crate::i18n::tr("语音频道仅支持文本"));
            };
            if self.text_ready != Some(room) {
                return Some(crate::i18n::tr("请先同步文字频道"));
            }
            if !p.channel || !self.channel(room).is_some_and(|c| c.can_chat) {
                return Some(crate::i18n::tr("当前频道不能分享文件"));
            }
            Some(room)
        };
        if !self.me().is_some_and(|u| {
            p.allows(Right::Send, &u.id, u.role, room)
                && (room.is_none() || p.allows(Right::Share, &u.id, u.role, room))
        }) {
            return Some(crate::i18n::tr("当前身份没有发送权限"));
        }
        None
    }
    fn insert_card(&mut self, c: Card, notify: bool) {
        if let Some(room) = c.file.target.room()
            && self.text_room() != Some(room)
        {
            return;
        }
        let id = c.file.id;
        if let (Some(w), Some(h)) = (c.file.width, c.file.height) {
            self.files.cache_dims(id, w, h);
        }
        if self.files.previews.contains_key(&id) {
            self.files.touch_preview(id);
        }
        if self.files.temporary.contains_key(&id) {
            self.files.touch_temp(id);
        }
        if let Target::User(to) = &c.file.target
            && self.snapshot.as_ref().is_some_and(|s| *to == s.me)
        {
            if c.file.route != Route::Upload
                && (self.privacy() == 3
                    || (c.file.route == Route::Direct
                        && !self.direct_allowed(&Target::User(c.sender.clone()))))
            {
                self.file_request(FileRequest::Reject { id });
                return;
            }
            let thread = self
                .private
                .entry(c.sender.clone())
                .or_insert_with(|| PrivateChat {
                    name: c.author.clone(),
                    messages: vec![],
                    unread: 0,
                });
            if notify
                && !self.files.cards.contains_key(&id)
                && self.private_active.as_ref() != Some(&c.sender)
            {
                thread.unread += 1;
            }
        }
        if c.file.route == Route::Upload && self.profile.waiting_uploads.values().any(|x| *x == id)
        {
            self.profile.waiting_uploads.retain(|_, v| *v != id);
            self.persist();
        }
        let auto = c.file.target.room().is_some()
            && c.file.route == Route::Upload
            && !self.files.previews.contains_key(&id)
            && !self.files.sources.contains_key(&id)
            && !self.files.targets.contains_key(&id)
            && !self.files.attempts.contains(&id)
            && !self.files.queue.contains(&id)
            && preview_candidate(&c, &self.files.policy);
        if !self.files.previews.contains_key(&id)
            && !self.files.to_preview.contains(&id)
            && self.files.local_media(id).is_some()
            && c.unavailable.is_none()
            && self
                .files
                .policy
                .as_ref()
                .is_some_and(|p| p.previews_for(&c.file))
            && previewable(&c.file)
        {
            self.files.to_preview.push(id);
        }
        self.files.cards.insert(id, c);
        if auto && self.files.queue.len() < 40 {
            if notify {
                self.files.queue.push_front(id);
            } else {
                self.files.queue.push_back(id);
            }
        }
    }
    pub fn file_event(&mut self, event: FileEvent) {
        match event {
            FileEvent::Unread { rooms, marker } => {
                let had_marker = !self.files.marker.is_nil();
                let has_new_unread = had_marker
                    && rooms.iter().any(|(room, count)| {
                        *count > self.files.unread.get(room).copied().unwrap_or_default()
                    });
                self.files.marker = marker;
                self.files.unread = rooms.into_iter().collect();
                if has_new_unread && self.profile.preferences.notifications.channel_messages {
                    self.play_sound(pigeon_audio::Sound::ChannelMessage);
                }
            }
            FileEvent::Status { policy, activity } => {
                let first = policy.enabled
                    && self
                        .files
                        .policy
                        .as_ref()
                        .is_none_or(|p| !p.enabled || p.revision != policy.revision);
                if !policy.enabled {
                    for id in self.files.cards.keys().copied().collect::<Vec<_>>() {
                        self.forget_media(id);
                    }
                    self.files.unread.clear();
                    self.files.cards.clear();
                    self.files.tickets.clear();
                    self.files.previews.clear();
                    self.files.preview_order.clear();
                    self.files.preview_dims.clear();
                    self.files.temporary.clear();
                    self.files.temp_order.clear();
                    self.files.drafts.clear();
                    self.files.sources.clear();
                    self.files.targets.clear();
                    self.files.screens.clear();
                    self.files.list_requested = None;
                }
                let stale: Vec<_> = self
                    .files
                    .cards
                    .iter()
                    .filter_map(|(id, c)| {
                        (!policy.previews_for(&c.file)
                            || (c.file.target.room().is_some() && !policy.channel))
                            .then_some(*id)
                    })
                    .collect();
                for id in stale {
                    self.forget_media(id);
                    self.files.purge_preview(id);
                }
                if !policy.enabled {
                    self.files.queue.clear();
                    self.files.attempts.clear();
                    self.files.auto.clear();
                    self.files.view_after = None;
                }
                if !policy.channel {
                    self.files
                        .cards
                        .retain(|_, c| c.file.target.room().is_none());
                }
                self.files.policy = Some(*policy);
                self.clear_inaccessible_files();
                if let Some(a) = activity {
                    self.files.activity = Some(*a);
                }
                if first {
                    self.room_files_changed();
                    if self.files.policy.as_ref().is_some_and(|p| p.private) {
                        self.file_list(true, false);
                    }
                }
            }
            FileEvent::Page {
                room,
                cards,
                more,
                first,
            } => {
                if room.is_some() && self.text_room() != room {
                    return;
                }
                if first {
                    if room.is_some() {
                        self.files.listed = room;
                    }
                    let incoming: HashSet<Uuid> = cards.iter().map(|c| c.file.id).collect();
                    let active = &self.files.tickets;
                    let stale: Vec<Uuid> = self
                        .files
                        .cards
                        .iter()
                        .filter_map(|(&id, c)| {
                            let same_room = c.file.target.room() == room;
                            let keep = !same_room
                                || incoming.contains(&id)
                                || c.expires == 0
                                || active.contains_key(&id)
                                || (self.files.sources.contains_key(&id) && c.expires == 0);
                            (!keep).then_some(id)
                        })
                        .collect();
                    for id in stale {
                        self.files.cards.remove(&id);
                        if !more {
                            self.files.purge_preview(id);
                        }
                    }
                }
                self.files.cursor[usize::from(room.is_none())] = if more {
                    cards.last().map(|c| (c.created, c.file.id))
                } else {
                    None
                };
                for c in cards {
                    self.insert_card(c, false);
                }
                if room.is_some() {
                    self.files.chat_offset = if first { 0 } else { self.oldest_file_offset() };
                    if first {
                        self.follow_reflow();
                    }
                }
            }
            FileEvent::Staging { card, cancel } => {
                // Attachments are only surfaced to other clients once uploaded
                // and ready; still clean up any transient card if an older
                // server sends a cancellation.
                let id = card.file.id;
                if cancel
                    && self.files.cards.get(&id).is_some_and(|c| c.expires == 0)
                    && !self.files.sources.contains_key(&id)
                {
                    self.files.cards.remove(&id);
                }
            }
            FileEvent::Published(c) => {
                if self.files.sources.contains_key(&c.file.id) {
                    if c.file.route == Route::Upload {
                        self.files.progress.remove(&c.file.id);
                    }
                    self.files.states.insert(
                        c.file.id,
                        if c.file.route == Route::Upload {
                            crate::i18n::tr("已校验留存")
                        } else {
                            crate::i18n::tr("已分享，等待接收")
                        }
                        .into(),
                    );
                }
                let visible = match &c.file.target {
                    Target::Room(r) => self.text_room() == Some(*r),
                    Target::User(peer) => self
                        .private_active
                        .as_ref()
                        .is_some_and(|id| id == peer || *id == c.sender),
                };
                let id = c.file.id;
                if let (Some(w), Some(h)) = (c.file.width, c.file.height) {
                    self.files.cache_dims(id, w, h);
                }
                if self.files.previews.contains_key(&id) {
                    self.files.touch_preview(id);
                }
                if self.files.temporary.contains_key(&id) {
                    self.files.touch_temp(id);
                }
                let new = !self.files.cards.contains_key(&id);
                let incoming_room = match &c.file.target {
                    Target::Room(r)
                        if new && self.snapshot.as_ref().is_some_and(|s| s.me != c.sender) =>
                    {
                        Some((*r, c.sender.clone(), c.file.name.clone()))
                    }
                    _ => None,
                };
                self.insert_card(c, true);
                if self.files.sources.contains_key(&id) {
                    self.persist_media(id);
                }
                if let Some((room, sender_id, file_name)) = incoming_room {
                    if self.text_room() == Some(room)
                        && self.profile.preferences.notifications.channel_messages
                    {
                        self.play_sound(pigeon_audio::Sound::ChannelMessage);
                    }
                    #[cfg(windows)]
                    if self.current_room() == Some(room) {
                        let sender_name = self.peer_display_name(&sender_id);
                        let summary = localized!("[文件] {file_name}", "[File] {file_name}");
                        self.overlay
                            .message(crate::overlay::Kind::Channel, &sender_name, &summary);
                    }
                }
                if visible && new {
                    self.receive_post(id, false);
                }
            }
            FileEvent::Removed { id, reason } => {
                self.forget_media(id);
                if let Some(c) = self.files.cards.get_mut(&id) {
                    c.unavailable = Some(reason.clone());
                }
                self.center.push(reason.clone());
                self.files.states.insert(id, reason);
                self.files.purge_preview(id);
            }
            FileEvent::Start(g) => {
                self.files.tickets.insert(g.card.file.id, g.ticket);
                self.files.progress.remove(&g.card.file.id);
                self.files.states.remove(&g.card.file.id);
            }
            FileEvent::Queued { id, ticket } => {
                self.files.tickets.insert(id, ticket);
                self.files.progress.remove(&id);
                self.files
                    .states
                    .insert(id, crate::i18n::tr("排队中").into());
            }
            FileEvent::State {
                ticket,
                id,
                text,
                ended,
                success,
            } => {
                if self
                    .files
                    .tickets
                    .get(&id)
                    .is_some_and(|active| *active != ticket)
                {
                    return;
                }
                if ended && self.files.auto.contains(&id) {
                    if success {
                        self.files.auto.remove(&id);
                    } else {
                        self.files.preview_failed(id, &text);
                    }
                } else if ended
                    && !self.files.attempts.contains(&id)
                    && (!success || !self.files.sources.contains_key(&id))
                {
                    self.center.push(text.clone());
                }
                if ended && !success && self.files.view_after == Some(id) {
                    self.files.view_after = None;
                }
                if ended && self.files.tickets.get(&id) == Some(&ticket) {
                    self.files.tickets.remove(&id);
                }
                if success
                    || !self
                        .files
                        .progress
                        .get(&id)
                        .is_some_and(|p| p.ticket == ticket && p.error.is_some())
                {
                    self.files.states.insert(id, text);
                }
            }
            _ => {}
        }
    }
    pub fn file_progress(&mut self, p: Progress) {
        if self
            .files
            .tickets
            .get(&p.id)
            .is_some_and(|active| *active != p.ticket)
            || self.files.progress.get(&p.id).is_some_and(|last| {
                last.ticket == p.ticket && (last.saved || (last.error.is_some() && !p.saved))
            })
        {
            return;
        }
        if let Some(e) = &p.error {
            if !self.files.preview_failed(p.id, e) {
                self.inform(e.clone());
            }
            self.files.states.insert(p.id, e.clone());
        }
        if p.saved {
            if self.files.policy.as_ref().is_some_and(|policy| {
                self.files
                    .cards
                    .get(&p.id)
                    .is_some_and(|c| policy.previews_for(&c.file))
            }) && self
                .files
                .cards
                .get(&p.id)
                .is_some_and(|c| previewable(&c.file))
            {
                self.files.to_preview.push(p.id);
            }
            if !self.files.temporary.contains_key(&p.id) {
                self.center.push(crate::i18n::tr("已校验保存").into());
            }
            self.files.states.insert(
                p.id,
                if self.files.temporary.contains_key(&p.id) {
                    crate::i18n::tr("已校验缓存")
                } else {
                    crate::i18n::tr("已校验保存")
                }
                .into(),
            );
        }
        if p.error.is_some()
            && let Some(previous) = self.files.progress.get_mut(&p.id)
            && previous.ticket == p.ticket
        {
            previous.speed = 0;
            previous.error = p.error;
            return;
        }
        let (saved, id) = (p.saved, p.id);
        self.files.progress.insert(id, p);
        if saved {
            self.persist_media(id);
        }
    }
    pub fn pick_files(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let scope = self.file_scope();
        let target = self.file_target();
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(crate::i18n::tr("添加文件").into()),
        });
        cx.spawn_in(w, async move |weak, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = weak.update_in(cx, |this, w, cx| {
                    if this.file_scope() == scope && this.file_target() == target {
                        this.stage_files(paths, None, w, cx);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
    pub fn paste_files(&mut self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        for entry in item.entries {
            match entry {
                ClipboardEntry::ExternalPaths(paths) => {
                    self.stage_files(paths.0.into_vec(), None, w, cx)
                }
                ClipboardEntry::Image(image) => self.stage_files(vec![], Some(image.bytes), w, cx),
                _ => continue,
            }
            return true;
        }
        false
    }
    fn file_target(&self) -> Option<Target> {
        self.private_active
            .clone()
            .map(Target::User)
            .or_else(|| self.text_room().map(Target::Room))
    }
    pub fn stage_files(
        &mut self,
        paths: Vec<PathBuf>,
        image: Option<Vec<u8>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.files.problem = None;
        if let Some(reason) = self.file_block() {
            self.file_problem(reason.into());
            return;
        }
        let Some(target) = self.file_target() else {
            return;
        };
        let scope = self.file_scope();
        let n = paths.len() + usize::from(image.is_some());
        if n + self.files.busy + self.files.drafts.len() > MAX_BATCH_FILES
            || image
                .as_ref()
                .is_some_and(|b| b.len() > MAX_CLIPBOARD_RAW_BYTES)
        {
            self.file_problem(crate::i18n::tr("每批最多 9 个文件，剪贴板图片最多 16 MiB").into());
            return;
        }
        let p = self.files.policy.clone().unwrap();
        let channel = target.room().is_some();
        let managed = channel && p.channel_media.is_some();
        let preview = p.previews || managed;
        let max = mib([
            if (p.public || p.lan) && self.direct_allowed(&target) {
                p.direct_mib
            } else {
                0
            },
            if p.relay && target.room().is_none() {
                p.relay_mib
            } else {
                0
            },
            if p.store { p.store_mib } else { 0 },
        ]
        .into_iter()
        .max()
        .unwrap());
        self.files.busy += n;
        if self.files.drafts.is_empty() {
            self.files.route = Some(if managed || (channel && p.store && p.downloads) {
                Route::Upload
            } else if (p.public || p.lan) && self.direct_allowed(&target) {
                Route::Direct
            } else if p.relay && target.room().is_none() {
                Route::Relay
            } else {
                Route::Upload
            });
            set(&self.fields.file_caption, "", w, cx);
        }
        if self.files.drafts.iter().any(|d| d.file.target != target) {
            self.files.busy -= n;
            self.inform(crate::i18n::tr("请先在传输管理器处理其他会话的附件草稿").into());
            return;
        }
        let original = target.clone();
        let session = self.snapshot.as_ref().map(|s| s.epoch);
        let job = self.runtime.spawn(async move {
            let mut items = vec![];
            for path in paths
                .into_iter()
                .map(Some)
                .chain(image.as_ref().map(|_| None))
            {
                let result: Result<_> = async {
                    let mut temp = None;
                    let path = if let Some(path) = path {
                        path
                    } else {
                        let bytes = image.as_ref().unwrap();
                        let (ext, payload) = prepare_clipboard_image(bytes)?;
                        let file = tempfile::Builder::new()
                            .prefix("截图-")
                            .suffix(ext)
                            .tempfile()?
                            .into_temp_path();
                        tokio::fs::write(&file, payload).await?;
                        let path = file.to_path_buf();
                        temp = Some(file);
                        path
                    };
                    let length = regular(&path)?;
                    let kind = p.classify(
                        path.file_name().and_then(|s| s.to_str()).unwrap_or(""),
                        length,
                        channel,
                    )?;
                    if !managed {
                        ensure!(
                            target.room().is_none() || length <= mib(p.small_mib),
                            "文字频道附件上限 {} MiB，请改用一对一发送",
                            p.small_mib
                        );
                        ensure!(max > 0, "没有可用的文件传输方式，请检查服务器和直连设置");
                        ensure!(length <= max, "超过可用传输方式上限 {} MiB", max / MIB);
                    }
                    let mut file =
                        describe(&path, target.clone(), Route::Direct, String::new()).await?;
                    // Read the image header for layout, but never make the
                    // Send button wait on bitmap scaling or the video decoder.
                    let thumb = preview
                        && matches!(kind, Media::Image | Media::Video)
                        && previewable(&file);
                    let dims = if matches!(kind, Media::Image) {
                        image::image_dimensions(&path).ok()
                    } else {
                        None
                    };
                    if let Some((w, h)) = dims
                        && (1..=65535).contains(&w)
                        && (1..=65535).contains(&h)
                    {
                        file.width = Some(w);
                        file.height = Some(h);
                    }
                    Ok((Draft { file, path }, temp, thumb))
                }
                .await;
                items.push(result);
            }
            items
        });
        cx.spawn_in(w, async move |weak, cx| {
            let result = job.await;
            let _ = weak.update_in(cx, |this, _, cx| {
                if this.file_scope() != scope {
                    return;
                }
                this.files.busy = this.files.busy.saturating_sub(n);
                if this.file_target() != Some(original)
                    || this.snapshot.as_ref().map(|s| s.epoch) != session
                    || !this.files.policy.as_ref().is_some_and(|p| p.enabled)
                {
                    this.inform(crate::i18n::tr("会话已变更，请重新添加文件").into());
                    cx.notify();
                    return;
                }
                for r in result.unwrap_or_default() {
                    match r {
                        Ok((draft, temp, thumb)) => {
                            if let Some(t) = temp {
                                this.files.screens.push(t);
                            }
                            if thumb {
                                this.files.to_preview.push(draft.file.id);
                            }
                            this.files.drafts.push(draft);
                        }
                        Err(e) => this.file_problem(e.to_string()),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    pub fn file_problem(&mut self, reason: String) {
        self.files.problem = Some(reason.clone());
        self.inform(reason);
    }
    pub(crate) fn send_channel_attachments(
        &mut self,
        text: &str,
        w: &mut Window,
        cx: &mut App,
    ) -> bool {
        let Some(room) = self.text_room() else {
            return false;
        };
        if !self
            .files
            .policy
            .as_ref()
            .is_some_and(|p| p.channel_media.is_some())
            || self.files.drafts.is_empty()
            || self
                .files
                .drafts
                .iter()
                .any(|d| d.file.target.room() != Some(room))
        {
            return false;
        }
        if self.files.busy > 0 {
            return true;
        }
        if let Some(reason) = self.file_block() {
            self.file_problem(reason.into());
            return true;
        }
        let text = text.replace("\r\n", "\n");
        if !self
            .files
            .policy
            .as_ref()
            .is_some_and(|p| p.valid_caption(&text, true))
        {
            self.file_problem(
                crate::i18n::tr("附件说明最多 400 字、10 行，长消息请分开发送").into(),
            );
            return true;
        }
        self.files.route = Some(Route::Upload);
        self.publish_drafts(text);
        if self.files.drafts.is_empty() {
            self.set_compose("", w, cx);
            self.motion
                .note_message_sent(self.profile.preferences.page_animations);
            self.smooth_jump_to_bottom();
        }
        true
    }
    pub(crate) fn send_drafts_with_caption(
        &mut self,
        caption_field: &Entity<gpui_kit::component::input::InputState>,
        w: &mut Window,
        cx: &mut App,
    ) {
        let caption = caption_field.read(cx).value().trim().to_owned();
        self.publish_drafts(caption);
        if self.files.drafts.is_empty() {
            set(caption_field, "", w, cx);
        }
    }
    fn publish_drafts(&mut self, caption: String) {
        self.files.problem = None;
        let route = self.files.route.unwrap_or(Route::Direct);
        let Some(p) = self.files.policy.clone() else {
            return;
        };
        for draft in &self.files.drafts {
            let mut f = draft.file.clone();
            f.caption = caption.clone();
            f.route = route;
            if let Err(e) = p.check(&f) {
                self.file_problem(e.to_string());
                return;
            }
            if route == Route::Direct && !self.direct_allowed(&f.target) {
                self.inform(crate::i18n::tr("本机直连隐私设置不允许此目标，请检查文件设置").into());
                return;
            }
        }
        for mut d in std::mem::take(&mut self.files.drafts) {
            d.file.route = route;
            d.file.caption = caption.clone();
            if route == Route::Upload {
                let key = upload_key(&self.file_scope(), &d.file);
                d.file.id = *self.profile.waiting_uploads.entry(key).or_insert(d.file.id);
            }
            self.publish_file(d.file, d.path);
        }
        if route == Route::Upload {
            self.persist();
        }
    }

    pub(crate) fn apply_file_privacy(&mut self, mode: u8) {
        let key = self.file_scope();
        self.profile.file_privacy.insert(key, mode);
        self.persist();
        if mode != 0 {
            let tickets: Vec<_> = self
                .files
                .tickets
                .iter()
                .filter_map(|(id, &ticket)| {
                    let c = self.files.cards.get(id)?;
                    ((c.file.route == Route::Direct
                        && !self.direct_allowed(&Target::User(c.sender.clone())))
                        || (mode == 3 && c.file.target.room().is_none()))
                    .then_some(ticket)
                })
                .collect();
            for ticket in tickets {
                self.file_request(FileRequest::Cancel { ticket });
            }
            let ids: Vec<_> = self
                .files
                .cards
                .values()
                .filter(|c| {
                    c.file.route == Route::Direct
                        && self.files.sources.contains_key(&c.file.id)
                        && !self.direct_allowed(&c.file.target)
                })
                .map(|c| c.file.id)
                .collect();
            for id in ids {
                self.file_request(FileRequest::Remove { id });
            }
        }
    }

    pub(crate) fn apply_files_policy(&mut self, p: Policy) {
        if let Err(e) = p.validate() {
            self.inform(e.to_string());
            return;
        }
        self.file_request(FileRequest::Configure {
            policy: Box::new(p),
            finish_existing: self.files.finish_existing,
        });
        self.files.edit = None;
        self.files.clean = None;
        self.files.limit = None;
    }
    fn publish_file(&mut self, file: Offer, path: PathBuf) {
        let Some(c) = self.files.control.clone() else {
            return;
        };
        let Some(me) = self.me().cloned() else { return };
        let id = file.id;
        if let (Some(w), Some(h)) = (file.width, file.height) {
            self.files.cache_dims(id, w, h);
            self.persist_media_dims(id, w, h);
        }
        let created = chrono::Utc::now().timestamp();
        match c.publish(file.clone(), path.clone()) {
            Ok(req) => {
                self.files.requests.insert(req, id);
                self.files.progress.remove(&id);
                self.files.relay_confirm = None;
                self.files
                    .states
                    .insert(id, crate::i18n::tr("等待服务器授权").into());
                self.files.sources.insert(id, path);
                self.files.cards.insert(
                    id,
                    Card {
                        file,
                        sender: me.id,
                        author: me.name,
                        created,
                        expires: 0,
                        unavailable: None,
                    },
                );
            }
            Err(e) => self.inform(e.to_string()),
        }
    }
    fn receive_file(&mut self, id: Uuid, path: PathBuf) {
        let Some(c) = self.files.cards.get(&id) else {
            return;
        };
        if (self.privacy() == 3 && c.file.target.room().is_none())
            || (c.file.route == Route::Direct
                && !self.direct_allowed(&Target::User(c.sender.clone())))
        {
            self.inform(crate::i18n::tr("请先修改本机文件隐私设置").into());
            return;
        }
        if self.files.tickets.contains_key(&id)
            || self.files.requests.values().any(|file| *file == id)
        {
            return;
        }
        self.files.queue.retain(|key| *key != id);
        if let Some(control) = &self.files.control {
            match control.receive(c, path.clone()) {
                Ok(req) => {
                    self.files.requests.insert(req, id);
                    self.files.progress.remove(&id);
                    self.files
                        .states
                        .insert(id, crate::i18n::tr("等待服务器授权").into());
                    self.files.targets.insert(id, path);
                }
                Err(e) => self.inform(e.to_string()),
            }
        }
    }
    pub(crate) fn save_file(&mut self, id: Uuid, w: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.files.cards.get(&id) else {
            return;
        };
        if !safe_name(&c.file.name) {
            self.inform(crate::i18n::tr("文件名不安全，已拒绝下载").into());
            return;
        }
        let scope = self.file_scope();
        let name = c.file.name.clone();
        let path =
            cx.prompt_for_new_path(&std::env::current_dir().unwrap_or_default(), Some(&name));
        cx.spawn_in(w, async move |weak, cx| {
            if let Ok(Ok(Some(path))) = path.await {
                let _ = weak.update_in(cx, |this, _, cx| {
                    if this.file_scope() == scope {
                        if let Some(src) = this.files.local_media(id).cloned()
                            && let Some(card) = this.files.cards.get(&id)
                            && card.unavailable.is_none()
                        {
                            let offer = card.file.clone();
                            let job = this
                                .runtime
                                .spawn_blocking(move || copy_checked(&src, &path, &offer));
                            cx.spawn(async move |weak, cx| {
                                let ok = matches!(job.await, Ok(Ok(())));
                                let _ = weak.update(cx, |this, cx| {
                                    this.inform(
                                        crate::i18n::tr(if ok {
                                            "已校验保存"
                                        } else {
                                            "另存失败，请检查文件内容及目标是否已存在"
                                        })
                                        .into(),
                                    );
                                    cx.notify();
                                });
                            })
                            .detach();
                        } else {
                            this.receive_file(id, path);
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
    pub(crate) fn preview_saved(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        for id in std::mem::take(&mut self.files.to_preview) {
            if self.files.view_after == Some(id) {
                self.files.view_after = None;
                self.open_media(id, cx);
            }
            self.show_preview(id, w, cx);
        }
        if self.files.queue.is_empty()
            || self.files.control.is_none()
            || self.panel != crate::workspace::Panel::Chat
            || self.text_room().is_none()
            || self.text_ready != self.text_room()
        {
            return;
        }
        let room = self.text_room();
        while let Some(id) = self.files.next_preview(room) {
            if !self.lookup_media(id) {
                self.restore_preview(id, None);
            }
            cx.notify();
        }
    }

    pub(crate) fn restore_preview(&mut self, id: Uuid, dir: Option<tempfile::TempDir>) {
        let auto = self.files.auto.remove(&id);
        if !auto && self.files.view_after != Some(id) {
            return;
        }
        let Some(c) = self.files.cards.get(&id) else {
            return;
        };
        if c.file.target.room() != self.text_room()
            || c.unavailable.is_some()
            || c.expires <= chrono::Utc::now().timestamp()
            || self.files.targets.contains_key(&id)
            || self.files.tickets.contains_key(&id)
            || !self
                .files
                .policy
                .as_ref()
                .is_some_and(|p| p.channel && p.previews_for(&c.file) && p.can_download(&c.file))
        {
            return;
        }
        let total = c.file.size;
        let file_name = c.file.name.clone();
        let is_auto_candidate = auto_candidate(c, &self.files.policy);
        let active_room = self.text_room();
        if let Some(dir) = dir
            && self.make_preview_space(total, active_room)
        {
            self.files.targets.insert(id, dir.path().join(&file_name));
            self.files.temporary.insert(id, Arc::new(dir));
            self.files.touch_temp(id);
            self.files.progress.insert(
                id,
                Progress {
                    id,
                    ticket: Uuid::nil(),
                    bytes: total,
                    speed: 0,
                    error: None,
                    saved: true,
                },
            );
            self.files
                .states
                .insert(id, crate::i18n::tr("已校验缓存").into());
            self.files.to_preview.push(id);
            return;
        }
        if auto {
            if self.files.auto_bytes + total > 32 * MIB || !is_auto_candidate {
                return;
            }
            self.files.auto_bytes += total;
            self.files.auto.insert(id);
        }
        self.receive_preview(id);
        if !self.files.targets.contains_key(&id) {
            if auto {
                self.files.auto.remove(&id);
            }
            if self.files.view_after == Some(id) {
                self.files.view_after = None;
            }
        }
    }
    fn preview_space(&self, size: u64) -> bool {
        let used: u64 = self
            .files
            .temporary
            .keys()
            .filter_map(|i| self.files.cards.get(i))
            .map(|c| c.file.size)
            .sum();
        self.files.temporary.len() < 24 && used + size <= 128 * MIB
    }
    fn make_preview_space(&mut self, size: u64, keep_room: Option<i64>) -> bool {
        while !self.preview_space(size) {
            let victim = self
                .files
                .temp_order
                .iter()
                .copied()
                .find(|id| {
                    !self.files.auto.contains(id)
                        && self.files.view_after != Some(*id)
                        && !self.files.tickets.contains_key(id)
                        && self
                            .files
                            .cards
                            .get(id)
                            .is_none_or(|c| c.file.target.room() != keep_room)
                })
                .or_else(|| {
                    self.files.temporary.keys().copied().find(|id| {
                        !self.files.auto.contains(id)
                            && self.files.view_after != Some(*id)
                            && !self.files.tickets.contains_key(id)
                            && self
                                .files
                                .cards
                                .get(id)
                                .is_none_or(|c| c.file.target.room() != keep_room)
                    })
                });
            let Some(old) = victim else {
                break;
            };
            self.files.temporary.remove(&old);
            self.files.temp_order.retain(|x| *x != old);
            self.files.targets.remove(&old);
            self.files.progress.remove(&old);
            self.files.attempts.remove(&old);
        }
        self.preview_space(size)
    }
    fn receive_preview(&mut self, id: Uuid) {
        let Some(c) = self.files.cards.get(&id) else {
            return;
        };
        if !previewable(&c.file)
            || c.unavailable.is_some()
            || !safe_name(&c.file.name)
            || !self
                .files
                .policy
                .as_ref()
                .is_some_and(|p| p.previews_for(&c.file))
        {
            return;
        }
        let size = c.file.size;
        let name = c.file.name.clone();
        let active_room = self.text_room();
        if !self.make_preview_space(size, active_room) {
            self.inform(crate::i18n::tr("临时预览空间已满，请使用另存为").into());
            return;
        }
        let Ok(dir) = tempfile::tempdir() else {
            self.inform(crate::i18n::tr("无法创建临时预览目录").into());
            return;
        };
        let path = dir.path().join(&name);
        self.files.temporary.insert(id, Arc::new(dir));
        self.files.touch_temp(id);
        self.receive_file(id, path);
        if !self.files.targets.contains_key(&id) {
            self.files.temporary.remove(&id);
            self.files.temp_order.retain(|x| *x != id);
        }
    }
    fn show_preview(&mut self, id: Uuid, w: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.files.preview_source(id).cloned() else {
            return;
        };
        if !self.files.decoding.insert(id) {
            return;
        }
        let scope = self.file_scope();
        let job = self.runtime.spawn(thumbnail(path.clone()));
        cx.spawn_in(w, async move |weak, cx| {
            let preview = job.await;
            let _ = weak.update_in(cx, |this, _, cx| {
                if this.file_scope() != scope {
                    return;
                }
                this.files.decoding.remove(&id);
                if this.files.preview_source(id) == Some(&path) {
                    if let Ok(Some(image)) = preview {
                        let dims = image.size(0);
                        let (w_px, h_px) =
                            (dims.width.0.max(1) as u32, dims.height.0.max(1) as u32);
                        let room = this.text_room();
                        if let Some(evicted) = this.files.cache_preview(id, image, room) {
                            cx.drop_image(evicted, None);
                        }
                        if let Some(draft) = this.files.drafts.iter_mut().find(|d| d.file.id == id)
                        {
                            if draft.file.width.is_none() {
                                draft.file.width = Some(w_px);
                                draft.file.height = Some(h_px);
                            }
                            cx.notify();
                            return;
                        }
                        this.persist_media_dims(id, w_px, h_px);
                        this.follow_reflow();
                    } else {
                        this.files.states.insert(
                            id,
                            crate::i18n::tr("无法生成预览，请检查文件格式、尺寸或系统解码器")
                                .into(),
                        );
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn request_viewer_public(&mut self, id: Uuid, cx: &mut Context<Self>) {
        self.request_viewer(id, cx);
    }

    pub(crate) fn copy_local_image(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(card) = self.files.cards.get(&id) else {
            return;
        };
        let Some(path) = self.files.local_media(id).cloned() else {
            return;
        };
        let offer = card.file.clone();
        let job = self.runtime.spawn(async move {
            if regular(&path).ok()? != offer.size || offer.size > 32 * MIB {
                return None;
            }
            let mut file = tokio::fs::File::open(&path).await.ok()?;
            if !matches_hash(prefix(&mut file, offer.size).await.ok()?, &offer.sha256) {
                return None;
            }
            let src = path.clone();
            tokio::task::spawn_blocking(move || {
                let rgba = decode_rgba(
                    std::io::BufReader::new(std::fs::File::open(src).ok()?),
                    false,
                    4096,
                    4096,
                )?;
                encode_png(&rgba)
            })
            .await
            .ok()
            .flatten()
        });
        cx.spawn(async move |weak, cx| {
            let png = job.await.ok().flatten();
            let _ = weak.update(cx, |this, cx| {
                if let Some(bytes) = png {
                    let clip = Image::from_bytes(ImageFormat::Png, bytes);
                    cx.write_to_clipboard(ClipboardItem::new_image(&clip));
                    this.notice = Some(crate::i18n::tr("已复制图片").into());
                } else {
                    this.inform(crate::i18n::tr("无法复制图片，请检查文件内容").into());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn request_viewer(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if self.files.local_media(id).is_some() {
            self.open_media(id, cx);
            return;
        }
        if self.files.tickets.contains_key(&id) || self.files.auto.contains(&id) {
            self.files.view_after = Some(id);
            return;
        }
        self.files.queue.retain(|v| *v != id);
        if let Some(path) = self.files.targets.get(&id).cloned() {
            self.receive_file(id, path);
        } else if self.lookup_media(id) {
            self.files.view_after = Some(id);
            return;
        } else {
            self.receive_preview(id);
        }
        if self.files.targets.contains_key(&id) {
            self.files.view_after = Some(id);
        }
    }
    fn target_name(&self, t: &Target) -> String {
        match t {
            Target::Room(r) => self
                .channel(*r)
                .map(|c| format!("# {}", c.channel.name))
                .unwrap_or_else(|| localized!("频道 {r}", "Channel {r}")),
            Target::User(id) => self
                .member(id)
                .map(|u| u.name.clone())
                .or_else(|| self.private.get(id).map(|u| u.name.clone()))
                .unwrap_or_else(|| crate::i18n::tr("离线成员").into()),
        }
    }
    fn relay_alternative(&self, c: &Card) -> Option<&Policy> {
        let Target::User(recipient) = &c.file.target else {
            return None;
        };
        if c.file.route != Route::Direct {
            return None;
        }
        let policy = self.files.policy.as_ref()?;
        if !policy.enabled
            || policy.paused
            || !policy.private
            || !policy.relay
            || c.file.size > mib(policy.relay_mib)
        {
            return None;
        }
        let mut offer = c.file.clone();
        offer.route = Route::Relay;
        policy.check(&offer).ok()?;
        for (id, right) in [(&c.sender, Right::Send), (recipient, Right::Receive)] {
            let user = self.member(id)?;
            let allow = |r| policy.allows(r, id, user.role, None);
            if !allow(right)
                || !allow(Right::Relay)
                || (offer.size > mib(policy.small_mib) && !allow(Right::Large))
            {
                return None;
            }
        }
        Some(policy)
    }

    pub(crate) fn file_card_for(&self, c: &Card, i: usize, ws: &Entity<Workspace>) -> Div {
        self.render_file(c, i, ws, false)
    }

    fn render_file(&self, c: &Card, i: usize, ws: &Entity<Workspace>, timeline: bool) -> Div {
        let f = &c.file;
        let id = f.id;
        let mine = self.me().is_some_and(|u| u.id == c.sender);
        let now = chrono::Utc::now().timestamp();
        let active = self.files.tickets.get(&id).copied();
        let stored = f.route == Route::Upload;
        let expired = c.expires > 0 && c.expires <= now;
        let kind = self
            .files
            .policy
            .as_ref()
            .and_then(|p| p.classify(&f.name, f.size, f.target.room().is_some()).ok())
            .unwrap_or(Media::File);
        let can_preview = previewable(f)
            && !expired
            && c.unavailable.is_none()
            && self
                .files
                .policy
                .as_ref()
                .is_some_and(|p| p.previews_for(f));
        let local = self.files.local_media(id).is_some();
        let detailed = self.admin();
        let staging = stored && !mine && c.expires == 0;
        let uploading = stored && mine && c.expires == 0 && c.unavailable.is_none();
        let availability = if staging || uploading {
            crate::i18n::tr("正在发送…").to_owned()
        } else if let Some(msg) = &c.unavailable {
            crate::i18n::system(msg)
        } else if expired {
            crate::i18n::tr("附件已过期").into()
        } else if stored && c.expires > 0 {
            localized!(
                "最长剩余 {}",
                "Up to {} left",
                duration((c.expires - now) as u64)
            )
        } else if !stored && self.member(&c.sender).is_none() {
            crate::i18n::tr("发送者离线").into()
        } else {
            self.target_name(&f.target)
        };
        let title = format!("{} · {}", f.name, size(f.size));
        let inline = timeline
            && f.target.room().is_some()
            && stored
            && can_preview
            && matches!(kind, Media::Image | Media::Video);
        let channel_file_post = timeline && f.target.room().is_some() && !inline;
        let meta_line = if channel_file_post {
            if let Some(msg) = &c.unavailable {
                Some(crate::i18n::system(msg))
            } else if expired {
                Some(crate::i18n::tr("附件已过期").into())
            } else if uploading {
                Some(crate::i18n::tr("正在发送…").into())
            } else if !stored {
                Some(format!(
                    "{} · {}",
                    crate::i18n::tr(f.route.label()),
                    availability
                ))
            } else if detailed {
                Some(availability.clone())
            } else {
                None
            }
        } else if !detailed && stored {
            let mut parts = vec![c.author.clone(), local_time(c.created)];
            if c.unavailable.is_some() || expired || uploading {
                parts.push(availability.clone());
            }
            Some(parts.join(" · "))
        } else {
            Some(format!(
                "{} · {} · {} · {}",
                c.author,
                local_time(c.created),
                crate::i18n::tr(f.route.label()),
                availability
            ))
        };
        let mut body = if inline {
            column().w_full().min_w_0().gap_1().text_size(px(15.))
        } else {
            card()
                .gap_2()
                .p_3()
                .min_w_0()
                .when(channel_file_post, |box_| box_.max_w(px(460.)))
                .child(
                    row()
                        .gap_2()
                        .child(crate::view::icon(
                            match kind {
                                Media::Image => gpui_kit::assets::IconName::Image,
                                Media::Video => gpui_kit::assets::IconName::Video,
                                Media::Audio => gpui_kit::assets::IconName::AudioLines,
                                Media::File => gpui_kit::assets::IconName::File,
                            },
                            BLUE,
                            18.,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        ),
                )
                .children(meta_line.map(secondary))
        };
        body = body
            .children((!f.caption.is_empty()).then(|| div().min_w_0().child(f.caption.clone())))
            .children(can_preview.then(|| {
                let thumb = self.files.previews.get(&id);
                let ws = ws.clone();
                let prompt = match kind {
                    Media::Image => crate::i18n::tr("查看图片"),
                    Media::Video => crate::i18n::tr("播放视频"),
                    _ => crate::i18n::tr("播放音频"),
                };
                let loading = staging
                    || active.is_some()
                    || self.files.auto.contains(&id)
                    || self.files.queue.contains(&id)
                    || self.cache.looking.contains_key(&id);
                let quick = stored
                    && !staging
                    && !loading
                    && self
                        .files
                        .policy
                        .as_ref()
                        .is_some_and(|p| p.can_download(f) && !p.paused);
                let text = if !local {
                    crate::i18n::tr("按需加载")
                } else {
                    prompt
                };

                let known_dims = thumb
                    .map(|t| {
                        let dims = t.size(0);
                        (dims.width.0.max(1) as u32, dims.height.0.max(1) as u32)
                    })
                    .or_else(|| self.files.preview_dims.get(&id).copied())
                    .or_else(|| f.width.zip(f.height));
                let (ratio, width, height) = known_dims
                    .map(|(w_px, h_px)| {
                        let w = w_px.max(1) as f32;
                        let h = h_px.max(1) as f32;
                        let ratio = w / h;
                        let max_width = if kind == Media::Video {
                            688.
                        } else {
                            w.min(688.)
                        };
                        let width = max_width.min(430. * ratio);
                        let height = (width / ratio).min(430.);
                        (ratio, width, height)
                    })
                    .unwrap_or_else(|| {
                        let ratio = 16. / 9.;
                        let width = if kind == Media::Video { 480. } else { 320. };
                        (ratio, width, width / ratio)
                    });
                let text = if staging {
                    crate::i18n::tr("正在上传…")
                } else if loading && !local {
                    crate::i18n::tr("正在加载媒体…")
                } else {
                    text
                };
                column()
                    .id(("expand-image", i))
                    .test_support()
                    .min_w_0()
                    .relative()
                    .when(inline, |v| {
                        // Avoid `w_full()` (`width: 100%`) with `max_w` + `aspect_ratio`:
                        // Taffy resolves `100% / ratio` into main-axis flex_basis before
                        // clamping `max_w`, inflating the parent row height on wide windows.
                        // Default cross-axis stretch clamps width to `min(available, max_w)`
                        // first, then derives the exact height from `aspect_ratio`.
                        v.max_w(px(width))
                            .max_h(px(height))
                            .aspect_ratio(ratio)
                            .flex_shrink_0()
                    })
                    .when(!inline, |v| v.max_w(px(520.)))
                    .overflow_hidden()
                    .rounded_lg()
                    .bg(rgb(0xe9eff8))
                    .items_center()
                    .justify_center()
                    .role(gpui_kit::Role::Button)
                    .aria_label(format!("{text} · {}", f.name))
                    .when(local || (quick && !loading), |v| {
                        v.cursor_pointer()
                            .focusable()
                            .tab_stop(true)
                            .on_click(move |_, _, cx| {
                                ws.update(cx, |this, cx| {
                                    this.request_viewer(id, cx);
                                    cx.notify();
                                });
                            })
                    })
                    .children(thumb.map(|t| {
                        img(t.clone())
                            .object_fit(ObjectFit::Contain)
                            .id(SharedString::from(format!("media-img-{id}")))
                            .when(inline, |image| image.absolute().inset_0().size_full())
                            .when(!inline, |image| image.max_w(relative(1.)).max_h(px(260.)))
                    }))
                    .children(
                        (inline && kind == Media::Video && thumb.is_some()).then(|| {
                            row().absolute().inset_0().justify_center().child(
                                row()
                                    .size(px(52.))
                                    .justify_center()
                                    .rounded_full()
                                    .bg(rgba(0x101720ba))
                                    .child(crate::view::icon(
                                        gpui_kit::assets::IconName::Play,
                                        crate::view::PAPER,
                                        26.,
                                    )),
                            )
                        }),
                    )
                    .children(
                        (thumb.is_none() || (!inline && kind != Media::Image)).then(|| {
                            row()
                                .gap_2()
                                .h(px(if inline || thumb.is_some() {
                                    36.
                                } else if kind == Media::Video {
                                    136.
                                } else {
                                    72.
                                }))
                                .child(crate::view::icon(
                                    match kind {
                                        Media::Image => gpui_kit::assets::IconName::Image,
                                        Media::Video => gpui_kit::assets::IconName::Play,
                                        _ => gpui_kit::assets::IconName::AudioLines,
                                    },
                                    BLUE,
                                    20.,
                                ))
                                .child(secondary(text).text_color(rgb(BLUE)))
                                .children(
                                    (inline && !loading && !local).then(|| secondary(size(f.size))),
                                )
                        }),
                    )
            }))
            .children({
                let progress_err = self
                    .files
                    .progress
                    .get(&id)
                    .is_some_and(|p| p.error.is_some());
                let show_state = self.files.states.get(&id).and_then(|state| {
                    if detailed && !timeline {
                        return Some(crate::i18n::system(state));
                    }
                    let raw = state.as_str();
                    let completed_backend = matches!(
                        raw,
                        "已完成" | "已校验留存" | "已校验缓存" | "已校验保存" | "传输中"
                    );
                    if completed_backend {
                        return None;
                    }
                    if matches!(raw, "等待服务器授权" | "排队中") {
                        if inline && !uploading {
                            return None;
                        }
                        if uploading {
                            return (!channel_file_post && !self.files.progress.contains_key(&id))
                                .then(|| crate::i18n::tr("正在发送…").to_owned());
                        }
                        return (active.is_some() && !self.files.progress.contains_key(&id))
                            .then(|| crate::i18n::tr("正在下载…").to_owned());
                    }
                    let visible = !inline
                        || (!local
                            && !staging
                            && active.is_none()
                            && !self.files.auto.contains(&id))
                        || progress_err
                        || (mine && c.expires == 0 && active.is_none());
                    visible.then(|| crate::i18n::system(state))
                });
                show_state.map(|state| secondary(state).text_color(rgb(BLUE)))
            });
        let progress = self.files.progress.get(&id);
        if let Some(p) = progress.filter(|p| {
            !(p.saved && self.files.temporary.contains_key(&id))
                && (!inline || active.is_some() || p.error.is_some())
        }) {
            let fraction = if f.size == 0 {
                1.
            } else {
                (p.bytes as f32 / f.size as f32).min(1.)
            };
            body = body
                .child(
                    div().rounded_full().h(px(4.)).bg(rgb(LINE)).child(
                        div()
                            .rounded_full()
                            .h_full()
                            .w(relative(fraction))
                            .bg(rgb(GREEN)),
                    ),
                )
                .child(secondary(
                    if active.is_some() && !p.saved && p.error.is_none() {
                        format!(
                            "{:.0}% · {}",
                            fraction * 100.,
                            progress_line_for(p, f.size, active, detailed)
                        )
                    } else {
                        progress_line_for(p, f.size, active, detailed)
                    },
                ));
        }
        let relay = self.relay_alternative(c);
        if let Some(policy) = relay
            && (active.is_some()
                || progress.is_some_and(|p| p.error.is_some())
                || self.files.relay_confirm == Some(id))
        {
            let tip = if mine {
                crate::i18n::tr("若直连不可用，可结束直连后改用中转。")
            } else {
                crate::i18n::tr("若直连不可用，可请发送者改用中转。")
            };
            body = body.child(secondary(format!(
                "{tip} {}",
                relay_estimate(policy, f.size)
            )));
        }
        if risky(&f.name) {
            body = body.child(
                secondary(crate::i18n::tr("高风险类型，请核对来源，勿直接执行"))
                    .text_color(rgb(RED)),
            );
        }
        let mut bar = row().gap_2().flex_wrap();
        if let Some(ticket) = active {
            for (k, label) in [crate::i18n::tr("暂停"), crate::i18n::tr("取消")]
                .into_iter()
                .enumerate()
            {
                bar = bar.child(
                    ws_action(
                        ("halt-file", i * 2 + k),
                        label,
                        Look::Outline,
                        ws,
                        move |this, _, _| {
                            this.file_request(FileRequest::Cancel { ticket });
                            if k == 1 {
                                this.files.targets.remove(&id);
                                if this.files.sources.remove(&id).is_some() {
                                    this.file_request(FileRequest::Remove { id });
                                }
                            }
                        },
                    )
                    .small(),
                );
            }
        } else {
            if mine
                && let Some(path) = self.files.sources.get(&id).cloned()
                && (!stored || c.expires == 0)
            {
                let f = f.clone();
                bar = bar.child(
                    ws_action(
                        ("retry-send", i),
                        crate::i18n::tr("重试"),
                        Look::Outline,
                        ws,
                        move |this, _, _| {
                            if f.route == Route::Direct && !this.direct_allowed(&f.target) {
                                this.inform(crate::i18n::tr("本机直连已禁用").into());
                                return;
                            }
                            this.publish_file(f.clone(), path.clone());
                        },
                    )
                    .small(),
                );
            }
            if mine
                && relay.is_some()
                && let Some(path) = self.files.sources.get(&id).cloned()
            {
                let confirm = self.files.relay_confirm == Some(id);
                let f = f.clone();
                bar = bar.child(
                    ws_action(
                        ("retry-relay", i),
                        if confirm {
                            crate::i18n::tr("确认中转发送")
                        } else {
                            crate::i18n::tr("改用中转…")
                        },
                        if confirm {
                            Look::Primary
                        } else {
                            Look::Outline
                        },
                        ws,
                        move |this, _, _| {
                            if !confirm || this.files.relay_confirm != Some(id) {
                                this.files.relay_confirm = Some(id);
                                return;
                            }
                            this.files.relay_confirm = None;
                            if this.files.tickets.contains_key(&id)
                                || this
                                    .files
                                    .cards
                                    .get(&id)
                                    .and_then(|c| this.relay_alternative(c))
                                    .is_none()
                            {
                                return;
                            }
                            let mut file = f.clone();
                            file.id = Uuid::new_v4();
                            file.route = Route::Relay;
                            this.publish_file(file, path.clone());
                        },
                    )
                    .small(),
                );
                if confirm {
                    bar = bar.child(
                        ws_action(
                            ("cancel-relay", i),
                            crate::i18n::tr("取消"),
                            Look::Ghost,
                            ws,
                            |this, _, _| this.files.relay_confirm = None,
                        )
                        .small(),
                    );
                }
            }
            if (!mine || stored) && !expired && c.unavailable.is_none() && c.expires > 0 {
                let enabled;
                let label = match f.route {
                    Route::Direct => {
                        enabled = self.direct_allowed(&Target::User(c.sender.clone()))
                            && self.member(&c.sender).is_some();
                        body =
                            body.child(secondary(crate::i18n::tr("同意后将向发送者透露连接 IP。")));
                        crate::i18n::tr("同意直连并另存为")
                    }
                    Route::Relay => {
                        enabled = self
                            .files
                            .policy
                            .as_ref()
                            .is_some_and(|p| p.relay && !p.paused);
                        if let Some(p) = &self.files.policy {
                            let kbps = p
                                .out_kbps
                                .min(p.in_kbps)
                                .min(p.user_up_kbps)
                                .min(p.user_down_kbps);
                            body = body.child(secondary(localized!(
                                "中转不留存，最高 {kbps} kbps，至少约 {}",
                                "Relay without storage · {kbps} kbps max · at least {}",
                                duration(f.size.div_ceil(kbps.max(1) as u64 * 125))
                            )));
                        }
                        crate::i18n::tr("确认中转并另存为")
                    }
                    _ => {
                        enabled = self
                            .files
                            .policy
                            .as_ref()
                            .is_some_and(|p| p.can_download(f) && !p.paused);
                        crate::i18n::tr("另存为")
                    }
                };
                bar = bar.child(
                    ws_action(
                        ("save-file", i),
                        label,
                        if inline { Look::Ghost } else { Look::Primary },
                        ws,
                        move |this, w, cx| this.save_file(id, w, cx),
                    )
                    .small()
                    .disabled(!enabled || self.files.requests.values().any(|file| *file == id)),
                );
                if !mine
                    && !inline
                    && can_preview
                    && !local
                    && !self.files.queue.contains(&id)
                    && !progress.is_some_and(|p| p.saved)
                    && !self.files.temporary.contains_key(&id)
                {
                    bar = bar.child(
                        ws_action(
                            ("receive-media", i),
                            if f.route == Route::Direct {
                                crate::i18n::tr("同意直连并预览")
                            } else {
                                crate::i18n::tr("下载预览")
                            },
                            Look::Soft,
                            ws,
                            move |this, _, cx| this.request_viewer(id, cx),
                        )
                        .small()
                        .disabled(!enabled),
                    );
                }
                if let Some(path) = self.files.targets.get(&id).cloned()
                    && !progress.is_some_and(|p| p.saved)
                    && !self.files.requests.values().any(|file| *file == id)
                {
                    bar = bar.child(
                        ws_action(
                            ("resume", i),
                            crate::i18n::tr("恢复 / 重试"),
                            Look::Outline,
                            ws,
                            move |this, _, _| this.receive_file(id, path.clone()),
                        )
                        .small()
                        .disabled(!enabled),
                    );
                }
                if !mine && f.target.room().is_none() {
                    bar = bar.child(
                        ws_action(
                            ("reject", i),
                            if stored {
                                crate::i18n::tr("删除收件")
                            } else {
                                crate::i18n::tr("拒收")
                            },
                            Look::Ghost,
                            ws,
                            move |this, _, _| this.file_request(FileRequest::Reject { id }),
                        )
                        .small(),
                    );
                }
            }
            if can_preview && local && !inline {
                bar = bar.child(
                    ws_action(
                        ("view-media", i),
                        crate::i18n::tr("打开查看器"),
                        Look::Soft,
                        ws,
                        move |this, _, cx| this.open_media(id, cx),
                    )
                    .small(),
                );
            }
        }
        if c.unavailable.is_none()
            && (mine
                || self.me().is_some_and(|m| {
                    self.files
                        .policy
                        .as_ref()
                        .is_some_and(|p| p.allows(Right::Manage, &m.id, m.role, f.target.room()))
                }))
        {
            bar = bar.child(
                ws_action(
                    ("withdraw", i),
                    crate::i18n::tr("撤回"),
                    Look::Ghost,
                    ws,
                    move |this, _, _| this.file_request(FileRequest::Remove { id }),
                )
                .small(),
            );
        }
        if inline {
            // Keep transfer diagnostics in the manager. On published inline posts
            // without active transfer errors, always float actions in the author line
            // so loading a thumbnail never shifts the post's vertical height.
            let hover = c.expires > 0
                && c.unavailable.is_none()
                && active.is_none()
                && !progress.is_some_and(|p| p.error.is_some());
            let model = ws.downgrade();
            let level = self.motion.hover.level(id);
            let post = if hover {
                self.channel_post(&c.sender, &c.author, c.created, body)
                    .relative()
                    .children((level > 0.).then(|| {
                        bar.absolute()
                            .right_2()
                            .top_0()
                            .bg(rgb(crate::view::PAPER))
                            .rounded_md()
                            .shadow_sm()
                            .opacity(level)
                    }))
            } else {
                self.channel_post(&c.sender, &c.author, c.created, body.child(bar))
            };
            div().w_full().min_w_0().flex_shrink_0().child(
                post.id(("media-post-row", i))
                    .on_hover(crate::view::track_hover(id.into(), ws.downgrade()))
                    .test_support()
                    .context_menu(move |menu, _, cx| {
                        crate::menus::media_post_menu(menu, &model, id, cx)
                    }),
            )
        } else if channel_file_post {
            div()
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .child(self.channel_post(&c.sender, &c.author, c.created, body.child(bar)))
        } else {
            body.child(bar)
        }
    }

    fn file_card(&self, c: &Card, i: usize, cx: &Context<Self>) -> Div {
        self.render_file(c, i, &cx.entity(), true)
    }
    // Text and file metadata have independent retention and cursors. Merge
    // only the pages already fetched, preserving delivery order within each.
    pub fn timeline(
        &self,
        cx: &Context<Self>,
        posts: impl Iterator<Item = (i64, AnyElement)>,
    ) -> Vec<AnyElement> {
        let mut timeline = posts.collect::<Vec<_>>();
        timeline.extend(self.chat_files(cx));
        timeline.sort_by_key(|(at, _)| *at);
        timeline.into_iter().map(|(_, row)| row).collect()
    }
    pub fn has_chat_files(&self) -> bool {
        self.conversation_files().next().is_some()
    }
    fn conversation_files(&self) -> impl Iterator<Item = &Card> {
        let target = self.file_target();
        self.files.cards.values().filter(move |c| {
            let Some(target) = target.as_ref() else {
                return false;
            };
            match target {
                Target::User(id) => {
                    c.file.target.room().is_none() && (c.sender == *id || &c.file.target == target)
                }
                _ => &c.file.target == target,
            }
        })
    }
    fn oldest_file_offset(&self) -> usize {
        self.conversation_files().count().saturating_sub(CHAT_CARDS)
    }
    pub(crate) fn has_older_media(&self) -> bool {
        self.files.cursor[0].is_some() || self.files.chat_offset < self.oldest_file_offset()
    }
    pub(crate) fn older_media(&mut self) {
        let end = self.oldest_file_offset();
        if self.files.chat_offset < end {
            self.files.chat_offset = (self.files.chat_offset + PAGE).min(end);
        } else if self.files.cursor[0].is_some() {
            self.file_list(false, true);
        }
    }
    pub(crate) fn chat_file_count_before(&self, timestamp: i64) -> usize {
        let mut cards: Vec<_> = self.conversation_files().collect();
        cards.sort_by_key(|c| c.created);
        let offset = if self.text_room().is_some() {
            self.files.chat_offset
        } else {
            0
        };
        cards
            .iter()
            .skip(cards.len().saturating_sub(CHAT_CARDS + offset))
            .take(CHAT_CARDS)
            .filter(|c| c.created < timestamp)
            .count()
    }
    fn chat_files(&self, cx: &Context<Self>) -> Vec<(i64, AnyElement)> {
        let mut cards: Vec<_> = self.conversation_files().collect();
        cards.sort_by_key(|c| c.created);
        let offset = if self.text_room().is_some() {
            self.files.chat_offset
        } else {
            0
        };
        cards
            .iter()
            .skip(cards.len().saturating_sub(CHAT_CARDS + offset))
            .take(CHAT_CARDS)
            .enumerate()
            .map(|(i, c)| {
                let post = self.motion.posts.row(c.file.id, self.file_card(c, i, cx));
                (c.created, post.into_any_element())
            })
            .collect()
    }
    pub fn inline_drafts(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let p = self.files.policy.as_ref()?;
        if self.files.busy > 0 {
            return Some(
                secondary(crate::i18n::tr("正在准备附件…"))
                    .px_4()
                    .into_any_element(),
            );
        }
        if self.files.drafts.is_empty()
            || self
                .files
                .drafts
                .iter()
                .any(|d| Some(&d.file.target) != self.file_target().as_ref())
        {
            return None;
        }
        Some(crate::view::appear(
            self.draft_box(p, cx),
            "draft-appear",
            0.,
            4.,
        ))
    }
    pub(crate) fn draft_box_for(
        &self,
        p: &Policy,
        full: bool,
        caption: &Entity<gpui_kit::component::input::InputState>,
        ws: &Entity<Workspace>,
        scrolling: &crate::scrolling::Scrolling,
        view_id: EntityId,
    ) -> Div {
        let route = self.files.route.unwrap_or(Route::Direct);
        let managed = p.channel_media.is_some()
            && self
                .files
                .drafts
                .first()
                .is_some_and(|d| d.file.target.room().is_some());
        let mut view = card().gap_2().min_w_0();
        if full && !managed {
            view = view
                .child(crate::i18n::tr("发送前确认"))
                .child(secondary(localized!(
                    "大于 {} MiB 须选择一位在线成员。直连上限 {} MiB，中转 {} MiB，留存 {} MiB。",
                    "Above {} MiB choose one online member. Limits in MiB · direct {} / relay {} / stored {}.",
                    p.small_mib,
                    p.direct_mib,
                    p.relay_mib,
                    p.store_mib
                )));
        }
        let drafts = column()
            .id("inline-files")
            .gap_1()
            .max_h(px(if full { 320. } else { 108. }));
        let mut drafts = scrolling.bind(drafts, ("inline-files", 0), self, view_id);
        for (i, d) in self.files.drafts.iter().enumerate() {
            let f = &d.file;
            let id = f.id;
            drafts = drafts.child(
                row()
                    .flex_shrink_0()
                    .gap_2()
                    .children(self.files.previews.get(&f.id).map(|t| {
                        img(t.clone())
                            .id(SharedString::from(format!("draft-img-{}", f.id)))
                            .max_w(px(80.))
                            .max_h(px(60.))
                    }))
                    .child(div().min_w_0().flex_1().truncate().child(format!(
                        "{} · {} → {}",
                        if managed
                            && matches!(media(&f.name), Media::Image | Media::Video)
                            && !p.previews_for(f)
                        {
                            localized!("{} · 按通用文件发送", "{} · Send as file", f.name)
                        } else {
                            f.name.clone()
                        },
                        size(f.size),
                        self.target_name(&f.target)
                    )))
                    .child(
                        ws_action(
                            ("unstage", i),
                            crate::i18n::tr("移除"),
                            Look::Ghost,
                            ws,
                            move |this, _, _| {
                                this.files.unstage(id);
                            },
                        )
                        .small(),
                    ),
            );
            if risky(&f.name) {
                drafts = drafts.child(
                    secondary(crate::i18n::tr(
                        "该文件类型可运行代码，接收者会看到风险提示。",
                    ))
                    .text_color(rgb(RED)),
                );
            }
        }
        view = view.child(drafts);
        if managed && !full {
            return view.child(secondary(crate::i18n::tr("随消息发送")));
        }
        let mut choices = row().gap_2().flex_wrap();
        for (i, (r, ok)) in [
            (Route::Direct, p.public || p.lan),
            (
                Route::Relay,
                p.relay
                    && self
                        .files
                        .drafts
                        .iter()
                        .all(|d| d.file.target.room().is_none()),
            ),
            (Route::Upload, p.store),
        ]
        .into_iter()
        .enumerate()
        {
            choices = choices.child(
                ws_action(
                    ("choose-route", i),
                    crate::i18n::tr(r.label()),
                    if r == route {
                        Look::Soft
                    } else {
                        Look::Outline
                    },
                    ws,
                    move |this, _, _| this.files.route = Some(r),
                )
                .small()
                .disabled(!ok),
            );
        }
        let details = match route {
            Route::Direct => crate::i18n::tr(
                "同意直连后，对方能看到你的 IP。频道分享允许本频道获授权的成员逐个直连。",
            )
            .into(),
            Route::Relay => relay_estimate(p, self.files.drafts.iter().map(|d| d.file.size).sum()),
            _ if self.admin() => localized!(
                "托管文件和说明，最长 {} 小时，空间不足可能提前清理。",
                "Hosted with captions up to {} hours. Space limits may shorten this.",
                p.hours
            ),
            _ => crate::i18n::tr("附件将随消息发送，方便成员随时下载。").into(),
        };
        let caption_for_send = caption.clone();
        view.children((!managed).then_some(choices))
            .child(secondary(details))
            .child(
                row()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(Input::new(caption)))
                    .child(
                        ws_action(
                            "publish-files",
                            if managed {
                                crate::i18n::tr("发送").to_owned()
                            } else {
                                localized!(
                                    "确认{}并发送",
                                    "Confirm {} and send",
                                    crate::i18n::tr(route.label())
                                )
                            },
                            Look::Primary,
                            ws,
                            move |this, w, cx| {
                                this.send_drafts_with_caption(&caption_for_send, w, cx)
                            },
                        )
                        .disabled(self.files.busy > 0),
                    ),
            )
    }

    fn draft_box(&self, p: &Policy, cx: &Context<Self>) -> Div {
        self.draft_box_for(
            p,
            false,
            &self.fields.file_caption,
            &cx.entity(),
            &self.scrolling,
            cx.entity_id(),
        )
    }
}

const MAX_BATCH_FILES: usize = 9;
const MAX_CLIPBOARD_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_CLIPBOARD_RAW_BYTES: usize = 128 * 1024 * 1024;

/// Convert clipboard image bytes into a chat-ready attachment payload.
/// Passes through PNG/JPEG/WebP/GIF directly, and transcodes Windows BMP / raw CF_DIB
/// screenshots into PNG automatically.
fn prepare_clipboard_image(bytes: &[u8]) -> Result<(&'static str, Vec<u8>)> {
    ensure!(
        bytes.len() <= MAX_CLIPBOARD_RAW_BYTES,
        crate::i18n::tr("每批最多 9 个文件，剪贴板图片最多 16 MiB")
    );
    if let Ok(format) = image::guess_format(bytes) {
        match format {
            image::ImageFormat::Png => {
                ensure!(
                    bytes.len() <= MAX_CLIPBOARD_IMAGE_BYTES,
                    crate::i18n::tr("每批最多 9 个文件，剪贴板图片最多 16 MiB")
                );
                return Ok((".png", bytes.to_vec()));
            }
            image::ImageFormat::Jpeg => {
                ensure!(
                    bytes.len() <= MAX_CLIPBOARD_IMAGE_BYTES,
                    crate::i18n::tr("每批最多 9 个文件，剪贴板图片最多 16 MiB")
                );
                return Ok((".jpg", bytes.to_vec()));
            }
            image::ImageFormat::WebP => {
                ensure!(
                    bytes.len() <= MAX_CLIPBOARD_IMAGE_BYTES,
                    crate::i18n::tr("每批最多 9 个文件，剪贴板图片最多 16 MiB")
                );
                return Ok((".webp", bytes.to_vec()));
            }
            image::ImageFormat::Gif => {
                ensure!(
                    bytes.len() <= MAX_CLIPBOARD_IMAGE_BYTES,
                    crate::i18n::tr("每批最多 9 个文件，剪贴板图片最多 16 MiB")
                );
                return Ok((".gif", bytes.to_vec()));
            }
            _ => {
                let decoded = match image::load_from_memory(bytes) {
                    Ok(img) => img,
                    Err(err) => {
                        if bytes.starts_with(b"BM")
                            && bytes.len() > 14
                            && let Some(repaired) = wrap_raw_dib_as_bmp(&bytes[14..])
                            && let Ok(img) = image::load_from_memory_with_format(
                                &repaired,
                                image::ImageFormat::Bmp,
                            )
                        {
                            img
                        } else {
                            return Err(err).context(crate::i18n::tr("无法识别剪贴板中的图片格式"));
                        }
                    }
                };
                return encode_clipboard_png(&decoded);
            }
        }
    }
    if let Some(bmp) = wrap_raw_dib_as_bmp(bytes)
        && let Ok(decoded) = image::load_from_memory_with_format(&bmp, image::ImageFormat::Bmp)
    {
        return encode_clipboard_png(&decoded);
    }
    anyhow::bail!(crate::i18n::tr("无法识别剪贴板中的图片格式"))
}

fn encode_clipboard_png(decoded: &image::DynamicImage) -> Result<(&'static str, Vec<u8>)> {
    let mut out = Vec::new();
    decoded
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .context(crate::i18n::tr("无法转换剪贴板图片"))?;
    ensure!(
        out.len() <= MAX_CLIPBOARD_IMAGE_BYTES,
        crate::i18n::tr("每批最多 9 个文件，剪贴板图片最多 16 MiB")
    );
    Ok((".png", out))
}

/// Prepend a 14-byte BITMAPFILEHEADER when clipboard bytes are a headerless Windows CF_DIB / CF_DIBV5.
fn wrap_raw_dib_as_bmp(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?);
    if !matches!(header_size, 40 | 52 | 56 | 108 | 124) || dib.len() < header_size as usize {
        return None;
    }
    let bit_count = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let clr_used = u32::from_le_bytes(dib[32..36].try_into().ok()?);
    let palette_entries = if clr_used > 0 {
        clr_used
    } else if bit_count <= 8 && bit_count > 0 {
        1u32 << bit_count
    } else {
        0
    };
    let mask_bytes = if header_size == 40 && compression == 3 {
        12u32
    } else {
        0
    };
    let pixel_offset = 14u32
        .checked_add(header_size)?
        .checked_add(palette_entries.checked_mul(4)?)?
        .checked_add(mask_bytes)?;
    let file_size = u32::try_from(14usize.checked_add(dib.len())?).ok()?;
    let mut bmp = Vec::with_capacity(file_size as usize);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_size.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&pixel_offset.to_le_bytes());
    bmp.extend_from_slice(dib);
    Some(bmp)
}

#[cfg(test)]
mod progress_tests {
    use super::{Progress, Uuid, auto_candidate, progress_line};
    use pigeon_protocol::files::*;
    fn preview_fixture() -> (Card, Policy) {
        let card = Card {
            file: Offer {
                id: Uuid::new_v4(),
                name: "x.gif".into(),
                target: Target::Room(3),
                size: MIB,
                route: Route::Upload,
                caption: String::new(),
                sha256: "0".repeat(64),
                width: None,
                height: None,
            },
            sender: "a".into(),
            author: "A".into(),
            created: 1,
            expires: i64::MAX,
            unavailable: None,
        };
        let p = Policy {
            enabled: true,
            channel_media: Some(ChannelMedia {
                images: true,
                files: true,
                videos: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        (card, p)
    }
    #[test]
    fn previews_overlap_without_exceeding_policy_and_release_independently() {
        for limit in [1, 2, 5] {
            let (mut card, mut policy) = preview_fixture();
            policy.downloads_max = limit;
            let mut files = super::Files {
                policy: Some(policy),
                ..Default::default()
            };
            for _ in 0..4 {
                card.file.id = Uuid::new_v4();
                files.cards.insert(card.file.id, card.clone());
                files.queue.push_back(card.file.id);
            }
            let first = files.next_preview(Some(3)).unwrap();
            let second = files.next_preview(Some(3));
            assert_eq!(second.is_some(), limit >= 2);
            assert_eq!(files.next_preview(Some(3)), None);
            assert!(files.preview_failed(first, "test"));
            assert!(files.next_preview(Some(3)).is_some());
            if let Some(id) = second {
                assert!(files.auto.contains(&id));
            }
            assert_eq!(files.auto.len(), limit.min(2) as usize);
        }
    }
    #[test]
    fn media_auto_download_requires_a_published_stored_room_file_within_budget() {
        let (mut card, mut p) = preview_fixture();
        let allowed = |c: &Card, policy: &Policy| auto_candidate(c, &Some(policy.clone()));
        assert!(allowed(&card, &p));
        card.expires = 0;
        assert!(!allowed(&card, &p));
        card.expires = i64::MAX;
        card.file.target = Target::User("b".into());
        assert!(!allowed(&card, &p));
        card.file.target = Target::Room(3);
        card.file.route = Route::Direct;
        assert!(!allowed(&card, &p));
        card.file.route = Route::Upload;
        card.file.name = "media.png".into();
        card.file.size = 8 * MIB + 1;
        assert!(!allowed(&card, &p));
        assert!(!p.previews_for(&card.file));
        card.file.name = "media.mp4".into();
        assert!(!allowed(&card, &p));
        card.file.name = "media.wav".into();
        card.file.size = MIB;
        assert!(!allowed(&card, &p));
        card.file.name = "x.png".into();
        p.paused = true;
        assert!(!allowed(&card, &p));
    }
    #[test]
    fn only_an_active_complete_transfer_is_verifying() {
        let ticket = Uuid::new_v4();
        let mut p = Progress {
            id: Uuid::new_v4(),
            ticket,
            bytes: 0,
            speed: 0,
            error: None,
            saved: false,
        };
        let line = |p: &Progress| progress_line(p, 1024, Some(ticket));
        assert!(line(&p).ends_with("等待传输"));
        p.error = Some("直连超时".into());
        assert!(line(&p).ends_with("传输失败"));
        p.error = None;
        p.bytes = 256;
        p.speed = 128;
        assert!(line(&p).contains("约 6 秒"));
        p.bytes = 1024;
        assert!(line(&p).ends_with("校验中"));
        assert!(progress_line(&p, 1024, None).ends_with("已结束"));
        p.saved = true;
        assert!(progress_line(&p, 1024, None).ends_with("已保存"));
    }
    #[test]
    fn animated_gif_decodes_all_frames_with_normalized_delays() {
        use image::codecs::gif::GifEncoder;
        let mut bytes = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut bytes);
            let f0 = image::Frame::from_parts(
                image::RgbaImage::from_pixel(16, 12, image::Rgba([255, 0, 0, 255])),
                0,
                0,
                image::Delay::from_numer_denom_ms(0, 1),
            );
            let f1 = image::Frame::from_parts(
                image::RgbaImage::from_pixel(16, 12, image::Rgba([0, 255, 0, 255])),
                0,
                0,
                image::Delay::from_numer_denom_ms(60, 1),
            );
            let f2 = image::Frame::from_parts(
                image::RgbaImage::from_pixel(16, 12, image::Rgba([0, 0, 255, 255])),
                0,
                0,
                image::Delay::from_numer_denom_ms(120, 1),
            );
            encoder.encode_frames([f0, f1, f2]).unwrap();
        }
        let frames = super::decode_frames(
            std::io::Cursor::new(&bytes),
            false,
            720,
            480,
            720,
            480,
            super::PREVIEW_ANIM_BUDGET,
        )
        .expect("gif should decode");
        assert_eq!(frames.len(), 3);
        assert_eq!(
            std::time::Duration::from(frames[0].delay()),
            std::time::Duration::from_millis(100)
        );
        assert_eq!(
            std::time::Duration::from(frames[1].delay()),
            std::time::Duration::from_millis(60)
        );
        assert_eq!(
            std::time::Duration::from(frames[2].delay()),
            std::time::Duration::from_millis(120)
        );
        let render = super::frames_to_render(&frames);
        assert_eq!(render.frame_count(), 3);
        assert_eq!(render.size(0).width.0, 16);
        assert_eq!(render.size(0).height.0, 12);
    }

    #[test]
    fn clipboard_bmp_and_raw_dib_transcode_directly_to_png() {
        let mut bmp = Vec::new();
        let img = image::RgbaImage::from_pixel(8, 6, image::Rgba([24, 140, 220, 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut bmp), image::ImageFormat::Bmp)
            .unwrap();
        let (ext, encoded) = super::prepare_clipboard_image(&bmp).expect("bmp should convert");
        assert_eq!(ext, ".png");
        assert_eq!(
            image::guess_format(&encoded).unwrap(),
            image::ImageFormat::Png
        );
        let decoded = image::load_from_memory(&encoded).unwrap().to_rgba8();
        assert_eq!(decoded.dimensions(), (8, 6));
        assert_eq!(decoded.get_pixel(0, 0).0[..3], [24, 140, 220]);

        // Strip 14-byte BITMAPFILEHEADER to simulate raw Windows CF_DIB clipboard payload.
        let raw_dib = &bmp[14..];
        let (ext2, encoded2) =
            super::prepare_clipboard_image(raw_dib).expect("raw DIB should convert");
        assert_eq!(ext2, ".png");
        let decoded2 = image::load_from_memory(&encoded2).unwrap().to_rgba8();
        assert_eq!(decoded2.dimensions(), (8, 6));
        assert_eq!(decoded2.get_pixel(0, 0).0[..3], [24, 140, 220]);
    }
}
