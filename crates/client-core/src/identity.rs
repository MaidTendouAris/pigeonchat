use anyhow::{Context, Result, ensure};
use ring::{
    aead, digest, pbkdf2,
    rand::{SecureRandom, SystemRandom},
    signature::{Ed25519KeyPair, KeyPair},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::Arc,
};

const BACKUP_MAGIC: &[u8] = b"PCID\x01";

#[derive(Clone)]
pub struct Identity(Arc<Ed25519KeyPair>, pub(crate) Option<Option<String>>);

impl Identity {
    pub fn generate() -> Result<Self> {
        Self::parse(&new_key()?)
    }

    fn parse(key: &[u8]) -> Result<Self> {
        let key = Ed25519KeyPair::from_pkcs8(key)
            .map_err(|_| anyhow::anyhow!("无效的 PigeonChat 身份私钥"))?;
        Ok(Self(Arc::new(key), None))
    }

    /// A device always uses the distinct, server-authorized Bot login path.
    pub fn device(mut self, pair: Option<String>) -> Self {
        self.1 = Some(pair);
        self
    }

    pub fn public_key(&self) -> &[u8] {
        self.0.public_key().as_ref()
    }

    pub fn fingerprint(&self) -> String {
        hex::encode(digest::digest(&digest::SHA256, self.public_key()))
    }

