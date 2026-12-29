//! A single shared accent, with direct presets and optional fine adjustment.
use super::*;
use crate::{
    appearance::{self, ColorRole as Tone, foreground, packed},
    i18n::tr,
};
use gpui_kit::component::Icon;

const PRESETS: [u32; 8] = [
    0x235fce, 0x5865f2, 0x9254de, 0xd33d86, 0xe45442, 0xe89216, 0x119668, 0x009eb3,
];

const GROUPS: &[(&str, &[Tone])] = &[
    (
        "控件",
        &[
            Tone::Button,
            Tone::Slider,
            Tone::Focus,
            Tone::Divider,
            Tone::Badge,
        ],
    ),
    (
        "导航",
        &[
            Tone::Rail,
            Tone::ActiveServer,
            Tone::Sidebar,
            Tone::ChannelName,
            Tone::CurrentChannel,
            Tone::Members,
            Tone::MemberName,
        ],
    ),
    (
        "聊天",
        &[
            Tone::Chat,
            Tone::Text,
            Tone::MyName,
            Tone::PeerName,
            Tone::Timestamp,
            Tone::Link,
            Tone::Mention,
            Tone::MessageHover,
            Tone::Composer,
        ],
    ),
    (
        "私聊",
        &[
            Tone::Outgoing,
            Tone::OutgoingText,
            Tone::Incoming,
            Tone::IncomingText,
        ],
    ),
];

pub(crate) struct AccentEditor {
    pub open: bool,
    role: Option<Tone>,
    confirm_reset: bool,
    pub hex: Entity<InputState>,
    pub sliders: [Entity<SliderState>; 3],
}

fn describe(color: u32) -> String {
    format!("#{color:06X}")
}

fn parse_hex(value: &str) -> Option<u32> {
    let value = value.trim();
    let digits = value.strip_prefix('#').unwrap_or(value);
    if !matches!(digits.len(), 3 | 6) || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let rgb = u32::from_str_radix(digits, 16).ok()?;
    Some(if digits.len() == 3 {
        ((rgb & 0xf00) << 8 | (rgb & 0xf0) << 4 | (rgb & 0xf)) * 17
    } else {
        rgb
    })
}

fn components(color: u32) -> [f32; 3] {
    let hsl = Hsla::from(gpui_kit::rgb(color));
    [hsl.h * 360., hsl.s * 100., hsl.l * 100.]
}

impl AccentEditor {
    pub fn new(window: &mut Window, cx: &mut Context<Workspace>, prefs: &Preferences) -> Self {
        let color = prefs
            .accent_color
            .unwrap_or_else(|| packed(appearance::fill()));
        let hex = field(window, cx, "#RRGGBB", &describe(color), false);
        cx.subscribe_in(&hex, window, |ws, input, event, w, cx| {
            let finish = matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur);
            if !ws.settings.accent.open || (!finish && !matches!(event, InputEvent::Change)) {
                return;
            }
            let text = input.read(cx).value();
            // Don't commit the first three keystrokes of a six-digit value.
            if let Some(color) = parse_hex(&text)
                && (finish || text.trim().trim_start_matches('#').len() == 6)
            {
                ws.settings.accent.sync(color, finish, w, cx);
                if color != ws.settings.accent.current() || matches!(event, InputEvent::Change) {
                    ws.edit_color(color, true, cx);
                }
            }
            cx.notify();
        })
        .detach();

        let initial = components(color);
        let sliders = std::array::from_fn(|i| {
            let state = cx.new(|_| {
                SliderState::new()
                    .min(0.)
                    .max(if i == 0 { 360. } else { 100. })
                    .step(1.)
                    .default_value(initial[i])
            });
            cx.subscribe_in(&state, window, |ws, _, event, w, cx| {
                if !ws.settings.accent.open {
                    return;
                }
                let color = packed(ws.settings.accent.hsl(cx).to_rgb());
                // Leave the slider positions alone: gray has no unique hue, and
                // converting back from RGB on every tick would lose that choice.
                let hex = &ws.settings.accent.hex;
                let value = describe(color);
                if hex.read(cx).value() != value {
                    set(hex, &value, w, cx);
                }
                ws.edit_color(color, matches!(event, SliderEvent::Release(_)), cx);
                cx.notify();
            })
            .detach();
            state
        });
        Self {
            open: false,
            role: None,
            confirm_reset: false,
            hex,
            sliders,
        }
    }

    fn current(&self) -> u32 {
        packed(self.role.map_or_else(appearance::fill, Tone::color))
    }

    fn refresh(&mut self, w: &mut Window, cx: &mut App) {
        self.confirm_reset = false;
        self.sync(self.current(), true, w, cx);
    }

    fn select(&mut self, role: Option<Tone>, w: &mut Window, cx: &mut App) {
        self.role = role;
        self.open = true;
        self.refresh(w, cx);
    }

    fn hsl(&self, cx: &App) -> Hsla {
        let [h, s, l] = self
            .sliders
            .each_ref()
            .map(|state| state.read(cx).value().start());
        hsla(h / 360., s / 100., l / 100., 1.)
    }

    fn sync(&self, color: u32, rewrite: bool, w: &mut Window, cx: &mut App) {
        if rewrite {
            set(&self.hex, &describe(color), w, cx);
        }
        for (slider, value) in self.sliders.iter().zip(components(color)) {
            slider.update(cx, |state, cx| state.set_value(value, w, cx));
        }
    }
}

