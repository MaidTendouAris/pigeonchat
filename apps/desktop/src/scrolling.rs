//! Animate discrete wheel steps and synchronized scroll-to-bottom motion on new messages.
//! Precision touchpads already deliver per-pixel motion and inertia, so those events keep GPUI's native behavior.
use crate::workspace::Workspace;
use gpui_kit::*;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

/// Duration shared between message entrance animation and smooth scroll-to-bottom.
pub(crate) const MESSAGE_SCROLL_DURATION_MS: u64 = 180;

#[derive(Default)]
pub(crate) struct Scrolling(RefCell<HashMap<(&'static str, usize), Track>>);

#[derive(Clone, Default)]
struct Track {
    handle: ScrollHandle,
    before: Rc<Cell<Pixels>>,
    tween: Rc<Cell<Option<Tween>>>,
    scheduled: Rc<Cell<bool>>,
    #[cfg(test)]
    sample_at: Rc<Cell<Option<Duration>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TweenMode {
    Wheel,
    FollowBottom {
        /// True when a newly inserted item hasn't been laid out yet, so `capture`
        /// should resolve `-max_offset().y` after prepaint on this frame.
        pending_layout: bool,
        /// True once the tween has locked onto a moving target after layout.
        started: bool,
    },
}

#[derive(Clone, Copy)]
struct Tween {
    start: f32,
    target: f32,
    last: f32,
    at: Instant,
    mode: TweenMode,
}

impl Tween {
    fn wheel(current: f32, delta: f32, range: f32, old: Option<Self>) -> Self {
        let base = old
            .filter(|t| matches!(t.mode, TweenMode::Wheel) && (t.target - current) * delta > 0.)
            .map_or(current, |t| t.target);
        Self {
            start: current,
            target: (base + delta).clamp(-range, 0.),
            last: current,
            at: Instant::now(),
            mode: TweenMode::Wheel,
        }
    }

    fn follow_bottom_pending(current: f32) -> Self {
        Self {
            start: current,
            target: current,
            last: current,
            at: Instant::now(),
            mode: TweenMode::FollowBottom {
                pending_layout: true,
                started: false,
            },
        }
    }

    fn duration(self) -> Duration {
        match self.mode {
            TweenMode::Wheel => Duration::from_millis(160),
            TweenMode::FollowBottom { .. } => Duration::from_millis(MESSAGE_SCROLL_DURATION_MS),
        }
    }

    fn position(self, elapsed: Duration) -> f32 {
        match self.mode {
            TweenMode::Wheel => {
                let t = (elapsed.as_secs_f32() / 0.16).min(1.);
                self.target + (self.start - self.target) * (1. - t).powi(3)
            }
            TweenMode::FollowBottom { .. } => {
                let t =
                    (elapsed.as_secs_f32() / (MESSAGE_SCROLL_DURATION_MS as f32 / 1000.)).min(1.);
                // Exact ease_out_quint curve matching `animate_message_bubble`.
                let eased = 1. - (1. - t).powi(5);
                self.start + (self.target - self.start) * eased
            }
        }
    }

    fn is_follow_bottom(self) -> bool {
        matches!(self.mode, TweenMode::FollowBottom { .. })
    }
}

impl Track {
    fn advance(self, view: EntityId, w: &Window) {
        if self.scheduled.replace(true) {
            return;
        }
        w.on_next_frame(move |w, cx| {
            self.scheduled.set(false);
            let Some(mut tween) = self.tween.get() else {
                return;
            };
            let mut position = self.handle.offset();
            // A keyboard jump, content relayout or another scroll source wins.
            if (f32::from(position.y) - tween.last).abs() > 1. {
                self.tween.set(None);
                return;
            }
            let max = f32::from(self.handle.max_offset().y);
            match tween.mode {
                TweenMode::Wheel => {
                    tween.target = tween.target.clamp(-max, 0.);
                }
                TweenMode::FollowBottom {
                    pending_layout: true,
                    started: false,
                } => {
                    // Wait for this frame's layout/capture to resolve the new max_offset.
                    self.tween.set(Some(tween));
                    self.advance(view, w);
                    return;
                }
                TweenMode::FollowBottom {
                    pending_layout: true,
                    started: true,
                } => {
                    // Keep gliding without dropping a frame while `capture` checks
                    // whether the incoming confirmation changed `max_offset()`.
                    tween.target = tween.target.clamp(-max, 0.);
                }
                TweenMode::FollowBottom {
                    pending_layout: false,
                    ..
                } => {
                    tween.target = -max;
                }
            }
            let elapsed = tween.at.elapsed();
            #[cfg(test)]
            let elapsed = self.sample_at.get().unwrap_or(elapsed);
            let next = tween.position(elapsed).clamp(-max, 0.);
            let pending = matches!(
                tween.mode,
                TweenMode::FollowBottom {
                    pending_layout: true,
                    ..
                }
            );
            let done =
                !pending && ((next - tween.target).abs() < 0.4 || elapsed >= tween.duration());
            tween.last = if done { tween.target } else { next };
            position.y = px(tween.last);
            self.handle.set_offset(position);
            self.tween.set((!done).then_some(tween));
            cx.notify(view);
            if !done {
                self.advance(view, w);
            }
        })
    }

    /// Called during `capture` paint after the list's prepaint has updated `max_offset()`.
    fn resolve_follow_bottom(&self, view: EntityId, w: &Window) {
        let Some(mut tween) = self.tween.get() else {
            return;
        };
        let TweenMode::FollowBottom {
            pending_layout: true,
            started,
        } = tween.mode
        else {
            return;
        };
        let max = f32::from(self.handle.max_offset().y);
        let current = f32::from(self.handle.offset().y).clamp(-max, 0.);
        let target = -max;
        if started {
            // If an active follow-bottom tween was already gliding and the newly confirmed
            // message kept the exact same height, keep the existing timeline uninterrupted.
            if (target - tween.target).abs() > 0.5 {
                tween.start = current;
                tween.target = target;
                tween.last = current;
                tween.at = Instant::now();
            }
            tween.mode = TweenMode::FollowBottom {
                pending_layout: false,
                started: true,
            };
            self.tween.set(Some(tween));
            self.clone().advance(view, w);
        } else if (target - current).abs() < 0.5 {
            // Already at bottom (e.g., list does not overflow yet).
            self.tween.set(None);
        } else {
            tween.start = current;
            tween.target = target;
            tween.last = current;
            tween.at = Instant::now();
            tween.mode = TweenMode::FollowBottom {
                pending_layout: false,
                started: true,
            };
            self.tween.set(Some(tween));
            self.clone().advance(view, w);
        }
    }
}

impl Scrolling {
    /// Capture the actual offset before GPUI applies the wheel delta, and resolve any
    /// pending smooth scroll-to-bottom requests once layout has updated `max_offset()`.
    pub fn capture(&self, view: EntityId) -> impl IntoElement + use<> {
        let tracks: Vec<_> = self.0.borrow().values().cloned().collect();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                for t in &tracks {
                    t.resolve_follow_bottom(view, window);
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

    pub(crate) fn cancel(&self, key: &'static str) {
        if let Some(track) = self.0.borrow().get(&(key, 0)) {
            track.tween.set(None);
        }
    }

    /// Arm a smooth ease-out scroll to the new bottom of `key`, synchronized with
    /// message entrance animations once the next frame finishes laying out.
    pub(crate) fn scroll_to_bottom(&self, key: &'static str, handle: &ScrollHandle) {
        let track = self
            .0
            .borrow_mut()
            .entry((key, 0))
            .or_insert_with(|| Track {
                handle: handle.clone(),
                ..Default::default()
            })
            .clone();
        let current = f32::from(track.handle.offset().y);
        let next = match track.tween.get() {
            Some(mut existing) if existing.is_follow_bottom() => {
                if let TweenMode::FollowBottom { pending_layout, .. } = &mut existing.mode {
                    *pending_layout = true;
                }
                existing
            }
            _ => Tween::follow_bottom_pending(current),
        };
        track.tween.set(Some(next));
    }

    /// Sample a frame at a deterministic time even if rendering the test
    /// window or a parallel build takes longer than the entire animation.
    #[cfg(test)]
    pub(crate) fn sample_message_scroll(&self, millis: u64) {
        self.0.borrow()[&("messages", 0)]
            .sample_at
            .set(Some(Duration::from_millis(millis)));
    }

    pub(crate) fn is_following_bottom(&self, key: &'static str) -> bool {
        self.0
            .borrow()
            .get(&(key, 0))
            .and_then(|track| track.tween.get())
            .is_some_and(Tween::is_follow_bottom)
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
impl Scrolling {
    pub fn bind(
        &self,
        element: Stateful<Div>,
        key: (&'static str, usize),
        ws: &Workspace,
        view: EntityId,
    ) -> Stateful<Div> {
        let track = self
            .0
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| Track {
                handle: if key.0 == "messages" {
                    ws.scroll.clone()
                } else {
                    ScrollHandle::new()
                },
                ..Default::default()
            })
            .clone();
        let list = element.overflow_y_scroll().track_scroll(&track.handle);
        if !ws.profile.preferences.page_animations {
            if track.tween.take().is_some_and(Tween::is_follow_bottom) {
                track.handle.scroll_to_bottom();
            }
            return list;
        }
        list.on_scroll(move |event, w, cx| {
            if event.delta.precise() {
                track.tween.set(None);
                return;
            }
            // GPUI 0.3's built-in bubble handler has already applied this step
            // to the tracked offset. Reapply it over frames before the next paint.
            let dy = track.handle.offset().y - track.before.get();
            let max = f32::from(track.handle.max_offset().y);
            if max <= 0. || dy == px(0.) {
                return;
            }
            let mut offset = track.handle.offset();
            let current = f32::from(offset.y - dy).clamp(-max, 0.);
            offset.y = px(current);
            track.handle.set_offset(offset);
            let old = track.tween.get();
            let tween = Tween::wheel(current, f32::from(dy), max, old);
            if tween.target == current {
                track.tween.set(None);
                return;
            }
            cx.stop_propagation();
            track.tween.set(Some(tween));
            track.clone().advance(view, w);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, Instant, MESSAGE_SCROLL_DURATION_MS, Tween, TweenMode};
    #[test]
    fn wheel_eases_accumulates_and_reverses_without_overshooting() {
        let t = Tween::wheel(0., -60., 100., None);
        let mid = t.position(Duration::from_millis(65));
        assert!(mid < 0. && mid > -60.);
        let t = Tween::wheel(mid, -60., 100., Some(t));
        assert_eq!(t.position(Duration::from_millis(180)), -100.);
        let t = Tween::wheel(mid, 20., 100., Some(t));
        assert_eq!(t.target, mid + 20.);
    }

    #[test]
    fn follow_bottom_eases_with_quint_curve_and_reaches_exact_bottom() {
        let t = Tween {
            start: -400.,
            target: -460.,
            last: -400.,
            at: Instant::now(),
            mode: TweenMode::FollowBottom {
                pending_layout: false,
                started: true,
            },
        };
        let early = t.position(Duration::from_millis(45));
        assert!(early < -400. && early > -460.);
        assert_eq!(
            t.position(Duration::from_millis(MESSAGE_SCROLL_DURATION_MS)),
            -460.
        );
    }
}
