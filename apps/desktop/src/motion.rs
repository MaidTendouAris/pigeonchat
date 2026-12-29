//! Short-lived desktop UI transitions. Use one frame timestamp for all the
//! rows, including an optimistic post that becomes a confirmed post mid-flight.
use crate::{settings::SettingsPage, workspace::Panel};
use gpui_kit::{
    App, Div, ElementId, InteractiveElement, IntoElement, ParentElement, Pixels, RenderOnce,
    Styled, Window, div, prelude::FluentBuilder, px,
};
use pigeon_protocol::{ChannelId, MemberId};
use std::{cell::Cell, collections::HashMap, rc::Rc, time::Instant};
use uuid::Uuid;

/// One clock and one repaint request for all the disclosures in a view.
/// Sample even when closed. Never retain a widget or a snapshot of its data.
pub(crate) struct Frame {
    pub now: Instant,
    pub enabled: bool,
    running: bool,
}

impl Frame {
    pub fn new(window: &Window, cx: &App, enabled: bool) -> Self {
        Self {
            enabled: enabled
                && !cx.reduce_motion()
                && window.is_visible()
                && window.is_window_active(),
            now: cx.background_executor().now(),
            running: false,
        }
    }

    pub fn finish(self, window: &Window, also_running: bool) {
        if self.enabled && (self.running || also_running) {
            window.request_animation_frame();
        }
    }
}

struct Sweep {
    start: Instant,
    from: f32,
    duration: f32,
    height: Rc<Cell<Option<Pixels>>>,
}

/// A reversible layout transition. The first layout adopts the desired state.
/// When a user changes direction the next leg starts at the current position.
#[derive(Default)]
pub(crate) struct Disclosure {
    open: Option<bool>,
    amount: f32,
    sweep: Option<Sweep>,
}

impl Disclosure {
    pub fn settled(open: bool) -> Self {
        Self {
            open: Some(open),
            amount: f32::from(open),
            sweep: None,
        }
    }

    fn sample(&mut self, now: Instant) {
        if let Some(s) = &self.sweep {
            let t = progress(s.start, now, s.duration);
            let target = f32::from(self.open == Some(true));
            // A short acceleration and a longer, soft landing, with zero
            // velocity at both ends. Layout must never overshoot.
            let eased = t * t * (6. - 8. * t + 3. * t * t);
            self.amount = s.from + (target - s.from) * eased.clamp(0., 1.);
            if t >= 1. {
                self.amount = target;
                self.sweep = None;
            }
        }
    }

    pub fn update(&mut self, open: bool, animate: bool, frame: &mut Frame) {
        let target = f32::from(open);
        if !frame.enabled || !animate || self.open.is_none() {
            self.amount = target;
            self.sweep = None;
        } else {
            self.sample(frame.now);
            if self.open != Some(open) {
                let distance = (target - self.amount).abs();
                self.sweep = (distance > 0.001).then(|| Sweep {
                    start: frame.now,
                    from: self.amount,
                    duration: (if open { 220. } else { 180. }) * distance.sqrt(),
                    height: self
                        .sweep
                        .as_ref()
                        .map(|s| s.height.clone())
                        .unwrap_or_default(),
                });
                if self.sweep.is_none() {
                    self.amount = target;
                }
            }
        }
        self.open = Some(open);
        frame.running |= self.sweep.is_some();
    }

    pub fn is_open(&self) -> bool {
        self.open == Some(true)
    }

    pub fn visible(&self) -> bool {
        self.is_open() || self.amount > 0.
    }

    pub fn running(&self) -> bool {
        self.sweep.is_some()
    }

    pub fn amount(&self) -> f32 {
        self.amount
    }

    /// Clip the content, never scale the text. Block interaction on the
    /// outgoing layer as soon as its logical state has changed.
    fn clip(&self, content: Div) -> Div {
        div()
            .relative()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_h_0()
            .min_w_0()
            .overflow_hidden()
            .opacity((self.amount * 1.5).min(1.))
            .child(content.flex_shrink_0())
            .children((self.open == Some(false)).then(|| div().absolute().inset_0().occlude()))
    }

    pub fn drawer(&self, width: f32, child: impl IntoElement) -> Div {
        self.clip(div().flex().flex_col().w(px(width)).h_full().child(child))
            .w(px((self.amount * width).round()))
    }

    /// Measure the unclipped child only while moving. Closed sections do no
    /// layout work and settled sections follow their natural height again.
    pub fn fold(&self, child: impl IntoElement) -> Div {
        let content = div().flex().flex_col().w_full().child(child);
        self.clip(content).w_full().map(|wrap| {
            let Some(s) = &self.sweep else { return wrap };
            let height = s.height.clone();
            let measured = height.get();
            wrap.when(measured.is_some() || self.amount == 0., |wrap| {
                wrap.max_h(measured.unwrap_or_default() * self.amount)
            })
            .on_children_prepainted(move |bounds, _, _| {
                if let Some(child) = bounds.first() {
                    height.set(Some(child.size.height));
                }
            })
        })
    }
}

/// Short one-shot effects, keyed by the event or the lifetime of the widget.
/// Absolute popups and interactive rows use Fade to keep hit targets fixed.
#[derive(Clone, Copy)]
pub(crate) enum EntranceStyle {
    Fade,
    Rise,
    Drop,
    FromRight,
    Accent,
}

pub(crate) fn enter<E: IntoElement + Styled + 'static>(
    element: E,
    id: impl Into<ElementId>,
    style: EntranceStyle,
) -> impl IntoElement {
    OnMount {
        element,
        id: id.into(),
        style,
    }
}

