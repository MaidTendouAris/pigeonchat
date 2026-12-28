use crate::appearance::rgb;
use crate::{
    view::{BLUE, INK, PAPER, icon, row},
    workspace::{FollowUp, Workspace, key_name},
};
use gpui_kit::{assets::IconName, *};
use pigeon_protocol::{ChannelAnchor, ChannelId, ChannelOrder, Command, CommunityTools, Message};

#[derive(Default)]
pub struct Search {
    pub scope: pigeon_protocol::SearchScope,
    pub query: String,
    pub results: Vec<Message>,
    pub busy: bool,
    pub before: Option<i64>,
    pub more: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChannelDropZone {
    Before(ChannelId),
    Into(ChannelId),
    After(ChannelId),
    RootEnd,
}

#[derive(Clone)]
pub enum TreeDrag {
    Room(ChannelId, String),
    User(u64, String),
}

impl Render for TreeDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (symbol, label) = match self {
            Self::Room(_, label) => (IconName::Hash, label),
            Self::User(_, label) => (IconName::UserRound, label),
        };
        row()
            .gap_2()
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(BLUE))
            .bg(rgb(PAPER))
            .text_color(rgb(INK))
            .child(icon(symbol, BLUE, 15.))
            .child(label.clone())
    }
}

impl Workspace {
    pub fn tools(&self) -> Option<&CommunityTools> {
        self.snapshot.as_ref()?.tools.as_deref()
    }

    pub fn locked(&self, id: ChannelId) -> bool {
        self.tools().is_some_and(|t| t.locked.contains(&id))
    }

    pub fn is_descendant_of(&self, node: ChannelId, ancestor: ChannelId) -> bool {
        let mut current = Some(node);
        while let Some(id) = current {
            if id == ancestor {
                return true;
            }
            current = self.channel(id).and_then(|v| v.channel.parent);
        }
        false
    }

    pub fn can_nest_channel(&self, dragged: ChannelId, target: ChannelId) -> bool {
        if dragged == target || self.is_descendant_of(target, dragged) {
            return false;
        }
        let (Some(src), Some(dst)) = (self.channel(dragged), self.channel(target)) else {
            return false;
        };
        dst.channel.lifetime >= src.channel.lifetime
    }

    pub fn valid_room_drop(&self, dragged: ChannelId, zone: ChannelDropZone) -> bool {
        match zone {
            ChannelDropZone::Before(target) | ChannelDropZone::After(target) => {
                if dragged == target || self.is_descendant_of(target, dragged) {
                    return false;
                }
                let Some(dst) = self.channel(target) else {
                    return false;
                };
                match dst.channel.parent {
                    Some(parent) => self.can_nest_channel(dragged, parent),
                    None => true,
                }
            }
            ChannelDropZone::Into(target) => self.can_nest_channel(dragged, target),
            ChannelDropZone::RootEnd => self.channel(dragged).is_some(),
        }
    }

    pub fn drop_room_at(&mut self, dragged: ChannelId, zone: ChannelDropZone) {
        self.channel_drop = None;
        if !self.admin() || self.tools().is_none() {
            return;
        }
        if !self.valid_room_drop(dragged, zone) {
            let cycle = match zone {
                ChannelDropZone::Before(t)
                | ChannelDropZone::After(t)
                | ChannelDropZone::Into(t) => dragged == t || self.is_descendant_of(t, dragged),
                ChannelDropZone::RootEnd => false,
            };
            if cycle {
                self.inform(crate::i18n::tr("不能将频道移入自身或其子频道").into());
            } else {
                self.inform(crate::i18n::tr("子频道不能比父频道保留更久").into());
            }
            return;
        }
        let (parent, anchor) = match zone {
            ChannelDropZone::Before(target) => {
                let Some(dst) = self.channel(target) else {
                    return;
                };
                (dst.channel.parent, ChannelAnchor::Before(target))
            }
            ChannelDropZone::After(target) => {
                let Some(dst) = self.channel(target) else {
                    return;
                };
                (dst.channel.parent, ChannelAnchor::After(target))
            }
            ChannelDropZone::Into(target) => {
                self.collapsed.remove(&target);
                (Some(target), ChannelAnchor::End)
            }
            ChannelDropZone::RootEnd => (None, ChannelAnchor::End),
        };
        self.order_channel(dragged, ChannelOrder::Place { parent, anchor });
    }

