use crate::{
    view::{BLUE, GREEN, LINE, Look, RED, card, column, local_time, row, secondary, ws_action},
    workspace::{FollowUp, PrivateChat, Workspace, set},
};
use anyhow::{Result, ensure};
use gpui_kit::{
    component::{Disableable, Sizable, input::Input},
    *,
};
use pigeon_client::transfer::{Progress, Transfers, describe, upload_key};
use pigeon_protocol::files::*;
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
};
use uuid::Uuid;
#[cfg(windows)]
mod media_windows;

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
    pub(crate) activity: Option<Activity>,
    pub requests: HashMap<Uuid, Uuid>,
    pub states: HashMap<Uuid, String>,
    pub(crate) cards: BTreeMap<Uuid, Card>,
    pub(crate) tickets: HashMap<Uuid, Uuid>,
    progress: HashMap<Uuid, Progress>,
    pub(crate) drafts: Vec<Draft>,
    pub(crate) sources: HashMap<Uuid, PathBuf>,
    targets: HashMap<Uuid, PathBuf>,
    previews: HashMap<Uuid, Arc<RenderImage>>,
    expanded: Option<Uuid>,
    to_preview: Vec<Uuid>,
    temporary: HashMap<Uuid, tempfile::TempDir>,
    screens: Vec<tempfile::TempPath>,
    route: Option<Route>,
    pub(crate) busy: usize,
    pub(crate) sort_size: bool,
    pub(crate) channel_only: bool,
    pub(crate) cursor: [Option<(i64, Uuid)>; 2],
    pub(crate) edit: Option<Policy>,
    pub(crate) finish_existing: bool,
    pub(crate) limit: Option<&'static str>,
    pub(crate) clean: Option<Vec<(Uuid, u64)>>,
}
impl Files {
    fn cache_preview(&mut self, id: Uuid, image: Arc<RenderImage>) {
        // Bound memory for sent and received media together. Keep staged thumbnails.
        if self.previews.len() >= 24
            && let Some(old) = self
                .previews
                .keys()
                .copied()
                .find(|key| !self.drafts.iter().any(|draft| draft.file.id == *key))
        {
            self.previews.remove(&old);
        }
        self.previews.insert(id, image);
    }
    fn unstage(&mut self, id: Uuid) {
        if let Some(index) = self.drafts.iter().position(|d| d.file.id == id) {
            let removed = self.drafts.remove(index);
            self.screens.retain(|tmp| tmp.to_path_buf() != removed.path);
            self.previews.remove(&id);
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
fn preview(path: &Path) -> Option<Arc<RenderImage>> {
    #[cfg(windows)]
    if media(path.to_str()?) == Media::Video {
        if regular(path).ok()? > 64 * MIB {
            return None;
        }
        let bytes = media_windows::poster(path).ok()?;
        return decode_preview(std::io::Cursor::new(bytes), true);
    }
    if regular(path).ok()? > 8 * MIB {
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
    let mut reader = image::ImageReader::new(input).with_guessed_format().ok()?;
    // Windows may return BMP for a new video and JPEG for its cached poster.
    let format = reader.format()?;
    if !(poster && format == image::ImageFormat::Bmp)
        && !matches!(
            format,
            image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP
        )
    {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * MIB);
    reader.limits(limits);
    let mut pic = reader.decode().ok()?.thumbnail(720, 480).into_rgba8();
    for p in pic.pixels_mut() {
        p.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(pic)])))
}
fn previewable(f: &Offer) -> bool {
    match media(&f.name) {
        Media::Image => {
            f.size <= 8 * MIB
                && matches!(
                    f.name
                        .rsplit('.')
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .as_str(),
                    "png" | "jpg" | "jpeg" | "webp"
                )
        }
        Media::Video => cfg!(windows) && f.size <= 64 * MIB,
        Media::File => false,
    }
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
        self.files
            .cards
            .retain(|_, c| c.file.target.room().is_none_or(allowed));
        self.files.unread.retain(|room, _| allowed(*room));
    }
    pub fn clear_room_cards(&mut self) {
        let room = self.text_room();
        self.files
            .cards
            .retain(|_, c| c.file.target.room().is_none_or(|r| Some(r) == room));
        self.files.problem = None;
        self.files.expanded = None;
        self.files.cursor[0] = None;
        self.files.listed = None;
    }
    pub fn room_files_changed(&mut self) {
        self.clear_room_cards();
        if self.text_room().is_some()
            && self
                .files
                .policy
                .as_ref()
                .is_some_and(|p| p.enabled && p.channel)
        {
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
        self.files.cards.insert(id, c);
    }
    pub fn file_event(&mut self, event: FileEvent) {
        match event {
            FileEvent::Unread { rooms, marker } => {
                self.files.marker = marker;
                self.files.unread = rooms.into_iter().collect();
            }
            FileEvent::Status { policy, activity } => {
                let first = policy.enabled
                    && self
                        .files
                        .policy
                        .as_ref()
                        .is_none_or(|p| !p.enabled || p.revision != policy.revision);
                if !policy.enabled {
                    self.files.unread.clear();
                    self.files.cards.clear();
                    self.files.tickets.clear();
                    self.files.previews.clear();
                    self.files.temporary.clear();
                    self.files.drafts.clear();
                    self.files.sources.clear();
                    self.files.targets.clear();
                    self.files.screens.clear();
                }
                if !policy.previews {
                    self.files.previews.clear();
                }
                self.files.policy = Some(*policy);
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
                    let active = &self.files.tickets;
                    self.files.cards.retain(|id, c| {
                        c.file.target.room() != room
                            || active.contains_key(id)
                            || self.files.sources.contains_key(id)
                            || self.files.targets.contains_key(id)
                    });
                }
                self.files.cursor[usize::from(room.is_none())] = if more {
                    cards.last().map(|c| (c.created, c.file.id))
                } else {
                    None
                };
                for c in cards {
                    self.insert_card(c, false);
                }
            }
            FileEvent::Published(c) => {
                if self.files.sources.contains_key(&c.file.id) {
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
                self.insert_card(c, true);
                if visible {
                    self.incoming_line();
                }
            }
            FileEvent::Removed { id, reason } => {
                if let Some(c) = self.files.cards.get_mut(&id) {
                    c.unavailable = Some(reason.clone());
                }
                self.center.push(reason.clone());
                self.files.states.insert(id, reason);
                self.files.previews.remove(&id);
            }
            FileEvent::Start(g) => {
                self.files.tickets.insert(g.card.file.id, g.ticket);
                self.files.progress.remove(&g.card.file.id);
            }
            FileEvent::Queued { id, ticket } => {
                self.files.tickets.insert(id, ticket);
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
                if ended {
                    self.center.push(text.clone());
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
        if let Some(e) = &p.error {
            self.inform(e.clone());
            self.files.states.insert(p.id, e.clone());
        }
        if p.saved {
            if self.files.policy.as_ref().is_some_and(|p| p.previews)
                && self
                    .files
                    .cards
                    .get(&p.id)
                    .is_some_and(|c| previewable(&c.file))
            {
                self.files.to_preview.push(p.id);
            }
            self.center.push(crate::i18n::tr("已校验保存").into());
            self.files
                .states
                .insert(p.id, crate::i18n::tr("已校验保存").into());
        }
        if p.error.is_some()
            && let Some(previous) = self.files.progress.get_mut(&p.id)
            && previous.ticket == p.ticket
        {
            previous.error = p.error;
            return;
        }
        self.files.progress.insert(p.id, p);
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
        if n + self.files.busy + self.files.drafts.len() > 16
            || image.as_ref().is_some_and(|b| b.len() > 16 * 1024 * 1024)
        {
            self.file_problem(crate::i18n::tr("每批最多 16 个文件，剪贴板图片最多 16 MiB").into());
            return;
        }
        let p = self.files.policy.clone().unwrap();
        let preview = p.previews;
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
            self.files.route = Some(if (p.public || p.lan) && self.direct_allowed(&target) {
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
                        let ext = match image::guess_format(bytes)? {
                            image::ImageFormat::Png => ".png",
                            image::ImageFormat::Jpeg => ".jpg",
                            image::ImageFormat::WebP => ".webp",
                            _ => anyhow::bail!(crate::i18n::tr("剪贴板图片请先另存为 PNG")),
                        };
                        let file = tempfile::Builder::new()
                            .prefix("截图-")
                            .suffix(ext)
                            .tempfile()?
                            .into_temp_path();
                        tokio::fs::write(&file, bytes).await?;
                        let path = file.to_path_buf();
                        temp = Some(file);
                        path
                    };
                    let length = regular(&path)?;
                    p.check_type(
                        path.file_name().and_then(|s| s.to_str()).unwrap_or(""),
                        length,
                    )?;
                    ensure!(
                        target.room().is_none() || length <= mib(p.small_mib),
                        "文字频道附件上限 {} MiB，请改用一对一发送",
                        p.small_mib
                    );
                    ensure!(max > 0, "没有可用的文件传输方式，请检查服务器和直连设置");
                    ensure!(length <= max, "超过可用传输方式上限 {} MiB", max / MIB);
                    let file =
                        describe(&path, target.clone(), Route::Direct, String::new()).await?;
                    let thumb = if preview && previewable(&file) {
                        thumbnail(path.clone()).await
                    } else {
                        None
                    };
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
                            if let Some(t) = thumb
                                && this.files.policy.as_ref().is_some_and(|p| p.previews)
                            {
                                this.files.cache_preview(draft.file.id, t);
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
    pub(crate) fn send_drafts_with_caption(
        &mut self,
        caption_field: &Entity<gpui_kit::component::input::InputState>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.files.problem = None;
        let route = self.files.route.unwrap_or(Route::Direct);
        let caption = caption_field.read(cx).value().trim().to_owned();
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
        set(caption_field, "", w, cx);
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
        let Some(c) = &self.files.control else { return };
        let Some(me) = self.me().cloned() else { return };
        let id = file.id;
        let created = chrono::Utc::now().timestamp();
        match c.publish(file.clone(), path.clone()) {
            Ok(req) => {
                self.files.requests.insert(req, id);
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
        if let Some(control) = &self.files.control {
            match control.receive(c, path.clone()) {
                Ok(req) => {
                    self.files.requests.insert(req, id);
                    self.files.targets.insert(id, path);
                }
                Err(e) => self.inform(e.to_string()),
            }
        }
    }
    fn save_file(&mut self, id: Uuid, w: &mut Window, cx: &mut Context<Self>) {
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
                        this.receive_file(id, path);
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }
    pub(crate) fn preview_saved(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        for id in std::mem::take(&mut self.files.to_preview) {
            self.show_preview(id, w, cx);
        }
    }
    fn receive_preview(&mut self, id: Uuid) {
        let Some(c) = self.files.cards.get(&id) else {
            return;
        };
        if !previewable(&c.file) || !safe_name(&c.file.name) {
            return;
        }
        if self.files.temporary.len() >= 8 {
            self.inform(crate::i18n::tr("本次连接已达 8 个临时预览，请使用另存为").into());
            return;
        }
        let Ok(dir) = tempfile::tempdir() else {
            self.inform(crate::i18n::tr("无法创建临时预览目录").into());
            return;
        };
        let path = dir.path().join(&c.file.name);
        self.files.temporary.insert(id, dir);
        self.receive_file(id, path);
    }
    fn show_preview(&mut self, id: Uuid, w: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.files.targets.get(&id).cloned() else {
            return;
        };
        let scope = self.file_scope();
        let job = self.runtime.spawn(thumbnail(path));
        cx.spawn_in(w, async move |weak, cx| {
            let preview = job.await;
            let _ = weak.update_in(cx, |this, _, cx| {
                if this.file_scope() == scope
                    && this.files.policy.as_ref().is_some_and(|p| p.previews)
                    && this.files.cards.contains_key(&id)
                {
                    if let Ok(Some(image)) = preview {
                        this.files.cache_preview(id, image);
                    } else {
                        this.inform(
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
    pub(crate) fn file_card_for(&self, c: &Card, i: usize, ws: &Entity<Workspace>) -> Div {
        let f = &c.file;
        let id = f.id;
        let mine = self.me().is_some_and(|u| u.id == c.sender);
        let now = chrono::Utc::now().timestamp();
        let active = self.files.tickets.get(&id).copied();
        let stored = f.route == Route::Upload;
        let expired = c.expires > 0 && c.expires <= now;
        let availability = if let Some(msg) = &c.unavailable {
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
        let mut body = card()
            .gap_2()
            .p_3()
            .min_w_0()
            .child(
                row()
                    .gap_2()
                    .child(crate::view::icon(
                        match media(&f.name) {
                            Media::Image => gpui_kit::assets::IconName::Image,
                            Media::Video => gpui_kit::assets::IconName::Video,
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
            .child(secondary(format!(
                "{} · {} · {} · {}",
                c.author,
                local_time(c.created),
                crate::i18n::tr(f.route.label()),
                availability
            )))
            .children((!f.caption.is_empty()).then(|| div().child(f.caption.clone())))
            .children(self.files.previews.get(&id).map(|t| {
                let expanded = self.files.expanded == Some(id);
                let ws_click = ws.clone();
                div()
                    .id(("expand-image", i))
                    .test_support()
                    .cursor_pointer()
                    .min_w_0()
                    .overflow_hidden()
                    .on_click(move |_, _, cx| {
                        ws_click.update(cx, |this, cx| {
                            this.files.expanded = (!expanded).then_some(id);
                            cx.notify();
                        });
                    })
                    .child(
                        img(t.clone())
                            .object_fit(ObjectFit::Contain)
                            .max_w(relative(1.0))
                            .max_h(px(if expanded { 480. } else { 196. })),
                    )
            }))
            .children(
                self.files
                    .states
                    .get(&id)
                    .map(|state| secondary(crate::i18n::system(state)).text_color(rgb(BLUE))),
            );
        let progress = self.files.progress.get(&id);
        if let Some(p) = progress {
            let fraction = if f.size == 0 {
                1.
            } else {
                (p.bytes as f32 / f.size as f32).min(1.)
            };
            let remaining = f
                .size
                .saturating_sub(p.bytes)
                .checked_div(p.speed)
                .map(|n| localized!("约 {}", "About {}", duration(n)))
                .unwrap_or_else(|| crate::i18n::tr("校验中").into());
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
                .child(secondary(format!(
                    "{} / {} · {:.1} KiB/s · {}",
                    size(p.bytes),
                    size(f.size),
                    p.speed as f64 / 1024.,
                    if p.saved {
                        crate::i18n::tr("已保存").into()
                    } else {
                        remaining
                    }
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
                && f.route == Route::Direct
                && f.target.room().is_none()
                && self
                    .files
                    .policy
                    .as_ref()
                    .is_some_and(|p| p.relay && f.size <= mib(p.relay_mib))
                && let Some(path) = self.files.sources.get(&id).cloned()
            {
                let f = f.clone();
                bar = bar.child(
                    ws_action(
                        ("retry-relay", i),
                        crate::i18n::tr("改用中转…"),
                        Look::Outline,
                        ws,
                        move |this, _, cx| {
                            let mut file = f.clone();
                            file.id = Uuid::new_v4();
                            file.route = Route::Relay;
                            this.files.drafts = vec![Draft {
                                file,
                                path: path.clone(),
                            }];
                            this.files.route = Some(Route::Relay);
                            this.open_transfers_window(cx);
                        },
                    )
                    .small(),
                );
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
                        enabled = self.files.policy.as_ref().is_some_and(|p| p.downloads);
                        crate::i18n::tr("另存为")
                    }
                };
                bar = bar.child(
                    ws_action(
                        ("save-file", i),
                        label,
                        Look::Primary,
                        ws,
                        move |this, w, cx| this.save_file(id, w, cx),
                    )
                    .small()
                    .disabled(!enabled),
                );
                if !mine
                    && previewable(f)
                    && self.files.policy.as_ref().is_some_and(|p| p.previews)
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
                            move |this, _, _| this.receive_preview(id),
                        )
                        .small()
                        .disabled(!enabled),
                    );
                }
                if let Some(path) = self.files.targets.get(&id).cloned()
                    && !progress.is_some_and(|p| p.saved)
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
            #[cfg(windows)]
            if media(&f.name) == Media::Video
                && previewable(f)
                && self.files.policy.as_ref().is_some_and(|p| p.previews)
                && progress.is_some_and(|p| p.saved)
                && let Some(path) = self.files.targets.get(&id).cloned()
                && path.to_str().is_some_and(|s| media(s) == Media::Video)
            {
                let hash = f.sha256.clone();
                let len = f.size;
                bar = bar.child(
                    ws_action(
                        ("play-video", i),
                        crate::i18n::tr("播放视频"),
                        Look::Primary,
                        ws,
                        move |this, w, cx| {
                            let path = path.clone();
                            let hash = hash.clone();
                            let job = this.runtime.spawn(async move {
                                if regular(&path).ok() != Some(len) || len > 64 * MIB {
                                    return false;
                                }
                                let Ok(mut source) = tokio::fs::File::open(&path).await else {
                                    return false;
                                };
                                if !prefix(&mut source, len)
                                    .await
                                    .is_ok_and(|h| matches_hash(h, &hash))
                                {
                                    return false;
                                }
                                tokio::task::spawn_blocking(move || {
                                    media_windows::play(&path).unwrap_or(false)
                                })
                                .await
                                .unwrap_or(false)
                            });
                            cx.spawn_in(w, async move |weak, cx| {
                                if !job.await.unwrap_or(false) {
                                    let _ = weak.update(cx, |this, cx| {
                                        this.inform(
                                            crate::i18n::tr(
                                                "无法播放，请检查文件完整性和默认视频播放器",
                                            )
                                            .into(),
                                        );
                                        cx.notify();
                                    });
                                }
                            })
                            .detach();
                        },
                    )
                    .small()
                    .disabled(f.size > 64 * MIB)
                    .tooltip(crate::i18n::tr(
                        "使用系统播放器打开已校验的视频，最大 64 MiB",
                    )),
                );
            }
            if progress.is_some_and(|p| p.saved)
                && self.files.policy.as_ref().is_some_and(|p| p.previews)
                && media(&f.name) == Media::Image
                && f.size <= 8 * MIB
            {
                bar = bar.child(
                    ws_action(
                        ("preview", i),
                        crate::i18n::tr("图片预览"),
                        Look::Outline,
                        ws,
                        move |this, w, cx| this.show_preview(id, w, cx),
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
        body.child(bar)
    }

    fn file_card(&self, c: &Card, i: usize, cx: &Context<Self>) -> Div {
        self.file_card_for(c, i, &cx.entity())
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
    fn chat_files(&self, cx: &Context<Self>) -> Vec<(i64, AnyElement)> {
        let mut cards: Vec<_> = self.conversation_files().collect();
        cards.sort_by_key(|c| c.created);
        cards
            .iter()
            .skip(cards.len().saturating_sub(100))
            .enumerate()
            .map(|(i, c)| (c.created, self.file_card(c, i, cx).into_any_element()))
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
        Some(self.draft_box(p, cx).into_any_element())
    }
    pub(crate) fn draft_box_for(
        &self,
        p: &Policy,
        full: bool,
        caption: &Entity<gpui_kit::component::input::InputState>,
        ws: &Entity<Workspace>,
    ) -> Div {
        let route = self.files.route.unwrap_or(Route::Direct);
        let mut view = card().gap_2().min_w_0();
        if full {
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
        let mut drafts = column()
            .id("inline-files")
            .gap_1()
            .max_h(px(if full { 320. } else { 108. }))
            .overflow_y_scroll();
        for (i, d) in self.files.drafts.iter().enumerate() {
            let f = &d.file;
            let id = f.id;
            drafts = drafts.child(
                row()
                    .flex_shrink_0()
                    .gap_2()
                    .children(
                        self.files
                            .previews
                            .get(&f.id)
                            .map(|t| img(t.clone()).max_w(px(80.)).max_h(px(60.))),
                    )
                    .child(div().min_w_0().flex_1().truncate().child(format!(
                        "{} · {} → {}",
                        f.name,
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
            Route::Relay => {
                let cap = p
                    .out_kbps
                    .min(p.in_kbps)
                    .min(p.user_up_kbps)
                    .min(p.user_down_kbps)
                    .max(1);
                let seconds = self
                    .files
                    .drafts
                    .iter()
                    .map(|d| d.file.size)
                    .sum::<u64>()
                    .div_ceil(u64::from(cap) * 125);
                localized!(
                    "仅一对一，服务器流式中转，不留存。最高 {cap} kbps，至少约 {}。需要对方确认。",
                    "One recipient only. Relay without storage at up to {cap} kbps. Allow at least {}. Requires acceptance.",
                    duration(seconds)
                )
            }
            _ => localized!(
                "服务器保存文件和说明，最长 {} 小时，空间不足可能提前清理。",
                "Server keeps files and captions up to {} hours. Space limits may shorten this.",
                p.hours
            ),
        };
        let caption_for_send = caption.clone();
        view.child(choices).child(secondary(details)).child(
            row()
                .gap_2()
                .child(div().flex_1().min_w_0().child(Input::new(caption)))
                .child(
                    ws_action(
                        "publish-files",
                        localized!(
                            "确认{}并发送",
                            "Confirm {} and send",
                            crate::i18n::tr(route.label())
                        ),
                        Look::Primary,
                        ws,
                        move |this, w, cx| this.send_drafts_with_caption(&caption_for_send, w, cx),
                    )
                    .disabled(self.files.busy > 0),
                ),
        )
    }

    fn draft_box(&self, p: &Policy, cx: &Context<Self>) -> Div {
        self.draft_box_for(p, false, &self.fields.file_caption, &cx.entity())
    }
}
