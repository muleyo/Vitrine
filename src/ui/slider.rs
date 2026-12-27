use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    AnimationExt, App, Bounds, Corners, DispatchPhase, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, RenderOnce, SpringAnimation, SpringConfig,
    Window, canvas, div, fill, point, prelude::*, px, size,
};

use crate::theme;

/// How long a bar takes to catch up after a jump.
const CATCH_UP: Duration = Duration::from_millis(260);
const HEIGHT: Pixels = px(4.);
const KNOB: Pixels = px(6.);
/// Settles in about a fifth of a second, without bouncing.
pub(super) const GROWTH: SpringConfig = SpringConfig::new(900., 60., 1.);

/// How far a bar was off at its last jump, and when that was.
#[derive(Default)]
pub(super) struct Glide(Option<(f32, Instant)>);

impl Glide {
    pub(super) fn start(&mut self, off: f32, still: bool) {
        self.0 = (!still).then(|| (off, Instant::now()));
    }

    pub(super) fn is_moving(&self) -> bool {
        self.0.is_some_and(|(_, at)| at.elapsed() < CATCH_UP)
    }

    pub(super) fn shown(&self, share: f32) -> f32 {
        let off = self.0.map_or(0., |(off, at)| off * left_over(at.elapsed()));
        (share + off).clamp(0., 1.)
    }
}

/// What a slider remembers between two frames.
#[derive(Default)]
struct Grip {
    area: Rc<Cell<Bounds<Pixels>>>,
    share: f32,
    glide: Glide,
    hovered: bool,
    held: bool,
    dragged: bool,
}

impl Grip {
    fn follow(&mut self, share: f32, still: bool) {
        // A dragged knob has to stay under the mouse, everything else glides.
        if share != self.share && !self.dragged {
            self.glide.start(self.glide.shown(self.share) - share, still);
        }
        self.share = share;
    }
}

#[derive(IntoElement)]
pub(super) struct Slider {
    id: &'static str,
    share: f32,
    on_change: Rc<dyn Fn(f32, &mut Window, &mut App)>,
}

pub(super) fn slider(
    id: &'static str,
    share: f32,
    on_change: impl Fn(f32, &mut Window, &mut App) + 'static,
) -> Slider {
    Slider { id, share: share.clamp(0., 1.), on_change: Rc::new(on_change) }
}

impl RenderOnce for Slider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { id, share, on_change } = self;
        let grip = window.use_keyed_state(id, cx, |_, _| Grip { share, ..Default::default() });
        let still = cx.reduce_motion();
        grip.update(cx, |grip, _| grip.follow(share, still));
        let state = grip.read(cx);
        let (shown, held, knob) = (state.glide.shown(share), state.held, state.held || state.hovered);
        let area = state.area.clone();
        if state.glide.is_moving() {
            window.request_animation_frame();
        }

        let (hovered, pressed) = (grip.clone(), grip.clone());
        let (measured, change) = (area.clone(), on_change.clone());
        div()
            .id(id)
            .relative()
            .flex_1()
            .h(px(16.))
            .cursor_pointer()
            .on_hover(move |over, _, cx| {
                hovered.update(cx, |grip, cx| {
                    grip.hovered = *over;
                    cx.notify();
                })
            })
            .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                pressed.update(cx, |grip, cx| {
                    grip.held = true;
                    cx.notify();
                });
                change(share_at(event.position.x, area.get()), window, cx)
            })
            .child(bar(shown, knob))
            .child(
                canvas(
                    move |bounds, _, _| measured.set(bounds),
                    move |bounds, _, window, _| {
                        if !held {
                            return;
                        }
                        // Listens on the whole window, so a drag may leave the slider.
                        let dragged = grip.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Bubble && event.dragging() {
                                dragged.update(cx, |grip, _| grip.dragged = true);
                                on_change(share_at(event.position.x, bounds), window, cx);
                            }
                        });
                        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                                grip.update(cx, |grip, cx| {
                                    (grip.held, grip.dragged) = (false, false);
                                    cx.notify();
                                });
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
    }
}

/// The line itself, with a knob that grows when it is wanted.
pub(super) fn bar(share: f32, knob: bool) -> impl IntoElement {
    let growth = SpringAnimation::new(GROWTH).to(if knob { 1. } else { 0. }).with_epsilon(0.01);
    div().absolute().inset_0().with_spring("knob", growth, move |line, grown: f32| {
        line.child(canvas(|_, _, _| {}, move |area, _, window, _| paint(area, share, grown, window)).size_full())
    })
}

fn paint(area: Bounds<Pixels>, share: f32, grown: f32, window: &mut Window) {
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

    let grown = grown.clamp(0., 1.);
    if grown > 0.02 {
        let centre = point(left + area.size.width * share, area.center().y);
        paint_dot(centre, KNOB * grown, grown, window);
    }
}

/// Drawn as a path, a quad would hop from pixel to pixel.
fn paint_dot(centre: Point<Pixels>, radius: Pixels, opacity: f32, window: &mut Window) {
    let (left, right) = (point(centre.x - radius, centre.y), point(centre.x + radius, centre.y));
    let radii = point(radius, radius);
    let mut dot = PathBuilder::fill();
    dot.move_to(left);
    dot.arc_to(radii, px(0.), false, true, right);
    dot.arc_to(radii, px(0.), false, true, left);
    dot.close();
    if let Ok(dot) = dot.build() {
        window.paint_path(dot, theme::text().opacity(opacity));
    }
}

/// Whole device pixels, and how much of the next one is filled.
fn split(width: Pixels, scale: f32) -> (Pixels, f32) {
    let device = f32::from(width) * scale;
    (px(device.floor() / scale), device.fract())
}

pub(super) fn share_at(x: Pixels, area: Bounds<Pixels>) -> f32 {
    ((x - area.left()) / area.size.width.max(px(1.))).clamp(0., 1.)
}

fn left_over(elapsed: Duration) -> f32 {
    (1. - elapsed.as_secs_f32() / CATCH_UP.as_secs_f32()).max(0.).powi(3)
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
        let mut glide = Glide(Some((0.4, Instant::now())));
        assert!((glide.shown(0.1) - 0.5).abs() < 0.01 && glide.is_moving());
        glide.0 = Some((0.4, Instant::now() - CATCH_UP));
        assert!(glide.shown(0.1) == 0.1 && !glide.is_moving());
    }

    #[test]
    fn a_click_glides_and_a_drag_stays_under_the_mouse() {
        let mut grip = Grip { share: 0.2, ..Default::default() };
        grip.follow(0.8, false);
        assert!((grip.glide.shown(0.8) - 0.2).abs() < 0.05);
        let mut grip = Grip { share: 0.2, dragged: true, ..Default::default() };
        grip.follow(0.8, false);
        assert_eq!(grip.glide.shown(0.8), 0.8);
    }

    #[test]
    fn the_edge_fills_up_before_the_next_pixel_starts() {
        assert_eq!(split(px(10.25), 1.), (px(10.), 0.25));
        assert_eq!(split(px(10.25), 2.), (px(10.), 0.5));
    }
}
