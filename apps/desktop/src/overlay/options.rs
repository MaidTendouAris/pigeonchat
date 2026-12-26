//! Per-profile Windows-only settings, separate from portable account data.
use super::Overlay;
use crate::workspace::Workspace;
use gpui_kit::{Context, PathPromptOptions};
use pigeon_client::{OverlayPreferences, ProfileStore};
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Default, Clone, Copy, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Detection {
    #[default]
    Automatic,
    Fullscreen,
    Registered,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Extra {
    pub cpu_temp: bool,
    pub gpu_temp: bool,
    pub cpu_frequency: bool,
    pub gpu_frequency: bool,
    pub cpu_power: bool,
    pub gpu_power: bool,
    pub vram_frequency: bool,
    pub gpu_fan: bool,
    pub game_cpu: bool,
    pub game_gpu: bool,
    pub game_ram: bool,
    pub game_vram: bool,
}

impl Extra {
    pub fn gpu_sensors(self) -> bool {
        self.gpu_temp || self.gpu_frequency || self.vram_frequency || self.gpu_fan || self.gpu_power
    }

    pub fn enabled(self, prefs: OverlayPreferences) -> bool {
        prefs.performance && (prefs.metrics.any() || self != Self::default())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub(crate) struct Options {
    pub scale: u8,
    pub detection: Detection,
    pub games: Vec<PathBuf>,
    pub extra: Extra,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            scale: 100,
            detection: Detection::Automatic,
            games: Vec::new(),
            extra: Extra::default(),
        }
    }
}

impl Options {
    fn path(store: &ProfileStore) -> PathBuf {
        store.update_path().with_file_name("desktop-overlay.json")
    }

    fn load(store: &ProfileStore, prefs: OverlayPreferences) -> Self {
        let mut result: Self = std::fs::read(Self::path(store))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_else(|| Self {
                // Preserve existing custom layouts. Offer thermal readings and
                // clocks when enabling a new monitor for the first time.
                extra: Extra {
                    cpu_temp: !prefs.performance && prefs.metrics.cpu,
                    gpu_temp: !prefs.performance && prefs.metrics.gpu,
                    cpu_frequency: !prefs.performance && prefs.metrics.cpu,
                    gpu_frequency: !prefs.performance && prefs.metrics.gpu,
                    ..Default::default()
                },
                ..Default::default()
            });
        result.scale = result.scale.clamp(60, 200);
        result.games.retain(|p| executable(p));
        result
    }

    fn save(&self, store: &ProfileStore) -> anyhow::Result<()> {
        let path = Self::path(store);
        let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        serde_json::to_writer_pretty(&mut temp, self)?;
        temp.flush()?;
        temp.persist(path)?;
        Ok(())
    }

    pub fn registered(&self, path: &Path) -> bool {
        self.games
            .iter()
            .any(|entry| entry.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
    }
}

fn executable(path: &Path) -> bool {
    path.is_absolute()
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

impl Overlay {
    pub fn load(store: &ProfileStore, prefs: OverlayPreferences) -> Self {
        Self {
            options: Options::load(store, prefs),
            ..Default::default()
        }
    }
}

impl Workspace {
    pub(crate) fn save_overlay_options(&mut self) {
        if let Err(error) = self.overlay.options.save(&self.store) {
            self.inform(localized!(
                "无法保存覆盖设置：{error}",
                "Cannot save overlay settings · {error}"
            ));
        }
    }

    pub(crate) fn add_overlay_game(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(crate::i18n::tr("选择游戏主程序 (.exe)").into()),
        });
        cx.spawn(async move |weak, cx| {
            let Ok(result) = picked.await else { return };
            let _ = weak.update(cx, |this, cx| {
                match result {
                    Ok(Some(paths)) => {
                        let mut invalid = false;
                        for path in paths {
                            if !executable(&path) {
                                invalid = true;
                            } else if !this.overlay.options.registered(&path) {
                                this.overlay.options.games.push(path);
                            }
                        }
                        if invalid {
                            this.inform(crate::i18n::tr("已跳过非 .exe 文件。").to_owned());
                        }
                        this.save_overlay_options();
                    }
                    Ok(None) => return,
                    Err(error) => this.inform(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_layout_round_trips_and_preserves_existing_choices() {
        let temp = tempfile::tempdir().unwrap();
        let store = ProfileStore::open(temp.path().into()).unwrap();
        let prefs = OverlayPreferences {
            performance: true,
            ..Default::default()
        };
        let mut options = Options::load(&store, prefs);
        assert_eq!(options.extra, Extra::default());
        assert!(Options::load(&store, Default::default()).extra.cpu_temp);
        options.scale = 135;
        options.extra.gpu_power = true;
        options.games.push(r"D:\Steam\游戏\Game.exe".into());
        options.detection = Detection::Registered;
        options.save(&store).unwrap();
        assert_eq!(Options::load(&store, prefs), options);
        assert!(options.registered(Path::new(r"d:\steam\游戏\game.exe")));
        assert!(!options.registered(Path::new(r"c:\other\game.exe")));
        options.scale = 0;
        options.save(&store).unwrap();
        assert_eq!(Options::load(&store, prefs).scale, 60);
    }
}
