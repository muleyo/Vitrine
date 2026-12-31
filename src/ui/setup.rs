use std::time::Duration;

use gpui::{ClickEvent, Context, Div, FontWeight, MouseButton, div, prelude::*, px};

use super::{Shell, glyph, pill};
use crate::{
    backend::{Command, SetupStep},
    setup::{KEY_PAGE, is_key},
    theme,
};

/// Wayland hands the clipboard over just after the focus.
const CLIPBOARD_LAG: Duration = Duration::from_millis(150);

const STEPS: [(&str, &str); 3] = [
    ("Get the player", "Vitrine downloads Soloist, Spotify's own player, from Spotify."),
    ("Add your key", "Get your free key from Spotify, press Generate and Copy there, then come back. Vitrine picks it up."),
    ("Connect it", "Vitrine signs the player in with your account."),
];

impl Shell {
    /// Shown instead of the library until this computer can make a sound.
    pub(super) fn setup_page(&self, step: &SetupStep, cx: &mut Context<Self>) -> Div {
        let (at, problem) = match step {
            SetupStep::Installing => (0, None),
            SetupStep::NeedsKey => (1, None),
            SetupStep::Pairing => (2, None),
            SetupStep::Failed { step, message } => (*step, Some(message.clone())),
        };
        let busy = problem.is_none() && at != 1;
        let ask_key = at >= 1 && !busy;
        let rows = STEPS.iter().enumerate().map(|(ix, (title, hint))| {
            let badge = div()
                .size(px(30.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(9.))
                .font_weight(FontWeight::SEMIBOLD)
                .map(|d| {
                    if ix < at {
                        d.bg(theme::veil(0.1)).child(glyph("check", theme::accent()))
                    } else if ix == at {
                        d.bg(theme::accent()).text_color(theme::sheet(1.0)).child((ix + 1).to_string())
                    } else {
                        d.bg(theme::veil(0.06)).text_color(theme::faint()).child((ix + 1).to_string())
                    }
                });
            let words = div()
                .flex_1()
                .min_w_0()
                .child(div().when(ix > at, |d| d.text_color(theme::faint())).child(*title))
                .child(div().text_sm().text_color(theme::faint()).child(if ix == at && busy { "One moment" } else { hint }));
            div().flex().items_center().gap_3().child(badge).child(words)
        });
        div().flex_1().flex().items_center().justify_center().child(
            div()
                .w(px(460.))
                .p_6()
                .flex()
                .flex_col()
                .gap_5()
                .rounded(px(18.))
                .bg(theme::veil(0.05))
                .border_1()
                .border_color(theme::veil(0.1))
                .child(
                    div()
                        .child(div().text_2xl().font_weight(FontWeight::SEMIBOLD).child("Set up the sound"))
                        .child(div().text_color(theme::muted()).child("Needed once on every computer.")),
                )
                .child(div().flex().flex_col().gap_3().children(rows))
                .children(problem.map(|problem| {
                    div().p_3().rounded(px(10.)).bg(theme::veil(0.08)).text_sm().child(problem)
                }))
                .when(ask_key, |d| {
                    d.child(
                        div()
                            .px_3()
                            .py_2()
                            .rounded(px(10.))
                            .bg(theme::veil(0.08))
                            .border_1()
                            .border_color(theme::veil(0.14))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(self.key_field.clone()),
                    )
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .when(ask_key, |d| {
                            d.child(quiet_pill("open-key-page", "Get my key").on_click(|_, _, cx| cx.open_url(KEY_PAGE)))
                        })
                        .child(div().flex_1())
                        .child(quiet_pill("setup-later", "Not now").on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.setup = None;
                                cx.notify();
                            },
                        )))
                        .when(!busy, |d| {
                            let label = if at == 1 { "Continue" } else { "Try again" };
                            d.child(pill("setup-go", label).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                let key = this.key_field.read(cx).text().trim().to_owned();
                                this.key_entered(&key, cx);
                            })))
                        }),
                ),
        )
    }

    /// Goes on by itself once a key was copied from Spotify's page.
    pub(super) fn look_for_key(&self, cx: &mut Context<Self>) {
        if !matches!(self.setup, Some(SetupStep::NeedsKey)) {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CLIPBOARD_LAG).await;
            let _ = this.update(cx, |this, cx| this.take_copied_key(cx));
        })
        .detach();
    }

    fn take_copied_key(&mut self, cx: &mut Context<Self>) {
        // It may have gone on in the meantime.
        if !matches!(self.setup, Some(SetupStep::NeedsKey)) {
            return;
        }
        let copied = cx.read_from_clipboard().and_then(|copied| copied.text()).unwrap_or_default();
        if is_key(copied.trim()) {
            self.key_entered(copied.trim(), cx);
            self.setup = Some(SetupStep::Pairing);
            cx.notify();
        }
    }

    pub(super) fn key_entered(&mut self, key: &str, cx: &mut Context<Self>) {
        let waits_for_key = matches!(self.setup, Some(SetupStep::NeedsKey));
        if key.is_empty() && waits_for_key {
            return;
        }
        self.send(Command::SetUpSoloist { key: (!key.is_empty()).then(|| key.to_owned()) });
        // A saved key has no reason to stay on screen.
        self.key_field.update(cx, |field, cx| field.set(String::new(), cx));
    }
}

pub(super) fn quiet_pill(id: &'static str, label: &'static str) -> gpui::Stateful<Div> {
    pill(id, label).bg(theme::veil(0.12)).text_color(theme::text())
}