    pub(crate) fn sign(&self, message: &[u8]) -> Vec<u8> {
        self.0.sign(message).as_ref().to_vec()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bookmark {
    pub address: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_channel: Option<pigeon_protocol::ChannelId>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoiceMode {
    #[default]
    PushToTalk,
    VoiceActivation,
    Continuous,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoiseReduction {
    #[default]
    Off,
    Low,
    Moderate,
    High,
    VeryHigh,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NotificationPreferences {
    pub enabled: bool,
    pub volume: u8,
    pub server_joined: bool,
    pub server_left: bool,
    pub peer_server_joined: bool,
    pub peer_server_left: bool,
    pub channel_joined: bool,
    pub channel_switched: bool,
    pub channel_left: bool,
    pub peer_channel_joined: bool,
    pub peer_channel_left: bool,
    pub pokes: bool,
    pub direct: bool,
    pub mentions: bool,
    pub channel_messages: bool,
    pub voice_requests: bool,
    pub whispers: bool,
    pub mic_off: bool,
    pub mic_on: bool,
    pub announcements: bool,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub default_sounds: BTreeSet<String>,
}

impl Default for NotificationPreferences {
    fn default() -> Self {
        Self {
            enabled: true,
            volume: 65,
            server_joined: true,
            server_left: true,
            peer_server_joined: false,
            peer_server_left: false,
            channel_joined: true,
            channel_switched: true,
            channel_left: true,
            peer_channel_joined: true,
            peer_channel_left: true,
            pokes: true,
            direct: true,
            mentions: true,
            channel_messages: true,
            voice_requests: true,
            whispers: true,
            mic_off: true,
            mic_on: true,
            announcements: true,
            default_sounds: BTreeSet::new(),
        }
    }
}

impl<'de> Deserialize<'de> for NotificationPreferences {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Raw {
            enabled: Option<bool>,
            volume: Option<u8>,
            // Legacy merged toggles migrated into granular fields on load.
            own_server: Option<bool>,
            own_channel: Option<bool>,
            peer_server: Option<bool>,
            peer_channel: Option<bool>,
            mic: Option<bool>,
            // Granular 1-to-1 event toggles.
            server_joined: Option<bool>,
            server_left: Option<bool>,
            peer_server_joined: Option<bool>,
            peer_server_left: Option<bool>,
            channel_joined: Option<bool>,
            channel_switched: Option<bool>,
            channel_left: Option<bool>,
            peer_channel_joined: Option<bool>,
            peer_channel_left: Option<bool>,
            pokes: Option<bool>,
            direct: Option<bool>,
            mentions: Option<bool>,
            channel_messages: Option<bool>,
            voice_requests: Option<bool>,
            whispers: Option<bool>,
            mic_off: Option<bool>,
            mic_on: Option<bool>,
            announcements: Option<bool>,
            default_sounds: BTreeSet<String>,
        }
        let defaults = Self::default();
        let raw = Raw::deserialize(deserializer)?;
        Ok(Self {
            enabled: raw.enabled.unwrap_or(defaults.enabled),
            volume: raw.volume.unwrap_or(defaults.volume),
            server_joined: raw
                .server_joined
                .or(raw.own_server)
                .unwrap_or(defaults.server_joined),
            server_left: raw
                .server_left
                .or(raw.own_server)
                .unwrap_or(defaults.server_left),
            peer_server_joined: raw
                .peer_server_joined
                .or(raw.peer_server)
                .unwrap_or(defaults.peer_server_joined),
            peer_server_left: raw
                .peer_server_left
                .or(raw.peer_server)
                .unwrap_or(defaults.peer_server_left),
            channel_joined: raw
                .channel_joined
                .or(raw.own_channel)
                .unwrap_or(defaults.channel_joined),
            channel_switched: raw
                .channel_switched
                .or(raw.own_channel)
                .or(match (raw.channel_joined, raw.channel_left) {
                    (Some(j), Some(l)) => Some(j || l),
                    (Some(j), None) => Some(j),
                    (None, Some(l)) => Some(l),
                    (None, None) => None,
                })
                .unwrap_or(defaults.channel_switched),
            channel_left: raw
                .channel_left
                .or(raw.own_channel)
                .unwrap_or(defaults.channel_left),
            peer_channel_joined: raw
                .peer_channel_joined
                .or(raw.peer_channel)
                .unwrap_or(defaults.peer_channel_joined),
            peer_channel_left: raw
                .peer_channel_left
                .or(raw.peer_channel)
                .unwrap_or(defaults.peer_channel_left),
            pokes: raw.pokes.unwrap_or(defaults.pokes),
            direct: raw.direct.unwrap_or(defaults.direct),
            mentions: raw.mentions.unwrap_or(defaults.mentions),
            channel_messages: raw.channel_messages.unwrap_or(defaults.channel_messages),
            voice_requests: raw.voice_requests.unwrap_or(defaults.voice_requests),
            whispers: raw.whispers.unwrap_or(defaults.whispers),
            mic_off: raw.mic_off.or(raw.mic).unwrap_or(defaults.mic_off),
            mic_on: raw.mic_on.or(raw.mic).unwrap_or(defaults.mic_on),
            announcements: raw.announcements.unwrap_or(defaults.announcements),
            default_sounds: raw.default_sounds,
        })
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayPosition {
    #[default]
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlayMetrics {
    pub fps: bool,
    pub frame_time: bool,
    pub graph: bool,
    pub average: bool,
    pub low_1: bool,
    pub low_01: bool,
    pub cpu: bool,
    pub gpu: bool,
    pub ram: bool,
    pub vram: bool,
    pub latency: bool,
    pub loss: bool,
}

impl Default for OverlayMetrics {
    fn default() -> Self {
        Self {
            fps: true,
            frame_time: true,
            graph: true,
            average: true,
            low_1: true,
            low_01: true,
            cpu: true,
            gpu: true,
            ram: true,
            vram: true,
            latency: true,
            loss: true,
        }
    }
}

impl OverlayMetrics {
    pub fn frames(self) -> bool {
        self.fps || self.frame_time || self.graph || self.average || self.low_1 || self.low_01
    }

    pub fn resources(self) -> bool {
        self.cpu || self.gpu || self.ram || self.vram
    }

    pub fn any(self) -> bool {
        self.frames() || self.resources() || self.latency || self.loss
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OverlayPreferences {
    pub enabled: bool,
    pub performance: bool,
    pub position: OverlayPosition,
    pub metrics: OverlayMetrics,
    pub voice: bool,
    // Old profiles wrote hide_idle=false by default. Start the new fading
    // behavior enabled on upgrade, then remember the user's choice.
    pub auto_hide_voice: bool,
    pub messages: bool,
    pub show_text: bool,
    pub background_transparency: u8,
}

impl OverlayPreferences {
    pub fn show_performance(self) -> bool {
        self.performance && self.metrics.any()
    }
}

impl Default for OverlayPreferences {
    fn default() -> Self {
        Self {
            enabled: false,
            performance: false,
            position: Default::default(),
            metrics: Default::default(),
            voice: true,
            auto_hide_voice: true,
            messages: true,
            show_text: true,
            background_transparency: 45,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    #[default]
    System,
    English,
    SimplifiedChinese,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct WindowState {
    pub width: u16,
    pub height: u16,
    pub maximized: bool,
}

impl Default for WindowState {
    fn default() -> Self {
        Self {
            width: 1120,
            height: 690,
            maximized: false,
        }
    }
}

impl WindowState {
    pub const MIN_WIDTH: u16 = 790;
    pub const MIN_HEIGHT: u16 = 510;
    pub const MAX_WIDTH: u16 = 7680;
    pub const MAX_HEIGHT: u16 = 4320;

    pub fn clamp_to(self, min_width: u16, min_height: u16) -> Self {
        let min_w = min_width.clamp(200, Self::MAX_WIDTH);
        let min_h = min_height.clamp(160, Self::MAX_HEIGHT);
        Self {
            width: self.width.clamp(min_w, Self::MAX_WIDTH),
            height: self.height.clamp(min_h, Self::MAX_HEIGHT),
            maximized: self.maximized,
        }
    }

    pub fn clamped(self) -> Self {
        self.clamp_to(Self::MIN_WIDTH, Self::MIN_HEIGHT)
    }
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub language: Language,
    pub voice_mode: VoiceMode,
    pub noise_reduction: NoiseReduction,
    pub echo_cancellation: bool,
    pub receive_agc: bool,
    pub keyboard_suppression: bool,
    pub input_gain: u16,
    pub application_volume: u8,
    pub output_volume: u8,
    pub activation_db: i8,
    pub auto_reconnect: bool,
    pub save_server_passwords: bool,
    pub compact: bool,
    pub page_animations: bool,
    pub close_to_tray: bool,
    pub appearance: Appearance,
    /// Desktop accent in 0xRRGGBB. None uses the built-in light/dark palette.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<u32>,
    // Only explicitly chosen colors are stored. Other controls track the accent.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub light_colors: BTreeMap<String, u32>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub dark_colors: BTreeMap<String, u32>,
    pub startup: bool,
    pub start_hidden: bool,
    pub tray_hint_seen: bool,
    pub whisper_key: Option<u16>,
    pub mic_key: u16,
    pub deafen_key: u16,
    pub cache_mib: u32,
    pub sidebar_width: u16,
    pub window: WindowState,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub subwindow_sizes: BTreeMap<String, WindowState>,
    pub notifications: NotificationPreferences,
    pub overlay: OverlayPreferences,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            language: Language::default(),
            voice_mode: VoiceMode::PushToTalk,
            noise_reduction: NoiseReduction::Off,
            echo_cancellation: false,
            receive_agc: true,
            keyboard_suppression: false,
            input_gain: 100,
            application_volume: 50,
            output_volume: 100,
            activation_db: -42,
            auto_reconnect: true,
            save_server_passwords: true,
            compact: false,
            page_animations: true,
            close_to_tray: true,
            appearance: Appearance::default(),
            accent_color: None,
            light_colors: BTreeMap::new(),
            dark_colors: BTreeMap::new(),
            startup: false,
            start_hidden: false,
            tray_hint_seen: false,
            whisper_key: None,
            mic_key: 0x34d,
            deafen_key: 0x344,
            cache_mib: 2048,
            sidebar_width: 280,
            window: WindowState::default(),
            subwindow_sizes: BTreeMap::new(),
            notifications: Default::default(),
            overlay: Default::default(),
        }
    }
}

impl Preferences {
    fn clamp(&mut self) {
        self.accent_color = self.accent_color.filter(|&rgb| rgb <= 0xffffff);
        for colors in [&mut self.light_colors, &mut self.dark_colors] {
            colors.retain(|_, rgb| *rgb <= 0xffffff);
        }
        self.input_gain = self.input_gain.min(200);
        self.application_volume = self.application_volume.min(200);
        self.output_volume = self.output_volume.min(100);
        self.activation_db = self.activation_db.clamp(-60, -12);
        if self.cache_mib != 0 {
            self.cache_mib = self.cache_mib.clamp(64, 32768);
        }
        self.sidebar_width = self.sidebar_width.clamp(218, 420);
        self.window = self.window.clamped();
        for state in self.subwindow_sizes.values_mut() {
            *state = state.clamp_to(240, 180);
        }
        self.notifications.volume = self.notifications.volume.min(100);
        self.notifications.default_sounds.retain(|key| {
            !key.is_empty()
                && key.len() <= 64
                && key.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        });
        self.overlay.background_transparency = self.overlay.background_transparency.min(100);
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Contact {
    pub name: String,
    pub favorite: bool,
    pub muted: bool,
    pub volume: Option<u16>,
}

impl Contact {
    pub fn volume(&self) -> u16 {
        self.volume.unwrap_or(100).min(300)
    }

    pub fn customized(&self) -> bool {
        self.favorite || self.muted || self.volume() != 100
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub address: String,
    pub pins: std::collections::BTreeMap<String, String>,
    pub bookmarks: Vec<Bookmark>,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub ptt_key: Option<u16>,
    pub preferences: Preferences,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub channel_subscriptions: BTreeMap<String, ChannelSubscriptions>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub file_privacy: BTreeMap<String, u8>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub waiting_uploads: BTreeMap<String, uuid::Uuid>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub contacts: BTreeMap<String, BTreeMap<String, Contact>>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelSubscriptions {
    pub channels: BTreeMap<i64, bool>,
    pub branches: BTreeMap<i64, bool>,
}

impl ChannelSubscriptions {
    pub fn includes(&self, room: i64, parent: impl Fn(i64) -> Option<i64>) -> bool {
        if let Some(value) = self.channels.get(&room) {
            return *value;
        }
        let mut current = Some(room);
        while let Some(id) = current {
            if let Some(value) = self.branches.get(&id) {
                return *value;
            }
            current = parent(id);
        }
        true
    }

    pub fn set_branch(
        &mut self,
        room: i64,
        descendants: impl IntoIterator<Item = i64>,
        enabled: bool,
    ) {
        self.channels.remove(&room);
        for id in descendants {
            self.channels.remove(&id);
            self.branches.remove(&id);
        }
        self.branches.insert(room, enabled);
    }
}

#[derive(Clone)]
pub struct ProfileStore {
    directory: PathBuf,
}

impl ProfileStore {
    pub fn update_path(&self) -> PathBuf {
        self.directory.join("desktop-updates.json")
    }

    pub fn sound_pack_path(&self) -> PathBuf {
        self.directory.join("active.pcsound")
    }

    pub fn bot_profiles(&self) -> PathBuf {
        self.directory.join("bots")
    }

    pub fn cache_path(&self) -> PathBuf {
        self.directory.join("channel-cache.sqlite3")
    }

    pub fn desktop() -> Result<Self> {
        let directory = if let Some(override_path) = std::env::var_os("PIGEONCHAT_PROFILE") {
            PathBuf::from(override_path)
        } else {
            dirs::data_local_dir()
                .context("无法定位系统应用数据目录")?
                .join("PigeonChat")
        };
        Self::open(directory)
    }

    pub fn open(directory: PathBuf) -> Result<Self> {
        fs::create_dir_all(&directory)?;
        Ok(Self { directory })
    }

    /// Bounded local connection diagnostics. Never record addresses, credentials,
    /// server-provided strings, or chat contents.
    pub fn record_connection_fault(
        &self,
        worker_stopped: bool,
        stalled: bool,
        syncing: bool,
        changing_voice: bool,
        rtt: Option<u64>,
    ) -> Result<()> {
        let path = self.directory.join("connection.log");
        if let Ok(meta) = path.symlink_metadata() {
            ensure!(meta.is_file(), "Invalid log path");
            if meta.len() >= 64 * 1024 {
                fs::rename(&path, self.directory.join("connection.previous.log"))?;
            }
        }
        let mut log = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)?;
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs();
        writeln!(
            log,
            "{at} worker_stopped={worker_stopped} stalled={stalled} syncing={syncing} voice_change={changing_voice} rtt_ms={rtt:?}"
        )?;
        Ok(())
    }

    pub fn profile(&self) -> Result<Profile> {
        match fs::read(self.directory.join("profile.json")) {
            Ok(data) => {
                let mut profile: Profile =
                    serde_json::from_slice(&data).context("无法读取本地设置")?;
                profile.preferences.clamp();
                Ok(profile)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Profile::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, profile: &Profile) -> Result<()> {
        atomic_write(
            &self.directory.join("profile.json"),
            &serde_json::to_vec_pretty(profile)?,
            true,
        )
    }

    pub fn server_passwords(&self) -> Result<BTreeMap<String, String>> {
        let path = self.directory.join("server_passwords.dat");
        match fs::read(&path) {
            Ok(data) => {
                let decrypted = unprotect(&data, "已保存的服务器密码")?;
                let mut passwords: BTreeMap<String, String> =
                    serde_json::from_slice(&decrypted).context("无法读取已保存的服务器密码")?;
                passwords
                    .retain(|address, password| !address.trim().is_empty() && !password.is_empty());
                Ok(passwords)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save_server_passwords(&self, passwords: &BTreeMap<String, String>) -> Result<()> {
        let path = self.directory.join("server_passwords.dat");
        if passwords.is_empty() {
            match fs::remove_file(&path) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e.into()),
            }
        }
        let encoded = serde_json::to_vec(passwords)?;
        atomic_write(&path, &protect(&encoded, "服务器密码")?, true)
    }

    pub fn identity(&self) -> Result<Identity> {
        let path = self.directory.join("identity.key");
        if !path.exists() {
            let key = new_key()?;
            if let Err(error) = atomic_write(&path, &protect(&key, "身份密钥")?, false)
                && error
                    .downcast_ref::<tempfile::PersistError>()
                    .is_none_or(|error| error.error.kind() != std::io::ErrorKind::AlreadyExists)
            {
                return Err(error);
            }
        }
        Identity::parse(&unprotect(&fs::read(&path)?, "身份密钥")?)
    }

    pub fn export_identity(&self, path: &Path, password: &str) -> Result<()> {
        ensure!(password.chars().count() >= 12, "备份口令至少需要 12 个字符");
        let mut key = unprotect(&fs::read(self.directory.join("identity.key"))?, "身份密钥")?;
        let mut salt = [0; 16];
        let mut nonce = [0; 12];
        random(&mut salt)?;
        random(&mut nonce)?;
        let mut header = [BACKUP_MAGIC, &salt, &nonce].concat();
        backup_key(password, &salt)?
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(&header),
                &mut key,
            )
            .map_err(|_| anyhow::anyhow!("无法加密身份备份"))?;
        header.extend_from_slice(&key);
        atomic_write(path, &header, false)
    }

    pub fn import_identity(&self, path: &Path, password: &str) -> Result<Identity> {
        ensure!(fs::metadata(path)?.len() <= 1024, "身份备份大小无效");
        let data = fs::read(path)?;
        let start = BACKUP_MAGIC.len() + 28;
        ensure!(
            data.starts_with(BACKUP_MAGIC) && data.len() > start + 16,
            "身份备份格式无效"
        );
        let salt = &data[BACKUP_MAGIC.len()..start - 12];
        let nonce = aead::Nonce::try_assume_unique_for_key(&data[start - 12..start])
            .map_err(|_| anyhow::anyhow!("身份备份无效"))?;
        let mut encrypted = data[start..].to_vec();
        let key = backup_key(password, salt)?
            .open_in_place(nonce, aead::Aad::from(&data[..start]), &mut encrypted)
            .map_err(|_| anyhow::anyhow!("备份口令错误或文件已损坏"))?;
        let identity = Identity::parse(key)?;
        atomic_write(
            &self.directory.join("identity.key"),
            &protect(key, "身份密钥")?,
            true,
        )?;
        Ok(identity)
    }
}

fn random(bytes: &mut [u8]) -> Result<()> {
    SystemRandom::new()
        .fill(bytes)
        .map_err(|_| anyhow::anyhow!("无法生成安全随机数"))
}

fn new_key() -> Result<Vec<u8>> {
    Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
        .map(|doc| doc.as_ref().to_vec())
        .map_err(|_| anyhow::anyhow!("无法生成身份私钥"))
}

fn backup_key(password: &str, salt: &[u8]) -> Result<aead::LessSafeKey> {
    let mut key = [0u8; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        NonZeroU32::new(600_000).unwrap(),
        salt,
        password.as_bytes(),
        &mut key,
    );
    aead::UnboundKey::new(&aead::AES_256_GCM, &key)
        .map(aead::LessSafeKey::new)
        .map_err(|_| anyhow::anyhow!("无法生成备份密钥"))
}

fn atomic_write(path: &Path, bytes: &[u8], replace: bool) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    if replace {
        file.persist(path)?;
    } else {
        file.persist_noclobber(path)?;
    }
    Ok(())
}

#[cfg(not(windows))]
fn protect(key: &[u8], _label: &str) -> Result<Vec<u8>> {
    Ok(key.to_vec())
}

#[cfg(not(windows))]
fn unprotect(key: &[u8], _label: &str) -> Result<Vec<u8>> {
    Ok(key.to_vec())
}

#[cfg(windows)]
fn protect(key: &[u8], label: &str) -> Result<Vec<u8>> {
    pigeon_protocol::dpapi(key, true, label)
}

#[cfg(windows)]
fn unprotect(key: &[u8], label: &str) -> Result<Vec<u8>> {
    pigeon_protocol::dpapi(key, false, label)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_tree_subscriptions_apply_to_new_children_and_allow_overrides() {
        let parent = |id| match id {
            2 => Some(1),
            3 | 4 => Some(2),
            _ => None,
        };
        let mut subscriptions = ChannelSubscriptions::default();
        assert!(subscriptions.includes(2, parent));
        subscriptions.set_branch(2, [3], false);
        assert!(!subscriptions.includes(4, parent));
        assert!(subscriptions.includes(1, parent));
        subscriptions.channels.insert(3, true);
        assert!(subscriptions.includes(3, parent));
        assert!(!subscriptions.includes(2, parent));
        subscriptions.set_branch(2, [3, 4], true);
        assert!(subscriptions.includes(4, parent));
        assert!(!subscriptions.channels.contains_key(&3));
    }

    #[test]
    fn overlay_upgrade_keeps_enabled_panels_and_applies_new_layout() -> Result<()> {
        let prefs: OverlayPreferences = serde_json::from_str(
            r#"{"enabled":true,"performance":true,"hide_idle":false,"show_text":false,"background_transparency":72}"#,
        )?;
        assert!(prefs.enabled && prefs.show_performance() && prefs.auto_hide_voice);
        assert_eq!(prefs.position, OverlayPosition::TopLeft);
        assert_eq!(prefs.metrics, OverlayMetrics::default());
        assert_eq!(prefs.background_transparency, 72);
        assert!(!prefs.show_text);
        Ok(())
    }

    #[test]
    fn legacy_profiles_get_push_to_talk_and_keep_their_bookmarks() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = ProfileStore::open(directory.path().to_owned())?;
        fs::write(
            directory.path().join("profile.json"),
            br#"{
          "name":"Alice", "ptt_key":119,
          "bookmarks":[{"address":"localhost:49000","name":"Test"}]
        }"#,
        )?;
        let mut profile = store.profile()?;
        assert_eq!(profile.preferences.voice_mode, VoiceMode::PushToTalk);
        assert_eq!(profile.preferences.application_volume, 50);
        assert_eq!(profile.preferences.noise_reduction, NoiseReduction::Off);
        assert!(!profile.preferences.echo_cancellation);
        assert!(!profile.preferences.keyboard_suppression);
        assert_eq!(profile.ptt_key, Some(119));
        assert_eq!(profile.bookmarks[0].nickname, None);
        assert!(profile.preferences.auto_reconnect);
        assert!(profile.preferences.save_server_passwords);
        assert!(profile.preferences.page_animations);
        assert!(!profile.preferences.overlay.enabled);
        assert!(!profile.preferences.overlay.performance);
        assert_eq!(profile.preferences.overlay.background_transparency, 45);
        assert!(profile.preferences.overlay.voice && profile.preferences.overlay.messages);
        assert!(profile.preferences.notifications.enabled);
        assert!(profile.preferences.notifications.server_joined);
        assert!(profile.preferences.notifications.server_left);
        assert!(!profile.preferences.notifications.peer_server_joined);
        assert!(!profile.preferences.notifications.peer_server_left);
        assert!(profile.preferences.notifications.channel_joined);
        assert!(profile.preferences.notifications.channel_switched);
        assert!(profile.preferences.notifications.channel_left);
        assert!(profile.preferences.notifications.peer_channel_joined);
        assert!(profile.preferences.notifications.peer_channel_left);
        assert!(profile.preferences.notifications.mic_off);
        assert!(profile.preferences.notifications.mic_on);
        assert!(profile.preferences.notifications.default_sounds.is_empty());
        profile.preferences.voice_mode = VoiceMode::VoiceActivation;
        profile.preferences.output_volume = 62;
        profile.preferences.application_volume = 212;
        profile.preferences.page_animations = false;
        profile.preferences.overlay.enabled = true;
        profile.preferences.overlay.performance = true;
        profile.preferences.overlay.show_text = false;
        profile.preferences.overlay.background_transparency = 100;
        profile.preferences.overlay.auto_hide_voice = false;
        profile.preferences.overlay.position = OverlayPosition::BottomLeft;
        profile.preferences.overlay.metrics.graph = false;
        profile.preferences.sidebar_width = 332;
        profile.preferences.notifications.enabled = false;
        profile.preferences.notifications.volume = 42;
        profile.bookmarks[0].nickname = Some("Squad".into());
        store.save(&profile)?;
        let saved = store.profile()?;
        assert_eq!(saved.preferences.voice_mode, VoiceMode::VoiceActivation);
        assert_eq!(saved.preferences.output_volume, 62);
        assert_eq!(saved.preferences.application_volume, 200);
        assert!(!saved.preferences.page_animations);
        assert_eq!(saved.preferences.overlay, profile.preferences.overlay);
        assert_eq!(saved.preferences.sidebar_width, 332);
        assert!(!saved.preferences.notifications.enabled);
        assert_eq!(saved.preferences.notifications.volume, 42);
        assert_eq!(saved.bookmarks[0].nickname.as_deref(), Some("Squad"));
        Ok(())
    }

    #[test]
    fn legacy_notification_toggles_migrate_and_default_fallbacks_persist() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = ProfileStore::open(directory.path().to_owned())?;
        fs::write(
            directory.path().join("profile.json"),
            r#"{
              "preferences": {
                "notifications": {
                  "enabled": true,
                  "volume": 120,
                  "own_server": false,
                  "own_channel": false,
                  "peer_server": true,
                  "peer_channel": false,
                  "mic": false,
                  "channel_left": true,
                  "default_sounds": ["mention", "BAD KEY!", "peer_channel_joined"]
                }
              }
            }"#,
        )?;
        let mut profile = store.profile()?;
        let n = &profile.preferences.notifications;
        assert_eq!(n.volume, 100);
        assert!(!n.server_joined && !n.server_left);
        assert!(n.peer_server_joined && n.peer_server_left);
        assert!(!n.channel_joined && !n.channel_switched && n.channel_left);
        assert!(!n.peer_channel_joined && !n.peer_channel_left);
        assert!(!n.mic_off && !n.mic_on);
        assert_eq!(
            n.default_sounds,
            BTreeSet::from(["mention".to_owned(), "peer_channel_joined".to_owned()])
        );
        profile.preferences.notifications.mic_on = true;
        profile
            .preferences
            .notifications
            .default_sounds
            .insert("output_test".into());
        store.save(&profile)?;
        let reloaded = store.profile()?;
        assert_eq!(
            reloaded.preferences.notifications,
            profile.preferences.notifications
        );
        let muted_v061: NotificationPreferences =
            serde_json::from_str(r#"{"channel_joined":false,"channel_left":false}"#)?;
        assert!(!muted_v061.channel_switched);
        let partial_v061: NotificationPreferences =
            serde_json::from_str(r#"{"channel_joined":true,"channel_left":false}"#)?;
        assert!(partial_v061.channel_switched);
        Ok(())
    }

    #[test]
    fn encrypted_backup_round_trip_preserves_identity_and_rejects_wrong_password() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let original = ProfileStore::open(directory.path().join("original"))?;
        let recovered = ProfileStore::open(directory.path().join("recovered"))?;
        let id = original.identity()?.fingerprint();
        let previous = recovered.identity()?.fingerprint();
        let path = directory.path().join("backup.pcid");
        let password = "pigeonchat test recovery phrase";
        original.export_identity(&path, password)?;
        assert!(
            !fs::read(&path)?
                .windows(32)
                .any(|bytes| bytes == original.identity().unwrap().public_key())
        );
        assert!(recovered.import_identity(&path, "wrong").is_err());
        assert_eq!(recovered.identity()?.fingerprint(), previous);
        assert_eq!(
            recovered.import_identity(&path, password)?.fingerprint(),
            id
        );
        assert_eq!(recovered.identity()?.fingerprint(), id);
        assert!(original.export_identity(&path, password).is_err());
        Ok(())
    }

    #[test]
    fn saved_server_passwords_round_trip_and_cleanup_on_empty() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = ProfileStore::open(directory.path().to_owned())?;
        assert!(store.server_passwords()?.is_empty());

        let mut passwords = BTreeMap::new();
        passwords.insert("127.0.0.1:49000".into(), "alpha-secret-42".into());
        passwords.insert("voice.example.com:49001".into(), "beta-pass!".into());
        store.save_server_passwords(&passwords)?;

        let path = directory.path().join("server_passwords.dat");
        assert!(path.exists());
        #[cfg(windows)]
        assert!(
            !fs::read(&path)?
                .windows("alpha-secret-42".len())
                .any(|bytes| bytes == b"alpha-secret-42")
        );

        let loaded = store.server_passwords()?;
        assert_eq!(loaded, passwords);

        store.save_server_passwords(&BTreeMap::new())?;
        assert!(!path.exists());
        assert!(store.server_passwords()?.is_empty());
        Ok(())
    }

    #[test]
    fn desktop_colors_round_trip_without_requiring_new_fields_in_legacy_profiles() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = ProfileStore::open(directory.path().to_owned())?;
        fs::write(
            directory.path().join("profile.json"),
            r#"{"preferences":{"compact":true}}"#,
        )?;
        let mut profile = store.profile()?;
        let prefs = &mut profile.preferences;
        assert!(prefs.accent_color.is_none());
        assert!(prefs.light_colors.is_empty() && prefs.dark_colors.is_empty());
        prefs.accent_color = Some(0x99ff77);
        prefs.light_colors.insert("chat".into(), 0xffffff);
        prefs.dark_colors.insert("chat".into(), 0);
        prefs.dark_colors.insert("invalid".into(), 0x1000000);
        store.save(&profile)?;
        let saved = store.profile()?.preferences;
        assert!(saved.compact);
        assert_eq!(saved.accent_color, Some(0x99ff77));
        assert_eq!(saved.light_colors["chat"], 0xffffff);
        assert_eq!(saved.dark_colors["chat"], 0);
        assert!(!saved.dark_colors.contains_key("invalid"));
        Ok(())
    }

    #[test]
    fn window_state_persists_clamps_and_defaults_for_legacy_profiles() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = ProfileStore::open(directory.path().to_owned())?;

        // Legacy profile without `window` or `subwindow_sizes` fields gets clean defaults.
        fs::write(
            directory.path().join("profile.json"),
            r#"{"name":"Old","preferences":{"sidebar_width":280}}"#,
        )?;
        let legacy = store.profile()?;
        assert_eq!(legacy.preferences.window, WindowState::default());
        assert!(legacy.preferences.subwindow_sizes.is_empty());

        // Custom sizes and maximized flag survive save/load, and out-of-range values clamp cleanly.
        let mut profile = legacy;
        profile.preferences.window = WindowState {
            width: 1440,
            height: 900,
            maximized: true,
        };
        profile.preferences.subwindow_sizes.insert(
            "media".into(),
            WindowState {
                width: 1200,
                height: 820,
                maximized: false,
            },
        );
        profile.preferences.subwindow_sizes.insert(
            "tiny".into(),
            WindowState {
                width: 50,
                height: 40,
                maximized: false,
            },
        );
        store.save(&profile)?;

        let loaded = store.profile()?;
        assert_eq!(
            loaded.preferences.window,
            WindowState {
                width: 1440,
                height: 900,
                maximized: true,
            }
        );
        assert_eq!(
            loaded.preferences.subwindow_sizes.get("media").copied(),
            Some(WindowState {
                width: 1200,
                height: 820,
                maximized: false,
            })
        );
        assert_eq!(
            loaded.preferences.subwindow_sizes.get("tiny").copied(),
            Some(WindowState {
                width: 240,
                height: 180,
                maximized: false,
            })
        );

        // Extreme main window sizes clamp to valid bounds on load.
        fs::write(
            directory.path().join("profile.json"),
            r#"{"preferences":{"window":{"width":100,"height":9999,"maximized":false}}}"#,
        )?;
        let clamped = store.profile()?;
        assert_eq!(
            clamped.preferences.window,
            WindowState {
                width: WindowState::MIN_WIDTH,
                height: WindowState::MAX_HEIGHT,
                maximized: false,
            }
        );
        Ok(())
    }
}