impl Workspace {
    pub(crate) fn refresh_appearance(&mut self, w: &mut Window, cx: &mut App) {
        appearance::apply(&self.profile.preferences, cx);
        self.settings.accent.refresh(w, cx);
    }

    fn edit_color(&mut self, color: u32, save: bool, cx: &mut App) {
        self.settings.accent.confirm_reset = false;
        let prefs = &mut self.profile.preferences;
        let changed = if let Some(role) = self.settings.accent.role {
            let colors = appearance::overrides_mut(prefs);
            if let Some(old) = colors.get_mut(role.key()) {
                std::mem::replace(old, color) != color
            } else {
                colors.insert(role.key().into(), color);
                true
            }
        } else {
            prefs.accent_color.replace(color) != Some(color)
        };
        if changed {
            appearance::apply_colors(prefs, cx);
        }
        if save {
            self.persist();
        }
    }

    fn choose_accent(&mut self, color: Option<u32>, w: &mut Window, cx: &mut App) {
        self.profile.preferences.accent_color = color;
        self.save_colors(w, cx);
    }

    fn save_colors(&mut self, w: &mut Window, cx: &mut App) {
        appearance::apply_colors(&self.profile.preferences, cx);
        self.settings.accent.refresh(w, cx);
        self.persist();
    }

    pub(super) fn accent_settings(&self, cx: &Context<Self>) -> Div {
        let current = packed(appearance::fill());
        let editor = &self.settings.accent;
        let open = editor.open && editor.role.is_none();
        let advanced = editor.open && editor.role.is_some();
        let motion = &self.motion.accent_editor;
        let presets = PRESETS.into_iter().enumerate().map(|(index, color)| {
            let label = describe(color);
            let selected = current == color;
            Button::new(("accent-preset", index))
                .ghost()
                .rounded_full()
                .p_0()
                .size(px(28.))
                .accessibility_label(format!("{} {label}", tr("主题色")))
                .tooltip(label)
                .child(
                    row()
                        .size(px(26.))
                        .justify_center()
                        .rounded_full()
                        .border_2()
                        .border_color(if selected { rgb(BLUE) } else { rgba(0) })
                        .child(
                            row()
                                .size(px(19.))
                                .justify_center()
                                .rounded_full()
                                .bg(gpui_kit::rgb(color))
                                .children(selected.then(|| {
                                    Icon::new(IconName::Check)
                                        .with_size(px(14.))
                                        .text_color(foreground(color))
                                })),
                        ),
                )
                .on_click(cx.listener(move |ws, _, w, cx| {
                    ws.choose_accent(Some(color), w, cx);
                    cx.notify();
                }))
        });
        column()
            .min_w_0()
            .child(
                row()
                    .flex_wrap()
                    .gap_2()
                    .child(tr("主题色"))
                    .child(row().flex_wrap().gap_0p5().children(presets))
                    .child(
                        action(
                            "accent-custom",
                            if open { tr("收起") } else { tr("自定义") },
                            if open { Look::Soft } else { Look::Outline },
                            cx,
                            |ws, w, cx| {
                                let editor = &mut ws.settings.accent;
                                if editor.open && editor.role.is_none() {
                                    editor.open = false;
                                } else {
                                    editor.select(None, w, cx);
                                }
                            },
                        )
                        .small()
                        .icon(
                            Icon::new(IconName::ChevronDown)
                                .with_size(px(14.))
                                .rotate(radians(if editor.role.is_none() {
                                    std::f32::consts::PI * motion.amount()
                                } else {
                                    0.
                                })),
                        )
                        .child(
                            row()
                                .gap_1p5()
                                .child(swatch(current, 14.))
                                .child(div().text_size(px(12.)).child(describe(current))),
                        ),
                    )
                    .child(
                        action(
                            "accent-advanced",
                            tr("高级配色"),
                            if advanced { Look::Soft } else { Look::Outline },
                            cx,
                            |ws, w, cx| {
                                let editor = &mut ws.settings.accent;
                                if editor.open && editor.role.is_some() {
                                    editor.open = false;
                                } else {
                                    editor.select(Some(editor.role.unwrap_or(Tone::Button)), w, cx);
                                }
                            },
                        )
                        .small(),
                    )
                    .child(
                        action(
                            "accent-reset",
                            tr("恢复默认"),
                            Look::Ghost,
                            cx,
                            |ws, w, cx| ws.choose_accent(None, w, cx),
                        )
                        .small()
                        .tooltip(tr("恢复内置主题色，保留高级配色。"))
                        .disabled(self.profile.preferences.accent_color.is_none()),
                    ),
            )
            .children(
                motion
                    .visible()
                    .then(|| motion.fold(self.accent_picker(cx))),
            )
    }

