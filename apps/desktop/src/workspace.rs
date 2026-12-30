use crate::settings::{SettingsControls, SettingsPage, voice_options};
use crate::subwindows::SubWindowKey;
use gpui_kit::{
    assets::IconName,
    component::{
        WindowExt as _,
        button::ButtonVariant,
        dialog::DialogEntrance,
        input::{InputEvent, InputState, TextareaState},
        resizable::{ResizablePanelEvent, ResizableState},
    },
    *,
};
use pigeon_audio::{Audio, Route, Sound, Status};
use pigeon_client::{
    Bookmark, Identity, Link, LinkEvent, NetworkStats, Profile, ProfileStore, SessionOptions,
    WindowState, normalize_address,
};
use pigeon_protocol::Role;
use pigeon_protocol::*;
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::mpsc,
    time::Duration,
};
use uuid::Uuid;

pub const DEFAULT_PTT: u16 = 0x77;

pub(crate) fn sound_enabled(prefs: &pigeon_client::NotificationPreferences, sound: Sound) -> bool {
    match sound {
        Sound::ServerJoined => prefs.server_joined,
        Sound::ServerLeft => prefs.server_left,
        Sound::PeerServerJoined => prefs.peer_server_joined,
        Sound::PeerServerLeft => prefs.peer_server_left,
        Sound::ChannelJoined => prefs.channel_joined,
        Sound::ChannelSwitched => prefs.channel_switched,
        Sound::ChannelLeft => prefs.channel_left,
        Sound::PeerChannelJoined => prefs.peer_channel_joined,
        Sound::PeerChannelLeft => prefs.peer_channel_left,
        Sound::Poke => prefs.pokes,
        Sound::Direct => prefs.direct,
        Sound::Mention => prefs.mentions,
        Sound::ChannelMessage => prefs.channel_messages,
        Sound::VoiceRequest => prefs.voice_requests,
        Sound::Whisper => prefs.whispers,
        Sound::MicOff => prefs.mic_off,
        Sound::MicOn => prefs.mic_on,
        Sound::Announcement => prefs.announcements,
        Sound::OutputTest => true,
    }
}

pub(crate) fn resolve_presence_sound(
    prefs: &pigeon_client::NotificationPreferences,
    event: Presence,
    local: bool,
    in_channel: bool,
) -> Sound {
    if local {
        match event {
            Presence::ServerJoined => Sound::ServerJoined,
            Presence::ServerLeft => Sound::ServerLeft,
            Presence::ChannelJoined => Sound::ChannelJoined,
            Presence::ChannelLeft => Sound::ChannelLeft,
        }
    } else {
        match event {
            Presence::ServerJoined if in_channel && !prefs.peer_server_joined => {
                Sound::PeerChannelJoined
            }
            Presence::ServerLeft if in_channel && !prefs.peer_server_left => Sound::PeerChannelLeft,
            Presence::ServerJoined => Sound::PeerServerJoined,
            Presence::ServerLeft => Sound::PeerServerLeft,
            Presence::ChannelJoined => Sound::PeerChannelJoined,
            Presence::ChannelLeft => Sound::PeerChannelLeft,
        }
    }
}

pub(crate) fn resolve_room_transition_sound(
    previous_room: Option<ChannelId>,
    next_room: Option<ChannelId>,
) -> Option<Sound> {
    match (previous_room, next_room) {
        (Some(old), Some(new)) if old != new => Some(Sound::ChannelSwitched),
        (None, Some(_)) => Some(Sound::ChannelJoined),
        (Some(_), None) => Some(Sound::ChannelLeft),
        _ => None,
    }
}

pub fn main_min_size() -> Size<Pixels> {
    size(
        px(f32::from(WindowState::MIN_WIDTH)),
        px(f32::from(WindowState::MIN_HEIGHT)),
    )
}

/// Compute initial `WindowBounds` from a persisted `WindowState`, clamped to the
/// primary display's visible area so the window always opens fully on-screen.
pub fn restore_window_bounds(saved: WindowState, min_size: Size<Pixels>, cx: &App) -> WindowBounds {
    let min_w = f32::from(min_size.width).max(200.);
    let min_h = f32::from(min_size.height).max(160.);
    let mut w = f32::from(saved.width).max(min_w);
    let mut h = f32::from(saved.height).max(min_h);
    if let Some(display) = cx.primary_display() {
        let mut avail = display.visible_bounds().size;
        if avail.width <= px(0.) || avail.height <= px(0.) {
            avail = display.bounds().size;
        }
        let avail_w = f32::from(avail.width);
        let avail_h = f32::from(avail.height);
        if avail_w > 0. && avail_h > 0. {
            w = w.min(avail_w).max(min_w.min(avail_w));
            h = h.min(avail_h).max(min_h.min(avail_h));
        }
    }
    let bounds = Bounds::centered(None, size(px(w.round()), px(h.round())), cx);
    if saved.maximized {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    }
}

/// Extract a valid `WindowState` from a live window, ignoring minimized/degenerate
/// viewports where size collapses below 100px.
pub fn read_window_state(window: &Window, min_size: Size<Pixels>) -> Option<WindowState> {
    let vp = window.viewport_size();
    if vp.width < px(100.) || vp.height < px(100.) {
        return None;
    }
    let (bounds, maximized) = match window.window_bounds() {
        WindowBounds::Windowed(b) => (b, false),
        WindowBounds::Maximized(b) => (b, true),
        WindowBounds::Fullscreen(b) => (b, false),
    };
    let raw_w = f32::from(bounds.size.width).round();
    let raw_h = f32::from(bounds.size.height).round();
    if !raw_w.is_finite() || !raw_h.is_finite() || raw_w < 100. || raw_h < 100. {
        return None;
    }
    let min_w = f32::from(min_size.width)
        .round()
        .clamp(200., f32::from(WindowState::MAX_WIDTH)) as u16;
    let min_h = f32::from(min_size.height)
        .round()
        .clamp(160., f32::from(WindowState::MAX_HEIGHT)) as u16;
    Some(
        WindowState {
            width: raw_w.clamp(0., f32::from(u16::MAX)) as u16,
            height: raw_h.clamp(0., f32::from(u16::MAX)) as u16,
            maximized,
        }
        .clamp_to(min_w, min_h),
    )
}

