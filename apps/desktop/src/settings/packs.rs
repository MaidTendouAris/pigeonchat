//! Pack files are validated in memory. No archive entry is ever extracted.
use super::{Look, Sound, Workspace, action, card, row, secondary};
use crate::i18n::tr;
use anyhow::{Context as _, Result, ensure};
use gpui_kit::{component::Disableable, *};
use pigeon_audio::SoundBank;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
use zip::ZipArchive;

const MAX_ARCHIVE: u64 = 32 * 1024 * 1024;
const MAX_WAV: u64 = 4 * 1024 * 1024;

#[derive(Deserialize)]
struct Manifest {
    version: u32,
    name: String,
    #[serde(default)]
    author: String,
    sounds: BTreeMap<String, String>,
}

struct Pack {
    title: String,
    bank: SoundBank,
}

fn decode_wav(bytes: &[u8]) -> Result<Arc<[f32]>> {
    use hound::{SampleFormat, WavReader};
    let mut reader = WavReader::new(Cursor::new(bytes))?;
    let spec = reader.spec();
    let rate = spec.sample_rate;
    let channels = spec.channels as usize;
    ensure!(
        (1..=2).contains(&channels) && (8000..=96000).contains(&rate),
        "需要 8–96 kHz 的单声道或双声道 WAV"
    );
    let frames = reader.duration() as usize;
    ensure!(
        (1..=rate as usize * 5).contains(&frames),
        "音效不能为空或超过 5 秒"
    );
    let samples = match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Int, bits @ (8 | 16 | 24 | 32)) => {
            let scale = (1u64 << (bits - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|v| v.map(|n| n as f32 / scale))
                .collect::<Result<Vec<_>, _>>()?
        }
        (SampleFormat::Float, 32) => reader.samples::<f32>().collect::<Result<Vec<_>, _>>()?,
        _ => anyhow::bail!("请使用 PCM 或 32 位浮点 WAV"),
    };
    ensure!(
        samples.len() == frames * channels && samples.iter().all(|v| v.is_finite()),
        "WAV 采样无效"
    );
    let mono: Vec<f32> = samples
        .chunks_exact(channels)
        .map(|frame| frame.iter().map(|s| s.clamp(-1., 1.)).sum::<f32>() / channels as f32)
        .collect();
    let target = pigeon_protocol::RATE as usize;
    let output_len = (frames * target).div_ceil(rate as usize);
    // Convert once on the import worker. Taper the first/last 2 ms to avoid clicks.
    let mut output = Vec::with_capacity(output_len);
    let fade = (target / 500).min(output_len / 4).max(1);
    for i in 0..output_len {
        let x = i * rate as usize;
        let left = x / target;
        let mix = (x % target) as f32 / target as f32;
        let next = mono[(left + 1).min(frames - 1)];
        let gain = i.min(output_len - 1 - i).min(fade) as f32 / fade as f32;
        output.push((mono[left] + (next - mono[left]) * mix) * gain);
    }
    Ok(output.into())
}

fn safe_path(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 512
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, ':' | '\\'))
        && name.split('/').all(|p| !matches!(p, "" | "." | ".."))
}
type Archive<'a> = ZipArchive<Cursor<&'a [u8]>>;
fn read_entry(zip: &mut Archive<'_>, name: &str, limit: u64) -> Result<Vec<u8>> {
    let file = zip
        .by_name(name)
        .with_context(|| format!("找不到文件 {name}"))?;
    let size = file.size();
    ensure!(
        size <= limit && !file.is_dir(),
        "文件过大或不是普通文件 {name}"
    );
    let mut data = Vec::with_capacity(size as usize);
    file.take(limit + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 == size, "文件大小不符 {name}");
    Ok(data)
}
fn decode_archive(data: &[u8]) -> Result<Pack> {
    ensure!((data.len() as u64) <= MAX_ARCHIVE, "音效包不能超过 32 MiB");
    let mut zip = ZipArchive::new(Cursor::new(data)).context("需要无密码 ZIP 音效包")?;
    ensure!(zip.len() <= 128, "压缩包最多允许 128 项");
    let mut manifest = None;
    let mut total = 0u64;
    for i in 0..zip.len() {
        let file = zip.by_index_raw(i)?;
        let name = file.name();
        ensure!(
            safe_path(name.trim_end_matches('/')) && !file.is_symlink() && !file.encrypted(),
            "不支持加密、链接或非法文件路径"
        );
        total = total.saturating_add(file.size());
        ensure!(total <= 64 * 1024 * 1024, "解压后不得超过 64 MiB");
        if !file.is_dir() && (name == "manifest.json" || name.ends_with("/manifest.json")) {
            ensure!(manifest.is_none(), "包中只能有一份 manifest.json");
            manifest = Some(name.to_owned());
        }
    }
    let name = manifest.context("找不到 manifest.json")?;
    let prefix = name.strip_suffix("manifest.json").unwrap();
    let json = read_entry(&mut zip, &name, 32 * 1024)?;
    let manifest: Manifest =
        serde_json::from_slice(json.strip_prefix(&[239, 187, 191]).unwrap_or(&json))
            .context("无法解析 manifest.json")?;
    ensure!(manifest.version == 1, "仅支持音效包版本 1");
    let title = manifest.name.trim();
    let author = manifest.author.trim();
    ensure!(
        !title.is_empty()
            && [title, author]
                .iter()
                .all(|v| v.chars().count() <= 64 && !v.chars().any(char::is_control)),
        "名称或作者无效"
    );
    let title = if author.is_empty() {
        title.to_owned()
    } else {
        format!("{title} · {author}")
    };
    let mut bank = SoundBank::new();
    let mut waves: HashMap<String, Arc<[f32]>> = HashMap::new();
    for (key, path) in manifest.sounds {
        let Some(kind) = Sound::from_key(&key) else {
            continue;
        };
        ensure!(
            safe_path(&path) && path.to_ascii_lowercase().ends_with(".wav"),
            "音效 {key} 需要相对 WAV 路径"
        );
        let clip = if let Some(clip) = waves.get(&path) {
            clip.clone()
        } else {
            let data = read_entry(&mut zip, &format!("{prefix}{path}"), MAX_WAV)?;
            let clip = decode_wav(&data).with_context(|| format!("无法读取 {path}"))?;
            waves.insert(path, clip.clone());
            clip
        };
        bank.insert(kind, clip);
    }
    ensure!(
        !bank.is_empty(),
        "没有识别到可用音效，请核对 sounds 中的事件名"
    );
    Ok(Pack { title, bank })
}

