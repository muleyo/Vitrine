use std::{cell::Cell, rc::Rc};

use gpui::{
    Bounds, ClickEvent, Context, DispatchPhase, Div, FontWeight, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, SharedString, Stateful, Window, canvas, div,
    fill, linear_color_stop, linear_gradient, point, prelude::*, px, size,
};

use super::{Shell, scroller, slider};
use crate::{
    backend::Command,
    config::Config,
    equalizer::{self, BANDS, Gains, RANGE},
    glass,
    soloist::{Crossfade, Quality, Soloist, Tuning},
    theme, tray,
};

const GRAPH_HEIGHT: Pixels = px(230.);
/// Keeps the points inside the graph at full boost.
const MARGIN: f32 = 10.;
const SCALE_WIDTH: Pixels = px(52.);

impl Shell {
    pub(super) fn settings_page(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let levelling = self.config.levelling;
        let qualities = Quality::ALL.into_iter().enumerate().map(|(ix, quality)| {
            option_chip(("quality", ix), quality.label(), self.config.quality == quality).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.config.quality = quality;
                    this.save_config();
                    this.send(Command::Quality(quality));
                    cx.notify();
                },
            ))
        });
        let set_up = Soloist::is_set_up();
        let sound = card("Sound")
            .when(!set_up, |d| {
                d.child(row(
                    "Sound on this computer",
                    "Not set up yet, music only plays on your other devices.",
                    option_chip("set-up", "Set up", true).on_click(
                        cx.listener(|this, _: &ClickEvent, _, _| this.send(Command::SetUpSoloist { key: None })),
                    ),
                ))
            })
            .child(row(
                "Quality",
                "Songs that are already loaded keep theirs.",
                div().flex().gap_2().children(qualities),
            ))
            .children(self.crossfade.map(|crossfade| self.crossfade_row(crossfade, cx)))
            .child(row(
                "Same volume for all songs",
                "Evens out loud and quiet recordings.",
                toggle("levelling", levelling).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.config.levelling = !levelling;
                    this.use_tuning();
                    cx.notify();
                })),
            ));

        let shell = cx.entity();
        let tint = div()
            .w(px(280.))
            .flex()
            .items_center()
            .gap_3()
            .child(slider("opacity", self.config.opacity, move |fraction, _, cx| {
                shell.update(cx, |this, cx| {
                    this.config.opacity = fraction;
                    cx.notify();
                })
            }))
            .child(value(format!("{:.0} %", self.config.opacity * 100.)));
        let look = card("Look")
            .child(if glass::available() {
                row("Tint", "Lower lets more of the desktop through.", tint)
            } else {
                row("Tint", "Needs a desktop that blurs behind windows.", value("Solid".into()))
            })
            .child(row(
                "Accent colour",
                "",
                self.swatches("accent", &theme::ACCENTS, self.config.accent, |c, ix| c.accent = ix, cx),
            ))
            .child(row(
                "Glass tone",
                "",
                self.swatches("tone", &theme::TONES, self.config.tone, |c, ix| c.tone = ix, cx),
            ));

        let to_tray = self.config.close_to_tray;
        let stays = if tray::is_shown() {
            let switch = toggle("close-to-tray", to_tray).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.config.close_to_tray = !to_tray;
                this.save_config();
                cx.notify();
            }));
            row("Keep playing when closed", "Closing leaves Vitrine in the tray. Off means closing quits.", switch)
        } else {
            row("Keep playing when closed", "Your desktop has no tray, so closing quits.", value("Off".into())).opacity(0.6)
        };
        let window = card("Window").child(stays);

        let account = card("Account").child(row(
            "Spotify account",
            "Signing out stops the music on this computer.",
            option_chip("sign-out", "Sign out", false)
                .on_click(cx.listener(|this, _: &ClickEvent, _, _| this.send(Command::SignOut))),
        ));

        scroller("settings", &self.page_motion)
            .child(sound)
            .child(self.equalizer_card(cx))
            .child(look)
            .child(window)
            .child(self.updates_card(cx))
            .child(account)
    }

    pub(super) fn tuning(&self) -> Tuning {
        Tuning { levelling: self.config.levelling, equalizer: self.config.equalizer }
    }

    fn fade(&mut self, crossfade: Crossfade, cx: &mut Context<Self>) {
        self.crossfade = Some(crossfade);
        self.send(Command::Crossfade(crossfade));
        cx.notify();
    }

    fn crossfade_row(&self, crossfade: Crossfade, cx: &mut Context<Self>) -> Div {
        let Crossfade { on, ms } = crossfade;
        let shell = cx.entity();
        let seconds = slider("crossfade", ms as f32 / Crossfade::LONGEST_MS as f32, move |fraction, _, cx| {
            // Half second steps, a fade under one second is hard to hear.
            let halves = (fraction * Crossfade::LONGEST_MS as f32 / 500.).round().max(2.) as u32;
            shell.update(cx, |this, cx| this.fade(Crossfade { on: true, ms: halves * 500 }, cx))
        });
        let control = div()
            .flex()
            .items_center()
            .gap_4()
            .when(on, |d| {
                d.child(
                    div()
                        .w(px(230.))
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(seconds)
                        .child(value(format!("{:.1} s", ms as f32 / 1000.))),
                )
            })
            .child(toggle("crossfade-switch", on).on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| this.fade(Crossfade { on: !on, ms }, cx)),
            ));
        row("Fade between songs", "Applies to your other Spotify devices too.", control)
    }

    fn tune(&mut self, change: impl FnOnce(&mut equalizer::Settings), cx: &mut Context<Self>) {
        change(&mut self.config.equalizer);
        cx.notify();
    }

    /// Every change interrupts the music for a moment, so it waits until a point is let go.
    fn use_tuning(&self) {
        self.save_config();
        self.send(Command::Tuning(self.tuning()));
    }

    fn set_band(&mut self, band: usize, gain: f32, cx: &mut Context<Self>) {
        let now = self.config.equalizer;
        if !now.on || now.gains[band] != gain {
            self.tune(
                |s| {
                    s.on = true;
                    s.gains[band] = gain;
                },
                cx,
            );
        }
    }

    fn equalizer_card(&self, cx: &mut Context<Self>) -> Div {
        let settings = self.config.equalizer;
        let on = settings.on;
        let presets = equalizer::PRESETS.iter().enumerate().map(|(ix, (name, gains))| {
            option_chip(("preset", ix), *name, on && settings.gains == *gains).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.tune(|s| *s = equalizer::Settings { on: true, gains: *gains }, cx);
                    this.use_tuning();
                },
            ))
        });
        let switch = toggle("equalizer", on).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.tune(|s| s.on = !on, cx);
            this.use_tuning();
        }));
        let scale = div()
            .w(SCALE_WIDTH)
            .h(GRAPH_HEIGHT)
            .flex_none()
            .flex()
            .flex_col()
            .justify_between()
            .text_xs()
            .text_color(theme::faint())
            .child(format!("+{RANGE:.0} dB"))
            .child("0 dB")
            .child(format!("-{RANGE:.0} dB"));
        let names = BANDS.iter().zip(settings.gains).enumerate().map(|(ix, (frequency, gain))| {
            let held = self.held_band == Some(ix);
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .text_xs()
                .text_color(theme::muted())
                .child(frequency_label(*frequency))
                .child(
                    div()
                        .text_color(if held { theme::accent() } else { theme::faint() })
                        .child(gain_label(gain)),
                )
        });
        card("Equalizer")
            .child(row("Shape the sound", "You hear it when you let go of a point. Double-click one to reset it.", switch))
            .child(div().flex().flex_wrap().gap_2().children(presets))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(!on, |d| d.opacity(0.45))
                    .child(div().flex().child(scale).child(self.equalizer_graph(cx)))
                    .child(div().flex().pl(SCALE_WIDTH).children(names)),
            )
    }

    fn equalizer_graph(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let gains = self.config.equalizer.gains;
        let held = self.held_band;
        let area = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let measured = area.clone();
        let shell = cx.entity();
        let picture = canvas(
            move |bounds, _, _| measured.set(bounds),
            move |bounds, _, window, _| {
                paint_graph(bounds, &gains, held, window);
                let Some(band) = held else { return };
                // Listens on the whole window, so a drag may leave the graph.
                let dragged = shell.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && event.dragging() {
                        let gain = gain_at(event.position.y, bounds);
                        dragged.update(cx, |this, cx| this.set_band(band, gain, cx));
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        shell.update(cx, |this, cx| {
                            this.held_band = None;
                            this.use_tuning();
                            cx.notify();
                        });
                    }
                });
            },
        );
        div()
            .id("equalizer-graph")
            .flex_1()
            .h(GRAPH_HEIGHT)
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    let band = band_at(event.position.x, area.get());
                    if event.click_count == 2 {
                        this.set_band(band, 0., cx);
                        this.use_tuning();
                    } else {
                        this.held_band = Some(band);
                        this.set_band(band, gain_at(event.position.y, area.get()), cx);
                    }
                    cx.notify();
                }),
            )
            .child(picture.size_full())
    }

    fn swatches(
        &self,
        id: &'static str,
        choices: &'static [(&'static str, f32, f32, f32)],
        chosen: usize,
        set: fn(&mut Config, usize),
        cx: &mut Context<Self>,
    ) -> Div {
        div().flex().flex_wrap().justify_end().gap_2().children(choices.iter().enumerate().map(|(ix, choice)| {
            let sample = div()
                .size(px(14.))
                .rounded(px(5.))
                .border_1()
                .border_color(theme::veil(0.3))
                .bg(theme::swatch(*choice));
            option((id, ix), ix == chosen).child(sample).child(choice.0).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    set(&mut this.config, ix);
                    theme::choose(this.config.accent, this.config.tone);
                    this.save_config();
                    cx.notify();
                },
            ))
        }))
    }
}