#[derive(Clone, Default, PartialEq, Eq)]
pub enum Panel {
    #[default]
    Chat,
    Center,
    Directs,
    Connections,
    ServerPreview(String),
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProfileField {
    Nickname,
    Description,
    Away,
}

#[derive(Clone)]
pub enum Connection {
    Idle,
    Connecting,
    Online,
    Retry(String),
    Trust(String),
    Changed { expected: String, received: String },
    Failed(String),
}

#[derive(Default)]
pub struct ChannelForm {
    pub id: Option<ChannelId>,
    pub parent: Option<ChannelId>,
    pub access: Access,
    pub select_parent: bool,
    pub lifetime: ChannelLifetime,
    pub category: bool,
    pub text_only: bool,
    pub voice_kbps: Option<u16>,
    pub remove_password: bool,
}

pub struct Fields {
    pub address: Entity<InputState>,
    pub port: Entity<InputState>,
    pub connect_password: Entity<InputState>,
    pub connect_invite: Entity<InputState>,
    pub preview_invite: Entity<InputState>,
    pub preview_password: Entity<InputState>,
    pub new_server_password: Entity<InputState>,
    pub name: Entity<InputState>,
    pub edit_post: Entity<TextareaState>,
    pub compose: Entity<TextareaState>,
    pub owner: Entity<InputState>,
    pub channel_name: Entity<InputState>,
    pub channel_password: Entity<InputState>,
    pub unlock: Entity<InputState>,
    pub search: Entity<InputState>,
    pub announcement: Entity<TextareaState>,
    pub topic: Entity<InputState>,
    pub channel_description: Entity<TextareaState>,
    pub capacity: Entity<InputState>,
    pub reason: Entity<InputState>,
    pub poke: Entity<InputState>,
    pub member_profile: Entity<InputState>,
    pub file_filter: Entity<InputState>,
    pub file_author: Entity<InputState>,
    pub file_caption: Entity<InputState>,
    pub cache_size: Entity<InputState>,
    pub file_value: Entity<InputState>,
    pub file_subject: Entity<InputState>,
    pub filter: Entity<InputState>,
    pub backup: Entity<InputState>,
    pub password: Entity<InputState>,
    pub confirm_password: Entity<InputState>,
}

#[derive(Clone)]
pub struct PrivateChat {
    pub name: String,
    pub messages: Vec<DirectMessage>,
    pub unread: usize,
}

pub struct PendingText {
    pub queued_at: std::time::Instant,
    pub channel: Option<ChannelId>,
    pub direct: Option<MemberId>,
    pub offline: bool,
    pub text: String,
    pub reply: Option<MessageReply>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceNoticeKind {
    JoinedChannel,
    LeftChannel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceNotice {
    pub id: u64,
    pub channel: ChannelId,
    pub member: String,
    pub kind: VoiceNoticeKind,
    pub at: i64,
}

#[derive(Clone)]
pub enum FollowUp {
    SaveChannel,
    Unlock(ChannelId),
    Search,
    Targets,
    Announcement,
    DeleteChannel,
    SaveProfile,
    Moderated,
    VoiceRequested,
    Poked,
    SetServerPassword {
        address: String,
        password: Option<String>,
    },
    OpenText,
    VoiceChange(Option<ChannelId>),
    Quiet,
    Silent,
    Done(&'static str),
    Generic,
}

type BackupResult = Result<Option<Identity>, String>;

#[cfg(windows)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AppSharingModeRestore {
    Pending {
        previous: pigeon_client::VoiceMode,
        started_at: std::time::Instant,
    },
    Active {
        previous: pigeon_client::VoiceMode,
    },
}

#[cfg(windows)]
impl AppSharingModeRestore {
    fn previous(self) -> pigeon_client::VoiceMode {
        match self {
            Self::Pending { previous, .. } | Self::Active { previous } => previous,
        }
    }
}

pub struct Workspace {
    pub(crate) bot: crate::bot::BotPanel,
    pub(crate) runtime: tokio::runtime::Handle,
    pub(crate) updates: crate::updates::Updates,
    pub(crate) files: crate::files::Files,
    pub(crate) store: ProfileStore,
    pub profile: Profile,
    pub server_passwords: BTreeMap<String, String>,
    pub(crate) inventory: Option<InviteInventory>,
    pub(crate) invite_batch: Option<(Vec<String>, i64)>,
    pub(crate) invite_request: Option<Uuid>,
    nickname: String,
    bookmark_nickname: bool,
    pub identity: Identity,
    pub audio: Audio,
    pub(crate) sound_pack: crate::settings::packs::PackState,
    pub status: Status,
    #[cfg(windows)]
    sharing_mode_restore: Option<AppSharingModeRestore>,
    #[cfg(windows)]
    pub(crate) overlay: crate::overlay::Overlay,
    link: Option<Link>,
    pub(crate) dial: SessionOptions,
    dial_used_saved_password: bool,
    pub connection: Connection,
    pub snapshot: Option<Snapshot>,
    pub selected: Option<ChannelId>,
    pub collapsed: HashSet<ChannelId>,
    pub filter: String,
    pub fields: Fields,
    pub(crate) join_advanced: bool,
    pub panel: Panel,
    settings_return: Panel,
    pub settings_page: SettingsPage,
    pub settings: SettingsControls,
    pub(crate) page_transition: crate::motion::PageTransition,
    pub(crate) motion: crate::view::UiMotion,
    pub(crate) audio_hover: crate::view::AudioHover,
    pub(crate) channel_drop: Option<crate::community::ChannelDropZone>,
    pub(crate) main_window: AnyWindowHandle,
    window_bounds_dirty: Option<std::time::Instant>,
    pub(crate) subwindows: HashMap<SubWindowKey, AnyWindowHandle>,
    pending_close_subwindows: Vec<SubWindowKey>,
    close_server_subwindows_pending: bool,
    pub(crate) channel_editor_rev: usize,
    pub(crate) profile_editor_rev: usize,
    pub(crate) bulletin_rev: usize,
    pub sidebar: Entity<ResizableState>,
    pub channel_form: ChannelForm,
    pub(crate) notice_since: Option<std::time::Instant>,
    pub(crate) connect_error: Option<String>,
    pub(crate) bookmark_error: Option<String>,
    pub(crate) backup_error: Option<String>,
    pub(crate) invite_retry: Option<String>,
    pub(crate) invite_focus: bool,
    pub notice: Option<String>,
    pub(crate) center: crate::messaging::Center,
    pub(crate) emoji: bool,
    pub(crate) mentions: crate::mentions::Picker,
    pub(crate) chat_edit: Option<ChatPolicy>,
    pub(crate) read_pending: Option<(i64, i64, std::time::Instant)>,
    pub(crate) editing_post: Option<(ChannelId, i64)>,
    pub(crate) text_ready: Option<i64>,
    pub(crate) text_loading: Option<(ChannelId, Uuid)>,
    pub(crate) text_error: Option<String>,
    pub(crate) join_error: Option<(ChannelId, String)>,
    last_network_tick: std::time::Instant,
    pub(crate) preferred_text_channel: Option<ChannelId>,
    pub(crate) focused: bool,
    pub pokes: VecDeque<(String, String)>,
    pub(crate) cache: crate::cache::Cache,
    pub messages: HashMap<ChannelId, BTreeMap<i64, Message>>,
    pub voice_notices: Vec<VoiceNotice>,
    next_voice_notice_id: u64,
    next_voice_msg_id: i64,
    voice_seen_server_ids: HashSet<(ChannelId, i64)>,
    last_text_sound_id: HashMap<ChannelId, i64>,
    last_seen_minute: i64,
    pub(crate) tray: crate::tray::Tray,
    pub(crate) hidden_to_tray: bool,
    pub(crate) force_quit: bool,
    pub history_more: HashMap<ChannelId, bool>,
    pub search: crate::community::Search,
    pub read_announcement: String,
    pub letters: Vec<Letter>,
    pub private: BTreeMap<MemberId, PrivateChat>,
    pub private_active: Option<MemberId>,
    pub show_members: bool,
    pub private_delivered: HashSet<Uuid>,
    pub private_offline: HashSet<Uuid>,
    letter_read_pending: HashSet<i64>,
    pub pending: BTreeMap<Uuid, PendingText>,
    pub(crate) reply_to: HashMap<ChannelId, MessageReply>,
    pub(crate) recalled_drafts: HashMap<(ChannelId, i64), String>,
    pub(crate) highlight_message: Option<(ChannelId, i64, usize)>,
    pub(crate) highlight_rev: usize,
    actions: HashMap<Uuid, FollowUp>,
    pub bans: Vec<Ban>,
    pub mic_muted: bool,
    pub deafened: bool,
    pub voice_requests: BTreeMap<MemberId, ChannelId>,
    pub avatars: crate::avatars::Avatars,
    pub network: Option<NetworkStats>,
    pub member_info: HashMap<MemberId, (MemberConnectionInfo, std::time::Instant)>,
    pub recording: bool,
    pub(crate) recording_slot: usize,
    shortcut_held: [bool; 2],
    pub tree_focus: FocusHandle,
    pub record_focus: FocusHandle,
    pub root_focus: FocusHandle,
    pub scroll: ScrollHandle,
    pub(crate) scrolling: crate::scrolling::Scrolling,
    pub new_below: usize,
    pub confirm: Option<String>,
    pub backup_busy: bool,
    backup_result: Option<mpsc::Receiver<BackupResult>>,
    drafts: HashMap<String, String>,
}

impl Workspace {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        runtime: tokio::runtime::Handle,
        store: ProfileStore,
        profile: Profile,
        identity: Identity,
        audio: Audio,
    ) -> Self {
        cx.set_reduce_motion(!profile.preferences.page_animations);
        let (host, port) = crate::join::split_address(&profile.address);
        let fields = Fields {
            address: field(
                window,
                cx,
                crate::i18n::tr("域名或 IP，例如 chat.example.com"),
                &host,
                false,
            ),
            port: field(
                window,
                cx,
                &crate::join::default_port(&host).to_string(),
                &port,
                false,
            ),
            connect_invite: field(
                window,
                cx,
                crate::i18n::tr("首次加入时填写 16 位码"),
                "",
                true,
            ),
            preview_invite: field(
                window,
                cx,
                crate::i18n::tr("首次加入时填写 16 位邀请码（可选）"),
                "",
                true,
            ),
            connect_password: field(
                window,
                cx,
                crate::i18n::tr("服务器要求密码时填写"),
                "",
                true,
            ),
            preview_password: field(
                window,
                cx,
                crate::i18n::tr("服务器要求密码时填写"),
                "",
                true,
            ),
            new_server_password: field(window, cx, crate::i18n::tr("输入新的服务器密码"), "", true),
            name: field(
                window,
                cx,
                crate::i18n::tr("填写你的昵称"),
                &profile.name,
                false,
            ),
            edit_post: cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 5)),
            compose: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(1, 4)
                    .submit_on_enter(true)
                    .placeholder(crate::i18n::tr("输入消息，Shift + Enter 换行"))
            }),
            owner: field(
                window,
                cx,
                crate::i18n::tr("服务端控制台显示的令牌"),
                "",
                true,
            ),
            channel_name: field(window, cx, crate::i18n::tr("输入频道名称"), "", false),
            channel_password: field(window, cx, crate::i18n::tr("留空保持原状"), "", true),
            unlock: field(window, cx, crate::i18n::tr("输入频道密码"), "", true),
            search: field(
                window,
                cx,
                crate::i18n::tr("按昵称或消息内容搜索"),
                "",
                false,
            ),
            announcement: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(4)
                    .placeholder(crate::i18n::tr("输入服务器公告，最多 512 字"))
            }),
            topic: field(window, cx, crate::i18n::tr("输入频道话题"), "", false),
            channel_description: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(3)
                    .placeholder(crate::i18n::tr("填写详细说明"))
            }),
            capacity: field(window, cx, crate::i18n::tr("0 表示不限"), "", false),
            reason: field(window, cx, crate::i18n::tr("可选，最多 80 字"), "", false),
            poke: field(window, cx, crate::i18n::tr("可选，最多 120 字"), "", false),
            member_profile: field(window, cx, crate::i18n::tr("填写资料"), "", false),
            file_filter: field(window, cx, crate::i18n::tr("搜索文件名"), "", false),
            file_author: field(window, cx, crate::i18n::tr("上传者昵称或身份"), "", false),
            file_caption: field(
                window,
                cx,
                crate::i18n::tr("添加附件说明（可选）"),
                "",
                false,
            ),
            cache_size: field(
                window,
                cx,
                "MiB",
                &profile.preferences.cache_mib.to_string(),
                false,
            ),
            file_value: field(window, cx, crate::i18n::tr("输入新的正整数限额"), "", false),
            file_subject: field(
                window,
                cx,
                crate::i18n::tr("成员指纹、#频道 ID 或角色，空白表示全服"),
                "",
                false,
            ),
            filter: field(window, cx, crate::i18n::tr("查找频道或成员"), "", false),
            backup: field(
                window,
                cx,
                crate::i18n::tr("填写身份备份文件的路径"),
                "",
                false,
            ),
            confirm_password: field(window, cx, crate::i18n::tr("再次输入备份口令"), "", true),
            password: field(window, cx, crate::i18n::tr("至少 12 个字符"), "", true),
        };
        for input in [&fields.file_filter, &fields.file_author] {
            cx.subscribe(input, |_, _, _: &InputEvent, cx| cx.notify())
                .detach();
        }
        #[cfg(windows)]
        let overlay = crate::overlay::Overlay::load(&store, profile.preferences.overlay);
        let settings = SettingsControls::new(
            window,
            cx,
            &profile.preferences,
            #[cfg(windows)]
            overlay.options.scale,
        );
        for input in [&fields.backup, &fields.password, &fields.confirm_password] {
            cx.subscribe(input, |ws, _, ev, cx| {
                if matches!(ev, InputEvent::Change) {
                    ws.backup_error = None;
                    ws.confirm = None;
                    cx.notify();
                }
            })
            .detach();
        }
        for input in [
            &fields.address,
            &fields.name,
            &fields.connect_password,
            &fields.connect_invite,
            &fields.port,
            &fields.preview_invite,
            &fields.preview_password,
        ] {
            cx.subscribe(input, |ws, _, ev, cx| {
                if matches!(ev, InputEvent::Change) && ws.connect_error.take().is_some() {
                    cx.notify();
                }
            })
            .detach();
        }
        let sidebar = cx.new(|_| ResizableState::default());
        cx.subscribe(&sidebar, |this, sidebar, _: &ResizablePanelEvent, cx| {
            if let Some(width) = sidebar.read(cx).sizes().first() {
                let width = f32::from(*width).round() as u16;
                if width != this.profile.preferences.sidebar_width {
                    this.profile.preferences.sidebar_width = width.clamp(218, 420);
                    this.persist();
                    cx.notify();
                }
            }
        })
        .detach();
        cx.observe_window_bounds(window, |this, window, cx| {
            if this.capture_main_window_bounds(window)
                && this.panel == Panel::Settings
                && this.settings_page == SettingsPage::Appearance
            {
                cx.notify();
            }
        })
        .detach();
        cx.observe_window_appearance(window, |this, window, cx| {
            this.refresh_appearance(window, cx);
        })
        .detach();
        let weak_close = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak_close
                .update(cx, |this, cx| {
                    if !this.hidden_to_tray {
                        this.capture_main_window_bounds(window);
                        this.flush_window_bounds();
                    }
                    if this.updates.installing() {
                        return false;
                    }
                    if this.should_hide_on_close() && this.hide_to_tray(window, cx) {
                        #[cfg(windows)]
                        if !this.profile.preferences.tray_hint_seen && this.tray.remind() {
                            this.profile.preferences.tray_hint_seen = true;
                            this.persist();
                        }
                        return false;
                    }
                    true
                })
                .unwrap_or(true)
        });
        cx.on_release(|this, _| {
            this.flush_window_bounds();
        })
        .detach();
        cx.subscribe(&fields.filter, |this, input, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.filter = input.read(cx).value().trim().to_lowercase();
                cx.notify();
            }
        })
        .detach();
        cx.observe_in(&fields.compose, window, |this, _, w, cx| {
            if this.sync_mentions(w, cx) {
                cx.notify();
            }
        })
        .detach();
        cx.subscribe_in(&fields.compose, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::Focus | InputEvent::Blur)
                && this.sync_mentions(window, cx)
            {
                cx.notify();
            }
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                this.send_text(window, cx);
                cx.notify();
            }
        })
        .detach();
        cx.subscribe_in(&fields.address, window, |this, _, event, window, cx| {
            match event {
                InputEvent::Change => {
                    // Do not carry a hidden custom port over to a different server.
                    if !this.join_advanced || this.fields.address.read(cx).value().trim().is_empty()
                    {
                        set(&this.fields.port, "", window, cx);
                    }
                    this.refresh_port_hint(window, cx);
                    if matches!(this.connection, Connection::Failed(_)) {
                        this.connection = Connection::Idle;
                    }
                    this.clear_join_secrets(window, cx);
                    cx.notify();
                }
                InputEvent::Blur => {
                    this.finish_address(window, cx);
                    cx.notify();
                }
                _ => {}
            }
        })
        .detach();
        cx.subscribe_in(&fields.port, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                this.clear_join_secrets(window, cx);
                cx.notify();
            }
        })
        .detach();
        cx.subscribe(&fields.connect_password, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        for preview in [&fields.preview_password, &fields.preview_invite] {
            cx.subscribe_in(preview, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. })
                    && let Panel::ServerPreview(address) = &this.panel
                    && let Some(bookmark) = this
                        .profile
                        .bookmarks
                        .iter()
                        .find(|entry| &entry.address == address)
                        .cloned()
                {
                    let password = this.entered_preview_password(cx);
                    this.connect_or_enter_bookmark_with_password(&bookmark, password, window, cx);
                    cx.notify();
                }
            })
            .detach();
        }
        for input in [
            &fields.address,
            &fields.port,
            &fields.name,
            &fields.connect_password,
            &fields.connect_invite,
        ] {
            cx.subscribe_in(input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. })
                    && this.snapshot.is_none()
                    && !this.backup_busy
                    && matches!(this.panel, Panel::Chat | Panel::Connections)
                {
                    this.connect_fields(window, cx);
                    cx.notify();
                }
            })
            .detach();
        }
        let executor = cx.background_executor().clone();
        let root_focus = cx.focus_handle();
        if profile.address.is_empty() {
            fields.address.read(cx).focus_handle(cx).focus(window, cx);
        } else {
            root_focus.focus(window, cx);
        }
        // Page changes can unmount the focused composer or settings field.
        // Keep shortcuts on the nearest surviving workspace ancestor. Dialogs
        // and popups outside this tree manage their own focus transitions.
        cx.on_focus_lost(window, |this, window, cx| {
            if let Some(target) = window.focus_lost_restore_target(cx)
                && (target == this.root_focus || this.root_focus.contains(&target, window))
                && !window.has_active_dialog(cx)
            {
                target.focus(window, cx);
                cx.notify();
            }
        })
        .detach();
        let main_window = window.window_handle();
        let weak_close = cx.weak_entity();
        cx.on_window_closed(move |cx, closed_id| {
            let weak = weak_close.clone();
            cx.defer(move |cx| {
                if closed_id == main_window.window_id() {
                    if let Some(ws) = weak.upgrade() {
                        let handles: Vec<_> = ws.update(cx, |this, _| {
                            this.subwindows.drain().map(|(_, h)| h).collect()
                        });
                        for handle in handles {
                            let _ = handle.update(cx, |_, window, _| window.remove_window());
                        }
                    }
                } else if let Some(ws) = weak.upgrade() {
                    ws.update(cx, |this, cx| {
                        let before = this.subwindows.len();
                        this.subwindows.retain(|_, h| h.window_id() != closed_id);
                        if this.subwindows.len() != before {
                            cx.notify();
                        }
                    });
                }
            });
        })
        .detach();
        cx.observe_window_visibility(window, |_, _, _, cx| cx.notify())
            .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.focused = false;
                this.audio_hover.close();
                this.audio.set_ptt(this.key(), false);
                this.audio.set_whisper(false);
                if this.recording {
                    this.recording = false;
                    this.refresh_audio();
                }
            }
            // Replace repeating voice effects with their static versions on blur.
            cx.notify();
        })
        .detach();
        cx.on_app_quit(|this, _| {
            #[cfg(windows)]
            {
                this.overlay = Default::default();
            }
            this.tray = Default::default();
            std::future::ready(())
        })
        .detach();
        let ptt = profile.ptt_key.unwrap_or(DEFAULT_PTT);
        audio.set_voice_keys(
            ptt,
            profile
                .preferences
                .whisper_key
                .unwrap_or_else(|| pigeon_audio::whisper_key(ptt)),
        );
        let tray = crate::tray::Tray::new(window, crate::i18n::english());
        cx.spawn_in(window, async move |weak, cx| {
            let mut interval = 12;
            loop {
                executor.timer(Duration::from_millis(interval)).await;
                if weak
                    .update_in(cx, |this, window, cx| {
                        let mut tray_show = false;
                        while let Some(event) = this.tray.poll() {
                            match event {
                                crate::tray::TrayEvent::Show => tray_show = true,
                                crate::tray::TrayEvent::Quit => {
                                    this.quit_from_tray(window, cx);
                                    return;
                                }
                            }
                        }
                        if tray_show {
                            this.restore_from_tray(window, cx);
                        }
                        interval = if this.link.is_some() { 12 } else { 60 };
                        let control_waiting =
                            this.link.as_ref().is_some_and(|l| !l.events.is_empty());
                        let previous = control_waiting.then(|| this.chat_key()).flatten();
                        let default_nickname = control_waiting.then(|| this.profile.name.clone());
                        #[cfg(windows)]
                        if this.poll_shortcuts() {
                            cx.notify();
                        }
                        let window_active = !this.hidden_to_tray && window.is_window_active();
                        #[cfg(windows)]
                        this.overlay.prepare(
                            this.profile.preferences.overlay,
                            (this.snapshot.is_some()
                                || this
                                    .overlay
                                    .options
                                    .extra
                                    .enabled(this.profile.preferences.overlay))
                                && !window_active,
                            control_waiting,
                        );
                        let refocused = !this.focused && window_active;
                        this.focused = window_active;
                        let changed = this.poll(control_waiting) || refocused;
                        if this.invite_focus {
                            this.restore_rejected_invite(window, cx);
                        }
                        this.flush_subwindow_closes(cx);
                        this.acknowledge_visible();
                        this.preview_saved(window, cx);
                        #[cfg(windows)]
                        if this.link.is_none() {
                            interval = this.overlay.offline_interval_ms();
                        }
                        if changed {
                            if default_nickname.is_some_and(|name| name != this.profile.name) {
                                set(&this.fields.name, &this.profile.name, window, cx);
                            }
                            if control_waiting {
                                this.switch_draft(previous, window, cx);
                            }
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    // A transient window update failure must not permanently stop
                    // draining control events. Stop only after the view is gone.
                    if weak.upgrade().is_none() {
                        break;
                    }
                    interval = 100;
                }
            }
        })
        .detach();

        let (server_passwords, password_load_notice) = match store.server_passwords() {
            Ok(passwords) => (passwords, None),
            Err(error) => (
                BTreeMap::new(),
                Some(localized!(
                    "无法读取已保存的服务器密码：{error}",
                    "Cannot read saved passwords · {error}"
                )),
            ),
        };

        Self {
            sound_pack: crate::settings::packs::PackState::restore(
                store.sound_pack_path(),
                window,
                cx,
            ),
            bot: crate::bot::BotPanel::new(window, cx),
            files: Default::default(),
            updates: crate::updates::Updates::new(store.update_path()),
            runtime,
            cache: crate::cache::Cache::new(store.cache_path(), profile.preferences.cache_mib),
            store,
            nickname: profile.name.clone(),
            bookmark_nickname: false,
            profile,
            server_passwords,
            invite_batch: None,
            inventory: None,
            invite_request: None,
            identity,
            audio,
            status: Status::default(),
            #[cfg(windows)]
            sharing_mode_restore: None,
            #[cfg(windows)]
            overlay,
            link: None,
            dial: SessionOptions::default(),
            dial_used_saved_password: false,
            connection: Connection::Idle,
            snapshot: None,
            selected: None,
            collapsed: HashSet::default(),
            filter: String::new(),
            fields,
            join_advanced: false,
            panel: Panel::Chat,
            settings_return: Panel::Chat,
            settings_page: SettingsPage::Input,
            settings,
            page_transition: Default::default(),
            motion: Default::default(),
            audio_hover: Default::default(),
            channel_drop: None,
            main_window,
            window_bounds_dirty: None,
            subwindows: HashMap::new(),
            pending_close_subwindows: Vec::new(),
            close_server_subwindows_pending: false,
            channel_editor_rev: 0,
            profile_editor_rev: 0,
            bulletin_rev: 0,
            sidebar,
            channel_form: ChannelForm::default(),
            center: crate::messaging::Center::new(password_load_notice.clone()),
            notice_since: None,
            connect_error: None,
            bookmark_error: None,
            backup_error: None,
            invite_retry: None,
            invite_focus: false,
            notice: password_load_notice,
            emoji: false,
            mentions: Default::default(),
            chat_edit: None,
            read_pending: None,
            text_ready: None,
            editing_post: None,
            text_loading: None,
            text_error: None,
            join_error: None,
            last_network_tick: std::time::Instant::now(),
            preferred_text_channel: None,
            focused: true,
            pokes: VecDeque::new(),
            messages: HashMap::new(),
            voice_notices: Vec::new(),
            next_voice_notice_id: 0,
            next_voice_msg_id: 1_000_000,
            voice_seen_server_ids: HashSet::new(),
            last_text_sound_id: HashMap::new(),
            last_seen_minute: chrono::Utc::now().timestamp().div_euclid(60),
            tray,
            hidden_to_tray: false,
            force_quit: false,
            history_more: HashMap::new(),
            search: Default::default(),
            read_announcement: String::new(),
            letters: Vec::new(),
            private: BTreeMap::new(),
            private_active: None,
            show_members: true,
            private_delivered: HashSet::new(),
            private_offline: HashSet::new(),
            letter_read_pending: HashSet::new(),
            pending: BTreeMap::new(),
            reply_to: HashMap::new(),
            recalled_drafts: HashMap::new(),
            highlight_message: None,
            highlight_rev: 0,
            actions: HashMap::new(),
            bans: Vec::new(),
            mic_muted: false,
            deafened: false,
            voice_requests: BTreeMap::new(),
            avatars: Default::default(),
            network: None,
            member_info: HashMap::new(),
            recording: false,
            recording_slot: 0,
            shortcut_held: [false; 2],
            tree_focus: cx.focus_handle(),
            record_focus: cx.focus_handle(),
            root_focus,
            scroll: ScrollHandle::new(),
            scrolling: Default::default(),
            new_below: 0,
            confirm: None,
            backup_busy: false,
            backup_result: None,
            drafts: HashMap::new(),
        }
    }

    fn poll(&mut self, control_waiting: bool) -> bool {
        self.audio.monitor_input(
            self.panel == Panel::Settings && self.settings_page == SettingsPage::Input,
        );
        let mut changed = self.poll_cache();
        if self
            .notice_since
            .is_some_and(|at| at.elapsed() >= Duration::from_secs(5))
        {
            self.notice_since = None;
            changed |= self.notice.take().is_some();
        }
        if self.tools().is_some_and(|t| !t.offline.is_empty()) {
            let minute = chrono::Utc::now().timestamp().div_euclid(60);
            if minute != self.last_seen_minute {
                self.last_seen_minute = minute;
                changed = true;
            }
        }
        if self
            .window_bounds_dirty
            .is_some_and(|at| at.elapsed() >= Duration::from_millis(350))
        {
            self.flush_window_bounds();
        }
        if self.new_below > 0 && self.panel == Panel::Chat && self.scrolling.at_bottom(&self.scroll)
        {
            self.new_below = 0;
            changed = true;
        }
        while control_waiting
            && let Some(event) = self
                .link
                .as_mut()
                .and_then(|link| link.events.try_recv().ok())
        {
            changed |= self.event(event);
        }
        changed |= self.poll_server_update();
        if let Some(link) = &self.link {
            let stopped = link.worker_stopped();
            if stopped
                || (self.snapshot.is_some()
                    && self.last_network_tick.elapsed() > Duration::from_secs(15)
                    && link.events.is_empty())
            {
                self.log_connection_fault(stopped, !stopped);
                let room = self.current_room();
                let retry = self.profile.preferences.auto_reconnect && self.snapshot.is_some();
                self.link = None;
                let reason = crate::i18n::tr("网络任务无响应，已重置连接").to_owned();
                if retry {
                    self.event(LinkEvent::Reconnecting(reason));
                    self.dial.initial_channel = room;
                    self.begin();
                } else {
                    self.event(LinkEvent::Closed(reason));
                }
                changed = true;
            }
        }
        if let Some(status) = self.audio.changed_status(&self.status) {
            if self.profile.preferences.notifications.whispers
                && self.status.incoming_whispers.is_empty()
                && !status.incoming_whispers.is_empty()
            {
                self.play_sound(Sound::Whisper);
            }
            let voice_changed = self.status.whispering != status.whispering
                || self.status.incoming_whispers != status.incoming_whispers
                || self.status.transmitting != status.transmitting
                || self.status.speakers != status.speakers
                || self.status.sharing.source != status.sharing.source
                || self.status.sharing.ready != status.sharing.ready
                || self.status.sharing.error != status.sharing.error
                || self.status.mic_test.phase != status.mic_test.phase
                || self.status.input_error != status.input_error
                || self.status.output_error != status.output_error;
            #[cfg(windows)]
            if voice_changed
                || self.status.audible_speakers != status.audible_speakers
                || self.status.microphone_active != status.microphone_active
            {
                self.overlay.voice_changed();
            }
            // The tray hides the sharing window as well. Keep processing audio
            // and the independent game overlay, but don't redraw either UI for meters.
            if !self.hidden_to_tray {
                changed |= voice_changed
                    || (self.focused
                        && self.panel == Panel::Settings
                        && matches!(
                            self.settings_page,
                            SettingsPage::Input | SettingsPage::Output | SettingsPage::Diagnostics
                        ));
                #[cfg(windows)]
                {
                    changed |= self.has_subwindow(&crate::subwindows::SubWindowKey::AppSharing);
                }
            }
            if let Some(c) = &self.files.control {
                c.protect_voice(
                    status.transmitting
                        || !status.speakers.is_empty()
                        || status.concealed_frames > self.status.concealed_frames
                        || status.output_underruns > self.status.output_underruns,
                );
            }
            for (old, new) in [
                (&self.status.input_error, &status.input_error),
                (&self.status.output_error, &status.output_error),
                (&self.status.sharing.error, &status.sharing.error),
            ] {
                if new != old
                    && let Some(error) = new
                {
                    self.center.push(error.clone());
                }
            }
            if status.incoming_whispers != self.status.incoming_whispers
                && !status.incoming_whispers.is_empty()
            {
                self.center.push(crate::i18n::tr("收到定向喊话").into());
            }
            self.status = status;
        }
        #[cfg(windows)]
        {
            changed |= self.sync_sharing_mode_override();
        }
        #[cfg(windows)]
        if let Err(error) = self.present_overlay() {
            self.overlay.suspend();
            self.inform(localized!(
                "无法显示游戏内覆盖：{error}",
                "Overlay unavailable · {error}"
            ));
            changed = true;
        }
        if let Some(result) = self
            .backup_result
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
        {
            self.backup_result = None;
            self.backup_busy = false;
            let report = match result {
                Ok(Some(identity)) => {
                    self.identity = identity;
                    crate::i18n::tr("已导入身份。下次连接将使用导入的身份。").into()
                }
                Ok(None) => crate::i18n::tr("已保存加密身份备份").into(),
                Err(error) => error,
            };
            self.inform(report);
            changed = true;
        }
        changed
    }

    fn log_connection_fault(&self, stopped: bool, stalled: bool) {
        let store = self.store.clone();
        let syncing = self.text_loading.is_some();
        let voice_change = self.voice_change_pending();
        let rtt = self.network.map(|s| s.rtt_ms);
        self.runtime.spawn_blocking(move || {
            let _ = store.record_connection_fault(stopped, stalled, syncing, voice_change, rtt);
        });
    }

    fn event(&mut self, event: LinkEvent) -> bool {
        if let LinkEvent::Reconnecting(reason) | LinkEvent::Closed(reason) = &event
            && self.link.is_some()
            && self.snapshot.is_some()
        {
            self.log_connection_fault(false, reason.contains("超时"));
        }
        match event {
            LinkEvent::Files(c) => self.files.control = Some(c),
            LinkEvent::Progress(p) => self.file_progress(p),
            LinkEvent::Connecting => self.connection = Connection::Connecting,
            LinkEvent::Reconnecting(reason) => {
                if !self.profile.preferences.auto_reconnect {
                    return self.event(LinkEvent::Closed(reason));
                }
                if self.snapshot.is_some() {
                    self.play_presence(Presence::ServerLeft, true);
                }
                let detail = crate::i18n::system(&reason);
                self.center.push(localized!(
                    "正在重新连接 · {detail}",
                    "Reconnecting · {detail}"
                ));
                self.connection = Connection::Retry(reason);
                let reading = self.text_room().or(self.preferred_text_channel);
                self.reset_network_view();
                self.preferred_text_channel = reading;
                if !self.actions.is_empty() {
                    self.actions.clear();
                    self.inform(crate::i18n::tr("连接中断，部分操作的结果未知。").into());
                }
                for item in self.pending.values_mut() {
                    item.error.get_or_insert_with(|| {
                        crate::i18n::tr("连接中断，消息可能未送达，请检查后重发").into()
                    });
                }
            }
            LinkEvent::TrustRequired(pin) => {
                self.connection = Connection::Trust(pin);
                self.link = None;
            }
            LinkEvent::PinMismatch { expected, received } => {
                self.connection = Connection::Changed { expected, received };
                self.dial.password = None;
                self.dial.invite = None;
                self.dial_used_saved_password = false;
                self.link = None;
            }
            LinkEvent::Closed(reason) => {
                self.invite_focus = reason.contains("邀请码");
                self.invite_retry = if self.invite_focus {
                    self.dial.invite.take()
                } else {
                    self.dial.invite = None;
                    None
                };
                if self.snapshot.is_some() {
                    self.play_presence(Presence::ServerLeft, true);
                }
                let addr = self.profile.address.clone();
                let rejected_saved = reason == "服务器密码不正确"
                    && (self.dial_used_saved_password
                        || (self.dial.password.is_some()
                            && self.dial.password.as_deref() == self.saved_password(&addr)));
                self.dial_used_saved_password = false;
                if rejected_saved {
                    self.dial.password = None;
                    if self.remove_saved_password(&addr) {
                        self.inform(
                            crate::i18n::tr(
                                "已保存的服务器密码不正确，已自动清除，请输入新密码重新连接。",
                            )
                            .into(),
                        );
                    }
                }
                let detail = crate::i18n::system(&reason);
                if self.snapshot.is_some() || matches!(self.connection, Connection::Retry(_)) {
                    self.center
                        .push(localized!("连接关闭 · {detail}", "Disconnected · {detail}"));
                }
                self.connection = Connection::Failed(reason);
                self.link = None;
                self.reset_network_view();
                self.actions.clear();
                for item in self.pending.values_mut() {
                    item.error
                        .get_or_insert_with(|| crate::i18n::tr("连接已关闭，发送结果未知").into());
                }
            }
            LinkEvent::Online(state, build) => {
                self.updates.server_login(build);
                self.center
                    .push(localized!("已连接 · {}", "Connected · {}", state.server));
                self.dial.invite = None;
                let was_offline = self.snapshot.is_none();
                if was_offline {
                    self.play_presence(Presence::ServerJoined, true);
                }
                let addr = self.profile.address.clone();
                if state.password_required {
                    if let Some(password) = self.dial.password.clone() {
                        if self.profile.preferences.save_server_passwords {
                            if self.server_passwords.get(&addr) != Some(&password) {
                                self.set_saved_password(&addr, password);
                            }
                        } else if self
                            .server_passwords
                            .get(&addr)
                            .is_some_and(|saved| saved != &password)
                        {
                            self.remove_saved_password(&addr);
                        }
                    }
                } else if state.management && self.server_passwords.contains_key(&addr) {
                    self.remove_saved_password(&addr);
                }
                self.dial_used_saved_password = false;
                self.connection = Connection::Online;
                self.last_network_tick = std::time::Instant::now();
                self.update_snapshot(state);
                if was_offline
                    && matches!(&self.panel, Panel::ServerPreview(addr) if *addr == self.profile.address)
                {
                    self.panel = Panel::Chat;
                    self.clear_active_unread();
                }
                self.audio_flags();
            }
            LinkEvent::ChannelUnavailable => {
                self.inform(crate::i18n::tr("预选频道不可用，已进入主文字频道。").into());
            }
            LinkEvent::Control(frame) => self.control(frame),
            LinkEvent::Network(stats) => {
                self.last_network_tick = std::time::Instant::now();
                let changed = self.network != Some(stats);
                self.network = Some(stats);
                return changed;
            }
        }
        true
    }

    fn update_snapshot(&mut self, state: Snapshot) {
        if let Some(tools) = &state.tools {
            if !tools.announcement.is_empty()
                && self
                    .tools()
                    .is_none_or(|old| old.announcement != tools.announcement)
            {
                self.center.push(localized!(
                    "公告 · {}",
                    "Announcement · {}",
                    tools.announcement
                ));
            }
            if tools.announcement.is_empty() {
                self.read_announcement.clear();
            } else if self.profile.preferences.notifications.announcements
                && self
                    .tools()
                    .is_some_and(|old| old.announcement != tools.announcement)
            {
                self.play_sound(Sound::Announcement);
            }
        }
        let unlock_keys: Vec<_> = self
            .subwindows
            .keys()
            .filter_map(|k| match k {
                SubWindowKey::Unlock(id)
                    if state.room == Some(*id)
                        || !state
                            .channels
                            .iter()
                            .any(|v| v.channel.id == *id && v.can_join)
                        || !state.tools.as_ref().is_some_and(|t| t.locked.contains(id)) =>
                {
                    Some(k.clone())
                }
                _ => None,
            })
            .collect();
        self.pending_close_subwindows.extend(unlock_keys);
        let was_offline = self.snapshot.is_none();
        let previous_room = self.snapshot.as_ref().and_then(|old| old.room);
        let my_name = state
            .members
            .iter()
            .find(|m| m.id == state.me)
            .map(|m| m.name.clone())
            .unwrap_or_else(|| self.nickname.clone());
        if !was_offline
            && let Some(sound) = resolve_room_transition_sound(previous_room, state.room)
        {
            self.play_sound(sound);
        }
        let room_changed = was_offline || previous_room != state.room;
        let current = state.room;
        if room_changed {
            if self.text_room().is_none() {
                self.search = Default::default();
            }
            #[cfg(windows)]
            self.overlay.clear_messages();
        }
        #[cfg(windows)]
        self.overlay.voice_changed();
        let available: HashSet<_> = state
            .channels
            .iter()
            .filter(|channel| channel.can_join)
            .map(|channel| channel.channel.id)
            .collect();
        self.prune_cache(&state.unread);
        self.messages.retain(|room, _| available.contains(room));
        self.editing_post = self.editing_post.filter(|(c, _)| available.contains(c));
        self.voice_notices
            .retain(|notice| available.contains(&notice.channel));
        for status in &state.unread {
            self.apply_retention(*status);
        }
        if self
            .text_ready
            .or(self.text_loading.map(|v| v.0))
            .is_some_and(|r| !state.unread.iter().any(|s| s.channel == r))
        {
            self.cache.close_room();
            self.text_ready = None;
            self.editing_post = None;
            self.text_loading = None;
            self.text_error = None;
            self.read_pending = None;
            self.search = Default::default();
        }
        self.search.results.retain(|msg| {
            state
                .channels
                .iter()
                .any(|c| c.channel.id == msg.channel && c.can_join && c.channel.text_only)
        });
        if !state.chat.search
            && matches!(
                self.search.scope,
                SearchScope::Server | SearchScope::Channel
            )
        {
            self.search = Default::default();
        }
        if !state.chat.voice {
            #[cfg(windows)]
            self.overlay.clear_channel_messages();
        }
        self.history_more.retain(|room, _| available.contains(room));
        self.pending
            .retain(|_, item| item.channel.is_none_or(|room| available.contains(&room)));
        let selection_missing = self
            .selected
            .is_none_or(|id| !state.channels.iter().any(|view| view.channel.id == id));
        if was_offline || selection_missing {
            let preferred = self.preferred_text_channel.take();
            self.text_error = None;
            self.selected = preferred
                .filter(|id| {
                    state.channels.iter().any(|view| {
                        view.channel.id == *id && view.channel.text_only && view.can_join
                    })
                })
                .or(current)
                .or_else(|| first_text_channel(&state.channels));
        } else if room_changed {
            if let Some(room) = current {
                if self.text_room().is_none() {
                    self.selected = Some(room);
                }
            } else if previous_room.is_some() && self.selected == previous_room {
                self.selected = first_text_channel(&state.channels);
            }
        }
        let previous = self.snapshot.as_ref();
        self.voice_requests.retain(|id, room| {
            state.members.iter().any(|member| {
                member.id == *id
                    && member.room == Some(*room)
                    && !member.voice_granted
                    && !member.server_muted
                    && previous.is_none_or(|old| {
                        old.members.iter().any(|last| {
                            last.id == *id
                                && last.voice_id == member.voice_id
                                && last.role == member.role
                        })
                    })
            })
        });
        if let Some(tools) = &state.tools {
            for offline in &tools.offline {
                if let Some(thread) = self.private.get_mut(&offline.id)
                    && !offline.name.is_empty()
                {
                    thread.name.clone_from(&offline.name);
                }
            }
        }
        for member in &state.members {
            if let Some(thread) = self.private.get_mut(&member.id) {
                thread.name.clone_from(&member.name);
            }
            if member.id == state.me && member.name != self.nickname {
                self.nickname.clone_from(&member.name);
                if let Some(bookmark) = self.profile.bookmarks.iter_mut().find(|bookmark| {
                    self.bookmark_nickname && bookmark.address == self.profile.address
                }) {
                    bookmark.nickname = Some(member.name.clone());
                } else {
                    self.profile.name.clone_from(&member.name);
                }
                self.persist();
            }
        }
        self.member_info
            .retain(|id, _| state.members.iter().any(|m| m.id == *id));
        self.avatars.update(&state.members);
        if !state.access.voice_enabled {
            self.voice_requests.clear();
        }
        if !state
            .members
            .iter()
            .any(|m| m.id == state.me && m.role >= Role::Admin)
        {
            self.invite_batch = None;
            self.inventory = None;
            self.invite_request = None;
        }
        self.snapshot = Some(state);
        self.mentions.invalidate();
        if room_changed {
            if !was_offline
                && let Some(old_room) = previous_room
                && !my_name.trim().is_empty()
            {
                self.record_voice_notice(
                    old_room,
                    my_name.clone(),
                    VoiceNoticeKind::LeftChannel,
                    false,
                );
            }
            if let Some(new_room) = current {
                self.load_voice_cache(new_room);
                if !my_name.trim().is_empty() {
                    self.record_voice_notice(
                        new_room,
                        my_name,
                        VoiceNoticeKind::JoinedChannel,
                        false,
                    );
                }
            }
            // App sound sharing stays alive across voice-channel switches, but stops
            // and closes its coupled subwindow whenever the user leaves voice completely.
            #[cfg(windows)]
            if current.is_none() {
                self.stop_app_sharing();
                if self.has_subwindow(&crate::subwindows::SubWindowKey::AppSharing) {
                    self.pending_close_subwindows
                        .push(crate::subwindows::SubWindowKey::AppSharing);
                }
            }
        }
        self.update_owner_check(false);
        self.clear_inaccessible_files();
        self.refresh_audio();
        if let Some(text_id) = self.text_room()
            && self.text_ready != Some(text_id)
            && self.text_loading.map(|v| v.0) != Some(text_id)
            && self.text_error.is_none()
        {
            self.change_text(None);
        }
        if room_changed {
            if self.text_room().is_none() {
                self.room_files_changed();
            }
            if self.private_active.is_none() {
                self.jump_to_bottom();
            }
        }
    }

    fn apply_history(
        &mut self,
        channel: ChannelId,
        messages: Vec<Message>,
        more: bool,
        before: Option<i64>,
    ) {
        if self.text_room() != Some(channel) {
            return;
        }
        let first_page = before.is_none();
        if first_page {
            self.text_ready = Some(channel);
            // Keep the request id until Result, so a previous failure
            // cannot clear a newer subscription to the same room.
            self.text_error = None;
            self.read_pending = None;
            if self.files.list_requested != Some(channel) && self.files.listed != Some(channel) {
                self.room_files_changed();
            }
        }
        if !first_page
            && self.panel == Panel::Chat
            && !messages.is_empty()
            && let Some(first) = self
                .messages
                .get(&channel)
                .and_then(|log| log.values().next())
        {
            let index = usize::from(self.has_older_media())
                + usize::from(self.files.chat_offset > 0)
                + self.chat_file_count_before(first.sent_at);
            self.scrolling.prepend(&self.scroll, first.id, index);
        }
        let log = self.messages.entry(channel).or_default();
        if first_page {
            log.clear();
        }
        self.history_more.insert(channel, more);
        for message in messages {
            log.entry(message.id).or_insert(message);
        }
        if self.messages.len() > 16 {
            let voice_room = self.current_room();
            let victim = self
                .messages
                .keys()
                .copied()
                .find(|&room| room != channel && Some(room) != voice_room);
            if let Some(old_room) = victim {
                self.messages.remove(&old_room);
                self.history_more.remove(&old_room);
            }
        }
        if first_page && self.private_active.is_none() && self.selected == Some(channel) {
            self.jump_to_bottom();
        }
    }

    pub(crate) fn control(&mut self, frame: ServerFrame) {
        match frame {
            ServerFrame::InvitesCreated {
                request,
                codes,
                expires_at,
            } => {
                if self.invite_request == Some(request)
                    && self.me().is_some_and(|m| m.role >= Role::Admin)
                    && !codes.is_empty()
                    && codes.len() <= usize::from(pigeon_protocol::MAX_INVITES)
                    && codes
                        .iter()
                        .all(|c| c.len() == 16 && c.bytes().all(|b| b.is_ascii_alphanumeric()))
                {
                    self.invite_batch = Some((codes, expires_at));
                    self.request(Command::ListInvites { before: None }, Some(FollowUp::Quiet));
                    self.invite_request = None;
                }
            }
            ServerFrame::TextState { state } => {
                let mut new_unread = false;
                let mut trim = false;
                let mut updated = false;
                if let Some(snapshot) = self.snapshot.as_mut() {
                    if let Some(item) = snapshot
                        .unread
                        .iter_mut()
                        .find(|v| v.channel == state.channel)
                    {
                        new_unread = state.latest > item.latest && state.unread > item.unread;
                        trim = item.oldest != state.oldest || state.latest < item.latest;
                        *item = state;
                        updated = true;
                    } else if snapshot
                        .channels
                        .iter()
                        .any(|c| c.channel.id == state.channel && c.channel.text_only && c.can_join)
                    {
                        new_unread = state.latest > 0 && state.unread > 0;
                        snapshot.unread.push(state);
                        updated = true;
                    }
                }
                if updated {
                    if trim {
                        let states = self.snapshot.as_ref().unwrap().unread.clone();
                        self.prune_cache(&states);
                    }
                    self.apply_retention(state);
                    if new_unread
                        && self.last_text_sound_id.get(&state.channel) != Some(&state.latest)
                    {
                        self.last_text_sound_id.insert(state.channel, state.latest);
                        if self.profile.preferences.notifications.channel_messages {
                            self.play_sound(Sound::ChannelMessage);
                        }
                    }
                }
            }
            ServerFrame::Files { event } => self.file_event(*event),
            ServerFrame::Snapshot { state } => self.update_snapshot(state),
            ServerFrame::SearchResults {
                request: _,
                scope,
                channel,
                query,
                before,
                messages,
                more,
            } => {
                if self.text_room() == Some(channel)
                    && self.search.scope == scope
                    && self.search.query == query
                    && self.search.before == before
                    && self.search.busy
                {
                    self.search.more = more;
                    self.search.results.extend(messages.into_iter().rev());
                }
            }
            ServerFrame::History {
                channel,
                messages,
                more,
                before,
            } => {
                if self.text_room() == Some(channel) {
                    self.save_posts(&messages);
                }
                self.apply_history(channel, messages, more, before);
            }
            ServerFrame::HistoryDelta {
                request,
                channel,
                before,
                reused,
                mut messages,
                more,
            } => {
                if self.merge_history(request, channel, before, &reused, &mut messages) {
                    let missing: Vec<_> = messages
                        .iter()
                        .filter(|m| !reused.contains(&m.id))
                        .cloned()
                        .collect();
                    self.save_posts(&missing);
                    self.apply_history(channel, messages, more, before);
                }
            }
            ServerFrame::Message { mut message } => {
                let Some(state) = self.snapshot.as_ref().filter(|state| {
                    state.room == Some(message.channel) || self.text_room() == Some(message.channel)
                }) else {
                    return;
                };
                // Drop any matching optimistic bubble immediately so the confirmed
                // message never renders alongside the pending bubble for a frame.
                let confirmed = self.pending.remove(&message.client_id).is_some();
                let is_text_channel = state
                    .channels
                    .iter()
                    .any(|c| c.channel.id == message.channel && c.channel.text_only);
                if is_text_channel && self.text_ready == Some(message.channel) {
                    self.save_posts(std::slice::from_ref(&message));
                }
                let room = message.channel;
                let client_id = message.client_id;
                let in_voice_room = Some(room) == state.room;
                let me_id = state.me.clone();
                let server_message_id = message.id;
                let sender_is_other = me_id != message.sender;
                let message_name = message.name.clone();
                let message_text = message.text.clone();
                let log = self.messages.entry(room).or_default();
                let (newest, fresh) = if !is_text_channel {
                    let already_seen = self
                        .voice_seen_server_ids
                        .contains(&(room, server_message_id))
                        || log.values().any(|m| m.client_id == client_id);
                    if already_seen {
                        (false, false)
                    } else {
                        self.voice_seen_server_ids.insert((room, server_message_id));
                        // Server voice messages use per-session sequence IDs (1, 2, ...).
                        // Assign a local monotonic ID so live messages never collide with cached
                        // voice history loaded across reconnects.
                        self.next_voice_msg_id = self.next_voice_msg_id.saturating_add(1);
                        message.id = self.next_voice_msg_id;
                        (true, true)
                    }
                } else {
                    let newest = log
                        .keys()
                        .next_back()
                        .is_none_or(|id| *id < server_message_id);
                    let fresh = newest
                        || (!log.contains_key(&server_message_id)
                            && !log.values().any(|m| m.client_id == client_id));
                    (newest, fresh)
                };
                let message_id = message.id;
                let incoming = sender_is_other && fresh;
                #[cfg(windows)]
                if incoming && in_voice_room {
                    self.overlay.message(
                        crate::overlay::Kind::Channel,
                        &message_name,
                        &message_text,
                    );
                }
                let mention = incoming
                    && self.profile.preferences.notifications.mentions
                    && crate::chat_text::tags(&message_text, state).any(|(_, id)| id == me_id);
                if fresh && is_text_channel && !sender_is_other {
                    self.mentions.remember(
                        room,
                        crate::chat_text::tags(&message_text, state)
                            .filter(|(_, id)| *id != me_id)
                            .map(|(_, id)| id.to_owned()),
                    );
                }
                let voice_to_cache = (!is_text_channel && fresh).then(|| message.clone());
                if is_text_channel || fresh {
                    log.insert(message_id, message);
                }
                if !is_text_channel && log.len() > 500 {
                    log.pop_first();
                }
                if let Some(msg) = voice_to_cache {
                    self.save_voice_entry(
                        room,
                        crate::cache::VoiceLogEntry::Message(Box::new(msg)),
                    );
                }
                if mention {
                    if is_text_channel {
                        self.last_text_sound_id.insert(room, message_id);
                    }
                    self.play_sound(Sound::Mention);
                } else if incoming && is_text_channel {
                    self.last_text_sound_id.insert(room, message_id);
                    if self.profile.preferences.notifications.channel_messages {
                        self.play_sound(Sound::ChannelMessage);
                    }
                }
                if newest && self.private_active.is_none() && self.selected == Some(room) {
                    self.receive_post(client_id, confirmed);
                }
            }
            ServerFrame::MessageChanged { message } => {
                let mut updated = Vec::new();
                if let Some(log) = self.messages.get_mut(&message.channel) {
                    if self.editing_post == Some((message.channel, message.id))
                        && log
                            .get(&message.id)
                            .is_some_and(|old| old.text != message.text)
                    {
                        self.editing_post = None;
                    }
                    for msg in log.values_mut() {
                        if msg.id == message.id {
                            *msg = message.clone();
                        } else if let Some(reply) = msg.reply.as_mut()
                            && reply.id == message.id
                        {
                            reply.excerpt = message_excerpt(&message.text, 120);
                        } else {
                            continue;
                        }
                        updated.push(msg.clone());
                    }
                }
                if self.text_ready == Some(message.channel) {
                    if updated.iter().any(|m| m.id == message.id) {
                        self.note_post_change(&message);
                    }
                    self.save_posts(&updated);
                }
                for result in &mut self.search.results {
                    if result.id == message.id && result.channel == message.channel {
                        *result = message.clone();
                    }
                }
                if self.search.scope == SearchScope::Pins {
                    self.search.results.retain(|m| m.state.pinned);
                }
            }
            ServerFrame::InviteInventory { inventory, .. } => {
                if self.admin() {
                    self.inventory = Some(inventory)
                }
            }
            ServerFrame::MessageRecalled {
                channel,
                message_id,
                by_admin,
            } => {
                let mut updated = Vec::new();
                if let Some(log) = self.messages.get_mut(&channel) {
                    if let Some(msg) = log.get_mut(&message_id) {
                        msg.text.clear();
                        msg.recalled = true;
                        if self.editing_post == Some((channel, message_id)) {
                            self.editing_post = None;
                        }
                        msg.recalled_by_admin = by_admin;
                        msg.state = Default::default();
                        updated.push(msg.clone());
                    }
                    for msg in log.values_mut() {
                        if let Some(reply) = msg.reply.as_mut()
                            && reply.id == message_id
                            && !reply.recalled
                        {
                            reply.excerpt.clear();
                            reply.recalled = true;
                            updated.push(msg.clone());
                        }
                    }
                }
                if !updated.is_empty() && self.text_ready == Some(channel) {
                    if let Some(msg) = updated.first().filter(|m| m.id == message_id) {
                        self.note_post_change(msg);
                    }
                    self.save_posts(&updated);
                }
                self.search
                    .results
                    .retain(|m| !(m.channel == channel && m.id == message_id));
                if self
                    .reply_to
                    .get(&channel)
                    .is_some_and(|r| r.id == message_id)
                {
                    self.reply_to.remove(&channel);
                }
            }
            ServerFrame::Direct { message } => {
                let confirmed = self.pending.remove(&message.id).is_some();
                let local = self
                    .snapshot
                    .as_ref()
                    .is_some_and(|state| state.me == message.sender);
                let (peer, name) = if local {
                    (&message.recipient, &message.recipient_name)
                } else {
                    (&message.sender, &message.sender_name)
                };
                let visible = self.private_active.as_ref() == Some(peer)
                    && self.panel == Panel::Chat
                    && self.focused;
                let chat = self
                    .private
                    .entry(peer.clone())
                    .or_insert_with(|| PrivateChat {
                        name: name.clone(),
                        messages: Vec::new(),
                        unread: 0,
                    });
                if !chat.messages.iter().any(|entry| entry.id == message.id) {
                    let message_id = message.id;
                    chat.messages.push(message);
                    if chat.messages.len() > 500 {
                        let old = chat.messages.remove(0);
                        self.private_delivered.remove(&old.id);
                    }
                    if !local && !visible {
                        chat.unread += 1;
                        if self.profile.preferences.notifications.direct {
                            self.play_sound(Sound::Direct);
                        }
                    }
                    if visible {
                        self.receive_post(message_id, confirmed);
                    }
                }
            }
            ServerFrame::Mailbox { letters } => {
                let mut new_unreads = Vec::new();
                for letter in &letters {
                    if !letter.read && !self.letters.iter().any(|old| old.id == letter.id) {
                        new_unreads.push((letter.id, letter.sender.clone()));
                    }
                }
                self.letter_read_pending
                    .retain(|id| letters.iter().any(|l| l.id == *id && !l.read));
                self.letters = letters;
                self.sync_letter_threads();
                let mut notify_sound = false;
                let mut active_received = false;
                let anim = self.profile.preferences.page_animations;
                for (letter_id, sender) in new_unreads {
                    let visible = self.private_active.as_deref() == Some(sender.as_str())
                        && self.panel == Panel::Chat
                        && self.focused;
                    if visible {
                        self.motion
                            .note_live_message(letter_anim_id(letter_id), anim);
                        active_received = true;
                    } else {
                        notify_sound = true;
                    }
                }
                if active_received && let Some(peer) = self.private_active.clone() {
                    self.mark_direct_letters_read(&peer);
                    self.incoming_line();
                }
                if notify_sound && self.profile.preferences.notifications.direct {
                    self.play_sound(Sound::Direct);
                }
            }
            ServerFrame::DirectDelivered { id } => {
                self.private_delivered.insert(id);
            }
            ServerFrame::Result { id, error } => {
                if self.invite_request == Some(id) {
                    self.invite_request = None;
                }
                self.release_page(id);
                if let Some(file) = self.files.requests.remove(&id) {
                    if let Some(error) = error {
                        if self.files.preview_failed(file, &error) {
                            return;
                        }
                        self.files.states.insert(file, error.clone());
                        self.file_problem(error);
                    }
                } else if let Some(pending) = self.pending.get_mut(&id) {
                    if let Some(error) = error {
                        pending.error = Some(error.clone());
                        self.inform(error);
                    } else if let Some(pending) = self.pending.remove(&id)
                        && pending.offline
                        && let Some(peer) = pending.direct
                    {
                        let (sender, sender_name) = self
                            .me()
                            .map(|me| (me.id.clone(), me.name.clone()))
                            .unwrap_or_else(|| {
                                (self.identity.fingerprint(), self.nickname.clone())
                            });
                        let recipient_name = self.peer_display_name(&peer);
                        let chat =
                            self.private
                                .entry(peer.clone())
                                .or_insert_with(|| PrivateChat {
                                    name: recipient_name.clone(),
                                    messages: Vec::new(),
                                    unread: 0,
                                });
                        if chat.name.is_empty() {
                            chat.name.clone_from(&recipient_name);
                        }
                        if !chat.messages.iter().any(|entry| entry.id == id) {
                            chat.messages.push(DirectMessage {
                                id,
                                sender,
                                sender_name,
                                recipient: peer,
                                recipient_name,
                                text: pending.text,
                                sent_at: chrono::Utc::now().timestamp(),
                            });
                            if chat.messages.len() > 500 {
                                let old = chat.messages.remove(0);
                                self.private_delivered.remove(&old.id);
                                self.private_offline.remove(&old.id);
                            }
                        }
                        self.private_offline.insert(id);
                    }
                } else if let Some(action) = self.actions.remove(&id) {
                    if matches!(action, FollowUp::Silent) {
                        return;
                    }
                    if matches!(action, FollowUp::OpenText) {
                        if let Some((room, request)) = self.text_loading
                            && request == id
                        {
                            self.text_loading = None;
                            if self.text_room() == Some(room) && self.text_ready != Some(room) {
                                self.text_error = Some(error.unwrap_or_else(|| {
                                    crate::i18n::tr("未收到频道记录，请重试").into()
                                }));
                            }
                        }
                        return;
                    }
                    if let FollowUp::VoiceChange(target) = action {
                        let problem = error.or_else(|| {
                            (self.current_room() != target)
                                .then(|| crate::i18n::tr("语音频道状态未更新，请重试").to_owned())
                        });
                        self.join_error = None;
                        if let Some(message) = problem {
                            if let Some(room) = target {
                                self.join_error = Some((room, message.clone()));
                            }
                            self.inform(message);
                        }
                        return;
                    }
                    if matches!(action, FollowUp::Search) {
                        self.search.busy = false;
                    }
                    if let Some(error) = error {
                        if matches!(
                            action,
                            FollowUp::Announcement
                                | FollowUp::SaveChannel
                                | FollowUp::SaveProfile
                                | FollowUp::Poked
                                | FollowUp::Search
                        ) && (error.starts_with("文本长度须为 ")
                            || matches!(
                                error.as_str(),
                                "名称不能包含控制字符" | "文本包含无效字符"
                            ))
                        {
                            self.form_error(error);
                        } else {
                            self.inform(error);
                        }
                    } else {
                        match action {
                            FollowUp::Search | FollowUp::Targets | FollowUp::Silent => return,
                            FollowUp::Announcement => {
                                if let Some(tools) = self.tools() {
                                    self.read_announcement = tools.announcement.clone();
                                }
                                self.inform(crate::i18n::tr("服务器公告已更新").into());
                                return;
                            }
                            FollowUp::Unlock(room) => {
                                self.pending_close_subwindows
                                    .push(SubWindowKey::Unlock(room));
                                return;
                            }
                            FollowUp::SaveChannel => {
                                self.pending_close_subwindows
                                    .push(SubWindowKey::ChannelEditor);
                            }
                            FollowUp::DeleteChannel => {
                                self.pending_close_subwindows
                                    .push(SubWindowKey::ChannelEditor);
                            }
                            FollowUp::Moderated => {
                                let mod_keys: Vec<_> = self
                                    .subwindows
                                    .keys()
                                    .filter(|k| matches!(k, SubWindowKey::Moderate { .. }))
                                    .cloned()
                                    .collect();
                                self.pending_close_subwindows.extend(mod_keys);
                            }
                            FollowUp::SaveProfile => {
                                let prof_keys: Vec<_> = self
                                    .subwindows
                                    .keys()
                                    .filter(|k| matches!(k, SubWindowKey::Profile(_)))
                                    .cloned()
                                    .collect();
                                self.pending_close_subwindows.extend(prof_keys);
                                if self.notice.is_none() {
                                    self.inform(crate::i18n::tr("资料已保存").into());
                                }
                                return;
                            }
                            FollowUp::VoiceRequested => {
                                self.inform(crate::i18n::tr("已向在线管理员申请发言").into());
                                return;
                            }
                            FollowUp::Poked => {
                                let poke_keys: Vec<_> = self
                                    .subwindows
                                    .keys()
                                    .filter(|k| matches!(k, SubWindowKey::Poke(_)))
                                    .cloned()
                                    .collect();
                                self.pending_close_subwindows.extend(poke_keys);
                                self.inform(crate::i18n::tr("已发送戳一戳").into());
                                return;
                            }
                            FollowUp::SetServerPassword { address, password } => {
                                if address == self.profile.address {
                                    self.dial.password = password.clone();
                                    match password {
                                        Some(value) => {
                                            if self.profile.preferences.save_server_passwords
                                                || self.has_saved_password(&address)
                                            {
                                                if self.set_saved_password(&address, value) {
                                                    self.inform(
                                                        crate::i18n::tr(
                                                            "服务器密码已更新，并已同步保存到本机",
                                                        )
                                                        .into(),
                                                    );
                                                }
                                            } else {
                                                self.inform(
                                                    crate::i18n::tr("服务器密码已更新").into(),
                                                );
                                            }
                                        }
                                        None => {
                                            if self.has_saved_password(&address) {
                                                if self.remove_saved_password(&address) {
                                                    self.inform(
                                                        crate::i18n::tr("服务器密码已移除，并已清除本机保存的密码")
                                                            .into(),
                                                    );
                                                }
                                            } else {
                                                self.inform(
                                                    crate::i18n::tr("服务器密码已移除").into(),
                                                );
                                            }
                                        }
                                    }
                                } else {
                                    self.inform(crate::i18n::tr("服务器密码已更新").into());
                                }
                                return;
                            }
                            FollowUp::Done(message) => {
                                self.inform(message.into());
                                return;
                            }
                            FollowUp::Generic => return,
                            FollowUp::Quiet | FollowUp::OpenText | FollowUp::VoiceChange(_) => {
                                return;
                            }
                        }
                        self.inform(
                            match action {
                                FollowUp::SaveChannel => crate::i18n::tr("频道已保存"),
                                FollowUp::DeleteChannel => crate::i18n::tr("频道已删除"),
                                _ => crate::i18n::tr("成员设置已更新"),
                            }
                            .into(),
                        );
                    }
                }
            }
            ServerFrame::Bans { bans } => self.bans = bans,
            ServerFrame::VoiceRequested { member, channel } => {
                if self
                    .member(&member)
                    .is_some_and(|user| user.room == Some(channel))
                {
                    self.center.push(localized!(
                        "{} 申请发言",
                        "{} requested to speak",
                        self.member(&member).unwrap().name
                    ));
                    self.voice_requests.insert(member, channel);
                    if self.profile.preferences.notifications.voice_requests {
                        self.play_sound(Sound::VoiceRequest);
                    }
                }
            }
            ServerFrame::Presence {
                event,
                in_channel,
                member,
            } => {
                let notice_kind = if in_channel {
                    match event {
                        Presence::ChannelJoined | Presence::ServerJoined => {
                            Some(VoiceNoticeKind::JoinedChannel)
                        }
                        Presence::ChannelLeft | Presence::ServerLeft => {
                            Some(VoiceNoticeKind::LeftChannel)
                        }
                    }
                } else {
                    None
                };
                if let Some(kind) = notice_kind
                    && let Some(voice_room) = self.current_room()
                    && let Some(name) = member.filter(|n| !n.trim().is_empty())
                {
                    self.record_voice_notice(voice_room, name, kind, true);
                }
                let sound = resolve_presence_sound(
                    &self.profile.preferences.notifications,
                    event,
                    false,
                    in_channel,
                );
                self.play_sound(sound);
            }
            ServerFrame::Poked { name, text } => {
                self.center.push(localized!(
                    "{name} 戳了你一下 · {text}",
                    "{name} poked you · {text}"
                ));
                if self.pokes.len() >= 8 {
                    self.pokes.pop_front();
                }
                self.pokes.push_back((name, text));
                if self.profile.preferences.notifications.pokes {
                    self.play_sound(Sound::Poke);
                }
            }
            ServerFrame::MemberConnectionInfo { info } => {
                self.member_info
                    .insert(info.member.clone(), (*info, std::time::Instant::now()));
            }
            ServerFrame::Bot { notice } => self.handle_bot(*notice),
            ServerFrame::Challenge { .. } | ServerFrame::Disconnected { .. } => {}
        }
    }

    fn play_presence(&self, event: Presence, local: bool) {
        let sound =
            resolve_presence_sound(&self.profile.preferences.notifications, event, local, false);
        self.play_sound(sound);
    }

    pub(crate) fn should_hide_on_close(&self) -> bool {
        !self.force_quit && !self.updates.installing() && self.profile.preferences.close_to_tray
    }

    pub(crate) fn hide_to_tray(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        #[cfg(windows)]
        if !self.tray.ready() {
            return false;
        }
        if !crate::tray::hide_window(window) {
            return false;
        }
        self.hidden_to_tray = true;
        self.focused = false;
        self.audio_hover.close();
        self.audio.set_ptt(self.key(), false);
        self.audio.set_whisper(false);
        let subwindows: Vec<_> = self.subwindows.values().copied().collect();
        if !subwindows.is_empty() {
            cx.defer(move |cx| {
                for handle in subwindows {
                    let _ = handle.update(cx, |_, sub_win, _| {
                        crate::tray::hide_window(sub_win);
                    });
                }
            });
        }
        true
    }

    pub(crate) fn restore_from_tray(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.hidden_to_tray = false;
        crate::tray::show_window(window);
        window.activate_window();
        let subwindows: Vec<_> = self.subwindows.values().copied().collect();
        if !subwindows.is_empty() {
            cx.defer(move |cx| {
                for handle in subwindows {
                    let _ = handle.update(cx, |_, sub_win, _| {
                        crate::tray::show_window(sub_win);
                    });
                }
            });
        }
        cx.notify();
    }

    pub(crate) fn quit_from_tray(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.force_quit = true;
        if !self.hidden_to_tray {
            self.capture_main_window_bounds(window);
        }
        self.flush_window_bounds();
        #[cfg(windows)]
        {
            self.overlay = Default::default();
        }
        self.tray = Default::default();
        self.disconnect(window, cx);
        window.remove_window();
        cx.quit();
    }

    pub(crate) fn sound_enabled(&self, sound: Sound) -> bool {
        sound_enabled(&self.profile.preferences.notifications, sound)
    }

    pub(crate) fn play_sound(&self, sound: Sound) {
        let settings = &self.profile.preferences.notifications;
        if settings.enabled && settings.volume > 0 && !self.deafened && self.sound_enabled(sound) {
            self.audio.play_sound(sound, settings.volume);
        }
    }

    pub(crate) fn allocate_voice_notice_id(&mut self) -> u64 {
        self.next_voice_notice_id = self.next_voice_notice_id.wrapping_add(1).max(1);
        self.next_voice_notice_id
    }

    pub(crate) fn record_voice_notice(
        &mut self,
        channel: ChannelId,
        member: String,
        kind: VoiceNoticeKind,
        push_overlay: bool,
    ) {
        let id = self.allocate_voice_notice_id();
        let at = chrono::Utc::now().timestamp();
        if self.voice_notices.len() >= 600 {
            self.voice_notices.remove(0);
        }
        self.voice_notices.push(VoiceNotice {
            id,
            channel,
            member: member.clone(),
            kind,
            at,
        });
        self.save_voice_entry(
            channel,
            crate::cache::VoiceLogEntry::Notice {
                member: member.clone(),
                joined: matches!(kind, VoiceNoticeKind::JoinedChannel),
                at,
            },
        );
        #[cfg(windows)]
        if push_overlay {
            let action_text = match kind {
                VoiceNoticeKind::JoinedChannel => crate::i18n::tr("进入了频道"),
                VoiceNoticeKind::LeftChannel => crate::i18n::tr("离开了频道"),
            };
            self.overlay
                .message(crate::overlay::Kind::Notice, &member, action_text);
        }
        #[cfg(not(windows))]
        let _ = push_overlay;
        if self.private_active.is_none() && self.selected == Some(channel) {
            self.incoming_line();
        }
    }

    #[cfg(windows)]
    pub(crate) fn sharing_mode_overridden(&self) -> bool {
        self.sharing_mode_restore.is_some()
    }

    #[cfg(windows)]
    pub(crate) fn clear_sharing_mode_override(&mut self) {
        self.sharing_mode_restore = None;
    }

    #[cfg(windows)]
    pub fn start_app_sharing(&mut self, source: pigeon_audio::Application) {
        if self.sharing_block().is_some() {
            return;
        }
        let previous = self
            .sharing_mode_restore
            .map(AppSharingModeRestore::previous)
            .unwrap_or(self.profile.preferences.voice_mode);
        self.sharing_mode_restore = Some(AppSharingModeRestore::Pending {
            previous,
            started_at: std::time::Instant::now(),
        });
        if self.profile.preferences.voice_mode != pigeon_client::VoiceMode::Continuous {
            self.profile.preferences.voice_mode = pigeon_client::VoiceMode::Continuous;
            self.apply_voice_options();
        }
        self.audio.share_application(Some(source));
    }

    #[cfg(windows)]
    fn restore_mode_after_sharing(&mut self) -> bool {
        let Some(restore) = self.sharing_mode_restore.take() else {
            return false;
        };
        let previous = restore.previous();
        if self.profile.preferences.voice_mode != previous {
            self.profile.preferences.voice_mode = previous;
            self.apply_voice_options();
            return true;
        }
        false
    }

    #[cfg(windows)]
    pub(crate) fn sync_sharing_mode_override(&mut self) -> bool {
        let Some(state) = self.sharing_mode_restore else {
            return false;
        };
        match state {
            AppSharingModeRestore::Pending {
                previous,
                started_at,
            } => {
                if self.status.sharing.source.is_some() {
                    self.sharing_mode_restore = Some(AppSharingModeRestore::Active { previous });
                    false
                } else if self.status.sharing.error.is_some()
                    || started_at.elapsed() >= Duration::from_secs(5)
                {
                    self.restore_mode_after_sharing()
                } else {
                    false
                }
            }
            AppSharingModeRestore::Active { .. } => {
                if self.status.sharing.source.is_none() {
                    self.restore_mode_after_sharing()
                } else {
                    false
                }
            }
        }
    }

    #[cfg(windows)]
    pub fn stop_app_sharing(&mut self) {
        self.audio.share_application(None);
        self.status.sharing = Default::default();
        self.restore_mode_after_sharing();
    }

    fn reset_network_view(&mut self) {
        #[cfg(windows)]
        self.stop_app_sharing();
        if let Some(old_room) = self.current_room() {
            let my_name = self
                .me()
                .map(|m| m.name.clone())
                .unwrap_or_else(|| self.nickname.clone());
            if !my_name.trim().is_empty() {
                let at = chrono::Utc::now().timestamp();
                self.save_voice_entry(
                    old_room,
                    crate::cache::VoiceLogEntry::Notice {
                        member: my_name,
                        joined: false,
                        at,
                    },
                );
            }
        }
        self.updates.server_logout();
        #[cfg(windows)]
        self.overlay.stop();
        self.cache.reset_session();
        self.files = Default::default();
        self.chat_edit = None;
        self.text_ready = None;
        self.editing_post = None;
        self.text_loading = None;
        self.text_error = None;
        self.join_error = None;
        self.preferred_text_channel = None;
        self.channel_drop = None;
        self.read_pending = None;
        self.messages.clear();
        self.voice_notices.clear();
        self.voice_seen_server_ids.clear();
        self.last_text_sound_id.clear();
        self.history_more.clear();
        self.reply_to.clear();
        self.recalled_drafts.clear();
        self.highlight_message = None;
        self.bot.clear();
        self.snapshot = None;
        self.invite_batch = None;
        self.inventory = None;
        self.invite_request = None;
        self.mentions.clear();
        self.network = None;
        self.member_info.clear();
        self.letters.clear();
        self.letter_read_pending.clear();
        self.search = Default::default();
        self.voice_requests.clear();
        self.avatars = Default::default();
        self.close_server_subwindows_pending = true;
        self.audio.route(Route::default());
    }

    pub(crate) fn flush_subwindow_closes(&mut self, cx: &mut App) {
        if self.close_server_subwindows_pending {
            self.close_server_subwindows_pending = false;
            self.close_server_subwindows(cx);
        }
        let pending = std::mem::take(&mut self.pending_close_subwindows);
        for key in pending {
            self.close_subwindow(&key, cx);
        }
    }

    fn restore_rejected_invite(&mut self, window: &mut Window, cx: &mut App) {
        self.invite_focus = false;
        let value = self.invite_retry.take();
        let field = match &self.panel {
            Panel::ServerPreview(target) if target == &self.profile.address => {
                &self.fields.preview_invite
            }
            Panel::Connections | Panel::Chat
                if self
                    .join_address(cx)
                    .is_ok_and(|a| a == self.profile.address) =>
            {
                &self.fields.connect_invite
            }
            _ => return,
        };
        if let Some(value) = value {
            set(field, &value, window, cx);
        }
        field.read(cx).focus_handle(cx).focus(window, cx);
    }
    pub fn connect_fields(&mut self, window: &mut Window, cx: &mut App) {
        if self.is_attempting_connection() || self.snapshot.is_some() || self.backup_busy {
            return;
        }
        self.connect_error = None;
        let address = match self.join_address(cx) {
            Ok(address) => address,
            Err(message) => {
                let field = if normalize_address(&self.fields.address.read(cx).value()).is_ok() {
                    self.join_advanced = true;
                    &self.fields.port
                } else {
                    &self.fields.address
                };
                field.read(cx).focus_handle(cx).focus(window, cx);
                self.connect_error = Some(message.into());
                return;
            }
        };
        let name = self.fields.name.read(cx).value().to_string();
        if name.trim().is_empty() {
            self.fields.name.read(cx).focus_handle(cx).focus(window, cx);
            self.connect_error = Some(crate::i18n::tr("填写你的昵称").into());
            return;
        }
        if name.trim().chars().count() > MAX_NAME || name.trim().chars().any(char::is_control) {
            self.connect_error = Some(crate::i18n::tr("昵称长度须为 1–32 字").into());
            self.fields.name.read(cx).focus_handle(cx).focus(window, cx);
            return;
        }
        if !self.valid_invite(false, window, cx) {
            return;
        }
        let default_channel = self
            .profile
            .bookmarks
            .iter()
            .find(|bookmark| bookmark.address == address)
            .and_then(|bookmark| bookmark.default_channel);
        let (password, used_saved) =
            self.resolve_connect_password(&address, self.entered_server_password(cx));
        if self.connect(
            &address,
            &name,
            true,
            SessionOptions {
                initial_channel: None,
                invite: Self::invite_value(&self.fields.connect_invite, cx),
                password,
            },
            used_saved,
        ) {
            self.preferred_text_channel = default_channel;
            self.set_join_address(&address, window, cx);
            self.reset_connection_fields(window, cx);
        }
    }

    pub fn connect_bookmark(&mut self, bookmark: &Bookmark, window: &mut Window, cx: &mut App) {
        self.connect_bookmark_with_password(bookmark, None, window, cx);
    }

    pub fn connect_bookmark_with_password(
        &mut self,
        bookmark: &Bookmark,
        explicit_password: Option<String>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.snapshot.is_some() || self.backup_busy {
            return;
        }
        if self.is_attempting_connection() && self.profile.address == bookmark.address {
            return;
        }
        self.connect_error = None;
        if matches!(&self.panel, Panel::ServerPreview(a) if a==&bookmark.address)
            && !self.valid_invite(true, window, cx)
        {
            return;
        }
        let default_name = self.fields.name.read(cx).value();
        let name = bookmark.nickname.as_deref().unwrap_or(&default_name);
        let same_address = self
            .join_address(cx)
            .is_ok_and(|address| address == bookmark.address);
        let typed_password = explicit_password.or_else(|| {
            same_address
                .then(|| self.entered_server_password(cx))
                .flatten()
        });
        let (password, used_saved) =
            self.resolve_connect_password(&bookmark.address, typed_password);
        if !same_address {
            self.clear_join_secrets(window, cx);
            self.set_join_address(&bookmark.address, window, cx);
            self.join_advanced = false;
        }
        if name.trim().is_empty() {
            self.abort_pending_link();
            self.open_connections();
            self.inform(crate::i18n::tr("填写昵称后即可连接这条书签").into());
        } else if self.connect(
            &bookmark.address,
            name,
            false,
            SessionOptions {
                initial_channel: None,
                invite: if matches!(&self.panel, Panel::ServerPreview(addr) if addr == &bookmark.address) {
                    Self::invite_value(&self.fields.preview_invite, cx)
                } else if same_address {
                    Self::invite_value(&self.fields.connect_invite, cx)
                } else {
                    None
                },
                password,
            },
            used_saved,
        ) {
            self.preferred_text_channel = bookmark.default_channel;
            self.bookmark_nickname = bookmark.nickname.is_some();
            self.panel = Panel::ServerPreview(bookmark.address.clone());
            self.reset_connection_fields(window, cx);
        }
    }

    pub fn switch_to_bookmark(&mut self, bookmark: &Bookmark, window: &mut Window, cx: &mut App) {
        self.switch_to_bookmark_with_password(bookmark, None, window, cx);
    }

    pub fn switch_to_bookmark_with_password(
        &mut self,
        bookmark: &Bookmark,
        explicit_password: Option<String>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.backup_busy {
            return;
        }
        if self.snapshot.is_some() || self.has_link() {
            let invite =
                matches!(&self.panel,Panel::ServerPreview(addr) if addr==&bookmark.address)
                    .then(|| Self::invite_value(&self.fields.preview_invite, cx))
                    .flatten();
            self.disconnect(window, cx);
            if let Some(value) = invite {
                self.panel = Panel::ServerPreview(bookmark.address.clone());
                set(&self.fields.preview_invite, &value, window, cx);
            }
        }
        self.connect_bookmark_with_password(bookmark, explicit_password, window, cx);
    }

    pub fn open_server_preview(&mut self, bookmark: &Bookmark, window: &mut Window, cx: &mut App) {
        let changed =
            !matches!(&self.panel, Panel::ServerPreview(addr) if addr == &bookmark.address);
        if changed {
            self.clear_preview_secrets(window, cx);
        }
        self.audio.monitor_input(false);
        self.settings.close_form();
        self.recording = false;
        self.confirm = None;
        self.panel = Panel::ServerPreview(bookmark.address.clone());
        self.refresh_audio();
    }

    pub fn connect_or_enter_bookmark(
        &mut self,
        bookmark: &Bookmark,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.connect_or_enter_bookmark_with_password(bookmark, None, window, cx);
    }

    pub fn connect_or_enter_bookmark_with_password(
        &mut self,
        bookmark: &Bookmark,
        explicit_password: Option<String>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.snapshot.is_some() && self.profile.address == bookmark.address {
            self.open_community();
        } else if self.snapshot.is_some() {
            self.switch_to_bookmark_with_password(bookmark, explicit_password, window, cx);
        } else {
            self.connect_bookmark_with_password(bookmark, explicit_password, window, cx);
        }
    }

    pub(crate) fn abort_pending_link(&mut self) {
        if self.snapshot.is_none() && self.link.is_some() {
            self.link = None;
            self.dial = SessionOptions::default();
            self.dial_used_saved_password = false;
            self.connection = Connection::Idle;
            self.reset_network_view();
        }
    }

    pub fn is_attempting_connection(&self) -> bool {
        self.link.is_some() && self.snapshot.is_none()
    }

    pub fn saved_password(&self, address: &str) -> Option<&str> {
        let key = normalize_address(address).ok()?;
        self.server_passwords.get(&key).map(String::as_str)
    }

    pub fn has_saved_password(&self, address: &str) -> bool {
        self.saved_password(address).is_some()
    }

    pub fn can_remember_current_password(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|state| state.password_required)
            && self.dial.password.is_some()
            && !self.has_saved_password(&self.profile.address)
    }

    pub fn remember_current_server_password(&mut self) {
        if let Some(password) = self.dial.password.clone() {
            let address = self.profile.address.clone();
            if self.set_saved_password(&address, password) {
                self.inform(crate::i18n::tr("已加密保存当前服务器密码").into());
            }
        }
    }

    pub fn set_saved_password(&mut self, address: &str, password: String) -> bool {
        let Ok(key) = normalize_address(address) else {
            return false;
        };
        let previous = self.server_passwords.insert(key.clone(), password);
        if self.persist_passwords() {
            true
        } else {
            match previous {
                Some(old) => {
                    self.server_passwords.insert(key, old);
                }
                None => {
                    self.server_passwords.remove(&key);
                }
            }
            false
        }
    }

    pub fn remove_saved_password(&mut self, address: &str) -> bool {
        let key = normalize_address(address).unwrap_or_else(|_| address.to_owned());
        let Some(previous) = self.server_passwords.remove(&key) else {
            return true;
        };
        if self.persist_passwords() {
            true
        } else {
            self.server_passwords.insert(key, previous);
            false
        }
    }

    pub fn clear_all_saved_passwords(&mut self) -> bool {
        if self.server_passwords.is_empty() {
            return true;
        }
        let backup = std::mem::take(&mut self.server_passwords);
        if self.persist_passwords() {
            true
        } else {
            self.server_passwords = backup;
            false
        }
    }

    pub fn set_save_server_passwords(&mut self, enabled: bool) {
        self.profile.preferences.save_server_passwords = enabled;
        self.persist();
    }

    fn resolve_connect_password(
        &self,
        address: &str,
        typed: Option<String>,
    ) -> (Option<String>, bool) {
        match typed {
            Some(password) => (Some(password), false),
            None => match self.saved_password(address) {
                Some(password) => (Some(password.to_owned()), true),
                None => (None, false),
            },
        }
    }

    pub(crate) fn entered_preview_password(&self, cx: &App) -> Option<String> {
        let value = self.fields.preview_password.read(cx).value();
        (!value.is_empty()).then(|| value.to_string())
    }

    pub(crate) fn active_nickname(&self) -> &str {
        &self.nickname
    }

    fn invite_value(input: &Entity<InputState>, cx: &App) -> Option<String> {
        let code = input.read(cx).value().trim().to_owned();
        (!code.is_empty()).then_some(code)
    }

    fn reset_connection_fields(&mut self, window: &mut Window, cx: &mut App) {
        self.join_advanced = false;
        self.clear_join_secrets(window, cx);
        self.clear_preview_secrets(window, cx);
        self.set_compose("", window, cx);
        set(&self.fields.filter, "", window, cx);
        self.filter.clear();
    }

    fn entered_server_password(&self, cx: &App) -> Option<String> {
        let value = self.fields.connect_password.read(cx).value();
        (!value.is_empty()).then(|| value.to_string())
    }

    fn connect(
        &mut self,
        address: &str,
        name: &str,
        remember_name: bool,
        options: SessionOptions,
        used_saved_password: bool,
    ) -> bool {
        if self.backup_busy || self.snapshot.is_some() {
            return false;
        }
        let name = name.trim();
        if !(1..=MAX_NAME).contains(&name.chars().count()) || name.chars().any(char::is_control) {
            self.inform(crate::i18n::tr("昵称长度须为 1–32 字").into());
            return false;
        }
        if options
            .invite
            .as_ref()
            .is_some_and(|c| c.len() != 16 || !c.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            self.inform(crate::i18n::tr("邀请码须为 16 位大小写字母和数字").into());
            return false;
        }
        let address = match normalize_address(address) {
            Ok(address) => address,
            Err(error) => {
                self.inform(error.to_string());
                return false;
            }
        };
        if self.link.is_some() {
            self.abort_pending_link();
        }
        self.audio.monitor_input(false);
        self.settings.close_form();
        self.confirm = None;
        self.profile.address = address;
        self.dial = options;
        self.dial_used_saved_password = used_saved_password;
        self.nickname = name.into();
        self.bookmark_nickname = false;
        if remember_name {
            self.profile.name = name.into();
        }
        self.notice = None;
        self.persist();
        self.reset_network_view();
        self.private.clear();
        self.private_delivered.clear();
        self.private_offline.clear();
        self.letter_read_pending.clear();
        self.messages.clear();
        self.history_more.clear();
        self.read_announcement.clear();
        self.pending.clear();
        self.pokes.clear();
        self.actions.clear();
        self.drafts.clear();
        self.mentions.clear();
        self.collapsed.clear();
        self.bans.clear();
        self.private_active = None;
        self.reply_to.clear();
        self.recalled_drafts.clear();
        self.highlight_message = None;
        self.selected = None;
        self.panel = Panel::Chat;
        self.begin();
        true
    }

    fn begin(&mut self) {
        self.connection = Connection::Connecting;
        let mut link = Link::start(
            &self.runtime,
            self.profile.address.clone(),
            self.nickname.clone(),
            self.identity.clone(),
            self.profile.pins.get(&self.profile.address).cloned(),
            self.profile.preferences.auto_reconnect,
            self.dial.clone(),
        );
        self.audio
            .attach(link.take_incoming_audio().expect("new voice receiver"));
        self.link = Some(link);
    }

    pub fn trust(&mut self, pin: String) {
        if self.link.is_none() && !self.backup_busy {
            let addr = self.profile.address.clone();
            let previous = self.profile.pins.insert(addr.clone(), pin);
            if self.persist() {
                self.notice = None;
                self.begin();
            } else if let Some(previous) = previous {
                self.profile.pins.insert(addr, previous);
            } else {
                self.profile.pins.remove(&addr);
            }
        }
    }

    pub fn disconnect(&mut self, window: &mut Window, cx: &mut App) {
        if self.snapshot.is_some() {
            self.play_presence(Presence::ServerLeft, true);
        }
        self.link = None;
        self.dial = SessionOptions::default();
        self.dial_used_saved_password = false;
        self.clear_join_secrets(window, cx);
        self.clear_preview_secrets(window, cx);
        set(&self.fields.new_server_password, "", window, cx);
        set(&self.fields.channel_password, "", window, cx);
        set(&self.fields.unlock, "", window, cx);
        set(&self.fields.search, "", window, cx);
        self.connection = Connection::Idle;
        self.open_connections();
        self.notice = None;
        self.reset_network_view();
        self.flush_subwindow_closes(cx);
        self.set_compose("", window, cx);
    }

    fn save_profile_to_disk(&mut self) -> anyhow::Result<()> {
        #[cfg(windows)]
        let temporary = self.sharing_mode_restore.map(|restore| {
            std::mem::replace(&mut self.profile.preferences.voice_mode, restore.previous())
        });
        let result = self.store.save(&self.profile);
        #[cfg(windows)]
        if let Some(active_mode) = temporary {
            self.profile.preferences.voice_mode = active_mode;
        }
        result
    }

    pub fn persist(&mut self) -> bool {
        self.window_bounds_dirty = None;
        match self.save_profile_to_disk() {
            Ok(()) => true,
            Err(error) => {
                self.inform(localized!(
                    "无法保存本地设置：{error}",
                    "Cannot save local settings · {error}"
                ));
                false
            }
        }
    }

    pub(crate) fn capture_main_window_bounds(&mut self, window: &Window) -> bool {
        let Some(state) = read_window_state(window, main_min_size()) else {
            return false;
        };
        if state == self.profile.preferences.window {
            return false;
        }
        self.profile.preferences.window = state;
        self.window_bounds_dirty = Some(std::time::Instant::now());
        true
    }

    pub(crate) fn capture_subwindow_bounds(
        &mut self,
        slot: &str,
        default_size: Size<Pixels>,
        min_size: Size<Pixels>,
        window: &Window,
    ) -> bool {
        let Some(state) = read_window_state(window, min_size) else {
            return false;
        };
        let default_state = WindowState {
            width: f32::from(default_size.width).round() as u16,
            height: f32::from(default_size.height).round() as u16,
            maximized: false,
        };
        if state == default_state {
            if self
                .profile
                .preferences
                .subwindow_sizes
                .remove(slot)
                .is_some()
            {
                self.window_bounds_dirty = Some(std::time::Instant::now());
                return true;
            }
            return false;
        }
        if self.profile.preferences.subwindow_sizes.get(slot).copied() == Some(state) {
            return false;
        }
        self.profile
            .preferences
            .subwindow_sizes
            .insert(slot.to_owned(), state);
        self.window_bounds_dirty = Some(std::time::Instant::now());
        true
    }

    pub(crate) fn subwindow_bounds(
        &self,
        slot: &str,
        default_size: Size<Pixels>,
        min_size: Size<Pixels>,
        cx: &App,
    ) -> WindowBounds {
        let state = self
            .profile
            .preferences
            .subwindow_sizes
            .get(slot)
            .copied()
            .unwrap_or(WindowState {
                width: f32::from(default_size.width).round() as u16,
                height: f32::from(default_size.height).round() as u16,
                maximized: false,
            });
        restore_window_bounds(state, min_size, cx)
    }

    pub(crate) fn flush_window_bounds(&mut self) {
        if self.window_bounds_dirty.take().is_some() {
            let _ = self.save_profile_to_disk();
        }
    }

    pub(crate) fn reset_window_sizes(&mut self, window: &mut Window) {
        let default = WindowState::default();
        self.profile.preferences.window = default;
        self.profile.preferences.subwindow_sizes.clear();
        if window.is_maximized() {
            window.zoom_window();
        }
        window.resize(size(
            px(f32::from(default.width)),
            px(f32::from(default.height)),
        ));
        self.persist();
    }

    pub fn persist_passwords(&mut self) -> bool {
        match self.store.save_server_passwords(&self.server_passwords) {
            Ok(()) => true,
            Err(error) => {
                self.inform(localized!(
                    "无法保存服务器密码：{error}",
                    "Cannot save server password · {error}"
                ));
                false
            }
        }
    }

    pub fn bookmark(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(state) = &self.snapshot {
            let address = self.profile.address.clone();
            if let Some(existing) = self
                .profile
                .bookmarks
                .iter()
                .find(|bookmark| bookmark.address == address)
                .cloned()
            {
                self.open_settings(SettingsPage::Connections);
                self.settings.edit(&existing, window, cx);
            } else {
                let backup = self.profile.bookmarks.clone();
                self.profile.bookmarks.push(Bookmark {
                    address,
                    name: state.server.clone(),
                    nickname: (self.nickname != self.profile.name).then(|| self.nickname.clone()),
                    default_channel: None,
                });
                if self.persist() {
                    self.inform(crate::i18n::tr("服务器已加入书签").into());
                } else {
                    self.profile.bookmarks = backup;
                }
            };
        }
    }

    pub fn bookmark_default_channel(&mut self, channel: ChannelId) {
        if !self
            .channel(channel)
            .is_some_and(|room| room.can_join && !room.channel.text_only)
        {
            return;
        }
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let previous = self.profile.bookmarks.clone();
        let address = self.profile.address.clone();
        if let Some(bookmark) = self
            .profile
            .bookmarks
            .iter_mut()
            .find(|bookmark| bookmark.address == address)
        {
            bookmark.default_channel = Some(channel);
        } else {
            self.profile.bookmarks.push(Bookmark {
                address,
                name: snapshot.server.clone(),
                nickname: (self.nickname != self.profile.name).then(|| self.nickname.clone()),
                default_channel: Some(channel),
            });
        }
        if self.persist() {
            self.inform(crate::i18n::tr("已保存为书签的默认频道").into());
        } else {
            self.profile.bookmarks = previous;
        }
    }

    pub fn open_connections(&mut self) {
        self.audio.monitor_input(false);
        self.settings.close_form();
        self.recording = false;
        self.panel = Panel::Connections;
        self.confirm = None;
        self.refresh_audio();
    }

    pub fn open_community(&mut self) {
        if self.snapshot.is_some() {
            self.audio.monitor_input(false);
            self.settings.close_form();
            self.recording = false;
            self.confirm = None;
            self.panel = Panel::Chat;
            self.clear_active_unread();
            self.refresh_audio();
        }
    }

    pub fn open_settings(&mut self, page: SettingsPage) {
        if self.panel != Panel::Settings {
            self.settings_return = self.panel.clone();
        }
        self.audio_hover.close();
        self.recording = false;
        self.refresh_audio();
        self.audio.monitor_input(page == SettingsPage::Input);
        if page != SettingsPage::Connections {
            self.settings.choosing_bookmark_channel = false;
        }
        self.panel = Panel::Settings;
        self.settings_page = page;
        if page == SettingsPage::Bots && self.snapshot.is_some() {
            self.refresh_bot();
        }
        self.confirm = None;
    }

    pub fn leave_settings(&mut self) {
        self.audio.monitor_input(false);
        self.recording = false;
        self.settings.close_form();
        self.panel = std::mem::take(&mut self.settings_return);
        self.clear_active_unread();
        self.confirm = None;
        self.refresh_audio();
    }

    pub fn jump_to_bottom(&mut self) {
        self.new_below = 0;
        self.scrolling.scroll_to_bottom(&self.scroll, false);
    }

    fn note_post_change(&mut self, message: &pigeon_protocol::Message) {
        if self.focused
            && !self.hidden_to_tray
            && self.profile.preferences.page_animations
            && self.panel == Panel::Chat
            && self.private_active.is_none()
            && self.selected == Some(message.channel)
        {
            self.motion.posts.changed(message.client_id);
        }
    }

    pub fn smooth_jump_to_bottom(&mut self) {
        self.new_below = 0;
        self.scrolling.scroll_to_bottom(
            &self.scroll,
            self.profile.preferences.page_animations && !self.hidden_to_tray,
        );
    }

    pub(crate) fn receive_post(&mut self, id: Uuid, confirmed: bool) {
        // An optimistic row already entered on send. Its receipt may change
        // height, but must never count as new or pull a reader back down.
        if confirmed {
            self.follow_reflow();
            return;
        }
        if self.focused && self.panel == Panel::Chat && self.scrolling.at_bottom(&self.scroll) {
            self.motion
                .note_live_message(id, self.profile.preferences.page_animations);
        }
        self.incoming_line();
    }

    // Automatic updates may arrive while the window is in the background.
    // A direct send or click, however, can precede the focus polling tick.
    fn follow_tail(&mut self) {
        if self.focused {
            self.smooth_jump_to_bottom();
        } else {
            self.jump_to_bottom();
        }
    }

    pub(crate) fn follow_reflow(&mut self) {
        if self.scrolling.at_bottom(&self.scroll) {
            self.follow_tail();
        }
    }

    pub(crate) fn incoming_line(&mut self) {
        if self.scrolling.at_bottom(&self.scroll) {
            self.follow_tail();
        } else {
            self.new_below += 1;
        }
    }

    fn clear_active_unread(&mut self) {
        if self.panel == Panel::Chat
            && self.snapshot.is_some()
            && let Some(peer) = self.private_active.clone()
        {
            if let Some(chat) = self.private.get_mut(&peer) {
                chat.unread = 0;
            }
            self.mark_direct_letters_read(&peer);
            self.jump_to_bottom();
        }
    }

    pub fn locate_channel(&mut self, window: &mut Window, cx: &mut App) {
        if let Some(current) = self.current_room() {
            set(&self.fields.filter, "", window, cx);
            self.filter.clear();
            let mut ancestor = Some(current);
            while let Some(id) = ancestor {
                self.collapsed.remove(&id);
                ancestor = self.channel(id).and_then(|room| room.channel.parent);
            }
            self.leave_settings();
            self.select_channel(current, window, cx);
        }
    }

    pub fn set_auto_reconnect(&mut self, enabled: bool) {
        self.profile.preferences.auto_reconnect = enabled;
        if let Some(link) = &self.link {
            link.set_auto_reconnect(enabled);
        }
        if !enabled && matches!(self.connection, Connection::Retry(_)) {
            self.link = None;
            self.event(LinkEvent::Closed(crate::i18n::tr("自动重连已关闭").into()));
        }
        self.persist();
    }

    pub fn apply_voice_options(&self) {
        self.audio
            .configure(voice_options(&self.profile.preferences));
    }

    pub fn current_room(&self) -> Option<ChannelId> {
        self.snapshot.as_ref().and_then(|state| state.room)
    }

    pub fn voice_change_pending(&self) -> bool {
        self.actions
            .values()
            .any(|a| matches!(a, FollowUp::VoiceChange(_) | FollowUp::Unlock(_)))
    }

    pub fn leave_voice(&mut self) {
        if self.current_room().is_some() && !self.voice_change_pending() {
            self.request(Command::LeaveVoice, Some(FollowUp::VoiceChange(None)));
        }
    }

    pub fn would_delete_last_text_channel(&self, channel: ChannelId) -> bool {
        let Some(state) = &self.snapshot else {
            return false;
        };
        let total_text = state
            .channels
            .iter()
            .filter(|v| v.channel.text_only)
            .count();
        let branch = self.channel_branch(Some(channel));
        let deleting_text = branch
            .iter()
            .filter(|id| self.channel(**id).is_some_and(|v| v.channel.text_only))
            .count();
        deleting_text > 0 && deleting_text >= total_text
    }

    pub fn channel(&self, id: ChannelId) -> Option<&ChannelView> {
        self.snapshot
            .as_ref()?
            .channels
            .iter()
            .find(|item| item.channel.id == id)
    }

    pub fn me(&self) -> Option<&Member> {
        let state = self.snapshot.as_ref()?;
        state.members.iter().find(|member| state.me == member.id)
    }

    pub fn member(&self, id: &str) -> Option<&Member> {
        self.snapshot
            .as_ref()?
            .members
            .iter()
            .find(|member| member.id == id)
    }

    pub fn admin(&self) -> bool {
        self.me().is_some_and(|member| member.role >= Role::Admin)
    }

    /// Identity fingerprints are strictly visible only to Admins and Owners,
    /// and Admins must never see an Owner's fingerprint.
    pub fn can_view_fingerprint(&self, target: &Member) -> bool {
        self.me()
            .is_some_and(|me| pigeon_protocol::can_view_fingerprint(me.role, target.role))
    }

    pub fn can_view_fingerprint_id(&self, id: &str) -> bool {
        let Some(me) = self.me() else {
            return false;
        };
        match me.role {
            Role::Owner => true,
            Role::Admin => self.member(id).is_some_and(|m| m.role != Role::Owner),
            Role::Guest | Role::Member => false,
        }
    }

    pub fn request_member_info(&mut self, member: MemberId) {
        if self.link.is_some() && self.member(&member).is_some() {
            self.request(
                Command::GetMemberConnectionInfo { member },
                Some(FollowUp::Silent),
            );
        }
    }

    pub fn channel_management_supported(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|state| state.management)
    }

    pub fn can_offline_direct(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|s| s.chat.mail)
            && self.tools().is_some_and(|t| t.mail_days > 0)
            && self.me().is_some_and(|m| m.role >= Role::Member)
    }

    pub fn can_message_peer(&self, peer: &str) -> bool {
        if self.member(peer).is_some() {
            self.snapshot.as_ref().is_some_and(|s| s.chat.direct) || self.can_offline_direct()
        } else {
            self.can_offline_direct()
        }
    }

    pub fn can_reach_offline(&self, id: &str) -> bool {
        self.tools()
            .is_some_and(|t| t.offline.iter().any(|u| u.id == id))
            || self.private.contains_key(id)
            || self.letters.iter().any(|l| l.sender == id)
    }

    pub fn peer_display_name(&self, id: &str) -> String {
        self.member(id)
            .map(|member| member.name.clone())
            .or_else(|| {
                self.tools()
                    .and_then(|t| t.offline.iter().find(|u| u.id == id))
                    .map(|u| u.name.clone())
            })
            .or_else(|| {
                self.letters
                    .iter()
                    .find(|l| l.sender == id)
                    .map(|l| l.name.clone())
            })
            .or_else(|| {
                self.private
                    .get(id)
                    .map(|c| c.name.clone())
                    .filter(|n| !n.is_empty())
            })
            .or_else(|| {
                self.contact(id)
                    .map(|c| c.name.clone())
                    .filter(|n| !n.is_empty())
            })
            .unwrap_or_else(|| {
                if self.can_view_fingerprint_id(id) {
                    id.get(..6).unwrap_or(id).to_owned()
                } else {
                    crate::i18n::tr("未知成员").to_owned()
                }
            })
    }

    pub fn direct_unread_for(&self, peer: &str) -> usize {
        self.private.get(peer).map_or(0, |c| c.unread)
            + self
                .letters
                .iter()
                .filter(|l| l.sender == peer && !l.read)
                .count()
    }

    pub fn total_direct_unread(&self) -> usize {
        let live: usize = self.private.values().map(|c| c.unread).sum();
        let offline = self.letters.iter().filter(|l| !l.read).count();
        live + offline
    }

    pub fn sync_letter_threads(&mut self) {
        let entries: Vec<(MemberId, String)> = self
            .letters
            .iter()
            .map(|l| (l.sender.clone(), l.name.clone()))
            .collect();
        for (sender, name) in entries {
            let chat = self.private.entry(sender).or_insert_with(|| PrivateChat {
                name: name.clone(),
                messages: Vec::new(),
                unread: 0,
            });
            if chat.name.is_empty() && !name.is_empty() {
                chat.name = name;
            }
        }
    }

    pub fn mark_direct_letters_read(&mut self, peer: &str) {
        let ids: Vec<i64> = self
            .letters
            .iter()
            .filter(|l| l.sender == peer && !l.read && !self.letter_read_pending.contains(&l.id))
            .map(|l| l.id)
            .collect();
        for id in ids {
            if let Some(letter) = self.letters.iter_mut().find(|l| l.id == id) {
                letter.read = true;
            }
            self.letter_read_pending.insert(id);
            self.request(Command::ReadMail { id }, Some(FollowUp::Quiet));
        }
    }

    pub fn delete_offline_letter(&mut self, id: i64) {
        self.request(Command::DeleteMail { id }, Some(FollowUp::Quiet));
    }

    pub fn wants_targets(&self) -> bool {
        self.actions
            .values()
            .any(|action| matches!(action, FollowUp::Targets))
    }

    pub fn request(&mut self, command: Command, follow: Option<FollowUp>) {
        self.queue_request(command, follow);
    }

    pub(crate) fn queue_request(
        &mut self,
        command: Command,
        follow: Option<FollowUp>,
    ) -> Option<Uuid> {
        let id = Uuid::new_v4();
        if self
            .link
            .as_ref()
            .is_some_and(|link| link.request(id, command))
        {
            if let Some(follow) = follow {
                let is_search = matches!(follow, FollowUp::Search);
                self.actions.insert(id, follow);
                if is_search {
                    self.search.busy = true;
                }
            }
            Some(id)
        } else {
            if follow.is_some() && !matches!(follow, Some(FollowUp::OpenText)) {
                self.inform(crate::i18n::tr("当前无法发送请求").into());
            }
            None
        }
    }

    pub fn join(&mut self, id: ChannelId, _window: &mut Window, cx: &mut Context<Self>) {
        if self.channel(id).is_some_and(|v| v.channel.text_only) {
            return;
        }
        if self
            .snapshot
            .as_ref()
            .is_some_and(|s| !s.access.voice_enabled)
        {
            self.inform(crate::i18n::tr("语音服务已关闭").into());
            return;
        }
        if self.current_room() == Some(id) || self.voice_change_pending() {
            return;
        }
        if !self.channel(id).is_some_and(|v| v.can_join) {
            self.inform(crate::i18n::tr("没有进入此频道的权限").into());
            return;
        }
        self.notice = None;
        self.join_error = None;
        if self.locked(id) {
            self.open_unlock_window(id, cx);
        } else if self
            .queue_request(
                Command::Join { channel: id },
                Some(FollowUp::VoiceChange(Some(id))),
            )
            .is_none()
        {
            self.join_error = Some((id, crate::i18n::tr("当前无法发送请求").into()));
        }
    }

    pub(crate) fn unlock_channel_value(&mut self, id: ChannelId, password: String) -> bool {
        if password.trim().is_empty() {
            self.form_error(crate::i18n::tr("请填写频道密码").into());
            return false;
        }
        self.notice = None;
        self.request(
            Command::JoinLocked {
                channel: id,
                password,
            },
            Some(FollowUp::Unlock(id)),
        );
        true
    }

    pub(crate) fn earlier_cursor(&self) -> Option<(ChannelId, i64)> {
        if self.panel != Panel::Chat
            || self.hidden_to_tray
            || self.cache.reading_page()
            || self.text_loading.is_some()
        {
            return None;
        }
        let room = self.text_room()?;
        if self.text_ready != Some(room) || !self.history_more.get(&room).copied().unwrap_or(false)
        {
            return None;
        }
        Some((room, *self.messages.get(&room)?.keys().next()?))
    }
    pub(crate) fn fetch_earlier(&mut self, cursor: (ChannelId, i64), near: bool) {
        if self.earlier_cursor() != Some(cursor) {
            return;
        }
        // Only retry a failed or unchanged page after another approach to the top.
        if !near {
            self.cache.approached = None;
            return;
        }
        if self.cache.approached == Some(cursor) || self.scrolling.following() {
            return;
        }
        self.cache.approached = Some(cursor);
        self.load_history(cursor.0, Some(cursor.1));
    }

    pub fn select_channel(&mut self, id: ChannelId, window: &mut Window, cx: &mut App) {
        let same_chat =
            self.panel == Panel::Chat && self.private_active.is_none() && self.selected == Some(id);
        let previous = self.chat_key();
        let old = self.text_room();
        self.join_error = None;
        self.private_active = None;
        self.selected = Some(id);
        if old != self.text_room() || (self.text_ready.is_none() && self.text_loading.is_none()) {
            self.change_text(old);
        }
        self.panel = Panel::Chat;
        self.switch_draft(previous, window, cx);
        if same_chat {
            self.smooth_jump_to_bottom();
        } else {
            self.jump_to_bottom();
        }
    }

    pub fn show_member(&mut self, member: String, cx: &mut Context<Self>) {
        self.confirm = None;
        self.open_member_window(member, cx);
    }

    pub fn edit_profile(
        &mut self,
        field: ProfileField,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_profile_window(field, cx);
    }

    pub(crate) fn save_profile_value(&mut self, field: ProfileField, raw: String) {
        if !self.can_edit_profile(field) {
            return;
        }
        let text = raw.trim().to_owned();
        let command = match field {
            ProfileField::Nickname if (1..=MAX_NAME).contains(&text.chars().count()) => {
                Command::Rename { name: text }
            }
            ProfileField::Description if text.chars().count() <= MAX_DESCRIPTION => {
                Command::SetDescription { description: text }
            }
            ProfileField::Away if text.chars().count() <= MAX_AWAY => Command::SetAway {
                message: Some(text),
            },
            ProfileField::Nickname => {
                self.form_error(crate::i18n::tr("昵称长度须为 1–32 字").into());
                return;
            }
            ProfileField::Description => {
                self.form_error(localized!(
                    "简介最多 {MAX_DESCRIPTION} 字",
                    "Bio limit · {MAX_DESCRIPTION} characters"
                ));
                return;
            }
            ProfileField::Away => {
                self.form_error(localized!(
                    "离开留言最多 {MAX_AWAY} 字",
                    "Away message limit · {MAX_AWAY} characters"
                ));
                return;
            }
        };
        self.request(command, Some(FollowUp::SaveProfile));
    }

    pub fn member_tools(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|state| state.member_tools)
    }

    pub(crate) fn can_edit_profile(&self, field: ProfileField) -> bool {
        match field {
            ProfileField::Away => self.activity_supported(),
            _ => self.member_tools(),
        }
    }

    pub fn activity_supported(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|state| state.activity)
    }

    pub fn open_poke(&mut self, member: MemberId, _window: &mut Window, cx: &mut Context<Self>) {
        self.open_poke_window(member, cx);
    }

    pub(crate) fn send_poke_value(&mut self, member: &str, raw: String) {
        if !self.activity_supported() || self.member(member).is_none() {
            self.inform(crate::i18n::tr("对方当前不可达").into());
            return;
        }
        let text = raw.trim().to_owned();
        if text.chars().count() > MAX_POKE {
            self.form_error(localized!(
                "戳一戳留言最多 {MAX_POKE} 字",
                "Poke limit · {MAX_POKE} characters"
            ));
            return;
        }
        self.request(
            Command::Poke {
                member: member.into(),
                text,
            },
            Some(FollowUp::Poked),
        );
    }

    pub fn can_manage(&self, member: &Member) -> bool {
        self.me()
            .is_some_and(|me| me.role >= Role::Admin && me.role > member.role)
    }

    pub fn offline_member(&self, id: &str) -> Option<&pigeon_protocol::OfflineMember> {
        self.tools()
            .and_then(|tools| tools.offline.iter().find(|m| m.id == id))
    }

    pub fn can_manage_offline(&self, member: &pigeon_protocol::OfflineMember) -> bool {
        self.me()
            .is_some_and(|me| me.id != member.id && me.role >= Role::Admin && me.role > member.role)
    }

    pub fn open_moderation(
        &mut self,
        member: MemberId,
        ban: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_moderation_window(member, ban, cx);
    }

    pub fn contacts(&self) -> Option<&BTreeMap<MemberId, pigeon_client::Contact>> {
        let pin = self.profile.pins.get(&self.profile.address)?;
        self.profile.contacts.get(pin)
    }

    pub fn contact(&self, id: &str) -> Option<&pigeon_client::Contact> {
        self.contacts()?.get(id)
    }

    pub fn locally_muted(&self, id: &str) -> bool {
        self.contact(id).is_some_and(|c| c.muted)
    }

    fn edit_contact(&mut self, id: &str, edit: impl FnOnce(&mut pigeon_client::Contact)) {
        let Some(pin) = self.profile.pins.get(&self.profile.address).cloned() else {
            return;
        };
        let name = self.member(id).map(|m| m.name.clone());
        let entries = self.profile.contacts.entry(pin.clone()).or_default();
        let previous = entries.get(id).cloned();
        let entry = entries.entry(id.to_owned()).or_default();
        if let Some(name) = name {
            entry.name = name;
        }
        edit(entry);
        if !entry.customized() {
            entries.remove(id);
        }
        if !self.persist() {
            let entries = self.profile.contacts.entry(pin).or_default();
            match previous {
                Some(entry) => {
                    entries.insert(id.to_owned(), entry);
                }
                None => {
                    entries.remove(id);
                }
            }
        }
        self.refresh_audio();
    }

    pub fn toggle_favorite(&mut self, id: &str) {
        self.edit_contact(id, |entry| entry.favorite = !entry.favorite);
    }

    pub fn toggle_member_mute(&mut self, member: &str) {
        self.edit_contact(member, |entry| entry.muted = !entry.muted);
    }

    pub fn set_member_volume(&mut self, member: &str, volume: u16) {
        self.edit_contact(member, |entry| {
            entry.volume = (volume != 100).then_some(volume.min(300))
        });
    }

    pub fn reset_contact_audio(&mut self, id: &str) {
        self.edit_contact(id, |entry| {
            entry.muted = false;
            entry.volume = None;
        });
    }

    pub fn channel_branch(&self, room: Option<ChannelId>) -> Vec<ChannelId> {
        let Some(state) = &self.snapshot else {
            return Vec::new();
        };
        if let Some(room) = room {
            let mut stack = vec![room];
            let mut visited = Vec::new();
            while let Some(parent) = stack.pop() {
                visited.push(parent);
                stack.extend(
                    state
                        .channels
                        .iter()
                        .filter(|view| view.channel.parent == Some(parent))
                        .map(|view| view.channel.id),
                );
            }
            visited
        } else {
            state.channels.iter().map(|view| view.channel.id).collect()
        }
    }

    pub fn expand_branch(
        &mut self,
        room: Option<ChannelId>,
        expanded: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        set(&self.fields.filter, "", window, cx);
        self.filter.clear();
        for id in self.channel_branch(room) {
            if expanded {
                self.collapsed.remove(&id);
            } else {
                self.collapsed.insert(id);
            }
        }
    }

    pub fn channel_subscribed(&self, room: ChannelId) -> bool {
        self.profile
            .pins
            .get(&self.profile.address)
            .and_then(|pin| self.profile.channel_subscriptions.get(pin))
            .is_none_or(|subscriptions| {
                subscriptions.includes(room, |id| {
                    self.channel(id).and_then(|channel| channel.channel.parent)
                })
            })
    }

    pub fn shows_channel_members(&self, room: ChannelId) -> bool {
        self.current_room() == Some(room) || self.channel_subscribed(room)
    }

    pub fn set_subscription(&mut self, room: ChannelId, branch: bool, enabled: bool) {
        let Some(pin) = self.profile.pins.get(&self.profile.address).cloned() else {
            return;
        };
        if self.channel(room).is_none() {
            return;
        }
        let mut subscriptions = self
            .profile
            .channel_subscriptions
            .get(&pin)
            .cloned()
            .unwrap_or_default();
        if branch {
            subscriptions.set_branch(
                room,
                self.channel_branch(Some(room)).into_iter().skip(1),
                enabled,
            );
        } else {
            subscriptions.channels.insert(room, enabled);
        }
        let previous = self
            .profile
            .channel_subscriptions
            .insert(pin.clone(), subscriptions);
        if !self.persist() {
            if let Some(previous) = previous {
                self.profile.channel_subscriptions.insert(pin, previous);
            } else {
                self.profile.channel_subscriptions.remove(&pin);
            }
        }
    }

    pub fn open_direct(&mut self, id: MemberId, window: &mut Window, cx: &mut App) {
        let previous = self.chat_key();
        let name = self.peer_display_name(&id);
        let chat = self.private.entry(id.clone()).or_insert(PrivateChat {
            name: name.clone(),
            messages: Vec::new(),
            unread: 0,
        });
        if chat.name.is_empty() && !name.is_empty() {
            chat.name = name;
        }
        chat.unread = 0;
        let old = self.text_room();
        self.private_active = Some(id.clone());
        self.change_text(old);
        self.mark_direct_letters_read(&id);
        self.panel = Panel::Chat;
        self.switch_draft(previous, window, cx);
        self.jump_to_bottom();
    }

    fn chat_key(&self) -> Option<String> {
        self.private_active
            .clone()
            .or_else(|| self.selected.map(|room| room.to_string()))
    }

    fn switch_draft(&mut self, previous: Option<String>, window: &mut Window, cx: &mut App) {
        self.emoji = false;
        self.files.problem = None;
        let next = self.chat_key();
        if previous == next {
            return;
        }
        self.editing_post = None;
        if let Some(previous) = previous {
            self.drafts
                .insert(previous, self.fields.compose.read(cx).value().to_string());
        }
        let value = next
            .as_ref()
            .and_then(|key| self.drafts.get(key))
            .map_or("", String::as_str);
        self.set_compose(value, window, cx);
    }

    pub fn set_compose(&self, value: &str, w: &mut Window, cx: &mut App) {
        self.fields
            .compose
            .update(cx, |input, cx| input.set_value(value.to_owned(), w, cx));
    }

    pub fn active_reply(&self) -> Option<&MessageReply> {
        self.text_room().and_then(|room| self.reply_to.get(&room))
    }

    pub fn clear_reply(&mut self) {
        if let Some(room) = self.text_room() {
            self.reply_to.remove(&room);
        }
    }

    pub fn start_reply(
        &mut self,
        channel: ChannelId,
        message: &Message,
        window: &mut Window,
        cx: &mut App,
    ) {
        if message.recalled {
            return;
        }
        if self.text_room() == Some(channel) {
            self.reply_to.insert(
                channel,
                MessageReply {
                    id: message.id,
                    sender: message.sender.clone(),
                    name: message.name.clone(),
                    excerpt: message_excerpt(&message.text, 120),
                    recalled: false,
                },
            );
        } else {
            let quote = format!(
                "> {}: {}\n",
                message.name,
                message_excerpt(&message.text, 120)
            );
            self.fields
                .compose
                .update(cx, |input, cx| input.insert(&quote, window, cx));
        }
        self.fields
            .compose
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
    }

    pub fn quote_direct_text(&mut self, name: &str, text: &str, window: &mut Window, cx: &mut App) {
        let quote = format!("> {name}: {}\n", message_excerpt(text, 120));
        self.fields
            .compose
            .update(cx, |input, cx| input.insert(&quote, window, cx));
        self.fields
            .compose
            .read(cx)
            .focus_handle(cx)
            .focus(window, cx);
    }

    pub(crate) fn edit_post(&mut self, channel: i64, id: i64, window: &mut Window, cx: &mut App) {
        if let Some(msg) = self.messages.get(&channel).and_then(|log| log.get(&id))
            && !msg.recalled
        {
            self.editing_post = Some((channel, id));
            self.fields.edit_post.update(cx, |input, cx| {
                input.set_value(msg.text.clone(), window, cx)
            });
            self.fields
                .edit_post
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
        }
    }
    pub(crate) fn change_post(&mut self, channel: i64, message_id: i64, change: MessageChange) {
        if self.text_room() == Some(channel) && self.text_ready == Some(channel) {
            self.request(
                Command::ChangeMessage {
                    channel,
                    message_id,
                    change,
                },
                Some(FollowUp::Quiet),
            );
        }
    }
    pub fn can_recall_message(&self, channel: ChannelId, message: &Message) -> bool {
        if message.recalled || self.text_room() != Some(channel) || self.text_ready != Some(channel)
        {
            return false;
        }
        let Some(me) = self.me() else {
            return false;
        };
        if message.sender == me.id {
            return true;
        }
        me.role >= Role::Admin
            && self
                .member(&message.sender)
                .is_none_or(|other| me.role > other.role)
    }

    pub fn recall_message(&mut self, channel: ChannelId, message_id: i64) {
        let Some(message) = self
            .messages
            .get(&channel)
            .and_then(|log| log.get(&message_id))
            .cloned()
        else {
            return;
        };
        if !self.can_recall_message(channel, &message) {
            return;
        }
        if self.me().is_some_and(|me| me.id == message.sender) && !message.text.is_empty() {
            if self.recalled_drafts.len() >= 32 {
                self.recalled_drafts.clear();
            }
            self.recalled_drafts
                .insert((channel, message_id), message.text);
        }
        self.request(
            Command::RecallMessage {
                channel,
                message_id,
            },
            Some(FollowUp::Quiet),
        );
    }

    pub fn reedit_recalled(
        &mut self,
        channel: ChannelId,
        message_id: i64,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(text) = self.recalled_drafts.get(&(channel, message_id)).cloned() {
            let draft = self.fields.compose.read(cx).value();
            let combined = if draft.is_empty() {
                text
            } else {
                format!("{draft}\n{text}")
            };
            self.set_compose(&combined, window, cx);
            self.fields
                .compose
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
        }
    }

    pub fn jump_to_message(&mut self, channel: ChannelId, message_id: i64, cx: &mut Context<Self>) {
        let Some(log) = self.messages.get(&channel) else {
            return;
        };
        let Some(target) = log.get(&message_id) else {
            self.inform(crate::i18n::tr("原消息不在当前已加载的记录中").into());
            return;
        };
        self.highlight_rev += 1;
        self.highlight_message = Some((channel, message_id, self.highlight_rev));
        let revision = self.highlight_rev;
        let timer = cx.background_executor().timer(Duration::from_millis(1100));
        cx.spawn(async move |weak, cx| {
            timer.await;
            let _ = weak.update(cx, |this, cx| {
                if this.highlight_rev == revision {
                    this.highlight_message = None;
                    cx.notify();
                }
            });
        })
        .detach();
        // Compute item index in message_list so ScrollHandle scrolls it into view.
        let mut prefix = 0usize;
        let is_text = self.text_room() == Some(channel);
        if is_text && self.has_older_media() {
            prefix += 1;
        }
        if is_text && self.files.chat_offset > 0 {
            prefix += 1;
        }
        let target_at = target.sent_at;
        let mut before_count = 0usize;
        for msg in log.values() {
            if msg.id == message_id {
                break;
            }
            if msg.sent_at <= target_at {
                before_count += 1;
            }
        }
        let file_before = self.chat_file_count_before(target_at);
        let index = prefix + before_count + file_before;
        self.scrolling.reveal(
            &self.scroll,
            index,
            self.profile.preferences.page_animations,
        );
    }

    pub fn send_text(&mut self, window: &mut Window, cx: &mut App) {
        if self.panel != Panel::Chat || self.snapshot.is_none() {
            return;
        }
        let text = self.fields.compose.read(cx).value().trim().to_owned();
        if self.send_channel_attachments(&text, window, cx) {
            return;
        }
        if text.is_empty() {
            return;
        }
        let policy = self.snapshot.as_ref().unwrap().chat;
        let max = policy.characters;
        if text.chars().count() > max as usize {
            self.inform(localized!(
                "消息最多 {max} 字",
                "Message limit · {max} characters"
            ));
            return;
        }
        let direct = self.private_active.clone();
        let channel = if direct.is_none() {
            self.selected
                .filter(|room| Some(*room) == self.current_room() || self.text_ready == Some(*room))
        } else {
            None
        };
        let reply = channel
            .filter(|room| self.text_ready == Some(*room))
            .and_then(|room| self.reply_to.get(&room).cloned());
        let mut offline = false;
        let command = if let Some(member) = direct.clone() {
            let peer_online = self.member(&member).is_some();
            if peer_online && policy.direct {
                Command::Whisper {
                    member,
                    text: text.clone(),
                }
            } else if self.can_offline_direct() {
                offline = true;
                Command::SendMail {
                    member,
                    text: text.clone(),
                }
            } else {
                let reason = if !peer_online {
                    if !policy.mail || self.tools().is_none_or(|t| t.mail_days == 0) {
                        crate::i18n::tr("对方离线，服务器未开启离线留言")
                    } else {
                        crate::i18n::tr("对方离线，成为服务器成员后可发送离线留言")
                    }
                } else {
                    crate::i18n::tr("服主未开启私聊消息")
                };
                self.inform(reason.into());
                return;
            }
        } else if let Some(channel) = channel {
            if self.channel(channel).is_none_or(|view| !view.can_chat) {
                return;
            }
            let members: Vec<_> = self
                .bot
                .tags
                .iter()
                .filter(|(ch, _, label)| *ch == channel && text.contains(label))
                .map(|(_, id, _)| id.clone())
                .collect();
            let reply_to = reply.as_ref().map(|r| r.id);
            if members.is_empty() {
                Command::Say {
                    channel,
                    text: text.clone(),
                    reply_to,
                }
            } else {
                Command::Mention {
                    channel,
                    text: text.clone(),
                    reply_to,
                    members,
                }
            }
        } else {
            return;
        };
        let id = Uuid::new_v4();
        if self
            .link
            .as_ref()
            .is_some_and(|link| link.request(id, command))
        {
            self.bot.tags.clear();
            if let Some(ch) = channel {
                self.reply_to.remove(&ch);
            }
            self.pending.insert(
                id,
                PendingText {
                    queued_at: std::time::Instant::now(),
                    channel,
                    direct,
                    offline,
                    text,
                    reply,
                    error: None,
                },
            );
            let anim = self.profile.preferences.page_animations;
            self.motion.note_message_sent(anim);
            self.motion.note_live_message(id, anim);
            self.notice = None;
            self.set_compose("", window, cx);
            self.smooth_jump_to_bottom();
        } else {
            self.inform(crate::i18n::tr("当前无法发送消息，请稍后重试").into());
        }
    }

    pub fn refresh_audio(&mut self) {
        let route = match (&self.snapshot, &self.link, self.me()) {
            (Some(state), Some(link), Some(me)) if state.room.is_some() => {
                let active_room = state.room.unwrap();
                Route {
                    epoch: state.epoch,
                    voice_kbps: self
                        .channel(active_room)
                        .and_then(|view| view.channel.voice_kbps),
                    can_talk: !self.mic_muted
                        && !me.server_muted
                        && !self.recording
                        && self.channel(active_room).is_some_and(|view| view.can_speak),
                    deafened: self.deafened,
                    speakers: state
                        .members
                        .iter()
                        .filter(|member| {
                            member.room == Some(active_room)
                                && member.id != state.me
                                && !member.server_muted
                                && !member.mic_muted
                                && !member.deafened
                                && !self.locally_muted(&member.id)
                        })
                        .map(|member| member.voice_id)
                        .collect(),
                    whisper_ready: me.role >= Role::Member && self.has_whisper_targets(),
                    priority: state
                        .tools
                        .iter()
                        .flat_map(|tools| tools.priority.iter().copied())
                        .collect(),
                    whisper_senders: state
                        .members
                        .iter()
                        .filter(|other| {
                            other.role >= Role::Member
                                && other.id != me.id
                                && !other.server_muted
                                && !other.mic_muted
                                && !other.deafened
                                && !self.locally_muted(&other.id)
                                && state
                                    .tools
                                    .as_ref()
                                    .is_some_and(|t| t.receivers.contains(&other.voice_id))
                        })
                        .map(|m| m.voice_id)
                        .collect(),
                    volumes: state
                        .members
                        .iter()
                        .filter_map(|member| {
                            self.contact(&member.id)
                                .map(|contact| (member.voice_id, contact.volume()))
                        })
                        .collect(),
                    outgoing: Some(link.outgoing_audio.clone()),
                }
            }
            _ => Route::default(),
        };
        self.audio.route(route);
    }

    pub fn toggle_mic(&mut self) {
        self.mic_muted = !self.mic_muted;
        self.audio_flags();
        self.play_sound(if self.mic_muted {
            Sound::MicOff
        } else {
            Sound::MicOn
        });
    }

    pub fn audio_flags(&mut self) {
        #[cfg(windows)]
        self.overlay.voice_changed();
        if self.deafened {
            self.audio.stop_event_sounds();
        }
        self.refresh_audio();
        if self.snapshot.is_some() {
            self.request(
                Command::SetAudio {
                    mic_muted: self.mic_muted,
                    deafened: self.deafened,
                },
                None,
            );
        }
    }

    pub fn choose_device(&mut self, input: bool, id: Option<String>) {
        if input {
            self.profile.input_device = id;
        } else {
            self.profile.output_device = id;
        }
        self.audio.devices(
            self.profile.input_device.clone(),
            self.profile.output_device.clone(),
        );
        self.persist();
    }

    pub fn key(&self) -> u16 {
        self.profile.ptt_key.unwrap_or(DEFAULT_PTT)
    }

    pub(crate) fn bindings(&self) -> [u16; 4] {
        let p = &self.profile.preferences;
        [
            self.key(),
            p.whisper_key
                .unwrap_or_else(|| pigeon_audio::whisper_key(self.key())),
            p.mic_key,
            p.deafen_key,
        ]
    }
    pub(crate) fn bind_voice(&mut self, slot: usize, key: u16) {
        let mut keys = self.bindings();
        if key != 0
            && keys.iter().enumerate().any(|(i, k)| {
                i != slot && *k != 0 && (*k == key || (i < 2 || slot < 2) && *k & 255 == key & 255)
            })
        {
            self.inform(crate::i18n::tr("该快捷键与其他语音操作冲突").into());
            return;
        }
        keys[slot] = key;
        self.profile.ptt_key = Some(keys[0]);
        let p = &mut self.profile.preferences;
        p.whisper_key = Some(keys[1]);
        p.mic_key = keys[2];
        p.deafen_key = keys[3];
        self.recording = false;
        self.audio.set_voice_keys(keys[0], keys[1]);
        self.shortcut_held = [true; 2];
        self.refresh_audio();
        self.persist();
    }
    #[cfg(windows)]
    fn poll_shortcuts(&mut self) -> bool {
        if self.recording {
            if let Some(key) = [5, 6, 20]
                .into_iter()
                .find(|k| pigeon_audio::shortcut_down(*k))
            {
                self.bind_voice(self.recording_slot, key);
                return true;
            }
            return false;
        }
        let [_, _, mic, deafen] = self.bindings();
        let pressed = [mic, deafen].map(pigeon_audio::shortcut_down);
        let previous = std::mem::replace(&mut self.shortcut_held, pressed);
        if pressed[0] && !previous[0] {
            self.toggle_mic();
        }
        if pressed[1] && !previous[1] {
            self.deafened = !self.deafened;
            self.audio_flags();
        }
        pressed != previous
    }
    pub fn handle_key(&mut self, stroke: &Keystroke, down: bool) {
        if self.recording && down {
            if stroke.key == "escape" {
                self.recording = false;
                self.refresh_audio();
            } else if let Some(key) = shortcut_code(stroke) {
                self.bind_voice(self.recording_slot, key);
            }
            return;
        }
        let Some(key) = shortcut_code(stroke) else {
            return;
        };
        let [ptt, whisper, mic, deafen] = self.bindings();
        if down && key == mic {
            self.toggle_mic();
        } else if down && key == deafen {
            self.deafened = !self.deafened;
            self.audio_flags();
        } else if key == ptt || (!down && (key & 255) == (ptt & 255)) {
            self.audio.set_ptt(ptt, down);
        } else if key == whisper || (!down && (key & 255) == (whisper & 255)) {
            self.audio.set_whisper(down);
        }
    }
    pub(crate) fn reset_hotkeys(&mut self) {
        self.recording = false;
        self.profile.ptt_key = None;
        let p = &mut self.profile.preferences;
        p.whisper_key = None;
        p.mic_key = 0x34d;
        p.deafen_key = 0x344;
        self.audio
            .set_voice_keys(DEFAULT_PTT, pigeon_audio::whisper_key(DEFAULT_PTT));
        self.refresh_audio();
        self.persist();
    }
    pub fn edit_room(
        &mut self,
        id: Option<ChannelId>,
        parent: Option<ChannelId>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_channel_editor_window(id, parent, false, cx);
    }

    pub fn new_channel_group(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.open_channel_editor_window(None, None, true, cx);
    }

    pub fn order_channel(&mut self, channel: ChannelId, direction: ChannelOrder) {
        self.request(
            Command::OrderChannel { channel, direction },
            Some(FollowUp::Quiet),
        );
    }

    pub(crate) fn save_room_values(
        &mut self,
        name: String,
        topic: String,
        description: String,
        raw_capacity: String,
        password_val: String,
    ) {
        let form = &self.channel_form;
        let voice_kbps = (!form.category && !form.text_only)
            .then_some(form.voice_kbps.unwrap_or(DEFAULT_VOICE_KBPS));
        let capacity = if raw_capacity.trim().is_empty() {
            0
        } else {
            let Ok(value) = raw_capacity.trim().parse::<u32>() else {
                self.form_error(crate::i18n::tr("人数上限须为整数").into());
                return;
            };
            value
        };
        self.request(
            Command::SaveChannel {
                password: if self.tools().is_none() {
                    None
                } else if form.remove_password {
                    Some(String::new())
                } else if form.category || form.text_only {
                    None
                } else {
                    Some(password_val).filter(|s| !s.is_empty())
                },
                channel: form.id,
                parent: form.parent,
                access: form.access,
                text_only: Some(form.text_only),
                voice_kbps,
                capacity: if form.text_only { 0 } else { capacity },
                name,
                topic,
                category: self.channel_management_supported().then_some(form.category),
                lifetime: self.activity_supported().then_some(form.lifetime),
                description: self.activity_supported().then_some(description),
            },
            Some(FollowUp::SaveChannel),
        );
    }

    pub fn confirm_channel_delete(
        &mut self,
        channel: ChannelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.weak_entity();
        self.confirm_channel_delete_in(channel, weak, window, cx);
    }

    pub(crate) fn confirm_channel_delete_in(
        &mut self,
        channel: ChannelId,
        weak: WeakEntity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let subtree_size = self.channel_branch(Some(channel)).len();
        if !self.admin() || (subtree_size > 1 && !self.channel_management_supported()) {
            return;
        }
        if self.would_delete_last_text_channel(channel) {
            self.inform(
                crate::i18n::tr("服务器至少需要保留一个文字频道作为入口，无法删除最后一个文字频道")
                    .into(),
            );
            return;
        }
        let Some(room) = self.channel(channel) else {
            return;
        };
        let recursive = subtree_size > 1;
        let label = if recursive {
            localized!(
                "删除「{}」及其 {} 个子频道？",
                "Delete {} and its {} subchannels?",
                room.channel.name,
                subtree_size - 1
            )
        } else {
            localized!("删除「{}」？", "Delete {}?", room.channel.name)
        };
        let address = self.profile.address.clone();
        let animate = self.profile.preferences.page_animations;
        window.open_alert_dialog(cx, move |alert, _, _| {
            let weak = weak.clone();
            let address = address.clone();
            alert
                .confirm()
                .centered()
                .width(px(400.))
                .entrance(if animate {
                    DialogEntrance::FadeSlide
                } else {
                    DialogEntrance::None
                })
                .icon(crate::view::icon(IconName::Trash, crate::view::RED, 20.))
                .title(label.clone())
                .description(crate::i18n::tr(
                    "会清除频道历史，频道内的语音成员将退出语音。",
                ))
                .cancel_text(crate::i18n::tr("取消"))
                .ok_text(crate::i18n::tr("删除频道"))
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        if this.profile.address == address
                            && this.admin()
                            && this.channel(channel).is_some()
                            && !this.would_delete_last_text_channel(channel)
                        {
                            this.request(
                                Command::DeleteChannel { channel, recursive },
                                Some(FollowUp::DeleteChannel),
                            );
                            cx.notify();
                        }
                    });
                    true
                })
        });
    }

    pub fn backup(&mut self, import: bool, window: &mut Window, cx: &mut App) {
        if self.backup_busy || (import && self.link.is_some()) {
            return;
        }
        self.backup_error = None;
        let path = PathBuf::from(self.fields.backup.read(cx).value().trim());
        let password = self.fields.password.read(cx).value().to_string();
        if path.as_os_str().is_empty() || password.is_empty() {
            self.backup_error = Some(crate::i18n::tr("请填写备份路径及口令").into());
            let input = if path.as_os_str().is_empty() {
                &self.fields.backup
            } else {
                &self.fields.password
            };
            input.read(cx).focus_handle(cx).focus(window, cx);
            return;
        }
        if !import && password.chars().count() < 12 {
            self.backup_error = Some(crate::i18n::tr("口令至少需要 12 个字符").into());
            self.fields
                .password
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
            return;
        }
        if !import && password != self.fields.confirm_password.read(cx).value().as_str() {
            self.backup_error = Some(crate::i18n::tr("两次输入的备份口令不一致").into());
            self.fields
                .confirm_password
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
            return;
        }
        if import && self.confirm.as_deref() != Some("import") {
            self.confirm = Some("import".into());
            self.inform(crate::i18n::tr("再次点击导入将替换当前本机身份。").into());
            return;
        }
        self.confirm = None;
        self.notice = None;
        self.backup_busy = true;
        self.clear_backup_secrets(window, cx);
        let (sender, receiver) = mpsc::channel();
        self.backup_result = Some(receiver);
        let store = self.store.clone();
        self.runtime.spawn_blocking(move || {
            let result = if import {
                store.import_identity(&path, &password).map(Some)
            } else {
                store.export_identity(&path, &password).map(|()| None)
            };
            let _ = sender.send(result.map_err(|error| error.to_string()));
        });
    }

    pub fn has_link(&self) -> bool {
        self.link.is_some()
    }
}

