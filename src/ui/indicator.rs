use std::{rc::Rc, time::Duration};

use gpui::{
    AnimationExt, AnyElement, App, ClickEvent, Easing, ElementId, IntoElement, MouseButton, Pixels, RenderOnce,
    SpringAnimation, Svg, TimedTransformation, Transformation, Window, div, point, prelude::*, px, size, svg,
};

use super::{glyph, slider::GROWTH};
use crate::theme;

const BAR: gpui::Size<Pixels> = gpui::Size { width: px(3.), height: px(14.) };
/// Time for one way up and down, and the highest and lowest point. Different times keep them out of step.
const BARS: [(u64, f32, f32); 3] = [(1130, 0.85, 0.3), (870, 1., 0.35), (1370, 0.75, 0.2)];
const BARS_WIDTH: Pixels = px(13.);
/// Room the tile leaves between its parts, taken back while nothing shows.
const GAP: Pixels = px(8.);

/// Makes room for something and lets it appear, or the other way round.
fn reveal(
    id: impl Into<ElementId>,
    wanted: bool,
    width: Pixels,
    draw: impl FnOnce(f32) -> AnyElement + 'static,
) -> impl IntoElement {
    let level = SpringAnimation::new(GROWTH).to(if wanted { 1. } else { 0. }).with_epsilon(0.01);
    div().flex_none().flex().justify_end().with_spring(id, level, move |room, level: f32| {
        let level = level.clamp(0., 1.);
        let room = room.w(width * level).ml(-GAP * (1. - level)).opacity(level);
        if level > 0. { room.child(draw(level)) } else { room }
    })
}

/// Bars that dance while music plays, and rise and sink when it starts and stops.
pub(super) fn playing_bars(id: impl Into<ElementId>, playing: bool) -> impl IntoElement {
    reveal(id, playing, BARS_WIDTH, |level| {
        div().flex_none().flex().gap(px(2.)).children(BARS.map(|bar| dancing(bar, level))).into_any_element()
    })
}

pub(super) fn playing_speaker(id: impl Into<ElementId>, playing: bool) -> impl IntoElement {
    reveal(id, playing, px(18.), |_| glyph("volume", theme::accent()).into_any_element())
}

fn dancing((period, high, low): (u64, f32, f32), level: f32) -> Svg {
    // The window only moves the finished picture, so this needs no redrawing.
    let dance = TimedTransformation::new(Duration::from_millis(period))
        .from(standing(high * level))
        .to(standing(low * level))
        .with_easing(Easing::EaseInOut)
        .alternate()
        .with_max_fps(30.);
    svg().path("bar").flex_none().size_full().w(BAR.width).h(BAR.height).text_color(theme::accent())
        .with_timed_transformation(dance)
}

/// Shorter, but still with its foot on the ground.
fn standing(share: f32) -> Transformation {
    Transformation::scale(size(1., share)).with_translation(point(px(0.), BAR.height * ((1. - share) / 2.)))
}

/// Shows what a click would do while the mouse is on it.
#[derive(IntoElement)]
pub(super) struct MuteButton {
    muted: bool,
    on_click: Rc<dyn Fn(&mut Window, &mut App)>,
}

pub(super) fn mute_button(muted: bool, on_click: impl Fn(&mut Window, &mut App) + 'static) -> MuteButton {
    MuteButton { muted, on_click: Rc::new(on_click) }
}

impl RenderOnce for MuteButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { muted, on_click } = self;
        let previewed = window.use_keyed_state("mute-preview", cx, |_, _| false);
        let crossed = muted != *previewed.read(cx);
        let clicked = previewed.clone();
        let change = SpringAnimation::new(GROWTH).to(if crossed { 1. } else { 0. }).with_epsilon(0.01);
        let part = |name, level: f32| {
            let pose = Transformation::scale(size(0.6 + 0.4 * level, 0.6 + 0.4 * level)).with_alpha(level);
            glyph(name, theme::muted()).absolute().inset_0().with_transformation(pose)
        };
        div()
            .id("mute")
            .flex_none()
            .size(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(10.))
            .cursor_pointer()
            .hover(|s| s.bg(theme::veil(0.1)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_hover(move |over, _, cx| {
                previewed.update(cx, |preview, cx| {
                    *preview = *over;
                    cx.notify();
                })
            })
            .on_click(move |_: &ClickEvent, window, cx| {
                // Shows the result now, not already the next change.
                clicked.update(cx, |preview, _| *preview = false);
                on_click(window, cx);
            })
            .child(div().relative().size(px(18.)).with_spring("mute-icon", change, move |icon, crossed: f32| {
                let crossed = crossed.clamp(0., 1.);
                icon.child(glyph("speaker", theme::muted()).absolute().inset_0())
                    .child(part("waves", 1. - crossed))
                    .child(part("cross", crossed))
            }))
    }
}
