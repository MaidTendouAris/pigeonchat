//! File negotiation uses the authenticated control stream. File bytes never use serde.
mod r2;
use crate::{ChannelId, MemberId, Role};
use anyhow::{Context, Result, ensure};
pub use r2::*;
use serde::{Deserialize, Serialize};
use std::{net::SocketAddr, path::Path};
use uuid::Uuid;

pub const MIB: u64 = 1024 * 1024;
/// File sockets and payload workers never run on the desktop voice executor.
/// A single process-wide worker also bounds concurrency on small hosts.
pub fn file_runtime() -> Result<&'static tokio::runtime::Runtime> {
    static RUNTIME: std::sync::LazyLock<std::io::Result<tokio::runtime::Runtime>> =
        std::sync::LazyLock::new(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("pigeon-file-io")
                .enable_all()
                .build()
        });
    RUNTIME
        .as_ref()
        .map_err(|e| anyhow::anyhow!("文件工作线程启动失败：{e}"))
}

pub const FILE_WINDOW: u32 = 64 * 1024;
pub const FILE_ALPN: &[u8] = b"pigeonchat/files-tcp/1";
pub const FILE_QUIC: &[u8] = b"pigeonchat/file-quic/1";

/// File fallback always dials a new connection. It must never open a stream
/// on the voice connection or enqueue a datagram on the voice endpoint.
pub fn file_transport() -> quinn::TransportConfig {
    let mut transport = crate::transport();
    transport
        .datagram_receive_buffer_size(None)
        .datagram_send_buffer_size(0)
        .stream_receive_window(FILE_WINDOW.into())
        .receive_window(FILE_WINDOW.into())
        .send_window(u64::from(FILE_WINDOW));
    transport
}

