//! Short-lived desktop UI transitions. Use one frame timestamp for all the
//! rows, including an optimistic post that becomes a confirmed post mid-flight.
use crate::{settings::SettingsPage, workspace::Panel};
use gpui_kit::{Animation, AnimationExt, Div, ElementId, IntoElement, ParentElement, Styled, px};
use pigeon_protocol::{ChannelId, MemberId};
use std::{collections::HashMap, time::Instant};
use uuid::Uuid;

#[derive(PartialEq, Eq)]
pub(crate) enum ContentPage {
    Connections,
    ServerPreview(String),
    Settings(SettingsPage),
    Channel(Option<ChannelId>, bool),
    Direct(MemberId),
    Detail(Panel),
}

impl ContentPage {
    fn conversation(&self) -> bool {
        matches!(self, Self::Channel(_, true) | Self::Direct(_))
    }

    fn sidebar(&self) -> u8 {
        match self {
            Self::Settings(_) => 1,
            Self::Connections | Self::ServerPreview(_) => 2,
            _ => 0,
        }
    }
}

#[derive(Default, Clone, Copy)]
struct Entrance {
    x: f32,
    y: f32,
    fade: f32,
}

impl Entrance {
    fn apply(self, element: Div, remaining: f32) -> Div {
        if remaining == 0. || self.fade == 0. {
            return element;
        }
        element
            .relative()
            .left(px(self.x * remaining))
            .top(px(self.y * remaining))
            .opacity(1. - self.fade * remaining)
    }
}

#[derive(Default)]
pub(crate) struct PageTransition {
    page: Option<ContentPage>,
    start: Option<Instant>,
    duration: f32,
    remaining: f32,
    body: Entrance,
    sidebar: Entrance,
    feed: bool,
}

impl PageTransition {
    pub fn update(&mut self, page: ContentPage, enabled: bool, now: Instant) -> bool {
        use ContentPage::*;
        if self.page.as_ref() != Some(&page) {
            if let Some(prev) = &self.page {
                self.feed = prev.conversation() && page.conversation();
                let (x, y, fade, duration) = match (prev, &page) {
                    (Settings(a), Settings(b)) => (
                        0.,
                        if (*b as usize) > (*a as usize) {
                            5.
                        } else {
                            -5.
                        },
                        0.26,
                        145.,
                    ),
                    (_, Settings(_)) => (10., 0., 0.32, 180.),
                    (Settings(_), _) => (-8., 0., 0.24, 160.),
                    _ if self.feed => (0., 0., 0.16, 115.),
                    (_, Detail(_)) => (6., 0., 0.26, 155.),
                    (Detail(_), _) => (-5., 0., 0.22, 145.),
                    _ => (0., 5., 0.24, 150.),
                };
                self.body = Entrance { x, y, fade };
                self.sidebar = if prev.sidebar() != page.sidebar() {
                    Entrance {
                        x: -5.,
                        y: 0.,
                        fade: 0.24,
                    }
                } else {
                    Entrance::default()
                };
                self.duration = duration;
                self.start = Some(now);
            }
            self.page = Some(page);
        }
        if !enabled {
            self.start = None;
        }
        self.remaining = self
            .start
            .map_or(0., |start| 1. - ease(progress(start, now, self.duration)));
        if self.remaining == 0. {
            self.start = None;
        }
        self.start.is_some()
    }

    pub fn body(&self, body: Div) -> Div {
        // Keep the composer, header and member pane stationary within chat.
        if self.feed {
            body
        } else {
            self.body.apply(body, self.remaining)
        }
    }

    pub fn feed(&self, list: Div) -> Div {
        if self.feed {
            self.body.apply(list, self.remaining)
        } else {
            list
        }
    }

    pub fn navigation(&self, nav: Div) -> Div {
        self.sidebar.apply(nav, self.remaining)
    }
}

fn progress(start: Instant, now: Instant, ms: f32) -> f32 {
    (now.saturating_duration_since(start).as_secs_f32() * 1000. / ms).min(1.)
}

pub(crate) fn ease(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}

/// Keep interactive geometry fixed inside scroll views and media canvases.
pub(crate) fn fade_in<E: IntoElement + Styled + 'static>(
    element: E,
    id: impl Into<ElementId>,
) -> impl IntoElement {
    element.with_animation(
        id,
        Animation::new(std::time::Duration::from_millis(135)).with_easing(ease),
        |element, phase| element.opacity(0.52 + 0.48 * phase),
    )
}