    pub fn drop_on_room(
        &mut self,
        drag: &TreeDrag,
        target: ChannelId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((is_category, is_text, can_join)) = self
            .channel(target)
            .map(|r| (r.channel.category, r.channel.text_only, r.can_join))
        else {
            self.channel_drop = None;
            return;
        };
        match drag {
            TreeDrag::Room(id, _) if self.admin() && *id != target && self.tools().is_some() => {
                let zone = match self.channel_drop {
                    Some(
                        z @ (ChannelDropZone::Before(r)
                        | ChannelDropZone::Into(r)
                        | ChannelDropZone::After(r)),
                    ) if r == target => z,
                    _ if self.can_nest_channel(*id, target) => ChannelDropZone::Into(target),
                    _ => ChannelDropZone::After(target),
                };
                self.drop_room_at(*id, zone);
            }
            TreeDrag::User(voice, _) if !is_category && !is_text => {
                self.channel_drop = None;
                let Some(user) = self
                    .snapshot
                    .iter()
                    .flat_map(|s| &s.members)
                    .find(|m| m.voice_id == *voice)
                    .cloned()
                else {
                    return;
                };
                if user.room == Some(target) {
                    return;
                }
                if self.me().is_some_and(|me| me.id == user.id) {
                    if can_join {
                        self.select_channel(target, window, cx);
                        self.join(target, window, cx);
                    } else {
                        self.inform(crate::i18n::tr("没有进入该频道的权限").into());
                    }
                } else if self.can_manage(&user) {
                    if self.locked(target) {
                        self.inform(crate::i18n::tr("该频道需要成员自行输入密码加入").into());
                    } else {
                        self.request(
                            Command::Move {
                                member: user.id,
                                channel: target,
                            },
                            Some(FollowUp::Quiet),
                        );
                    }
                }
            }
            _ => {
                self.channel_drop = None;
            }
        }
    }

    pub fn open_bulletin(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.open_bulletin_window(cx);
    }

    pub(crate) fn search_history_query(&mut self, older: bool, raw_query: String) {
        let Some(channel) = self.text_room() else {
            return;
        };
        if self.search.busy {
            return;
        }
        self.notice = None;
        if !older {
            let scope = self.search.scope;
            let listing = matches!(
                scope,
                pigeon_protocol::SearchScope::Pins | pigeon_protocol::SearchScope::Mentions
            );
            let query = if listing {
                String::new()
            } else {
                raw_query.trim().to_owned()
            };
            if !listing && !(1..=80).contains(&query.chars().count()) {
                self.form_error(crate::i18n::tr("搜索内容须为 1–80 字").into());
                return;
            }
            self.search = Search {
                scope,
                query,
                ..Default::default()
            };
        } else {
            if !self.search.more {
                return;
            }
            self.search.before = self.search.results.last().map(|m| m.id);
        }
        self.request(
            Command::SearchHistory {
                scope: self.search.scope,
                channel,
                query: self.search.query.clone(),
                before: self.search.before,
            },
            Some(FollowUp::Search),
        );
    }

    pub fn has_whisper_targets(&self) -> bool {
        self.tools()
            .is_some_and(|t| t.targets.commanders || !t.targets.voices.is_empty())
    }

    pub fn toggle_target(&mut self, voice: Option<u64>) {
        if self.wants_targets() {
            return;
        }
        let Some(tools) = self.tools() else { return };
        let mut targets = tools.targets.clone();
        if let Some(id) = voice {
            if targets.voices.contains(&id) {
                targets.voices.retain(|v| *v != id);
            } else {
                targets.voices.push(id);
            }
        } else {
            targets.commanders = !targets.commanders;
        }
        self.request(
            Command::SetWhisperTargets { targets },
            Some(FollowUp::Targets),
        );
    }

    pub fn whisper_key_name(&self) -> String {
        key_name(self.bindings()[1])
    }
}
