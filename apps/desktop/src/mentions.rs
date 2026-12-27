//! Desktop completion for the existing plain-text @nickname format.
use crate::{
    view::{
        BLUE, BLUE_BG, GREEN, INK, LINE, MUTED, PAPER, WASH, column, role_name, row, secondary,
    },
    workspace::{Panel, Workspace},
};
use gpui_kit::{component::input, *};
use pigeon_protocol::{ChannelId, Role as ServerRole, Snapshot};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    rc::Rc,
};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Query {
    channel: ChannelId,
    range: Range<usize>,
    needle: String,
}

fn trigger(text: &str, cursor: usize, channel: ChannelId) -> Option<Query> {
    let left = text.get(..cursor)?;
    let (start, sign) = left.rmatch_indices(['@', '＠']).next()?;
    let token = &left[start + sign.len()..];
    if token.len() > 160
        || token.contains(char::is_whitespace)
        || token.ends_with(['，', '。', '！', '？', '、', '：', '；', ',', '!', '?'])
        || !boundary(left, start)
    {
        return None;
    }
    Some(Query {
        channel,
        range: start..cursor,
        needle: token.to_lowercase(),
    })
}

// Keep email addresses, handles in URLs and repeated @ signs out of completion.
pub(super) fn boundary(text: &str, at: usize) -> bool {
    let left = &text[..at];
    if left.ends_with(|c: char| c.is_ascii_alphanumeric() || "_.%+-/@＠".contains(c)) {
        return false;
    }
    let word = left
        .rsplit(|c: char| c.is_whitespace() || "（「“，。；！、【".contains(c))
        .next()
        .unwrap_or("");
    !word.contains("://")
        && !word
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("www."))
        && !(word.contains('.') && word.contains('/'))
}

fn visible_people(state: &Snapshot) -> impl Iterator<Item = (&str, &str)> {
    state
        .members
        .iter()
        .map(|m| (m.id.as_str(), m.name.as_str()))
        .chain(
            state
                .tools
                .iter()
                .flat_map(|t| &t.offline)
                .map(|m| (m.id.as_str(), m.name.as_str())),
        )
}

fn short_id(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

// Longest name wins (including spaces). A disambiguator remains meaningful
// when another member with the same nickname subsequently disconnects.
pub(super) fn resolve<'a>(state: &'a Snapshot, after: &str) -> Option<(&'a str, usize)> {
    visible_people(state)
        .filter_map(|(id, name)| {
            let tail = after.strip_prefix(name)?;
            let len = if let Some(hash) = tail.strip_prefix('#') {
                let rest = hash.strip_prefix(short_id(id))?;
                if rest.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
                    return None;
                }
                name.len() + 1 + short_id(id).len()
            } else {
                if tail.starts_with(|c: char| c.is_alphanumeric() || "_@".contains(c)) {
                    return None;
                }
                name.len()
            };
            Some((id, len))
        })
        .max_by_key(|(_, len)| *len)
}

#[derive(Clone)]
struct Choice {
    id: String,
    name: String,
    role: ServerRole,
    online: bool,
    recent: bool,
    duplicate: bool,
}

impl Choice {
    fn label(&self) -> String {
        if self.duplicate {
            format!("{}#{}", self.name, short_id(&self.id))
        } else {
            self.name.clone()
        }
    }
}

// The nearest join rule overrides its parents. View restrictions always
// accumulate, just as in the server's readable() and permitted_inherited().
fn minimum_role(state: &Snapshot, id: ChannelId) -> Option<ServerRole> {
    let mut view = ServerRole::Guest;
    let mut join = None;
    let mut next = Some(id);
    for _ in 0..state.channels.len() {
        let room = &state
            .channels
            .iter()
            .find(|v| Some(v.channel.id) == next)?
            .channel;
        view = view.max(room.access.view.unwrap_or_default());
        join = join.or(room.access.join);
        next = room.parent;
        if next.is_none() {
            return Some(view.max(join.unwrap_or_default()));
        }
    }
    None
}

