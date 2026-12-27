use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    Along, App, Axis, DispatchPhase, EntityId, HitboxBehavior, IntoElement, Pixels, ScrollEvent, ScrollHandle,
    Styled, Window, canvas, point, px,
};

/// A wheel notch is three lines on most desktops, so one goes 100 pixels, as in a browser.
const LINE: Pixels = px(100. / 3.);
/// How firmly the page is pulled to its target, about a fifth of a second for one notch.
const PULL: f32 = 22.;
const ARRIVED: f32 = 0.5;
/// Slow enough to stop, in pixels per second.
const RESTING: f32 = 20.;

#[derive(Default)]
struct Motion {
    target: f32,
    speed: f32,
    last: Option<Instant>,
}

/// Lets the mouse wheel glide a scroll area to its target.
#[derive(Clone)]
pub struct Smooth {
    axis: Axis,
    handle: ScrollHandle,
    motion: Rc<RefCell<Motion>>,
}

impl Default for Smooth {
    fn default() -> Self {
        Self::new(ScrollHandle::default())
    }
}

impl Smooth {
    pub fn new(handle: ScrollHandle) -> Self {
        Self { axis: Axis::Vertical, handle, motion: Rc::default() }
    }

    pub fn sideways() -> Self {
        Self { axis: Axis::Horizontal, ..Self::default() }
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
                    let delta = event.delta.pixel_delta(LINE);
                    // With shift the wheel turns sideways.
                    let turned = event.modifiers.shift && delta.x == px(0.);
                    let delta = if turned { point(delta.y, px(0.)) } else { delta };
                    let notch = f32::from(delta.along(smooth.axis));
                    if notch == 0. {
                        return;
                    }
                    cx.stop_propagation();
                    smooth.push(notch, view, window, cx);
                });
            },
        )
        .absolute()
        .inset_0()
    }

    pub fn push(&self, by: f32, view: EntityId, window: &mut Window, cx: &mut App) {
        let now = f32::from(self.handle.offset().along(self.axis));
        let end = -f32::from(self.handle.max_offset().along(self.axis));
        let resting = {
            let mut motion = self.motion.borrow_mut();
            let resting = motion.last.is_none();
            // Turning around reacts at once, going on keeps the speed.
            if resting || motion.speed * by < 0. {
                motion.speed = 0.;
            }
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
        let now = f32::from(offset.along(self.axis));
        let (place, speed) = glide(now, motion.speed, motion.target, last.elapsed());
        self.handle.set_offset(offset.apply_along(self.axis, |_| px(place)));
        motion.speed = speed;
        cx.notify(view);
        if place == motion.target {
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

/// A spring that starts softly, never overshoots and takes the same path at any frame rate.
fn glide(now: f32, speed: f32, target: f32, elapsed: Duration) -> (f32, f32) {
    let time = elapsed.as_secs_f32();
    let away = now - target;
    let push = speed + PULL * away;
    let fading = (-PULL * time).exp();
    let left = (away + push * time) * fading;
    let speed = (speed - PULL * push * time) * fading;
    let passed = left * away < 0.;
    if passed || (left.abs() < ARRIVED && speed.abs() < RESTING) { (target, 0.) } else { (target + left, speed) }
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

    fn run(hz: u32, time: Duration) -> Vec<f32> {
        let (mut y, mut speed) = (0., 0.);
        let frames = (time.as_secs_f32() * hz as f32).round() as u32;
        (0..frames).map(|_| { (y, speed) = glide(y, speed, -100., Duration::from_secs(1) / hz); y }).collect()
    }

    #[test]
    fn the_glide_is_the_same_at_60_and_240_hz() {
        let at = |hz| *run(hz, Duration::from_millis(100)).last().unwrap();
        assert!((at(60) - at(240)).abs() < 0.5, "{} {}", at(60), at(240));
        assert_eq!(run(60, Duration::from_secs(1)).last(), Some(&-100.));
    }

    #[test]
    fn a_notch_starts_softly_and_never_goes_too_far() {
        let path = run(240, Duration::from_secs(1));
        let steps: Vec<_> = path.windows(2).map(|w| w[0] - w[1]).collect();
        let fastest = steps.iter().copied().fold(0., f32::max);
        assert!(steps[0] < fastest * 0.6 && steps.iter().all(|step| *step >= 0.));
        assert!(path.iter().all(|y| *y >= -100.));
    }
}