pub(crate) fn message_excerpt(text: &str, max_chars: usize) -> String {
    let single_line: String = text
        .chars()
        .map(|c| {
            if matches!(c, '\r' | '\n' | '\t') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let trimmed = single_line.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_owned()
    } else {
        let mut out: String = trimmed.chars().take(max_chars).collect();
        out.push('…');
        out
    }
}

pub(crate) fn first_text_channel(channels: &[ChannelView]) -> Option<ChannelId> {
    fn walk(
        channels: &[ChannelView],
        parent: Option<ChannelId>,
        predicate: &impl Fn(&ChannelView) -> bool,
    ) -> Option<ChannelId> {
        for view in channels.iter().filter(|v| v.channel.parent == parent) {
            if predicate(view) {
                return Some(view.channel.id);
            }
            if let Some(found) = walk(channels, Some(view.channel.id), predicate) {
                return Some(found);
            }
        }
        None
    }
    walk(channels, None, &|v| v.channel.text_only && v.can_join)
        .or_else(|| walk(channels, None, &|v| v.channel.text_only))
        .or_else(|| channels.first().map(|v| v.channel.id))
}

pub fn set(field: &Entity<InputState>, value: &str, window: &mut Window, cx: &mut App) {
    field.update(cx, |field, cx| {
        field.set_value(value.to_owned(), window, cx)
    });
}

pub(crate) fn field(
    window: &mut Window,
    cx: &mut Context<Workspace>,
    placeholder: &str,
    value: &str,
    masked: bool,
) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder.to_owned())
            .default_value(value.to_owned())
            .masked(masked)
    })
}