pub(super) fn card(title: &'static str) -> Div {
    div()
        .flex_none()
        .p_5()
        .flex()
        .flex_col()
        .gap_4()
        .rounded(px(14.))
        .bg(theme::veil(0.05))
        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(title))
}

pub(super) fn row(title: impl Into<SharedString>, hint: impl Into<SharedString>, control: impl IntoElement) -> Div {
    let (title, hint) = (title.into(), hint.into());
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_4()
        .min_h(px(40.))
        .child(
            div().child(title).when(!hint.is_empty(), |d| {
                d.child(div().text_sm().text_color(theme::faint()).child(hint))
            }),
        )
        .child(control)
}

fn value(text: String) -> Div {
    div().w(px(46.)).flex_none().text_sm().text_color(theme::muted()).child(text)
}

fn option(id: impl Into<gpui::ElementId>, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py_1()
        .rounded(px(10.))
        .border_1()
        .border_color(if active { theme::accent() } else { theme::veil(0.12) })
        .text_sm()
        .cursor_pointer()
        .hover(|s| s.bg(theme::veil(0.09)))
}

pub(super) fn option_chip(id: impl Into<gpui::ElementId>, label: impl Into<SharedString>, active: bool) -> Stateful<Div> {
    option(id, active).child(label.into())
}

