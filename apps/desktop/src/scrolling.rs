//! Discrete wheels and programmatic jumps use the frame clock. Precision
//! touchpads keep their native per-pixel motion and inertia.
use crate::workspace::Workspace;
use gpui_kit::*;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::Instant,
};

type ListKey = (&'static str, usize);
const CHAT: ListKey = ("messages", 0);

pub(crate) fn near_history_start(handle: &ScrollHandle) -> bool {
    let max = handle.max_offset().y;
    let threshold = (handle.bounds().size.height * 0.4)
        .min(px(260.))
        .min(max * 0.45);
    -handle.offset().y <= threshold
}

#[derive(Default)]
pub(crate) struct Scrolling(
    RefCell<HashMap<ListKey, Rc<Track>>>,
    RefCell<Option<Rc<ReadingAnchor>>>,
);

// Keep the exact baseline of an existing row when an older page arrives.
// A one-frame probe captures its new layout before GPUI applies the scroll
// transform. No row measurement or extra animation runs on ordinary frames.
struct ReadingAnchor {
    message: i64,
    previous: Pixels,
    layout: Cell<Option<LayoutId>>,
}
struct MeasuredRow(AnyElement, Rc<ReadingAnchor>);
impl Element for MeasuredRow {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        w: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let id = self.0.request_layout(w, cx);
        self.1.layout.set(Some(id));
        (id, ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) {
        self.0.prepaint(w, cx);
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        w: &mut Window,
        cx: &mut App,
    ) {
        self.0.paint(w, cx);
    }
}

#[derive(Default)]
struct Track {
    handle: ScrollHandle,
    before: Cell<Pixels>,
    glide: Cell<Option<Glide>>,
    request: Cell<Option<Destination>>,
    instant: Cell<bool>,
    scheduled: Cell<bool>,
    mounted: Cell<bool>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Destination {
    Wheel,
    Bottom,
    Item(usize),
}

#[derive(Clone, Copy)]
struct Glide {
    goal: Destination,
    state: SpringState,
    target: f32,
    at: Instant,
    frequency: f32,
}

impl Glide {
    fn new(
        goal: Destination,
        current: f32,
        target: f32,
        previous: Option<Self>,
        at: Instant,
    ) -> Self {
        let distance = target - current;
        let frequency = match goal {
            Destination::Wheel => 42.,
            _ if distance.abs() > 400. => 30.,
            _ => 36.,
        };
        // Carry the speed of a burst through each new layout. Discard opposing
        // momentum on reversal and limit velocity so the spring cannot overshoot.
        let velocity = previous
            .filter(|g| g.goal == goal && (g.state.position - current).abs() <= 1.)
            .map_or(0., |g| g.state.velocity);
        let limit = distance * frequency;
        let velocity = velocity.clamp(limit.min(0.), limit.max(0.));
        Self {
            goal,
            state: SpringState {
                position: current,
                velocity,
            },
            target,
            at,
            frequency,
        }
    }

    fn wheel(current: f32, delta: f32, range: f32, old: Option<Self>, at: Instant) -> Self {
        // Multiple events before the next display frame must not keep
        // resetting the clock and starving the first visible step.
        let (base, at) = old
            .filter(|g| g.goal == Destination::Wheel && (g.target - current) * delta > 0.)
            .map_or((current, at), |g| (g.target, g.at));
        Self::new(
            Destination::Wheel,
            current,
            (base + delta).clamp(-range, 0.),
            old,
            at,
        )
    }

    fn step(&mut self, now: Instant) -> bool {
        let seconds = now.saturating_duration_since(self.at).as_secs_f32();
        self.at = now;
        let f = self.frequency;
        self.state = SpringConfig::new(f * f, 2. * f, 1.).step(self.state, self.target, seconds);
        let done = (self.state.position - self.target).abs() < 0.35;
        if done {
            self.state.position = self.target;
        }
        done
    }
}

impl Track {
    fn goal(&self) -> Option<Destination> {
        self.request
            .get()
            .or_else(|| self.glide.get().map(|g| g.goal))
    }

    fn cancel(&self) {
        self.request.set(None);
        self.glide.set(None);
        self.instant.set(false);
    }

    fn finish(&self) {
        match self.goal() {
            Some(Destination::Bottom) => self.handle.scroll_to_bottom(),
            Some(Destination::Item(index)) => self.handle.scroll_to_item(index),
            _ => {}
        }
        self.cancel();
    }

    fn schedule(self: &Rc<Self>, view: EntityId, window: &Window) {
        if self.scheduled.replace(true) {
            return;
        }
        let track = self.clone();
        window.on_next_frame(move |_, cx| {
            track.scheduled.set(false);
            let Some(mut glide) = track.glide.get() else {
                return;
            };
            let mut offset = track.handle.offset();
            if (f32::from(offset.y) - glide.state.position).abs() > 1. {
                // Another scroll source has taken control.
                track.cancel();
                return;
            }
            let done = glide.step(cx.background_executor().now());
            offset.y = px(glide.state.position);
            track.handle.set_offset(offset);
            track.glide.set((!done).then_some(glide));
            // Only a mounted list schedules the following frame, after layout.
            cx.notify(view);
        });
    }

    fn after_layout(self: &Rc<Self>, view: EntityId, w: &Window, now: Instant) {
        let Some(goal) = self.goal() else { return };
        self.request.set(None);
        let old = self.glide.get();
        let current = f32::from(self.handle.offset().y);
        let range = f32::from(self.handle.max_offset().y);
        let target = match goal {
            Destination::Wheel => old.expect("wheel always starts with a glide").target,
            Destination::Bottom => -range,
            Destination::Item(index) => {
                let Some(row) = self.handle.bounds_for_item(index) else {
                    self.cancel();
                    return;
                };
                let bounds = self.handle.bounds();
                // Center the quoted post, keeping the start of tall messages readable.
                f32::from(
                    bounds.top() - row.top()
                        + (bounds.size.height - row.size.height).max(px(0.)) * 0.5,
                )
            }
        }
        .clamp(-range, 0.);
        if target == current {
            self.cancel();
            return;
        }
        if old.is_none_or(|g| g.goal != goal || g.target != target || g.state.position != current) {
            self.glide
                .set(Some(Glide::new(goal, current, target, old, now)));
        }
        self.schedule(view, w);
    }
}

impl Scrolling {
    fn track(&self, key: ListKey, handle: Option<&ScrollHandle>) -> Rc<Track> {
        self.0
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| {
                Rc::new(Track {
                    handle: handle.cloned().unwrap_or_default(),
                    ..Default::default()
                })
            })
            .clone()
    }

    /// Installed last, after all visible lists have been bound. Only those
    /// lists participate in scroll capture, even after visiting many pages.
    pub fn capture(&self, view: EntityId) -> impl IntoElement + use<> {
        let tracks: Vec<_> = self
            .0
            .borrow()
            .values()
            .filter(|track| {
                let mounted = track.mounted.replace(false);
                if !mounted || track.instant.get() {
                    track.finish();
                }
                mounted
            })
            .cloned()
            .collect();
        canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                let now = cx.background_executor().now();
                for track in &tracks {
                    track.after_layout(view, window, now);
                }
                window.on_mouse_event(move |_: &ScrollEvent, phase, _, _| {
                    if phase == DispatchPhase::Capture {
                        for t in &tracks {
                            t.before.set(t.handle.offset().y);
                        }
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }

    pub(crate) fn scroll_to_bottom(&self, handle: &ScrollHandle, animate: bool) {
        self.1.take();
        let track = self.track(CHAT, Some(handle));
        if !animate {
            track.cancel();
            track.instant.set(true);
        }
        track.request.set(Some(Destination::Bottom));
    }

    pub(crate) fn reveal(&self, handle: &ScrollHandle, index: usize, animate: bool) {
        self.1.take();
        let track = self.track(CHAT, Some(handle));
        track.cancel();
        track.instant.set(!animate);
        track.request.set(Some(Destination::Item(index)));
    }

    pub(crate) fn prepend(&self, handle: &ScrollHandle, message: i64, index: usize) {
        if self.at_bottom(handle) {
            return;
        }
        let Some(bounds) = handle.bounds_for_item(index) else {
            return;
        };
        self.track(CHAT, Some(handle)).cancel();
        self.1.replace(Some(Rc::new(ReadingAnchor {
            message,
            previous: bounds.top(),
            layout: Default::default(),
        })));
    }
    pub(crate) fn measure_post(&self, id: i64, row: AnyElement) -> AnyElement {
        if let Some(a) = self.1.borrow().as_ref().filter(|a| a.message == id) {
            return MeasuredRow(row, a.clone()).into_any_element();
        }
        row
    }
    pub(crate) fn restore_position(&self, handle: &ScrollHandle) -> Option<AnyElement> {
        let anchor = self.1.take()?;
        let scroll = handle.clone();
        Some(
            canvas(
                move |_, w, _| {
                    if let Some(id) = anchor.layout.get() {
                        let mut pos = scroll.offset();
                        pos.y += anchor.previous - w.layout_bounds(id).top();
                        scroll.set_offset(pos);
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .inset_0()
            .into_any_element(),
        )
    }

    pub(crate) fn following(&self) -> bool {
        self.0.borrow().get(&CHAT).and_then(|track| track.goal()) == Some(Destination::Bottom)
    }

    pub(crate) fn at_bottom(&self, handle: &ScrollHandle) -> bool {
        match self.0.borrow().get(&CHAT).and_then(|track| track.goal()) {
            Some(Destination::Bottom) => true,
            // A wheel step away from the end takes precedence even on frame zero.
            Some(_) => false,
            None => handle.max_offset().y + handle.offset().y <= px(2.),
        }
    }

    pub fn bind(
        &self,
        element: Stateful<Div>,
        key: ListKey,
        ws: &Workspace,
        view: EntityId,
    ) -> Stateful<Div> {
        let track = self.track(key, (key == CHAT).then_some(&ws.scroll));
        let list = element.overflow_y_scroll().track_scroll(&track.handle);
        // Preserve a pinned tail across composer height changes (reply,
        // attachments, multiline draft), wrap changes and window resizing.
        // Explicit scroll requests and readers above the end always win.
        if key == CHAT
            && track.goal().is_none()
            && track.handle.offset().y + track.handle.max_offset().y <= px(0.5)
        {
            track.handle.scroll_to_bottom();
        }
        if !ws.profile.preferences.page_animations {
            return list;
        }
        track.mounted.set(true);
        list.on_scroll(move |event, w, cx| {
            // UIA can be active even for a physical wheel. Animate the actual
            // layout offset so each frame's hitboxes and accessibility tree
            // move with the content. Pixel input already has native inertia.
            if event.delta.precise() {
                track.cancel();
                return;
            }
            // GPUI already applied this step. Restore the pre-event offset
            // before paint, then apply the distance over subsequent frames.
            let mut offset = track.handle.offset();
            let dy = offset.y - track.before.get();
            let max = f32::from(track.handle.max_offset().y);
            if max <= 0. || dy == px(0.) {
                return;
            }
            let current = f32::from(track.before.get()).clamp(-max, 0.);
            offset.y = px(current);
            track.handle.set_offset(offset);
            let old = track.glide.get();
            track.cancel();
            let glide = Glide::wheel(
                current,
                f32::from(dy),
                max,
                old,
                cx.background_executor().now(),
            );
            if glide.target == current {
                return;
            }
            cx.stop_propagation();
            track.glide.set(Some(glide));
            track.schedule(view, w);
        })
    }
}

pub(crate) trait SmoothList {
    fn smooth_list(self, ws: &Workspace, key: &'static str, cx: &Context<Workspace>) -> Self;
}
impl SmoothList for Stateful<Div> {
    fn smooth_list(self, ws: &Workspace, key: &'static str, cx: &Context<Workspace>) -> Self {
        let index = if key == "settings-content" {
            ws.settings_page as usize
        } else {
            0
        };
        ws.scrolling.bind(self, (key, index), ws, cx.entity_id())
    }
}

#[cfg(test)]
mod tests {
    use super::{Destination, Glide, Instant};
    use std::time::Duration;

    #[test]
    fn wheel_accumulates_and_reverses_without_overshooting() {
        let start = Instant::now();
        let mut glide = Glide::wheel(0., -60., 100., None, start);
        let mid = start + Duration::from_millis(35);
        assert!(!glide.step(mid));
        let y = glide.state.position;
        assert!(y < 0. && y > -60.);
        let next = Glide::wheel(y, -60., 100., Some(glide), mid);
        assert_eq!(next.target, -100.);
        assert_eq!(next.state.velocity, glide.state.velocity);
        let mut reverse = Glide::wheel(y, 20., 100., Some(next), mid);
        assert_eq!(reverse.target, y + 20.);
        assert_eq!(reverse.state.velocity, 0.);
        assert!(reverse.step(mid + Duration::from_millis(200)));
        assert_eq!(reverse.state.position, y + 20.);
    }

    #[test]
    fn follow_preserves_velocity_and_is_frame_rate_independent() {
        let start = Instant::now();
        let mut a = Glide::new(Destination::Bottom, -400., -460., None, start);
        let mut b = a;
        for ms in [8, 16, 24, 32, 40, 48] {
            a.step(start + Duration::from_millis(ms));
        }
        let mid = start + Duration::from_millis(48);
        b.step(mid);
        assert!((a.state.position - b.state.position).abs() < 0.001);
        let mut burst = Glide::new(Destination::Bottom, a.state.position, -580., Some(a), mid);
        assert_eq!(burst.state.velocity, a.state.velocity);
        for ms in [16, 32, 56, 89, 150, 280] {
            let old = burst.state.position;
            burst.step(mid + Duration::from_millis(ms));
            assert!(burst.state.position <= old && burst.state.position >= -580.);
        }
        assert_eq!(burst.state.position, -580.);
    }
}
