use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    Bounds, Context, Corners, DispatchPhase, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Window, canvas, div, fill, point, prelude::*, px, relative, size,
};

use super::{Shell, clock};
use crate::{backend::Command, theme};

/// How long the bar takes to catch up after a jump.
const CATCH_UP: Duration = Duration::from_millis(260);
/// States from before a seek can still arrive this long after it.
const SEEK_SETTLES: Duration = Duration::from_millis(1500);
const SAME_PLACE_MS: u32 = 1500;
const IDLE_BEAT: Duration = Duration::from_millis(500);
const FASTEST_BEAT: Duration = Duration::from_millis(33);
const HEIGHT: Pixels = px(4.);
const KNOB: Pixels = px(6.);

#[derive(Default)]
pub(super) struct Progress {
    area: Rc<Cell<Bounds<Pixels>>>,
    /// Share of the song under the mouse button.
    held: Option<f32>,
    hovered: bool,
    /// How far the bar was off at its last jump, and when that was.
    jump: Option<(f32, Instant)>,
    sought: Option<Instant>,
}

impl Progress {
    pub(super) fn is_moving(&self) -> bool {
        self.jump.is_some_and(|(_, at)| at.elapsed() < CATCH_UP)
    }

    fn shown(&self, place: f32) -> f32 {
        let off = self.jump.map_or(0., |(off, at)| off * left_over(at.elapsed()));
        (self.held.unwrap_or(place) + off).clamp(0., 1.)
    }
}

impl Shell {
    fn place(&self) -> f32 {
        let played = self.now.position() as f32 / self.now.duration_ms.max(1) as f32;
        self.progress.held.unwrap_or(played)
    }

    /// Changes what is playing or where, and lets the bar glide there.
    pub(super) fn jump(&mut self, cx: &Context<Self>, change: impl FnOnce(&mut Self)) {
        let before = self.progress.shown(self.place());
        change(self);
        let off = before - self.place();
        self.progress.jump = (!cx.reduce_motion()).then(|| (off, Instant::now()));
    }

    /// Takes over what the player reports.
    pub(super) fn played_to(&mut self, position: u32, running: bool, cx: &Context<Self>) {
        let expected = self.now.position();
        let settling = self.progress.sought.is_some_and(|at| at.elapsed() < SEEK_SETTLES);
        // Late answers would throw the bar back to where it was before the seek.
        let stale = settling && position.abs_diff(expected) > SAME_PLACE_MS;
        self.jump(cx, |this| {
            this.now.position_ms = if stale { expected } else { position };
            this.now.since = running.then(Instant::now);
        });
    }

    pub(super) fn forget_seek(&mut self) {
        self.progress.held = None;
        self.progress.sought = None;
    }

    fn seek_to(&mut self, share: f32, cx: &mut Context<Self>) {
        let position = (self.now.duration_ms as f32 * share).round() as u32;
        self.jump(cx, |this| {
            this.progress.held = None;
            this.now.position_ms = position;
            this.now.since = this.now.since.map(|_| Instant::now());
        });
        self.progress.sought = Some(Instant::now());
        self.send(Command::Seek(position));
        cx.notify();
    }

    /// Time until the bar has visibly moved again.
    pub(super) fn beat(&self) -> Duration {
        if self.now.since.is_none() {
            return IDLE_BEAT;
        }
        beat(self.now.duration_ms, self.progress.area.get().size.width)
    }

    pub(super) fn played_time(&self) -> u32 {
        match self.progress.held {
            Some(share) => (self.now.duration_ms as f32 * share).round() as u32,
            None => self.now.position(),
        }
    }

    pub(super) fn progress_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let shown = self.progress.shown(self.place());
        let held = self.progress.held;
        let knob = held.is_some() || self.progress.hovered;
        let area = self.progress.area.clone();
        let measured = area.clone();
        let shell = cx.entity();
        let picture = canvas(
            move |bounds, _, _| measured.set(bounds),
            move |bounds, _, window, _| {
                paint(bounds, shown, knob, window);
                if held.is_none() {
                    return;
                }
                // Listens on the whole window, so a drag may leave the bar.
                let dragged = shell.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && event.dragging() {
                        dragged.update(cx, |this, cx| {
                            // Gone when the next song started meanwhile.
                            if this.progress.held.is_some() {
                                this.progress.held = Some(share_at(event.position.x, bounds));
                                cx.notify();
                            }
                        });
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                        shell.update(cx, |this, cx| {
                            if this.progress.held.is_some() {
                                this.seek_to(share_at(event.position.x, bounds), cx);
                            }
                        });
                    }
                });
            },
        );
        div()
            .id("seek")
            .relative()
            .flex_1()
            .h(px(20.))
            .when(self.now.duration_ms > 0, |bar| {
                bar.cursor_pointer()
                    .on_hover(cx.listener(|this, over: &bool, _, cx| {
                        this.progress.hovered = *over;
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            let share = share_at(event.position.x, area.get());
                            this.jump(cx, |this| this.progress.held = Some(share));
                            cx.notify();
                        }),
                    )
            })
            .child(picture.absolute().inset_0())
            .when(held.is_some(), |bar| {
                bar.child(
                    div()
                        .absolute()
                        .bottom(px(20.))
                        .left(relative(shown))
                        .ml(px(-28.))
                        .w(px(56.))
                        .py_1()
                        .flex()
                        .justify_center()
                        .rounded(px(8.))
                        .bg(theme::sheet(0.95))
                        .border_1()
                        .border_color(theme::veil(0.18))
                        .text_color(theme::text())
                        .child(clock(self.played_time())),
                )
            })
    }
}