fn choices(state: &Snapshot, q: &Query, recent: &[String]) -> Vec<Choice> {
    let Some(level) = minimum_role(state, q.channel) else {
        return vec![];
    };
    let mut names = HashMap::new();
    let mut seen = HashSet::new();
    let mut list = vec![];
    let people = state
        .members
        .iter()
        .map(|m| (&m.id, &m.name, m.role, true))
        .chain(
            state
                .tools
                .iter()
                .filter(|t| t.mail_days > 0)
                .flat_map(|t| &t.offline)
                .map(|m| (&m.id, &m.name, m.role, false)),
        );
    for (id, name, role, online) in people {
        if !seen.insert(id) {
            continue;
        }
        *names.entry(name.as_str()).or_insert(0usize) += 1;
        if id == &state.me || role < level {
            continue;
        }
        let lower = name.to_lowercase();
        let quality = if q.needle.is_empty() || lower == q.needle {
            0
        } else if lower.starts_with(&q.needle) {
            1
        } else if lower.contains(&q.needle)
            || short_id(id).starts_with(q.needle.trim_start_matches('#'))
        {
            2
        } else {
            continue;
        };
        let rank = recent.iter().position(|prev| prev == id);
        let key = (quality, !online, rank.unwrap_or(usize::MAX), lower, id);
        list.push((
            key,
            Choice {
                id: id.clone(),
                name: name.clone(),
                role,
                online,
                recent: rank.is_some(),
                duplicate: false,
            },
        ));
    }
    list.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    list.into_iter()
        .map(|(_, mut c)| {
            c.duplicate = names[c.name.as_str()] > 1;
            c
        })
        .collect()
}

#[derive(Default)]
pub(crate) struct Picker {
    query: Option<Query>,
    dismissed: bool,
    selected: usize,
    choices: Rc<[Choice]>,
    scroll: UniformListScrollHandle,
    recent: HashMap<ChannelId, Vec<String>>,
    stale: bool,
}

impl Picker {
    pub(crate) fn invalidate(&mut self) {
        self.stale = true
    }
    pub(crate) fn clear(&mut self) {
        *self = Self::default()
    }
    pub(crate) fn remember(&mut self, room: ChannelId, ids: impl Iterator<Item = String>) {
        for id in ids {
            let recent = self.recent.entry(room).or_default();
            recent.retain(|other| other != &id);
            recent.insert(0, id);
            recent.truncate(16);
            self.stale = true;
        }
    }
    fn active(&self) -> bool {
        self.query.is_some() && !self.dismissed
    }
}

impl Workspace {
    fn current_query(&self, window: &Window, cx: &App) -> Option<Query> {
        if self.panel != Panel::Chat || self.emoji {
            return None;
        }
        let id = self.text_room()?;
        if self.text_ready != Some(id) || !self.channel(id)?.can_chat {
            return None;
        }
        let input = self.fields.compose.read(cx);
        if input.cursor() == 0
            || !input.focus_handle(cx).is_focused(window)
            || !input.selected_range().is_empty()
            || input.is_composing()
        {
            return None;
        }
        // Common single-chunk drafts can be scanned without cloning the rope.
        if let Some(text) = input.text().slice(..).as_str() {
            trigger(text, input.cursor(), id)
        } else {
            trigger(&input.value(), input.cursor(), id)
        }
    }

    pub(crate) fn sync_mentions(&mut self, window: &Window, cx: &App) -> bool {
        let q = self.current_query(window, cx);
        let p = &mut self.mentions;
        if q == p.query && !p.stale {
            return false;
        }
        p.stale = false;
        let changed = q != p.query;
        if changed {
            p.query = q;
            p.dismissed = false;
            p.selected = 0;
            p.scroll = UniformListScrollHandle::new();
        }
        let Some(q) = p.query.as_ref() else {
            p.choices = Rc::default();
            return changed;
        };
        let keep = (!changed).then(|| p.choices.get(p.selected)).flatten();
        let state = self.snapshot.as_ref().unwrap();
        // After a reconnect, reuse only history already authorized and loaded
        // for this channel. Never persist an extra list of contacts.
        let recent = p.recent.entry(q.channel).or_insert_with(|| {
            let mut recent = Vec::new();
            if let Some(log) = self.messages.get(&q.channel) {
                for msg in log
                    .values()
                    .rev()
                    .take(60)
                    .filter(|m| m.sender == state.me && !m.recalled)
                {
                    for (_, id) in crate::chat_text::tags(&msg.text, state) {
                        if id != state.me && !recent.iter().any(|prev: &String| prev == id) {
                            recent.push(id.to_owned())
                        }
                        if recent.len() == 16 {
                            return recent;
                        }
                    }
                }
            }
            recent
        });
        let list = choices(state, q, recent);
        p.selected = keep
            .and_then(|old| list.iter().position(|c| c.id == old.id))
            .unwrap_or(0);
        p.choices = list.into();
        true
    }