#[derive(Default)]
struct Entry {
    start: Option<Instant>,
    progress: f32,
}

#[derive(Default)]
pub(crate) struct Posts {
    entries: HashMap<Uuid, Entry>,
}

impl Posts {
    pub fn insert(&mut self, id: Uuid) {
        self.entries.entry(id).or_default();
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn advance(&mut self, now: Instant) -> bool {
        self.entries.retain(|_, entry| {
            let start = *entry.start.get_or_insert(now);
            entry.progress = ease(progress(start, now, 180.));
            entry.progress < 1.
        });
        !self.entries.is_empty()
    }

    pub fn row(&self, id: Uuid, row: Div) -> Div {
        let Some(entry) = self.entries.get(&id) else {
            return row;
        };
        // Only move the inner post. The measured timeline row stays put.
        gpui_kit::div().w_full().flex_shrink_0().child(
            row.relative()
                .top(px(4. * (1. - entry.progress)))
                .opacity(0.35 + 0.65 * entry.progress),
        )
    }
}

#[derive(Default)]
pub(crate) struct Hover {
    active: Option<ElementId>,
    levels: HashMap<ElementId, f32>,
    last: Option<Instant>,
}

impl Hover {
    pub fn set(&mut self, id: ElementId, over: bool, now: Instant) {
        if over {
            self.levels.entry(id.clone()).or_insert(0.18);
            self.active = Some(id);
        } else if self.active.as_ref() == Some(&id) {
            self.active = None;
        }
        self.last.get_or_insert(now);
    }

    pub fn level(&self, id: impl Into<ElementId>) -> f32 {
        self.levels.get(&id.into()).copied().unwrap_or_default()
    }

    pub fn advance(&mut self, now: Instant, enabled: bool) -> bool {
        let Some(last) = self.last.take() else {
            return false;
        };
        let delta = now.saturating_duration_since(last).as_secs_f32();
        let mut running = false;
        self.levels.retain(|id, value| {
            let over = self.active.as_ref() == Some(id);
            let target = if over { 1. } else { 0. };
            let rate = if over { 42. } else { 32. };
            *value = target + (*value - target) * (-rate * delta).exp();
            if !enabled || (*value - target).abs() < 0.015 {
                *value = target;
            } else {
                running = true;
            }
            *value > 0. || over
        });
        self.last = running.then_some(now);
        running
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn navigation_is_local_does_not_restart_and_finishes_when_disabled() {
        let mut state = PageTransition::default();
        let now = Instant::now();
        let next = now + Duration::from_millis(45);
        let channel = || ContentPage::Channel(Some(1), true);
        let direct = || ContentPage::Direct("peer".into());
        assert!(!state.update(channel(), true, now));
        assert!(state.update(direct(), true, now));
        assert!(state.feed);
        assert!(state.update(direct(), true, next));
        assert!(state.remaining > 0. && state.remaining < 1.);
        assert!(!state.update(direct(), true, now + Duration::from_millis(120)));
        let settings = || ContentPage::Settings(SettingsPage::Appearance);
        assert!(state.update(settings(), true, next));
        assert!(!state.feed && state.sidebar.fade > 0.);
        assert!(!state.update(settings(), false, next));
        assert!(!state.update(settings(), true, next));
    }

    #[test]
    fn posts_expire_and_repeated_ids_do_not_restart() {
        let mut posts = Posts::default();
        let now = Instant::now();
        let id = Uuid::new_v4();
        posts.insert(id);
        assert!(posts.advance(now));
        posts.insert(id);
        assert!(posts.advance(now + Duration::from_millis(60)));
        assert!(posts.entries[&id].progress > 0.5);
        assert!(!posts.advance(now + Duration::from_millis(181)));
    }

    #[test]
    fn hover_reverses_from_the_current_level_and_clears_stale_rows() {
        let mut hover = Hover::default();
        let now = Instant::now();
        hover.set("one".into(), true, now);
        let mid = now + Duration::from_millis(16);
        assert!(hover.advance(mid, true));
        let level = hover.level("one");
        hover.set("two".into(), true, mid);
        hover.set("one".into(), false, mid);
        assert!(hover.advance(mid + Duration::from_millis(16), true));
        assert!(hover.level("one") < level);
        assert!(hover.level("two") > 0.);
        assert!(!hover.advance(mid + Duration::from_millis(20), false));
        assert_eq!(hover.level("two"), 1.);
        assert_eq!(hover.levels.len(), 1);
    }
}
