use gpui_kit::{
    App, Rgba,
    component::{Theme, ThemeMode},
};
use pigeon_client::Appearance;
use std::cell::Cell;
thread_local! {static DARK:Cell<bool>=const{Cell::new(false)};}

pub(crate) fn apply(setting: Appearance, cx: &mut App) {
    let mode = match setting {
        Appearance::System => ThemeMode::from(cx.window_appearance()),
        Appearance::Light => ThemeMode::Light,
        Appearance::Dark => ThemeMode::Dark,
    };
    DARK.set(mode.is_dark());
    Theme::change(mode, None, cx);
    crate::view::configure_theme(cx);
    cx.refresh_windows();
}

pub(crate) fn rgb(value: u32) -> Rgba {
    use crate::view::{
        BLUE, BLUE_BG, CLOUD, DIM, GREEN, GREEN_BG, INK, LINE, MUTED, PAPER, RED, RED_BG, WASH,
    };
    let color = if !DARK.get() {
        value
    } else {
        match value {
            PAPER => 0x313338,
            WASH => 0x26282d,
            CLOUD => 0x2b2d31,
            INK => 0xf2f3f5,
            MUTED => 0xc2c7cf,
            DIM => 0xadb5c2,
            LINE | 0xc6d3e2 => 0x464a53,
            BLUE => 0x99baff,
            BLUE_BG => 0x34466b,
            GREEN => 0x64dfb6,
            GREEN_BG | 0xdaf4ea => 0x22463f,
            RED => 0xff939b,
            RED_BG => 0x542e39,
            0x172b4a => 0x1e1f22,
            0x925808 => 0xffcc75,
            0xffedbf => 0x64441a,
            0xb9cbdf => 0x4a5363,
            0xe4edf8 => 0x373c45,
            0xd7e6ff => 0x40547e,
            0xc9dcfc => 0x465e90,
            0x204fa8 | 0x1e55bd => 0x83aaff,
            0x173e89 => 0x6994e9,
            0xdce8ff | 0xc9dcfa | 0xe1efff => value,
            _ => {
                let [_, r, g, b] = value.to_be_bytes();
                if r > 205 && g > 205 && b > 205 {
                    0x3a3d44
                } else {
                    value
                }
            }
        }
    };
    gpui_kit::rgb(color)
}

#[cfg(windows)]
pub(crate) fn startup(enabled: bool, silent: bool) -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    let reg = std::path::PathBuf::from(
        std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()),
    )
    .join("System32/reg.exe");
    let mut cmd = std::process::Command::new(reg);
    cmd.creation_flags(0x08000000).args([
        if enabled { "add" } else { "delete" },
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
        "/v",
        "PigeonChat",
        "/f",
    ]);
    if enabled {
        let exe = std::env::current_exe()?;
        let command = format!(
            "\"{}\"{}",
            exe.display(),
            if silent { " --tray" } else { "" }
        );
        anyhow::ensure!(
            command.encode_utf16().count() < 260,
            "Startup path too long"
        );
        cmd.args(["/t", "REG_SZ", "/d", &command]);
    }
    anyhow::ensure!(cmd.output()?.status.success(), "Startup setting failed");
    Ok(())
}
#[cfg(not(windows))]
pub(crate) fn startup(_: bool, _: bool) -> anyhow::Result<()> {
    anyhow::bail!("Windows only")
}