pub(super) fn toggle(id: &'static str, on: bool) -> Stateful<Div> {
    let knob = div().size(px(16.)).rounded(px(5.)).bg(if on { theme::sheet(1.0) } else { theme::muted() });
    div()
        .id(id)
        .flex_none()
        .w(px(42.))
        .h(px(24.))
        .px(px(4.))
        .flex()
        .items_center()
        .when(on, |d| d.justify_end())
        .rounded(px(8.))
        .bg(if on { theme::accent() } else { theme::veil(0.14) })
        .cursor_pointer()
        .hover(|s| s.opacity(0.85))
        .child(knob)
}

fn frequency_label(frequency: u32) -> String {
    if frequency < 1000 { format!("{frequency} Hz") } else { format!("{} kHz", frequency as f32 / 1000.) }
}

fn gain_label(gain: f32) -> String {
    if gain == 0. { "0".into() } else { format!("{gain:+.1}") }
}

fn band_at(x: Pixels, area: Bounds<Pixels>) -> usize {
    let share = (x - area.left()) / area.size.width.max(px(1.));
    ((share * BANDS.len() as f32).max(0.) as usize).min(BANDS.len() - 1)
}

/// Half decibel steps.
fn gain_at(y: Pixels, area: Bounds<Pixels>) -> f32 {
    let usable = (area.size.height - px(2. * MARGIN)).max(px(1.));
    let share = (y - area.top() - px(MARGIN)) / usable;
    let gain = ((1. - 2. * share).clamp(-1., 1.) * RANGE * 2.).round() / 2.;
    // Avoids a negative zero, which would be shown as a value.
    gain + 0.
}

fn spot(ix: usize, gain: f32, area: Bounds<Pixels>) -> Point<Pixels> {
    let usable = area.size.height - px(2. * MARGIN);
    point(
        area.left() + area.size.width * ((ix as f32 + 0.5) / BANDS.len() as f32),
        area.top() + px(MARGIN) + usable * ((1. - gain / RANGE) / 2.),
    )
}

