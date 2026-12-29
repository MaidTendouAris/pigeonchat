use gpui_kit::{
    App, Rgba,
    component::{Theme, ThemeMode},
};
use pigeon_client::{Appearance, Preferences};
use std::cell::Cell;
mod colors;
pub(crate) use colors::{ColorRole, overrides, overrides_mut};

pub(crate) fn dark() -> bool {
    DARK.get()
}
thread_local! {
    static DARK: Cell<bool> = const { Cell::new(false) };
    static ACCENT: Cell<Option<Palette>> = const { Cell::new(None) };
}

// Raw user colors must never pass through rgb(): it maps application tokens
// (including white, black and the default blue) to their current theme colors.
pub(crate) fn packed(color: Rgba) -> u32 {
    let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u32;
    (byte(color.r) << 16) | (byte(color.g) << 8) | byte(color.b)
}

fn mix(from: u32, to: u32, amount: f32) -> u32 {
    packed(gpui_kit::rgb(from).blend(gpui_kit::rgb(to).opacity(amount)))
}

fn luminance(color: u32) -> f32 {
    let linear = |byte: u8| {
        let s = f32::from(byte) / 255.;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    let [_, r, g, b] = color.to_be_bytes();
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

pub(crate) fn foreground(fill: u32) -> Rgba {
    // Choose the higher contrast of opaque black and white.
    gpui_kit::rgb(if luminance(fill) > 0.1791288 {
        0
    } else {
        0xffffff
    })
}

/// Preserve the hue and adjust only as far as needed for readable small text.
fn readable(seed: u32, surface: u32, dark: bool) -> u32 {
    let background = luminance(surface) + 0.05;
    let passes = |color| {
        let value = luminance(color) + 0.05;
        if dark {
            value >= 4.5 * background
        } else {
            background >= 4.5 * value
        }
    };
    if passes(seed) {
        return seed;
    }
    let end = if dark { 0xffffff } else { 0 };
    let (mut low, mut high) = (0., 1.);
    for _ in 0..9 {
        let mid = (low + high) / 2.;
        if passes(mix(seed, end, mid)) {
            high = mid;
        } else {
            low = mid;
        }
    }
    mix(seed, end, high)
}

/// Derived only when the color or window appearance changes, never per row.
#[derive(Clone, Copy)]
struct Palette {
    fill: u32,
    hover: u32,
    pressed: u32,
    ink: u32,
    soft: u32,
    soft_hover: u32,
    soft_pressed: u32,
    border: u32,
    ring: u32,
    rail: u32,
    rail_tile: u32,
    rail_hover: u32,
    rail_edge: u32,
    rail_text: u32,
}

fn highlight(fill: u32) -> u32 {
    match luminance(fill) {
        l if l < 0.035 || (0.1791288..0.65).contains(&l) => 0xffffff,
        _ => 0,
    }
}

impl Palette {
    fn new(fill: u32, dark: bool) -> Self {
        let mut hue = gpui_kit::Hsla::from(gpui_kit::rgb(fill));
        // Extremely light, dark and achromatic colors still need a visible tint.
        hue.l = if dark { 0.62 } else { 0.44 };
        let tint = packed(hue.to_rgb());
        let base = if dark { 0x313338 } else { 0xffffff };
        let soft_pressed = mix(base, tint, if dark { 0.26 } else { 0.24 });
        let ink = readable(fill, soft_pressed, dark);
        let highlight = highlight(fill);
        Self {
            fill,
            hover: mix(fill, highlight, 0.09),
            pressed: mix(fill, highlight, 0.17),
            ink,
            soft: mix(base, tint, 0.14),
            soft_hover: mix(base, tint, 0.19),
            soft_pressed,
            border: mix(base, ink, 0.38),
            ring: mix(base, ink, 0.80),
            rail: mix(0x14161b, tint, if dark { 0.08 } else { 0.18 }),
            rail_tile: mix(0x22242a, tint, 0.23),
            rail_hover: mix(0x24262e, tint, 0.39),
            rail_edge: mix(0x51545e, tint, 0.45),
            rail_text: mix(0xffffff, tint, 0.16),
        }
    }
}

pub(crate) fn apply(prefs: &Preferences, cx: &mut App) {
    let mode = match prefs.appearance {
        Appearance::System => ThemeMode::from(cx.window_appearance()),
        Appearance::Light => ThemeMode::Light,
        Appearance::Dark => ThemeMode::Dark,
    };
    DARK.set(mode.is_dark());
    Theme::change(mode, None, cx);
    apply_colors(prefs, cx);
}

pub(crate) fn apply_colors(prefs: &Preferences, cx: &mut App) {
    ACCENT.set(
        prefs
            .accent_color
            .map(|color| Palette::new(color, DARK.get())),
    );
    colors::resolve(prefs);
    crate::view::configure_theme(cx);
}

pub(crate) fn fill() -> Rgba {
    ACCENT
        .get()
        .map_or_else(|| rgb(crate::view::BLUE), |p| gpui_kit::rgb(p.fill))
}

pub(crate) fn on_fill() -> Rgba {
    ACCENT
        .get()
        .map_or_else(|| rgb(crate::view::PAPER), |p| foreground(p.fill))
}

pub(crate) fn rgb(value: u32) -> Rgba {
    use crate::view::{
        BLUE, BLUE_BG, CLOUD, DIM, GREEN, GREEN_BG, INK, LINE, MUTED, PAPER, RED, RED_BG, WASH,
    };
    if value == LINE {
        return ColorRole::Divider.color();
    }
    if let Some(p) = ACCENT.get() {
        let custom = match value {
            BLUE => Some(p.ink),
            BLUE_BG | 0xe8f1ff | 0xeef4ff => Some(p.soft),
            0xd7e6ff => Some(p.soft_hover),
            0xc9dcfc | 0xc2dcff | 0xc5dbfd => Some(p.soft_pressed),
            0x204fa8 | 0x1e55bd | 0x2a69dc => Some(p.hover),
            0x173e89 => Some(p.pressed),
            0xb6d2ff | 0xadc8fb | 0x82aef7 => Some(p.border),
            0x92b9ff => Some(p.ring),
            0x172b4a => Some(p.rail),
            0x263e60 => Some(p.rail_tile),
            0x345d9d => Some(p.rail_hover),
            0x425775 | 0x344e71 | 0x3b5e96 | 0x557eb8 => Some(p.rail_edge),
            0xdce8ff | 0xc9dcfa | 0xcde1ff => Some(p.rail_text),
            0x6196fb | 0x7aa8ff => Some(p.border),
            _ => None,
        };
        if let Some(color) = custom {
            return gpui_kit::rgb(color);
        }
    }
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
            0xc6d3e2 => 0x464a53,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: u32, b: u32) -> f32 {
        let (a, b) = (luminance(a) + 0.05, luminance(b) + 0.05);
        a.max(b) / a.min(b)
    }

    #[test]
    fn accent_contrast_covers_both_modes_neutrals_and_saturated_colors() {
        let levels = [0, 4, 38, 85, 117, 118, 130, 170, 220, 251, 255];
        for fill in levels.into_iter().flat_map(|r| {
            levels
                .into_iter()
                .flat_map(move |g| levels.into_iter().map(move |b| r << 16 | g << 8 | b))
        }) {
            for dark in [false, true] {
                let palette = Palette::new(fill, dark);
                assert_eq!(palette.fill, fill);
                for bg in [palette.fill, palette.hover, palette.pressed] {
                    assert!(
                        contrast(packed(foreground(fill)), bg) >= 4.5,
                        "button #{fill:06X} on {bg:06X}"
                    );
                }
                for bg in [
                    palette.soft,
                    palette.soft_hover,
                    palette.soft_pressed,
                    if dark { 0x313338 } else { 0xf1f5fa },
                ] {
                    assert!(
                        contrast(palette.ink, bg) >= 4.5,
                        "accent #{fill:06X} on {bg:06X}"
                    );
                }
            }
        }
    }
}