    fn pick_mention(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_mentions(window, cx);
        let p = &self.mentions;
        if !p.active() {
            return;
        }
        let Some(choice) = p.choices.iter().find(|c| c.id == id) else {
            return;
        };
        let range = p.query.as_ref().unwrap().range.clone();
        self.insert_tag(range, &choice.label(), window, cx);
        self.sync_mentions(window, cx);
        cx.notify();
    }

    // The context menu and autocomplete must produce exactly the same
    // token. Replace just the query or current selection as one undo step.
    pub(crate) fn mention_member(
        &mut self,
        id: &str,
        original: &str,
        w: &mut Window,
        cx: &mut App,
    ) {
        let Some(state) = &self.snapshot else { return };
        let name = visible_people(state)
            .find(|(who, _)| *who == id)
            .map_or(original, |(_, name)| name);
        let label = if visible_people(state).any(|(who, n)| who != id && name == n) {
            format!("{name}#{}", short_id(id))
        } else {
            name.to_owned()
        };
        let range = self.fields.compose.read(cx).selected_range();
        self.insert_tag(range, &label, w, cx);
    }

    fn insert_tag(&self, mut range: Range<usize>, label: &str, w: &mut Window, cx: &mut App) {
        self.fields.compose.update(cx, |input, cx| {
            let value = input.value();
            let prefix = if boundary(&value, range.start) {
                ""
            } else {
                " "
            };
            if value[range.end..].starts_with(' ') {
                range.end += 1
            }
            input.set_selected_range(range, cx);
            input.replace(format!("{prefix}@{label} "), w, cx);
            input.focus_handle(cx).focus(w, cx);
        });
    }

    fn mention_key(&mut self, key: &str, w: &mut Window, cx: &mut Context<Self>) {
        self.sync_mentions(w, cx);
        let p = &mut self.mentions;
        if !p.active() {
            return;
        }
        let len = p.choices.len();
        if key == "escape" {
            p.dismissed = true
        } else if len == 0 {
            return;
        } else if key == "accept" {
            let id = p.choices[p.selected].id.clone();
            self.pick_mention(&id, w, cx);
        } else {
            p.selected = if key == "up" {
                (p.selected + len - 1) % len
            } else {
                (p.selected + 1) % len
            };
            p.scroll.scroll_to_item(p.selected, ScrollStrategy::Nearest);
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(crate) fn mention_composer(&self, view: Div, cx: &Context<Self>) -> Div {
        let p = &self.mentions;
        let view =
            view.relative()
                .capture_action(
                    cx.listener(|this, _: &input::MoveUp, w, cx| this.mention_key("up", w, cx)),
                )
                .capture_action(
                    cx.listener(|this, _: &input::MoveDown, w, cx| this.mention_key("down", w, cx)),
                )
                .capture_action(cx.listener(|this, _: &input::IndentInline, w, cx| {
                    this.mention_key("accept", w, cx)
                }))
                .capture_action(cx.listener(|this, e: &input::Enter, w, cx| {
                    if !e.secondary && !e.shift {
                        this.mention_key("accept", w, cx)
                    }
                }))
                .capture_action(
                    cx.listener(|this, _: &input::Escape, w, cx| this.mention_key("escape", w, cx)),
                );
        if !p.active() {
            return view;
        }
        let choices = p.choices.clone();
        let count = choices.len();
        let selected = p.selected;
        let model = cx.entity();
        let mut popup = column()
            .id("mention-picker")
            .role(gpui_kit::Role::ListBox)
            .test_support()
            .absolute()
            .left_4()
            .right_4()
            .bottom(relative(1.))
            .occlude()
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(PAPER))
            .shadow_lg()
            .rounded_lg()
            .p_1()
            .gap_1()
            .on_mouse_down(MouseButton::Left, |_, w, cx| {
                w.prevent_default();
                cx.stop_propagation();
            })
            .child(
                row()
                    .px_2()
                    .py_1()
                    .gap_2()
                    .child(
                        secondary(if count == 0 {
                            crate::i18n::tr("没有匹配的频道成员").to_owned()
                        } else {
                            localized!("提及成员 · {count}", "Mention · {count}")
                        })
                        .flex_1()
                        .truncate(),
                    )
                    .child(secondary(if count == 0 {
                        "Esc"
                    } else {
                        "↑ ↓   Enter / Tab   Esc"
                    })),
            );
        if count > 0 {
            let list = uniform_list("mention-list", count, move |range, _, cx| {
                range
                    .map(|idx| {
                        let c = &choices[idx];
                        let model = model.clone();
                        let id = c.id.clone();
                        let name = c.label();
                        let status = if !c.online {
                            crate::i18n::tr("离线")
                        } else if c.recent {
                            crate::i18n::tr("最近提及")
                        } else {
                            role_name(c.role)
                        };
                        let image = model.read(cx).discord_avatar(&c.id, &c.name, 26.);
                        row()
                            .id(("mention-choice", idx))
                            .role(gpui_kit::Role::ListBoxOption)
                            .aria_label(format!("{name} · {status}"))
                            .test_support()
                            .h(px(36.))
                            .w_full()
                            .px_2()
                            .gap_2()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgb(if selected == idx { BLUE_BG } else { PAPER }))
                            .hover(|s| s.bg(rgb(WASH)))
                            .child(image)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(rgb(if idx == selected { BLUE } else { INK }))
                                    .child(name),
                            )
                            .child(secondary(status).text_color(rgb(if c.online {
                                GREEN
                            } else {
                                MUTED
                            })))
                            .on_click(move |_, w, cx| {
                                model.update(cx, |this, cx| this.pick_mention(&id, w, cx))
                            })
                    })
                    .collect::<Vec<_>>()
            })
            .h(px(count.min(5) as f32 * 36.))
            .w_full()
            .track_scroll(&p.scroll);
            popup = popup.child(list);
        }
        view.child(popup)
    }
}