fn paint(area: Bounds<Pixels>, share: f32, knob: bool, window: &mut Window) {
    let accent = theme::accent();
    let top = area.center().y - HEIGHT / 2.;
    let left = window.pixel_snap(area.left());
    let round = HEIGHT / 2.;
    let line = |width: Pixels| Bounds::new(point(left, top), size(width, HEIGHT));
    window.paint_quad(fill(line(area.size.width), theme::veil(0.14)).corner_radii(round));

    // Shapes land on whole pixels, so the last one is drawn as strong as it is filled.
    let (whole, part) = split(area.size.width * share, window.scale_factor());
    let left_end = Corners { top_left: round, bottom_left: round, ..Default::default() };
    window.paint_quad(fill(line(whole), accent).corner_radii(left_end));
    let edge = Bounds::new(point(left + whole, top), size(px(1. / window.scale_factor()), HEIGHT));
    window.paint_quad(fill(edge, accent.opacity(part)));
    if knob {
        let corner = point(left + area.size.width * share - KNOB, area.center().y - KNOB);
        let dot = Bounds::new(corner, size(KNOB * 2., KNOB * 2.));
        window.paint_quad(fill(dot, theme::text()).corner_radii(KNOB));
    }
}

/// Whole device pixels, and how much of the next one is filled.
fn split(width: Pixels, scale: f32) -> (Pixels, f32) {
    let device = f32::from(width) * scale;
    (px(device.floor() / scale), device.fract())
}

fn share_at(x: Pixels, area: Bounds<Pixels>) -> f32 {
    ((x - area.left()) / area.size.width.max(px(1.))).clamp(0., 1.)
}

fn left_over(elapsed: Duration) -> f32 {
    (1. - elapsed.as_secs_f32() / CATCH_UP.as_secs_f32()).max(0.).powi(3)
}

fn beat(duration_ms: u32, width: Pixels) -> Duration {
    if duration_ms == 0 || width < px(1.) {
        return IDLE_BEAT;
    }
    // A quarter of a pixel is the smallest step anyone could notice.
    let step = duration_ms as f32 / f32::from(width) / 4.;
    Duration::from_millis(step as u64).clamp(FASTEST_BEAT, IDLE_BEAT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mouse_and_the_bar_mean_the_same_place() {
        let area = Bounds::new(point(px(100.), px(0.)), size(px(400.), px(20.)));
        assert_eq!(share_at(px(300.), area), 0.5);
        assert_eq!((share_at(px(0.), area), share_at(px(900.), area)), (0., 1.));
    }

    #[test]
    fn a_jump_starts_where_the_bar_was_and_ends_at_the_real_place() {
        let mut progress = Progress { jump: Some((0.4, Instant::now())), ..Default::default() };
        assert!((progress.shown(0.1) - 0.5).abs() < 0.01 && progress.is_moving());
        progress.jump = Some((0.4, Instant::now() - CATCH_UP));
        assert!(progress.shown(0.1) == 0.1 && !progress.is_moving());
        progress.held = Some(0.8);
        progress.jump = None;
        assert_eq!(progress.shown(0.1), 0.8);
    }

    #[test]
    fn the_edge_fills_up_before_the_next_pixel_starts() {
        assert_eq!(split(px(10.25), 1.), (px(10.), 0.25));
        assert_eq!(split(px(10.25), 2.), (px(10.), 0.5));
    }

    #[test]
    fn long_songs_wake_the_window_less_often() {
        assert_eq!(beat(240_000, px(400.)), Duration::from_millis(150));
        assert_eq!(beat(3_600_000, px(400.)), IDLE_BEAT);
        assert_eq!(beat(5_000, px(1000.)), FASTEST_BEAT);
        assert_eq!(beat(0, px(400.)), IDLE_BEAT);
    }
}
