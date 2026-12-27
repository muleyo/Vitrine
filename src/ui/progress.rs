use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    Bounds, Context, DispatchPhase, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, canvas, div, prelude::*, px, relative,
};

use super::{
    Shell, clock,
    fading::Fading,
    slider::{Glide, bar, share_at},
};
use crate::{backend::Command, theme};

/// States from before a seek can still arrive this long after it.
const SEEK_SETTLES: Duration = Duration::from_millis(1500);
const SAME_PLACE_MS: u32 = 1500;
const IDLE_BEAT: Duration = Duration::from_millis(500);
const FASTEST_BEAT: Duration = Duration::from_millis(33);

#[derive(Default)]
pub(super) struct Progress {
    area: Rc<Cell<Bounds<Pixels>>>,
    /// Share of the song under the mouse button.
    held: Option<f32>,
    hovered: bool,
    glide: Glide,
    /// The time above the knob.
    bubble: Fading<()>,
    sought: Option<Instant>,
}

impl Progress {
    pub(super) fn is_moving(&mut self, still: bool) -> bool {
        self.bubble.settle(still) | self.glide.is_moving()
    }
}

impl Shell {
    fn place(&self) -> f32 {
        let played = self.now.position() as f32 / self.now.duration_ms.max(1) as f32;
        self.progress.held.unwrap_or(played)
    }

    /// Changes what is playing or where, and lets the bar glide there.
    pub(super) fn jump(&mut self, cx: &Context<Self>, change: impl FnOnce(&mut Self)) {
        let before = self.progress.glide.shown(self.place());
        change(self);
        let off = before - self.place();
        self.progress.glide.start(off, cx.reduce_motion());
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
        self.progress.bubble.close();
        self.progress.sought = None;
    }

    fn seek_to(&mut self, share: f32, cx: &mut Context<Self>) {
        let position = (self.now.duration_ms as f32 * share).round() as u32;
        self.jump(cx, |this| {
            this.progress.held = None;
            this.progress.bubble.close();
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
        let shown = self.progress.glide.shown(self.place());
        let held = self.progress.held;
        let knob = held.is_some() || self.progress.hovered;
        let area = self.progress.area.clone();
        let measured = area.clone();
        let shell = cx.entity();
        let picture = canvas(
            move |bounds, _, _| measured.set(bounds),
            move |bounds, _, window, _| {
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
            .when(self.now.duration_ms > 0, |d| {
                d.cursor_pointer()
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
                            this.progress.bubble.open(());
                            cx.notify();
                        }),
                    )
            })
            .child(bar(shown, knob))
            .child(picture.absolute().inset_0())
            .when_some(self.progress.bubble.drawn(), |d, (_, fade)| {
                d.child(
                    div()
                        .absolute()
                        .opacity(fade.shown)
                        .bottom(px(20. - 4. * (1. - fade.shown)))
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
    fn long_songs_wake_the_window_less_often() {
        assert_eq!(beat(240_000, px(400.)), Duration::from_millis(150));
        assert_eq!(beat(3_600_000, px(400.)), IDLE_BEAT);
        assert_eq!(beat(5_000, px(1000.)), FASTEST_BEAT);
        assert_eq!(beat(0, px(400.)), IDLE_BEAT);
    }
}