pub const FILE_EXPORTER: &[u8] = b"EXPORTER-PigeonChat-File-v1";
pub const CHUNK: usize = 32 * 1024;
pub const PAGE: usize = 20;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Right {
    Send,
    Receive,
    Share,
    Store,
    Relay,
    Large,
    Remove,
    Manage,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Deny {
    pub member: Option<MemberId>,
    pub channel: Option<ChannelId>,
    pub role: Option<Role>,
    pub rights: Vec<Right>,
}

/// An opt-in channel policy, independent of one-to-one routes and their limits.
/// None preserves the behavior of existing v2 servers and configurations.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ChannelMedia {
    pub images: bool,
    pub videos: bool,
    pub files: bool,
    pub image_mib: u32,
    pub video_mib: u32,
    pub file_mib: u32,
}
impl Default for ChannelMedia {
    fn default() -> Self {
        Self {
            images: false,
            videos: false,
            files: false,
            image_mib: 8,
            video_mib: 32,
            file_mib: 64,
        }
    }
}
impl ChannelMedia {
    pub fn any(self) -> bool {
        self.images || self.videos || self.files
    }
    pub fn classify(self, name: &str, size: u64) -> Result<Media> {
        let kind = media(name);
        match kind {
            Media::Image => {
                ensure!(self.images, "服务器不允许发送图片");
                if size <= mib(self.image_mib) {
                    return Ok(kind);
                }
                ensure!(
                    self.files,
                    "图片超过上限 {} MiB，通用文件未开启",
                    self.image_mib
                );
            }
            Media::Video => {
                ensure!(self.videos, "服务器不允许发送视频");
                if size <= mib(self.video_mib) {
                    return Ok(kind);
                }
                ensure!(
                    self.files,
                    "视频超过上限 {} MiB，通用文件未开启",
                    self.video_mib
                );
            }
            Media::Audio | Media::File => ensure!(self.files, "服务器不允许发送此类文件"),
        }
        ensure!(
            size <= mib(self.file_mib),
            "通用文件超过上限 {} MiB",
            self.file_mib
        );
        Ok(if kind == Media::Audio {
            kind
        } else {
            Media::File
        })
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    pub revision: u64,
    pub enabled: bool,
    pub lan: bool,
    pub public: bool,
    pub relay: bool,
    pub store: bool,
    pub downloads: bool,
    pub channel: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_media: Option<ChannelMedia>,
    pub private: bool,
    pub offline: bool,
    pub previews: bool,
    pub images: bool,
    pub videos: bool,
    pub documents: bool,
    pub image_mib: u32,
    pub video_mib: u32,
    pub large: bool,
    pub auto_clean: bool,
    pub protect_voice: bool,
    pub paused: bool,
    pub send_role: Role,
    pub receive_role: Role,
    pub manage_role: Role,
    pub deny: Vec<Deny>,
    pub uplink_kbps: u32,
    pub reserve_percent: u32,
    pub out_kbps: u32,
    pub in_kbps: u32,
    pub user_up_kbps: u32,
    pub user_down_kbps: u32,
    pub direct_kbps: u32,
    pub direct_total_kbps: u32,
    pub direct_up: u32,
    pub direct_down: u32,
    pub relays: u32,
    pub uploads: u32,
    pub downloads_max: u32,
    pub queue: u32,
    pub day_mib: u32,
    pub small_mib: u32,
    pub store_mib: u32,
    pub relay_mib: u32,
    pub direct_mib: u32,
    pub total_mib: u32,
    pub user_mib: u32,
    pub channel_mib: u32,
    pub count: u32,
    pub user_count: u32,
    pub hours: u32,
    pub partial_hours: u32,
    pub free_mib: u32,
    pub high: u32,
    pub low: u32,
    pub lease_secs: u32,
    pub recovery_secs: u32,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            revision: 0,
            enabled: false,
            lan: true,
            public: true,
            relay: false,
            store: false,
            downloads: false,
            channel: true,
            channel_media: None,
            private: true,
            offline: false,
            previews: false,
            images: false,
            videos: false,
            documents: false,
            image_mib: 8,
            video_mib: 64,
            large: true,
            auto_clean: true,
            protect_voice: true,
            paused: false,
            send_role: Role::Member,
            receive_role: Role::Guest,
            manage_role: Role::Owner,
            deny: vec![],
            uplink_kbps: 3000,
            reserve_percent: 20,
            out_kbps: 256,
            in_kbps: 512,
            user_up_kbps: 256,
            user_down_kbps: 256,
            direct_kbps: 4000,
            direct_total_kbps: 4000,
            direct_up: 1,
            direct_down: 2,
            relays: 1,
            uploads: 1,
            downloads_max: 2,
            queue: 32,
            day_mib: 1024,
            small_mib: 8,
            store_mib: 8,
            relay_mib: 128,
            direct_mib: 10240,
            total_mib: 512,
            user_mib: 64,
            channel_mib: 128,
            count: 1000,
            user_count: 50,
            hours: 24,
            partial_hours: 2,
            free_mib: 5120,
            high: 85,
            low: 70,
            lease_secs: 15,
            recovery_secs: 10,
        }
    }
}
pub fn mib(n: u32) -> u64 {
    u64::from(n) * MIB
}
impl Policy {
    pub fn validate(&self) -> Result<()> {
        if let Some(r) = self.channel_media {
            ensure!(
                [r.image_mib, r.video_mib, r.file_mib]
                    .iter()
                    .all(|n| (1..=4096).contains(n)),
                "频道图片、视频和通用文件单文件上限须为 1–4096 MiB"
            );
            if r.files && r.images {
                ensure!(
                    r.file_mib >= r.image_mib,
                    "通用文件上限（{} MiB）不得小于图片上限（{} MiB）",
                    r.file_mib,
                    r.image_mib
                );
            }
            if r.files && r.videos {
                ensure!(
                    r.file_mib >= r.video_mib,
                    "通用文件上限（{} MiB）不得小于视频上限（{} MiB）",
                    r.file_mib,
                    r.video_mib
                );
            }
        }
        for n in [
            self.uplink_kbps,
            self.out_kbps,
            self.in_kbps,
            self.user_up_kbps,
            self.user_down_kbps,
            self.direct_kbps,
            self.direct_total_kbps,
        ] {
            ensure!((1..=1_000_000).contains(&n), "速率须为 1–1000000 kbps");
        }
        for n in [
            self.image_mib,
            self.video_mib,
            self.day_mib,
            self.small_mib,
            self.store_mib,
            self.relay_mib,
            self.direct_mib,
            self.total_mib,
            self.user_mib,
            self.channel_mib,
            self.free_mib,
        ] {
            ensure!((1..=16_777_216).contains(&n), "容量须为正数且不超过 16 TiB");
        }
        ensure!(
            self.store_mib <= self.small_mib,
            "留存上限不得超过大文件分界"
        );
        ensure!(
            self.low > 0 && self.low < self.high && self.high <= 100 && self.reserve_percent < 100,
            "水位或预留百分比无效"
        );
        ensure!(
            [
                self.direct_up,
                self.direct_down,
                self.relays,
                self.uploads,
                self.downloads_max
            ]
            .into_iter()
            .all(|n| (1..=8).contains(&n))
                && (1..=128).contains(&self.queue),
            "并行须为 1–8，排队须为 1–128"
        );
        ensure!(
            (1..=10000).contains(&self.count)
                && (1..=10000).contains(&self.user_count)
                && (1..=168).contains(&self.hours)
                && (1..=24).contains(&self.partial_hours)
                && (6..=60).contains(&self.lease_secs)
                && (1..=120).contains(&self.recovery_secs),
            "文件数、时限或授权周期无效"
        );
        ensure!(
            self.manage_role >= Role::Admin
                && self.deny.len() <= 128
                && self
                    .deny
                    .iter()
                    .all(|d| d.rights.len() <= 8
                        && d.member.as_ref().is_none_or(|m| valid_digest(m))),
            "文件权限设置无效"
        );
        Ok(())
    }
    pub fn allows(
        &self,
        right: Right,
        member: &str,
        role: Role,
        channel: Option<ChannelId>,
    ) -> bool {
        self.enabled
            && role
                >= match right {
                    Right::Send => self.send_role,
                    Right::Receive => self.receive_role,
                    Right::Manage => self.manage_role,
                    _ => Role::Guest,
                }
            && !self.deny.iter().any(|d| {
                d.member.as_ref().is_none_or(|m| m == member)
                    && d.role.is_none_or(|r| r == role)
                    && (d.channel.is_none() || d.channel == channel)
                    && d.rights.contains(&right)
            })
    }
    pub fn channel_rules(&self, channel: bool) -> Option<ChannelMedia> {
        self.channel_media.filter(|_| channel)
    }
    pub fn classify(&self, name: &str, size: u64, channel: bool) -> Result<Media> {
        if let Some(rules) = self.channel_rules(channel) {
            return rules.classify(name, size);
        }
        self.check_type(name, size)?;
        Ok(media(name))
    }
    pub fn can_download(&self, offer: &Offer) -> bool {
        self.downloads
            || self
                .channel_rules(offer.target.room().is_some())
                .is_some_and(ChannelMedia::any)
    }
    pub fn previews_for(&self, offer: &Offer) -> bool {
        let channel = offer.target.room().is_some();
        self.enabled
            && (self.previews || self.channel_rules(channel).is_some())
            && self
                .classify(&offer.name, offer.size, channel)
                .is_ok_and(|k| k != Media::File)
    }
    pub fn check_type(&self, name: &str, size: u64) -> Result<()> {
        match media(name) {
            Media::Image => {
                ensure!(self.images, "服务器不允许发送图片");
                ensure!(
                    size <= mib(self.image_mib),
                    "图片超过上限 {} MiB",
                    self.image_mib
                );
            }
            Media::Video => {
                ensure!(self.videos, "服务器不允许发送视频");
                ensure!(
                    size <= mib(self.video_mib),
                    "视频超过上限 {} MiB",
                    self.video_mib
                );
            }
            Media::File | Media::Audio => ensure!(self.documents, "服务器不允许发送此类文件"),
        }
        Ok(())
    }
    pub fn valid_caption(&self, caption: &str, channel: bool) -> bool {
        let multiline = self.channel_rules(channel).is_some();
        caption.chars().count() <= 400
            && caption.split('\n').count() <= 10
            && !caption
                .chars()
                .any(|c| c.is_control() && !(multiline && c == '\n'))
    }
    pub fn check(&self, meta: &Offer) -> Result<()> {
        ensure!(self.enabled, "服主未开启文件传输");
        ensure!(
            safe_name(&meta.name)
                && valid_digest(&meta.sha256)
                && self.valid_caption(&meta.caption, meta.target.room().is_some()),
            "文件名、摘要或说明无效"
        );
        ensure!(
            meta.width.is_none_or(|w| (1..=65535).contains(&w))
                && meta.height.is_none_or(|h| (1..=65535).contains(&h))
                && meta.width.is_some() == meta.height.is_some(),
            "媒体尺寸无效"
        );
        let channel = meta.target.room().is_some();
        self.classify(&meta.name, meta.size, channel)?;
        ensure!(
            if channel { self.channel } else { self.private },
            "此会话已禁用附件"
        );
        if self.channel_rules(channel).is_some() {
            ensure!(meta.route == Route::Upload, "文字频道附件须使用服务器留存");
            return Ok(());
        }
        if meta.size > mib(self.small_mib) {
            ensure!(
                self.large && !channel && meta.route != Route::Upload,
                "大文件仅限在线一对一发送，请选择一位接收者"
            );
        }
        let limit = match meta.route {
            Route::Direct => {
                ensure!(self.lan || self.public, "直连已关闭");
                self.direct_mib
            }
            Route::Relay => {
                ensure!(self.relay && !channel, "中转仅限服主允许的一对一会话");
                self.relay_mib
            }
            Route::Upload => {
                ensure!(self.store, "服务器未开启留存");
                self.store_mib
            }
            Route::Download => anyhow::bail!("不能以下载方式发布文件"),
        };
        ensure!(
            meta.size <= mib(limit),
            "超过所选方式的单文件上限 {limit} MiB"
        );
        Ok(())
    }
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum Route {
    Direct,
    Relay,
    Upload,
    Download,
}
impl Route {
    pub fn label(self) -> &'static str {
        match self {
            Self::Direct => "直连",
            Self::Relay => "在线中转",
            Self::Upload => "服务器留存",
            Self::Download => "留存下载",
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum Target {
    Room(ChannelId),
    User(MemberId),
}
impl Target {
    pub fn room(&self) -> Option<ChannelId> {
        if let Self::Room(id) = self {
            Some(*id)
        } else {
            None
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Offer {
    pub id: Uuid,
    pub target: Target,
    pub route: Route,
    pub name: String,
    pub size: u64,
    pub sha256: String,
    pub caption: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Card {
    pub file: Offer,
    pub sender: MemberId,
    pub author: String,
    pub created: i64,
    pub expires: i64,
    pub unavailable: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Grant {
    pub ticket: Uuid,
    pub card: Card,
    pub route: Route,
    pub receiver: MemberId,
    pub peer: Option<SocketAddr>,
    /// The server could not bind TCP. Do not contact another service on that port.
    #[serde(default)]
    pub quic_only: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r2: Option<R2Url>,
    pub lease_secs: u32,
    pub kbps: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Activity {
    pub tasks: Vec<TaskInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r2: Option<Box<R2Status>>,
    pub used: u64,
    pub reserved: u64,
    pub count: usize,
    pub free: Option<u64>,
    pub voice_in: u64,
    pub voice_out: u64,
    pub file_in: u64,
    pub file_out: u64,
    pub session_rx: u64,
    pub session_tx: u64,
    pub day_in: u64,
    pub day_out: u64,
    pub month_in: u64,
    pub month_out: u64,
    pub effective_out: u32,
    pub effective_in: u32,
    pub reason: String,
    pub cleanup: Vec<(Uuid, u64)>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskInfo {
    pub ticket: Uuid,
    pub id: Uuid,
    pub user: MemberId,
    pub route: Route,
    pub size: u64,
    pub done: u64,
    pub state: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FileRequest {
    Seen {
        room: ChannelId,
        marker: Uuid,
    },
    Inspect,
    R2(Box<R2Command>),
    Configure {
        policy: Box<Policy>,
        finish_existing: bool,
    },
    StopAll,
    Clean {
        preview: Vec<(Uuid, u64)>,
    },
    Publish(Offer),
    Accept {
        id: Uuid,
        route: Route,
    },
    Reject {
        id: Uuid,
    },
    List {
        inbox: bool,
        before: Option<(i64, Uuid)>,
    },
    Remove {
        id: Uuid,
    },
    Cancel {
        ticket: Uuid,
    },
    Listening {
        ticket: Uuid,
        port: u16,
        fingerprint: String,
    },
    Report {
        ticket: Uuid,
        bytes: u64,
        done: bool,
    },
}
impl From<FileRequest> for crate::Command {
    fn from(request: FileRequest) -> Self {
        Self::Files {
            request: Box::new(request),
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FileEvent {
    Unread {
        marker: Uuid,
        rooms: Vec<(ChannelId, u16)>,
    },
    Status {
        policy: Box<Policy>,
        activity: Option<Box<Activity>>,
    },
    Page {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<Uuid>,
        room: Option<ChannelId>,
        cards: Vec<Card>,
        more: bool,
        first: bool,
    },
    /// Transient, scoped to currently reading clients. No URL or bytes.
    Staging {
        card: Card,
        cancel: bool,
    },
    Published(Card),
    Removed {
        id: Uuid,
        reason: String,
    },
    Queued {
        ticket: Uuid,
        id: Uuid,
    },
    Start(Grant),
    DirectQuic {
        ticket: Uuid,
    },
    Ready {
        ticket: Uuid,
        port: u16,
        fingerprint: String,
    },
    Lease {
        ticket: Uuid,
        seconds: u32,
        kbps: u32,
    },
    State {
        ticket: Uuid,
        id: Uuid,
        text: String,
        ended: bool,
        success: bool,
    },
}
impl From<FileEvent> for crate::ServerFrame {
    fn from(event: FileEvent) -> Self {
        Self::Files {
            event: Box::new(event),
        }
    }
}
pub fn valid_digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Media {
    Audio,
    Image,
    Video,
    File,
}
pub fn media(name: &str) -> Media {
    match name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some(
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "avif" | "heif" | "heic" | "tiff"
            | "tif",
        ) => Media::Image,
        Some(
            "mp4" | "m4v" | "webm" | "mov" | "mkv" | "avi" | "wmv" | "mpeg" | "mpg" | "flv" | "ts",
        ) => Media::Video,
        Some("mp3" | "wav" | "m4a" | "flac" | "aac" | "ogg" | "opus" | "wma") => Media::Audio,
        _ => Media::File,
    }
}
pub fn safe_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    !stem.is_empty()
        && name.len() <= 200
        && !name.ends_with(['.', ' '])
        && !name.starts_with(' ')
        && !name.chars().any(|c| {
            c.is_control()
                || "\\/:*?\"<>|".contains(c)
                || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')
        })
        && !matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
        )
        && !["COM", "LPT"].iter().any(|p| {
            stem.strip_prefix(p)
                .is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
        })
}
pub fn risky(name: &str) -> bool {
    matches!(
        name.rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "exe"
            | "dll"
            | "msi"
            | "cmd"
            | "bat"
            | "scr"
            | "lnk"
            | "url"
            | "reg"
            | "vbs"
            | "js"
            | "ps1"
            | "jar"
            | "com"
            | "hta"
            | "iso"
            | "sh"
            | "app"
            | "chm"
            | "html"
    )
}

pub fn free_space(path: &Path) -> Result<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let text = path
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>();
        let mut free = 0;
        // SAFETY: NUL terminated UTF-16 path and one writable output, other outputs optional.
        let ok = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
                text.as_ptr(),
                &mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        ensure!(ok != 0, "无法查询磁盘剩余空间");
        Ok(free)
    }
    #[cfg(unix)]
    {
        let s = rustix::fs::statvfs(path)?;
        Ok((s.f_bavail as u64).saturating_mul(s.f_frsize as u64))
    }
}
pub fn regular(path: &Path) -> Result<u64> {
    let m = path.symlink_metadata().context("文件已丢失或不可读")?;
    ensure!(m.is_file(), "仅支持普通文件，不能使用链接或目录");
    Ok(m.len())
}
pub type Hash = ring::digest::Context;
pub fn hasher() -> Hash {
    Hash::new(&ring::digest::SHA256)
}
pub fn matches_hash(hash: Hash, expected: &str) -> bool {
    hex::encode(hash.finish()) == expected
}
/// Hash a bounded prefix without buffering the file. The file cursor is left at the offset.
pub async fn prefix(
    file: &mut (impl tokio::io::AsyncRead + Unpin + ?Sized),
    mut bytes: u64,
) -> Result<Hash> {
    use tokio::io::AsyncReadExt;
    let mut h = hasher();
    let mut buf = vec![0; CHUNK * 2];
    while bytes > 0 {
        let n = bytes.min(buf.len() as u64) as usize;
        file.read_exact(&mut buf[..n])
            .await
            .context("原文件变更或断点不完整")?;
        h.update(&buf[..n]);
        bytes -= n as u64;
    }
    Ok(h)
}
pub async fn send_prefix(
    out: &mut (impl tokio::io::AsyncWrite + Unpin),
    offset: u64,
    h: &Hash,
) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    out.write_u64(offset).await?;
    out.write_all(h.clone().finish().as_ref()).await?;
    Ok(())
}
pub async fn read_prefix(
    input: &mut (impl tokio::io::AsyncRead + Unpin),
    size: u64,
) -> Result<(u64, [u8; 32])> {
    use tokio::io::AsyncReadExt;
    let offset = input.read_u64().await?;
    ensure!(offset <= size, "断点超过文件长度");
    let mut sum = [0; 32];
    input.read_exact(&mut sum).await?;
    Ok((offset, sum))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn defaults_and_limits() {
        let mut p: Policy = serde_json::from_str("{}").unwrap();
        assert!(!p.enabled && !p.relay && !p.store);
        p.enabled = true;
        p.documents = true;
        p.relay = true;
        p.store = true;
        for small in [8, 3] {
            p.small_mib = small;
            p.store_mib = small;
            p.validate().unwrap();
            for size in [
                0,
                1,
                CHUNK as u64 - 1,
                CHUNK as u64,
                CHUNK as u64 + 1,
                mib(small),
                mib(small) + 1,
                mib(128),
                mib(128) + 1,
                mib(10240),
                mib(10240) + 1,
            ] {
                let mut f = Offer {
                    id: Uuid::new_v4(),
                    name: "文档.txt".into(),
                    size,
                    sha256: "a".repeat(64),
                    target: Target::Room(1),
                    route: Route::Direct,
                    caption: String::new(),
                    width: None,
                    height: None,
                };
                assert_eq!(p.check(&f).is_ok(), size <= mib(small));
                f.route = Route::Upload;
                assert_eq!(p.check(&f).is_ok(), size <= mib(small));
                f.target = Target::User("x".into());
                assert_eq!(p.check(&f).is_ok(), size <= mib(small));
                f.route = Route::Relay;
                assert_eq!(p.check(&f).is_ok(), size <= mib(128));
                f.route = Route::Direct;
                assert_eq!(p.check(&f).is_ok(), size <= mib(10240));
            }
        }
        p.out_kbps = 0;
        assert!(p.validate().is_err());
        for s in [
            "NUL.txt",
            "con .exe",
            "../a",
            "c:x",
            "x\\y",
            "a.",
            "x\u{202e}txt",
            ".",
            "lpt¹",
        ] {
            assert!(!safe_name(s));
        }
    }
}

#[test]
fn media_fallback_obeys_size_and_disabled_types() {
    let mut rules = ChannelMedia {
        images: true,
        videos: true,
        image_mib: 1,
        video_mib: 2,
        file_mib: 3,
        ..Default::default()
    };
    assert_eq!(rules.classify("X.PNG", MIB).unwrap(), Media::Image);
    assert!(rules.classify("X.PNG", MIB + 1).is_err());
    rules.files = true;
    assert_eq!(rules.classify("X.PNG", MIB + 1).unwrap(), Media::File);
    assert_eq!(rules.classify("X.mp4", 2 * MIB + 1).unwrap(), Media::File);
    assert_eq!(rules.classify("X.wav", MIB).unwrap(), Media::Audio);
    assert!(rules.classify("X.mp4", 3 * MIB + 1).is_err());
    rules.images = false;
    assert!(rules.classify("X.PNG", 2 * MIB).is_err());

    // Video limit >= 300 MiB is allowed when file_mib >= video_mib, rejected when file_mib < video_mib.
    let valid_large_video = ChannelMedia {
        images: true,
        videos: true,
        files: true,
        image_mib: 64,
        video_mib: 300,
        file_mib: 300,
    };
    assert!(
        Policy {
            channel_media: Some(valid_large_video),
            ..Default::default()
        }
        .validate()
        .is_ok()
    );
    assert!(
        Policy {
            channel_media: Some(ChannelMedia {
                file_mib: 299,
                ..valid_large_video
            }),
            ..Default::default()
        }
        .validate()
        .is_err()
    );
    // Image limit larger than general file limit is also rejected when both are enabled.
    assert!(
        Policy {
            channel_media: Some(ChannelMedia {
                images: true,
                videos: false,
                files: true,
                image_mib: 128,
                video_mib: 32,
                file_mib: 64,
            }),
            ..Default::default()
        }
        .validate()
        .is_err()
    );
    // Exceeding 4096 MiB hard cap is rejected.
    rules.video_mib = 4097;
    assert!(
        Policy {
            channel_media: Some(rules),
            ..Default::default()
        }
        .validate()
        .is_err()
    );
}