/// Steepness at every point, chosen so the curve never overshoots one.
fn slopes(gains: &Gains) -> Gains {
    std::array::from_fn(|ix| {
        let before = (ix > 0).then(|| gains[ix] - gains[ix - 1]);
        let after = (ix + 1 < gains.len()).then(|| gains[ix + 1] - gains[ix]);
        match (before, after) {
            (Some(a), Some(b)) if a * b > 0. => 2. * a * b / (a + b),
            (Some(_), Some(_)) => 0.,
            (a, b) => a.or(b).unwrap_or(0.),
        }
    })
}

fn trace(path: &mut PathBuilder, gains: &Gains, area: Bounds<Pixels>) {
    let slopes = slopes(gains);
    for ix in 1..gains.len() {
        let (from, to) = (spot(ix - 1, gains[ix - 1], area), spot(ix, gains[ix], area));
        let third = (to.x - from.x) / 3.;
        let leaving = point(from.x + third, spot(ix, gains[ix - 1] + slopes[ix - 1] / 3., area).y);
        let arriving = point(to.x - third, spot(ix, gains[ix] - slopes[ix] / 3., area).y);
        path.cubic_bezier_to(to, leaving, arriving);
    }
}

fn paint_graph(area: Bounds<Pixels>, gains: &Gains, held: Option<usize>, window: &mut Window) {
    let accent = theme::accent();
    let usable = area.size.height - px(2. * MARGIN);
    let floor = area.top() + px(MARGIN) + usable;
    for ix in 0..BANDS.len() {
        let top = spot(ix, RANGE, area);
        window.paint_quad(fill(Bounds::new(top, size(px(1.), usable)), theme::veil(0.08)));
    }
    let middle = point(area.left(), spot(0, 0., area).y);
    window.paint_quad(fill(Bounds::new(middle, size(area.size.width, px(1.))), theme::veil(0.16)));

    let (first, last) = (spot(0, gains[0], area), spot(gains.len() - 1, gains[gains.len() - 1], area));
    let mut shade = PathBuilder::fill();
    shade.move_to(point(first.x, floor));
    shade.line_to(first);
    trace(&mut shade, gains, area);
    shade.line_to(point(last.x, floor));
    shade.close();
    if let Ok(shade) = shade.build() {
        let fading = linear_gradient(
            180.,
            linear_color_stop(accent.opacity(0.38), 0.),
            linear_color_stop(accent.opacity(0.02), 1.),
        );
        window.paint_path(shade, fading);
    }
    let mut line = PathBuilder::stroke(px(2.5));
    line.move_to(first);
    trace(&mut line, gains, area);
    if let Ok(line) = line.build() {
        window.paint_path(line, accent);
    }
    for (ix, gain) in gains.iter().enumerate() {
        let radius = px(if held == Some(ix) { 7. } else { 5. });
        let centre = spot(ix, *gain, area);
        let corner = point(centre.x - radius, centre.y - radius);
        let dot = Bounds::new(corner, size(radius * 2., radius * 2.));
        window.paint_quad(fill(dot, theme::text()).corner_radii(radius));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area() -> Bounds<Pixels> {
        Bounds::new(point(px(100.), px(50.)), size(px(500.), px(220.)))
    }

    #[test]
    fn a_click_on_a_point_gives_back_its_band_and_gain() {
        for ix in 0..BANDS.len() {
            for gain in [-RANGE, -3.5, 0., 6., RANGE] {
                let at = spot(ix, gain, area());
                assert_eq!((band_at(at.x, area()), gain_at(at.y, area())), (ix, gain));
            }
        }
    }

    #[test]
    fn dragging_outside_stays_in_range() {
        assert_eq!((band_at(px(0.), area()), band_at(px(9999.), area())), (0, BANDS.len() - 1));
        assert_eq!((gain_at(px(-500.), area()), gain_at(px(9999.), area())), (RANGE, -RANGE));
    }

    #[test]
    fn the_curve_is_level_at_peaks_and_when_flat() {
        assert_eq!(slopes(&[0.; 6]), [0.; 6]);
        let mut gains = [0.; 6];
        gains[2] = 6.;
        let slopes = slopes(&gains);
        assert_eq!((slopes[1], slopes[2], slopes[3]), (0., 0., 0.));
    }

    #[test]
    fn a_reset_band_reads_as_zero() {
        assert_eq!(gain_label(gain_at(spot(0, 0., area()).y, area())), "0");
        assert_eq!((gain_label(3.5), gain_label(-12.)), ("+3.5".to_owned(), "-12.0".to_owned()));
    }
}