#[cfg(test)]
mod tests {
    use super::{Snapshot, choices, trigger};
    use crate::ui_tests::snapshot;
    use pigeon_protocol::{OfflineMember, Role};

    #[test]
    fn chat_features_filters_role_inheritance_presence_and_duplicates() {
        let mut state = snapshot();
        let mut m = state.members[1].clone();
        m.name = "Alpha".into();
        m.id = "person-a".into();
        m.role = Role::Member;
        state.members.push(m.clone());
        m.id = "person-b".into();
        m.role = Role::Admin;
        state.members.push(m);
        let tools = state.tools.as_mut().unwrap();
        tools.mail_days = 7;
        tools.offline.push(OfflineMember {
            id: "closed".into(),
            name: "Ada".into(),
            role: Role::Member,
            last_seen: None,
            server_muted: false,
        });
        let q = trigger("@", 1, 1).unwrap();
        let recent = ["closed".to_string(), "remote".to_string()];
        let labels = |s: &Snapshot| {
            choices(s, &q, &recent)
                .into_iter()
                .map(|c| c.label())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(&state),
            ["Remote", "Alpha#person-a", "Alpha#person-b", "Ada"]
        );
        state.channels[0].channel.parent = Some(2);
        state.channels[1].channel.access.join = Some(Role::Admin);
        assert_eq!(labels(&state), ["Alpha#person-b"]);
        state.channels[0].channel.access.join = Some(Role::Guest);
        state.channels[1].channel.access.view = Some(Role::Member);
        assert_eq!(labels(&state), ["Alpha#person-a", "Alpha#person-b", "Ada"]);
        let matched = choices(&state, &trigger("@lPh", 4, 1).unwrap(), &[]);
        assert_eq!(matched.len(), 2);
        state.channels[1].channel.parent = Some(1);
        assert!(labels(&state).is_empty());
    }

    #[test]
    fn chat_features_query_uses_caret_and_excludes_other_contexts() {
        for s in [
            "",
            "user@site",
            "https://x.io/?u=@a",
            "@@",
            "@ok ",
            "@ok，",
            "@foo\n",
            "a.com/@user",
        ] {
            assert!(trigger(s, s.len(), 1).is_none(), "{s}")
        }
        let s = "问一下 ＠候选";
        let q = trigger(s, s.len(), 1).unwrap();
        assert_eq!(q.needle, "候选");
        assert_eq!(&s[q.range], "＠候选");
    }
}