// Persist only a timestamp in GPUI's element state. A finished or skipped
// entrance stays finished across repaints, including a return from the tray.
#[derive(IntoElement)]
struct OnMount<E: IntoElement + Styled + 'static> {
    element: E,
    id: ElementId,
    style: EntranceStyle,
}

struct Mounted(Option<Instant>);

impl<E: IntoElement + Styled + 'static> RenderOnce for OnMount<E> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use EntranceStyle::*;
        let ms = match self.style {
            Fade => 130.,
            Accent => 190.,
            _ => 165.,
        };
        let t = window.with_global_id(self.id, |id, window| {
            window.with_element_state(id, |state: Option<Mounted>, window| {
                if let Some(Mounted(None)) = state {
                    return (1., Mounted(None));
                }
                let frame = Frame::new(window, cx, true);
                if !frame.enabled {
                    return (1., Mounted(None));
                }
                let start = state.and_then(|s| s.0).unwrap_or(frame.now);
                let t = progress(start, frame.now, ms);
                frame.finish(window, t < 1.);
                (t, Mounted((t < 1.).then_some(start)))
            })
        });
        if t >= 1. {
            return self.element;
        }
        let rest = 1. - ease(t);
        let el = self.element.opacity(1. - 0.46 * rest);
        match self.style {
            Fade => el,
            Rise => el.relative().top(px(6. * rest)),
            Drop => el.relative().top(px(-5. * rest)),
            FromRight => el.relative().left(px(9. * rest)),
            Accent => el
                .relative()
                .top(px(-2.5 * (std::f32::consts::PI * t).sin() * (1. - t))),
        }
    }
}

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
    previous_room: Option<ChannelId>,
}

impl PageTransition {
    pub fn update(&mut self, page: ContentPage, enabled: bool, now: Instant) -> bool {
        use ContentPage::*;
        if self.page.as_ref() != Some(&page) {
            if let Some(prev) = &self.page {
                self.previous_room = match prev {
                    Channel(id, _) => *id,
                    _ => None,
                };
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
                    _ if self.feed => (4., 0., 0.22, 115.),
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

    /// Use the navigation clock for both rows. No extra state for a long channel list.
    pub fn selection(&self, room: ChannelId, selected: bool) -> f32 {
        if self.remaining > 0.
            && matches!(
                self.page,
                Some(ContentPage::Channel(_, _) | ContentPage::Direct(_))
            )
        {
            let before = f32::from(self.previous_room == Some(room));
            return before * self.remaining + f32::from(selected) * (1. - self.remaining);
        }
        f32::from(selected)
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
    enter(element, id, EntranceStyle::Fade)
}

#[derive(Default)]
struct Entry {
    start: Option<Instant>,
    progress: f32,
}

#[derive(Default)]
pub(crate) struct Posts {
    entries: HashMap<Uuid, Entry>,
    changes: HashMap<Uuid, Entry>,
}

impl Posts {
    pub fn insert(&mut self, id: Uuid) {
        self.entries.entry(id).or_default();
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.changes.clear();
    }

    pub fn changed(&mut self, id: Uuid) {
        // Coalesce bursts of reactions on the same message.
        self.changes.entry(id).or_default();
    }

    pub fn emphasis(&self, id: Uuid) -> f32 {
        self.changes.get(&id).map_or(0., |e| {
            let fade_in = (e.progress / 0.22).min(1.);
            let fade_out = ((e.progress - 0.22) / 0.78).max(0.);
            0.65 * ease(fade_in) * (1. - ease(fade_out))
        })
    }

    pub fn advance(&mut self, now: Instant) -> bool {
        self.entries.retain(|_, entry| {
            let start = *entry.start.get_or_insert(now);
            entry.progress = ease(progress(start, now, 180.));
            entry.progress < 1.
        });
        self.changes.retain(|_, entry| {
            let start = *entry.start.get_or_insert(now);
            entry.progress = progress(start, now, 380.);
            entry.progress < 1.
        });
        !self.entries.is_empty() || !self.changes.is_empty()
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
    fn disclosure_reverses_without_jumping_and_requests_no_idle_frames() {
        let start = Instant::now();
        let mut fold = Disclosure::default();
        let mut sample = |open, ms, enabled| {
            let mut frame = Frame {
                now: start + Duration::from_millis(ms),
                enabled,
                running: false,
            };
            fold.update(open, true, &mut frame);
            (fold.amount(), fold.visible(), frame.running)
        };
        assert_eq!(sample(false, 0, true), (0., false, false));
        assert_eq!(sample(true, 5, true), (0., true, true));
        let (mid, _, _) = sample(true, 105, true);
        assert!(mid > 0. && mid < 1.);
        assert_eq!(sample(false, 105, true), (mid, true, true));
        assert!(sample(false, 145, true).0 < mid);
        assert_eq!(sample(false, 300, true), (0., false, false));
        assert_eq!(sample(true, 310, true), (0., true, true));
        assert_eq!(sample(true, 320, false), (1., true, false));
        assert_eq!(sample(true, 325, true), (1., true, false));
        assert_eq!(sample(false, 330, false), (0., false, false));
    }

    #[test]
    fn repeated_message_changes_coalesce_and_never_replay_an_entrance() {
        let mut posts = Posts::default();
        let now = Instant::now();
        let id = Uuid::new_v4();
        posts.changed(id);
        assert!(posts.advance(now));
        posts.changed(id);
        assert!(posts.advance(now + Duration::from_millis(80)));
        assert!(posts.emphasis(id) > 0.5);
        assert!(posts.entries.is_empty());
        assert!(!posts.advance(now + Duration::from_millis(400)));
        assert_eq!(posts.emphasis(id), 0.);
    }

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