    fn advanced_colors(&self, role: Tone, cx: &Context<Self>) -> Div {
        let colors = appearance::overrides(&self.profile.preferences);
        let mode = if appearance::dark() {
            tr("深色")
        } else {
            tr("浅色")
        };
        let (_, group) = GROUPS
            .iter()
            .find(|(_, items)| items.contains(&role))
            .unwrap();
        let tabs = GROUPS.iter().enumerate().map(|(index, &(name, items))| {
            let active = items.contains(&role);
            action(
                ("color-group", index),
                tr(name),
                if active { Look::Soft } else { Look::Ghost },
                cx,
                move |ws, w, cx| ws.settings.accent.select(Some(items[0]), w, cx),
            )
            .small()
        });
        let choices = group.iter().copied().map(|item| {
            let label = item.title();
            let color = packed(item.color());
            let button = Button::new(("color-role", item as usize))
                .small()
                .accessibility_label(format!("{label} {}", describe(color)))
                .tooltip(format!("{label} · {}", describe(color)))
                .child(
                    row()
                        .gap_1()
                        .child(swatch(color, 13.))
                        .child(label)
                        .children(
                            item.custom()
                                .then(|| div().size(px(5.)).bg(rgb(BLUE)).rounded_full()),
                        ),
                )
                .on_click(cx.listener(move |ws, _, w, cx| {
                    ws.settings.accent.select(Some(item), w, cx);
                    cx.notify();
                }));
            if item == role {
                button.secondary()
            } else {
                button.outline()
            }
        });
        let confirm = self.settings.accent.confirm_reset;
        column()
            .gap_2()
            .pb_2()
            .mb_1()
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                row()
                    .justify_between()
                    .flex_wrap()
                    .gap_1()
                    .child(secondary(localized!(
                        "{mode}模式 · 已单独设置 {} 项",
                        "{mode} mode · {} overrides",
                        colors.len()
                    )))
                    .child(
                        action(
                            "accent-reset-mode",
                            if confirm {
                                tr("确认清除本模式配色")
                            } else {
                                tr("全部恢复自动")
                            },
                            if confirm { Look::Danger } else { Look::Ghost },
                            cx,
                            |ws, w, cx| {
                                if ws.settings.accent.confirm_reset {
                                    appearance::overrides_mut(&mut ws.profile.preferences).clear();
                                    ws.save_colors(w, cx);
                                } else {
                                    ws.settings.accent.confirm_reset = true;
                                }
                            },
                        )
                        .small()
                        .disabled(colors.is_empty()),
                    ),
            )
            .child(row().flex_wrap().gap_1().children(tabs))
            .child(crate::motion::fade_in(
                row().gap_1().flex_wrap().children(choices),
                ("accent-choices", group[0] as usize),
            ))
    }

    fn accent_picker(&self, cx: &Context<Self>) -> Div {
        let editor = &self.settings.accent;
        let hsl = editor.hsl(cx);
        let current = editor.current();
        let text = editor.hex.read(cx).value();
        let parsed = parse_hex(&text);
        let invalid = parsed.is_none();
        let warning = editor.role.is_some_and(Tone::contrast_warning);
        let labels = [tr("色相"), tr("饱和度"), tr("明度")];
        let sliders = editor.sliders.iter().enumerate().map(|(i, state)| {
            let value = state.read(cx).value().start();
            let unit = if i == 0 { "°" } else { "%" };
            let (segments, thumb) = match i {
                0 => (6, hsla(hsl.h, 1., 0.5, 1.)),
                1 => (1, hsl),
                _ => (2, hsl),
            };
            let stop = |step: usize| {
                let t = step as f32 / segments as f32;
                match i {
                    0 => hsla(t, 1., 0.5, 1.),
                    1 => hsla(hsl.h, t, hsl.l, 1.),
                    _ => hsla(hsl.h, hsl.s, t, 1.),
                }
            };
            let track = row()
                .absolute()
                .left_0()
                .right_0()
                .h(px(12.))
                .rounded_full()
                .overflow_hidden()
                .children((0..segments).map(|j| {
                    div().flex_1().h_full().bg(linear_gradient(
                        90.,
                        linear_color_stop(stop(j), 0.),
                        linear_color_stop(stop(j + 1), 1.),
                    ))
                }));
            row()
                .gap_3()
                .child(secondary(labels[i]).w(px(70.)))
                .child(
                    row()
                        .id(("accent-slider", i))
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .relative()
                        .h(px(30.))
                        .child(track)
                        .child(
                            Slider::new(state)
                                .accessibility_label(labels[i])
                                .flex_1()
                                .bg(rgba(0))
                                .text_color(foreground(packed(thumb.to_rgb()))),
                        ),
                )
                .child(
                    secondary(format!("{value:.0}{unit}"))
                        .w(px(40.))
                        .text_right(),
                )
        });
        column().pt_2().child(
            column()
                .gap_1()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(rgb(LINE))
                .bg(rgb(WASH))
                .children(editor.role.map(|role| self.advanced_colors(role, cx)))
                .child(color_preview(editor.role))
                .child(
                    row()
                        .gap_2()
                        .flex_wrap()
                        .pb_1()
                        .children(editor.role.map(|role| {
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(role.title())
                        }))
                        .child(swatch(current, 32.))
                        .child(
                            div().w(px(112.)).id("accent-hex").test_support().child(
                                Input::new(&editor.hex)
                                    .aria_label(
                                        editor.role.map_or_else(|| tr("主题色号"), Tone::title),
                                    )
                                    .cleanable(false),
                            ),
                        )
                        .child(
                            action(
                                "accent-copy",
                                tr("复制色号"),
                                Look::Ghost,
                                cx,
                                move |ws, _, cx| {
                                    let Some(value) = parsed else { return };
                                    cx.write_to_clipboard(ClipboardItem::new_string(describe(
                                        value,
                                    )));
                                    ws.inform(tr("已复制色号").into());
                                },
                            )
                            .small()
                            .disabled(invalid),
                        )
                        .children(editor.role.map(|role| {
                            action(
                                "accent-follow",
                                tr("恢复自动"),
                                Look::Outline,
                                cx,
                                move |ws, w, cx| {
                                    appearance::overrides_mut(&mut ws.profile.preferences)
                                        .remove(role.key());
                                    ws.save_colors(w, cx);
                                },
                            )
                            .small()
                            .disabled(!role.custom() && !invalid)
                        })),
                )
                .children(sliders)
                .child(
                    secondary(if invalid {
                        tr("请输入 3 位或 6 位十六进制色号，如 #5865F2。")
                    } else if parsed != Some(current) {
                        tr("按回车键或移开焦点应用三位色号。")
                    } else if warning {
                        tr("文字与背景对比度偏低，可调整明度或恢复自动配色。")
                    } else if let Some(role) = editor.role {
                        if role.custom() {
                            tr("已单独设置，切换主题色时保留此颜色。")
                        } else {
                            tr("当前为自动配色，输入色号或拖动滑块即可单独设置。")
                        }
                    } else {
                        tr("输入色号或拖动滑块即可更改主题色。文字颜色会自动调整。")
                    })
                    .when(invalid || warning, |el| el.text_color(rgb(RED))),
                ),
        )
    }
}