pub fn key_name(code: u16) -> String {
    let label = match code & 255 {
        5 => "Mouse4".into(),
        6 => "Mouse5".into(),
        16 => "Shift".into(),
        17 => "Ctrl".into(),
        18 => "Alt".into(),
        20 => "CapsLock".into(),
        32 => "Space".into(),
        192 => "` / ~".into(),
        k @ 0x70..=0x7b => format!("F{}", k - 0x6f),
        k @ (0x30..=0x39 | 0x41..=0x5a) => char::from_u32(k as u32).unwrap().to_string(),
        _ => return crate::i18n::tr("已禁用").into(),
    };
    let mut parts = Vec::new();
    for (flag, name) in [(0x100, "Ctrl"), (0x200, "Shift"), (0x400, "Alt")] {
        if code & flag != 0 {
            parts.push(name);
        }
    }
    parts.push(&label);
    parts.join(" + ")
}
fn shortcut_code(stroke: &Keystroke) -> Option<u16> {
    let m = stroke.modifiers;
    if m.platform {
        return None;
    }
    Some(
        key_code(&stroke.key)?
            | u16::from(m.control) << 8
            | u16::from(m.shift) << 9
            | u16::from(m.alt) << 10,
    )
}
fn key_code(key: &str) -> Option<u16> {
    match key {
        "`" | "~" | "backquote" => return Some(192),
        "space" => return Some(32),
        "capslock" => return Some(20),
        _ => {}
    }
    if let Some(number) = key
        .strip_prefix('f')
        .and_then(|value| value.parse::<u16>().ok())
        && (1..=12).contains(&number)
    {
        return Some(number + 0x6f);
    }
    let bytes = key.as_bytes();
    (bytes.len() == 1 && bytes[0].is_ascii_alphanumeric())
        .then(|| u16::from(bytes[0].to_ascii_uppercase()))
}

