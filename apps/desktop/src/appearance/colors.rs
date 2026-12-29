//! The color editor, live preview and real controls share the same roles.
//! Resolve overrides in dependency order when the palette changes. Rendering a
//! long message history only reads cached RGB values, never the profile maps.
use super::{dark, fill, foreground, luminance, mix, packed, readable, rgb};
use crate::view::{BLUE, BLUE_BG, CLOUD, DIM, INK, LINE, PAPER, WASH};
use gpui_kit::{Rgba, rgb as raw};
use pigeon_client::Preferences;
use std::{cell::Cell, collections::BTreeMap};

pub(crate) fn overrides(prefs: &Preferences) -> &BTreeMap<String, u32> {
    if dark() {
        &prefs.dark_colors
    } else {
        &prefs.light_colors
    }
}
pub(crate) fn overrides_mut(prefs: &mut Preferences) -> &mut BTreeMap<String, u32> {
    if dark() {
        &mut prefs.dark_colors
    } else {
        &mut prefs.light_colors
    }
}

// Keep keys independent of the UI language and declaration order.
macro_rules! roles {
    ($($role:ident, $key:literal, $title:literal => $base:expr;)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum ColorRole { $($role),+ }
        impl ColorRole {
            pub const ALL: &'static [Self] = &[$(Self::$role),+];
            pub fn key(self) -> &'static str { match self { $(Self::$role => $key),+ } }
            pub fn title(self) -> &'static str { match self { $(Self::$role => crate::i18n::tr($title)),+ } }
            fn base(self) -> Rgba { match self { $(Self::$role => $base),+ } }
        }
    }
}

roles! {
    Button, "primary_button", "主要按钮" => fill();
    Slider, "slider", "滑块与进度条" => rgb(BLUE);
    Focus, "focus", "焦点边框" => rgb(0x92b9ff);
    Divider, "divider", "分隔线" => raw(if dark() { 0x464a53 } else { LINE });
    Badge, "badge", "未读徽标" => raw(0xd93b48);
    Rail, "rail", "服务器栏" => rgb(0x172b4a);
    ActiveServer, "active_server", "选中服务器" => fill();
    Sidebar, "sidebar", "频道栏背景" => rgb(CLOUD);
    ChannelName, "channel_name", "频道名称" => Self::Sidebar.text(rgb(INK));
    CurrentChannel, "channel_selected", "选中频道" => rgb(BLUE_BG);
    Members, "members", "成员栏背景" => rgb(WASH);
    MemberName, "member_name", "成员昵称" => Self::Members.text(rgb(INK));
    Chat, "chat", "聊天区背景" => rgb(PAPER);
    Text, "message", "消息正文" => Self::Chat.text(rgb(INK));
    MyName, "my_name", "我的昵称" => Self::Chat.text(rgb(BLUE));
    PeerName, "peer_name", "他人昵称" => Self::Chat.text(rgb(INK));
    Timestamp, "timestamp", "消息时间" => Self::Chat.text(rgb(DIM));
    Link, "link", "聊天链接" => Self::Chat.text(rgb(BLUE));
    Mention, "mention", "提及背景" => rgb(BLUE_BG);
    MessageHover, "message_hover", "消息悬停" => if Self::Chat.custom() {
        raw(mix(packed(Self::Chat.color()), packed(Self::Text.color()), 0.07))
    } else { rgb(0xf0f4fa) };
    Composer, "composer", "输入栏背景" => rgb(PAPER);
    Outgoing, "outgoing", "发出的气泡" => fill();
    Incoming, "incoming", "收到的气泡" => rgb(CLOUD);
    OutgoingText, "outgoing_text", "发出的文字" => foreground(packed(Self::Outgoing.color()));
    IncomingText, "incoming_text", "收到的文字" => Self::Incoming.text(rgb(INK));
}

#[derive(Clone, Copy)]
struct Resolved {
    color: Rgba,
    foreground: Rgba,
    custom: bool,
}

thread_local! {
    static COLORS: [Cell<Option<Resolved>>; ColorRole::ALL.len()] =
        const { [const {Cell::new(None)}; ColorRole::ALL.len()] };
}

pub(super) fn resolve(prefs: &Preferences) {
    let overrides = overrides(prefs);
    for &role in ColorRole::ALL {
        let custom = overrides.get(role.key()).copied();
        let color = custom.map_or_else(|| role.base(), raw);
        let foreground = foreground(packed(color));
        COLORS.with(|cache| {
            cache[role as usize].set(Some(Resolved {
                color,
                foreground,
                custom: custom.is_some(),
            }))
        });
    }
}

impl ColorRole {
    pub fn foreground(self) -> Rgba {
        COLORS
            .with(|cache| cache[self as usize].get())
            .map_or_else(|| foreground(packed(self.color())), |s| s.foreground)
    }

    pub fn interactive(self, amount: f32) -> Rgba {
        let value = packed(self.color());
        raw(mix(value, super::highlight(value), amount))
    }

    pub fn color(self) -> Rgba {
        COLORS
            .with(|cache| cache[self as usize].get())
            .map_or_else(|| self.base(), |s| s.color)
    }

    pub fn custom(self) -> bool {
        COLORS.with(|cache| cache[self as usize].get().is_some_and(|s| s.custom))
    }

    fn text(self, suggested: Rgba) -> Rgba {
        if !self.custom() {
            return suggested;
        }
        let bg = packed(self.color());
        raw(readable(packed(suggested), bg, luminance(bg) < 0.1791288))
    }

    pub fn contrast_warning(self) -> bool {
        use ColorRole::*;
        let (text, surface) = match self {
            Text | MyName | PeerName | Timestamp | Link => (self, Chat),
            ChannelName => (self, Sidebar),
            MemberName => (self, Members),
            IncomingText => (self, Incoming),
            OutgoingText => (self, Outgoing),
            Chat => (Text, self),
            Sidebar => (ChannelName, self),
            Members => (MemberName, self),
            Incoming => (IncomingText, self),
            Outgoing => (OutgoingText, self),
            _ => return false,
        };
        let a = luminance(packed(text.color())) + 0.05;
        let b = luminance(packed(surface.color())) + 0.05;
        a.max(b) < 4.5 * a.min(b)
    }
}