/// A small read-only sample so changes outside the settings page are visible
/// immediately. Use the very same roles as the live conversation.
fn color_preview(role: Option<Tone>) -> Div {
    let direct = role.is_some_and(|value| GROUPS[3].1.contains(&value));
    let chip = |label: &'static str, surface: Tone, ink: Rgba| {
        div()
            .rounded_md()
            .px_1p5()
            .py_0p5()
            .truncate()
            .bg(surface.color())
            .text_color(ink)
            .child(label)
    };
    let sample = if direct {
        column()
            .gap_1()
            .child(row().child(chip(
                tr("你好！"),
                Tone::Incoming,
                Tone::IncomingText.color(),
            )))
            .child(row().justify_end().child(chip(
                tr("晚上好！"),
                Tone::Outgoing,
                Tone::OutgoingText.color(),
            )))
    } else {
        column()
            .gap_1()
            .child(
                row()
                    .gap_1p5()
                    .overflow_hidden()
                    .child(div().text_color(Tone::MyName.color()).child("Aria"))
                    .child(div().text_color(Tone::Timestamp.color()).child("18:30"))
                    .child(div().text_color(Tone::Link.color()).child("https://…")),
            )
            .child(
                row()
                    .gap_1()
                    .overflow_hidden()
                    .rounded_sm()
                    .when(role == Some(Tone::MessageHover), |el| {
                        el.bg(Tone::MessageHover.color())
                    })
                    .child(div().text_color(Tone::PeerName.color()).child("Kai"))
                    .child(chip("@Aria", Tone::Mention, Tone::Mention.foreground()))
                    .child(
                        div()
                            .text_color(Tone::Text.color())
                            .truncate()
                            .child(tr("你好！")),
                    ),
            )
    };
    row()
        .w_full()
        .min_w_0()
        .items_stretch()
        .rounded_md()
        .overflow_hidden()
        .text_size(px(11.))
        .line_height(px(16.))
        .mb_2()
        .border_1()
        .border_color(Tone::Divider.color())
        .child(
            column()
                .items_center()
                .w(px(34.))
                .flex_shrink_0()
                .py_2()
                .gap_1()
                .bg(Tone::Rail.color())
                .child(chip(
                    "P",
                    Tone::ActiveServer,
                    Tone::ActiveServer.foreground(),
                ))
                .child(chip("3", Tone::Badge, Tone::Badge.foreground())),
        )
        .child(
            column()
                .w(relative(0.23))
                .min_w_0()
                .px_1()
                .py_2()
                .gap_1()
                .bg(Tone::Sidebar.color())
                .text_color(Tone::ChannelName.color())
                .child(div().truncate().child("# Lobby"))
                .child(chip(
                    tr("# 聊天频道"),
                    Tone::CurrentChannel,
                    Tone::CurrentChannel.foreground(),
                )),
        )
        .child(
            column()
                .min_w_0()
                .flex_1()
                .bg(Tone::Chat.color())
                .child(sample.px_2().py_1())
                .child(
                    row()
                        .bg(Tone::Composer.color())
                        .px_2()
                        .py_1()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h(px(17.))
                                .border_1()
                                .border_color(Tone::Focus.color())
                                .rounded_md()
                                .p_1()
                                .child(
                                    div()
                                        .bg(Tone::Slider.color())
                                        .rounded_full()
                                        .h(px(4.))
                                        .w(relative(0.54)),
                                ),
                        )
                        .child(chip(tr("发送"), Tone::Button, Tone::Button.foreground())),
                ),
        )
        .when(
            role.is_some_and(|r| matches!(r, Tone::Members | Tone::MemberName)),
            |el| {
                el.child(
                    column()
                        .p_2()
                        .bg(Tone::Members.color())
                        .text_color(Tone::MemberName.color())
                        .child("Aria")
                        .child("Kai"),
                )
            },
        )
}