pub(crate) fn letter_anim_id(letter_id: i64) -> Uuid {
    Uuid::from_u128(0x4c45_5454_4552_0000_0000_0000_0000_0000u128 ^ (letter_id as u64 as u128))
}

#[cfg(test)]
mod mail_tests {
    use super::{PendingText, ServerFrame, Uuid};
    use gpui_kit::TestAppContext;
    use pigeon_protocol::Letter;
    #[gpui_kit::test]
    fn offline_direct_message_confirms_into_thread_and_mailbox_merges(cx: &mut TestAppContext) {
        let (model, visual, _dir, _rt) = crate::ui_tests::client(cx);
        visual.update(|w, cx| {
            model.update(cx, |ws, cx| {
                let state = ws.snapshot.as_mut().unwrap();
                state.chat.mail = true;
                state.tools.as_mut().unwrap().mail_days = 7;
                state
                    .tools
                    .as_mut()
                    .unwrap()
                    .offline
                    .push(pigeon_protocol::OfflineMember {
                        id: "bob".into(),
                        name: "Bob".into(),
                        last_seen: None,
                        role: pigeon_protocol::Role::Guest,
                        server_muted: false,
                    });
                ws.open_direct("bob".into(), w, cx);
                let id = Uuid::new_v4();
                ws.pending.insert(
                    id,
                    PendingText {
                        queued_at: std::time::Instant::now(),
                        channel: None,
                        direct: Some("bob".into()),
                        offline: true,
                        text: "离线问候".into(),
                        reply: None,
                        error: None,
                    },
                );
                ws.control(ServerFrame::Result { id, error: None });
                assert!(ws.pending.is_empty());
                assert!(ws.private_offline.contains(&id));
                assert_eq!(ws.private["bob"].messages.len(), 1);
                assert_eq!(ws.private["bob"].messages[0].text, "离线问候");

                ws.control(ServerFrame::Mailbox {
                    letters: vec![Letter {
                        id: 42,
                        sender: "eve".into(),
                        name: "Eve".into(),
                        text: "上线回我".into(),
                        sent_at: 100,
                        read: false,
                    }],
                });
                assert!(ws.private.contains_key("eve"));
                assert_eq!(ws.direct_unread_for("eve"), 1);
                assert_eq!(ws.total_direct_unread(), 1);
                ws.open_direct("eve".into(), w, cx);
                assert_eq!(ws.direct_unread_for("eve"), 0);
                assert_eq!(ws.total_direct_unread(), 0);
            })
        });
    }
}
