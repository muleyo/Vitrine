use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    App, DispatchPhase, EntityId, HitboxBehavior, IntoElement, ScrollEvent, ScrollHandle, Styled,
    Window, canvas, point, px,
};

/// How far one wheel notch goes, in lines.
const LINES: f32 = 2.2;
/// Time in which most of the remaining way is covered.
const EASE: f32 = 0.075;
const ARRIVED: f32 = 0.5;

#[derive(Default)]
struct Motion {
    target: f32,
    last: Option<Instant>,
}

/// Lets the mouse wheel glide a scroll area to its target.
#[derive(Clone, Default)]
pub struct Smooth {
    handle: ScrollHandle,
    motion: Rc<RefCell<Motion>>,
}

impl Smooth {
    pub fn new(handle: ScrollHandle) -> Self {
        Self { handle, motion: Rc::default() }
    }

    pub fn handle(&self) -> &ScrollHandle {
        &self.handle
    }

    pub fn to_top(&self) {
        self.motion.borrow_mut().last = None;
        self.handle.set_offset(point(px(0.), px(0.)));
    }

    /// Covers the scroll area and catches the wheel before the area itself does.
    pub fn catcher(&self) -> impl IntoElement + use<> {
        let smooth = self.clone();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                let view = window.current_view();
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    // Touchpads already move in fine steps.
                    if phase != DispatchPhase::Capture
                        || event.delta.precise()
                        || !hitbox.should_handle_scroll(window)
                    {
                        return;
                    }
                    cx.stop_propagation();
                    let notch = f32::from(event.delta.pixel_delta(window.line_height()).y) * LINES;
                    smooth.push(notch, view, window, cx);
                });
            },
        )
        .absolute()
        .inset_0()
    }

    fn push(&self, by: f32, view: EntityId, window: &mut Window, cx: &mut App) {
        let now = f32::from(self.handle.offset().y);
        let end = -f32::from(self.handle.max_offset().y);
        let resting = {
            let mut motion = self.motion.borrow_mut();
            let resting = motion.last.is_none();
            motion.target = aim(if resting { now } else { motion.target }, now, by, end);
            if resting {
                motion.last = Some(Instant::now());
            }
            resting
        };
        if resting {
            self.step(view, window, cx);
        }
    }

    fn step(&self, view: EntityId, window: &mut Window, cx: &mut App) {
        let offset = self.handle.offset();
        let mut motion = self.motion.borrow_mut();
        let Some(last) = motion.last.replace(Instant::now()) else {
            // The page changed on the way.
            motion.last = None;
            return;
        };
        let y = glide(f32::from(offset.y), motion.target, last.elapsed());
        self.handle.set_offset(point(offset.x, px(y)));
        cx.notify(view);
        if y == motion.target {
            motion.last = None;
            return;
        }
        drop(motion);
        let smooth = self.clone();
        window.on_next_frame(move |window, cx| smooth.step(view, window, cx));
    }
}

/// Turning around starts from where the page is, not from the old target.
fn aim(target: f32, now: f32, by: f32, end: f32) -> f32 {
    let from = if (target - now) * by < 0. { now } else { target };
    (from + by).clamp(end.min(0.), 0.)
}

/// The same path at any frame rate.
fn glide(now: f32, target: f32, elapsed: Duration) -> f32 {
    let next = target + (now - target) * (-elapsed.as_secs_f32() / EASE).exp();
    if (next - target).abs() < ARRIVED { target } else { next }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notches_add_up_and_stop_at_the_ends() {
        assert_eq!(aim(-100., -40., -50., -1000.), -150.);
        assert_eq!(aim(-980., -900., -50., -1000.), -1000.);
        assert_eq!(aim(-20., -30., 50., -1000.), 0.);
        // A page that fits has nothing to scroll.
        assert_eq!(aim(0., 0., -50., 0.), 0.);
    }

    #[test]
    fn turning_around_reacts_at_once() {
        assert_eq!(aim(-500., -100., 50., -1000.), -50.);
    }

    #[test]
    fn the_glide_is_the_same_at_60_and_240_hz() {
        let run = |hz: u32, frames: u32| {
            (0..frames).fold(0., |y, _| glide(y, -300., Duration::from_secs(1) / hz))
        };
        assert!((run(60, 6) - run(240, 24)).abs() < 0.5);
        assert_eq!(run(60, 60), -300.);
    }
}