fn swatch(color: u32, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_shrink_0()
        .rounded_md()
        .bg(gpui_kit::rgb(color))
        .border_1()
        .border_color(rgb(LINE))
}

#[cfg(test)]
mod tests {
    use super::{GROUPS, PRESETS, Tone, components, describe, hsla, packed, parse_hex};

    #[test]
    fn advanced_accent_groups_cover_each_stable_key_once() {
        let mut keys = std::collections::BTreeSet::new();
        for &(_, items) in GROUPS {
            assert!(!items.is_empty());
            for &item in items {
                assert!(keys.insert(item.key()));
            }
        }
        assert_eq!(keys.len(), Tone::ALL.len());
    }

    #[test]
    fn accent_hex_accepts_css_shorthand_without_silently_ignoring_alpha() {
        assert_eq!(parse_hex(" #aB3 "), Some(0xaabb33));
        assert_eq!(parse_hex("0fC"), Some(0x00ffcc));
        assert_eq!(parse_hex("fF00ac"), Some(0xff00ac));
        assert_eq!(parse_hex("#000000"), Some(0));
        for bad in [
            "",
            "#",
            "##abc",
            "0xf00",
            "0xFFAA00",
            "++1",
            "abcd",
            "#12345",
            "FFF000FF",
            "１２",
            "#ffffff00",
        ] {
            assert_eq!(parse_hex(bad), None, "{bad}");
        }
        for raw in PRESETS
            .into_iter()
            .chain([0x000000, 0xffffff, 0x010202, 0xfefeff, 0x808080])
        {
            assert_eq!(parse_hex(&describe(raw)), Some(raw));
            let [h, s, l] = components(raw);
            assert_eq!(packed(hsla(h / 360., s / 100., l / 100., 1.).to_rgb()), raw);
        }
    }
}