fn load(source: &Path, destination: Option<&Path>) -> Result<Pack> {
    let mut data = Vec::new();
    fs::File::open(source)?
        .take(MAX_ARCHIVE + 1)
        .read_to_end(&mut data)?;
    let pack = decode_archive(&data)?;
    if let Some(path) = destination {
        let parent = path.parent().context("缺少本地配置目录")?;
        fs::create_dir_all(parent)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        tmp.write_all(&data)?;
        tmp.persist(path)?;
    }
    Ok(pack)
}

#[derive(Default)]
pub(crate) struct PackState {
    title: Option<String>,
    bank: SoundBank,
    busy: bool,
    error: Option<String>,
}
impl PackState {
    pub(crate) fn in_pack(&self, s: Sound) -> bool {
        self.bank.contains_key(&s)
    }
    pub(crate) fn restore(path: PathBuf, w: &mut Window, cx: &mut Context<Workspace>) -> Self {
        if !path.exists() {
            return Self::default();
        }
        Self::begin(path, None, w, cx);
        Self {
            busy: true,
            ..Default::default()
        }
    }
    fn begin(
        source: PathBuf,
        destination: Option<PathBuf>,
        w: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let fresh_import = destination.is_some();
        let executor = cx.background_executor().clone();
        cx.spawn_in(w, async move |weak, cx| {
            let result = executor
                .spawn(async move { load(&source, destination.as_deref()) })
                .await;
            let _ = weak.update_in(cx, |ws, _, cx| {
                ws.apply_sound_pack(result, fresh_import);
                cx.notify();
            });
        })
        .detach();
    }
}
impl Workspace {
    pub(crate) fn sound_uses_default(&self, sound: Sound) -> bool {
        self.profile
            .preferences
            .notifications
            .default_sounds
            .contains(sound.key())
    }
    pub(crate) fn sound_uses_pack(&self, sound: Sound) -> bool {
        self.sound_pack.in_pack(sound) && !self.sound_uses_default(sound)
    }
    fn sync_sound_bank(&self) {
        let fallbacks = &self.profile.preferences.notifications.default_sounds;
        let active: SoundBank = self
            .sound_pack
            .bank
            .iter()
            .filter(|(sound, _)| !fallbacks.contains(sound.key()))
            .map(|(&sound, clip)| (sound, clip.clone()))
            .collect();
        self.audio.set_sound_bank(active);
    }
    pub(crate) fn set_sound_fallback(&mut self, sound: Sound, fallback: bool) {
        let fallbacks = &mut self.profile.preferences.notifications.default_sounds;
        let changed = if fallback {
            fallbacks.insert(sound.key().to_owned())
        } else {
            fallbacks.remove(sound.key())
        };
        if changed {
            self.sync_sound_bank();
            self.persist();
        }
    }
    pub(crate) fn clear_sound_fallbacks(&mut self) {
        if !self
            .profile
            .preferences
            .notifications
            .default_sounds
            .is_empty()
        {
            self.profile
                .preferences
                .notifications
                .default_sounds
                .clear();
            self.sync_sound_bank();
            self.persist();
        }
    }
    fn apply_sound_pack(&mut self, result: Result<Pack>, clear_fallbacks: bool) {
        self.sound_pack.busy = false;
        match result {
            Ok(pack) => {
                self.sound_pack.title = Some(pack.title);
                self.sound_pack.bank = pack.bank;
                self.sound_pack.error = None;
                if clear_fallbacks
                    && !self
                        .profile
                        .preferences
                        .notifications
                        .default_sounds
                        .is_empty()
                {
                    self.profile
                        .preferences
                        .notifications
                        .default_sounds
                        .clear();
                    self.persist();
                }
                self.sync_sound_bank();
            }
            Err(error) => self.sound_pack.error = Some(format!("{error:#}")),
        }
    }
    fn import_sound_pack(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.sound_pack.busy {
            return;
        }
        self.sound_pack.busy = true;
        let selected = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("选择 .pcsound 或 .zip 音效包").into()),
        });
        cx.spawn_in(w, async move |weak, cx| {
            let selection = selected.await;
            let _ = weak.update_in(cx, |ws, w, cx| {
                ws.sound_pack.busy = false;
                match selection {
                    Ok(Ok(Some(paths))) => {
                        if let Some(source) = paths.into_iter().next() {
                            ws.sound_pack.busy = true;
                            PackState::begin(source, Some(ws.store.sound_pack_path()), w, cx);
                        }
                    }
                    Ok(Err(err)) => ws.sound_pack.error = Some(err.to_string()),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn reset_sound_pack(&mut self) {
        if self.sound_pack.busy {
            return;
        }
        if let Err(e) = fs::remove_file(self.store.sound_pack_path())
            && e.kind() != std::io::ErrorKind::NotFound
        {
            self.sound_pack.error = Some(e.to_string());
            return;
        }
        self.audio.set_sound_bank(Default::default());
        self.sound_pack = PackState::default();
        if !self
            .profile
            .preferences
            .notifications
            .default_sounds
            .is_empty()
        {
            self.profile
                .preferences
                .notifications
                .default_sounds
                .clear();
            self.persist();
        }
    }
    pub(super) fn sound_pack_card(&self, cx: &Context<Self>) -> Div {
        let pack = &self.sound_pack;
        let total = Sound::COUNT;
        let pack_count = pack.bank.len();
        let fallback_count = pack
            .bank
            .keys()
            .filter(|&&s| self.sound_uses_default(s))
            .count();
        let active_count = pack_count.saturating_sub(fallback_count);
        let status = if pack.busy {
            tr("正在读取音效包…")
        } else {
            pack.title.as_deref().unwrap_or(tr("内置音效"))
        };
        let summary = if fallback_count > 0 {
            localized!(
                "生效 {active_count} / {total}（{fallback_count} 项回退默认）",
                "{active_count} / {total} active ({fallback_count} default)"
            )
        } else {
            localized!(
                "已替换 {active_count} / {total}",
                "{active_count} / {total} replaced"
            )
        };
        card()
            .gap_2()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(15.))
                    .child(super::help_label(
                        "sound-pack",
                        tr("自定义音效包"),
                        tr("支持 .pcsound 和 ZIP 文件。音效包未包含的事件仍使用内置音效，也可以单独恢复某一项。"),
                    )),
            )
            .child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .max_w_full()
                            .truncate()
                            .child(status.to_owned()),
                    )
                    .child(secondary(summary)),
            )
            .child(
                row()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        action(
                            "import-sound-pack",
                            tr("导入音效包"),
                            Look::Primary,
                            cx,
                            |ws, w, cx| ws.import_sound_pack(w, cx),
                        )
                        .disabled(pack.busy),
                    )
                    .child(
                        action(
                            "reset-sound-pack",
                            tr("恢复内置音效"),
                            Look::Outline,
                            cx,
                            |ws, _, _| ws.reset_sound_pack(),
                        )
                        .disabled(pack.busy || pack.title.is_none() && pack.error.is_none()),
                    )
                    .children((fallback_count > 0).then(|| {
                        action(
                            "clear-sound-fallbacks",
                            tr("全部使用音效包"),
                            Look::Outline,
                            cx,
                            |ws, _, _| ws.clear_sound_fallbacks(),
                        )
                        .disabled(pack.busy)
                    })),
            )
            .children(
                pack.error
                    .as_ref()
                    .map(|error| super::info_box(tr("音效包未能加载"), Some(error.clone()), true)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, Cursor, Sound, Write, decode_archive, fs, load};
    use zip::{ZipWriter, write::SimpleFileOptions};
    const EXAMPLE: &[u8] = include_bytes!("../../../../docs/examples/SoftClick.pcsound");
    fn archive(path: &str, manifest: &str, extra: Option<(&str, &[u8])>) -> Vec<u8> {
        let mut z = ZipWriter::new(Cursor::new(vec![]));
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        z.start_file(path, options).unwrap();
        z.write_all(manifest.as_bytes()).unwrap();
        if let Some((path, data)) = extra {
            z.start_file(path, options).unwrap();
            z.write_all(data).unwrap();
        }
        z.finish().unwrap().into_inner()
    }
    #[test]
    fn example_import_restores_after_original_is_moved_and_bad_zip_is_atomic() {
        let temp = tempfile::tempdir().unwrap();
        let original = temp.path().join("SoftClick.pcsound");
        let destination = temp.path().join("active.pcsound");
        fs::write(&original, EXAMPLE).unwrap();
        let pack = load(&original, Some(&destination)).unwrap();
        assert_eq!(pack.title, "Soft Click · PigeonChat");
        assert_eq!(pack.bank.len(), 2);
        assert!(!pack.bank.contains_key(&Sound::Poke));
        assert_eq!(pack.bank[&Sound::MicOff].len(), 5040);
        assert_eq!(pack.bank[&Sound::Mention].len(), 8640);
        fs::write(&original, b"bad zip").unwrap();
        assert!(load(&original, Some(&destination)).is_err());
        fs::remove_file(&original).unwrap();
        assert_eq!(load(&destination, None).unwrap().bank, pack.bank);
    }
    #[test]
    fn stored_zip_bom_wrapper_and_stereo_wav_can_share_a_waveform() {
        let mut wav = Cursor::new(vec![]);
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 24000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::new(&mut wav, spec).unwrap();
        for _ in 0..2400 {
            writer.write_sample(16384i16).unwrap();
            writer.write_sample(0i16).unwrap();
        }
        writer.finalize().unwrap();
        let data = archive(
            "demo/manifest.json",
            concat!(
                "\u{feff}",
                r#"{"version":1,"name":"Demo","sounds":{"direct":"clips/test.wav","mention":"clips/test.wav","unused":"x.wav"}}"#
            ),
            Some(("demo/clips/test.wav", &wav.into_inner())),
        );
        let p = decode_archive(&data).unwrap();
        let clip = &p.bank[&Sound::Direct];
        assert!(Arc::ptr_eq(clip, &p.bank[&Sound::Mention]));
        assert_eq!(clip.len(), 4800);
        assert_eq!(clip[500], 0.25);
        assert_eq!(clip[0], 0.);
    }
    #[test]
    fn split_self_and_peer_channel_and_server_keys_decode_independently() {
        let mut wav = Cursor::new(vec![]);
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 48000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::new(&mut wav, spec).unwrap();
        for _ in 0..960 {
            writer.write_sample(8192i16).unwrap();
        }
        writer.finalize().unwrap();
        let data = archive(
            "manifest.json",
            r#"{"version":1,"name":"Split","sounds":{"server_joined":"a.wav","peer_server_joined":"a.wav","channel_joined":"a.wav","channel_switched":"a.wav","peer_channel_joined":"a.wav","peer_channel_left":"a.wav","output_test":"a.wav"}}"#,
            Some(("a.wav", &wav.into_inner())),
        );
        let p = decode_archive(&data).unwrap();
        assert_eq!(p.bank.len(), 7);
        assert!(p.bank.contains_key(&Sound::ServerJoined));
        assert!(p.bank.contains_key(&Sound::PeerServerJoined));
        assert!(p.bank.contains_key(&Sound::ChannelJoined));
        assert!(p.bank.contains_key(&Sound::ChannelSwitched));
        assert!(p.bank.contains_key(&Sound::PeerChannelJoined));
        assert!(p.bank.contains_key(&Sound::PeerChannelLeft));
        assert!(p.bank.contains_key(&Sound::OutputTest));
        assert!(!p.bank.contains_key(&Sound::ServerLeft));
        assert!(!p.bank.contains_key(&Sound::PeerServerLeft));
        assert!(!p.bank.contains_key(&Sound::ChannelLeft));
    }
    #[test]
    fn invalid_paths_versions_missing_wav_and_unknown_events_are_rejected() {
        let m = r#"{"version":1,"name":"Demo","sounds":{"mention":"file.wav"}}"#;
        for (file, body) in [
            ("../manifest.json", m.to_owned()),
            ("manifest.json", m.replace("file.wav", "../file.wav")),
            ("manifest.json", m.replace("mention", "unknown")),
            ("manifest.json", m.replace(":1", ":99")),
            ("manifest.json", m.to_owned()),
        ] {
            assert!(decode_archive(&archive(file, &body, None)).is_err())
        }
        assert!(
            decode_archive(&archive("manifest.json", m, Some(("file.wav", b"not WAV")))).is_err()
        );
    }
}
