use gpui::{ClickEvent, Context, Div, FontWeight, div, prelude::*, px, relative};

use super::{Fade, Shell, floating, pill, settings::{card, option_chip, row, toggle}, setup::quiet_pill};
use crate::{
    backend::{Command, UpdateState},
    theme,
    update::{CURRENT, Install, Release},
};

impl Shell {
    pub(super) fn update_news(&mut self, state: UpdateState, cx: &mut Context<Self>) {
        // A routine look must not disturb what is already on its way.
        let on_its_way = matches!(self.update, UpdateState::Fetching(..) | UpdateState::Ready);
        if on_its_way && !matches!(state, UpdateState::Fetching(..) | UpdateState::Ready | UpdateState::Failed(..)) {
            return;
        }
        match &state {
            UpdateState::Found(release) if self.update_later.as_ref() != Some(&release.version) => {
                if self.update_card.get() != Some(release) {
                    self.update_card.open(release.clone());
                }
            }
            UpdateState::Newest => self.update_card.close(),
            UpdateState::Ready => cx.quit(),
            _ => {}
        }
        self.update = state;
    }

    fn look_for_update(&mut self) {
        self.update_later = None;
        self.send(Command::LookForUpdate);
    }

    fn get_update(&mut self, install: Install, release: &Release, cx: &mut Context<Self>) {
        if install.updates_itself() {
            if self.update_card.get().is_none() {
                self.update_card.open(release.clone());
            }
            self.send(Command::InstallUpdate(release.clone()));
        } else {
            cx.open_url(&release.page());
            self.put_off(release, cx);
        }
        cx.notify();
    }

    fn put_off(&mut self, release: &Release, cx: &mut Context<Self>) {
        self.update_later = Some(release.version.clone());
        self.update_card.close();
        cx.notify();
    }

    pub(super) fn update_popup(&self, release: &Release, fade: Fade, cx: &mut Context<Self>) -> Option<Div> {
        let install = self.install?;
        let (text, busy) = match &self.update {
            UpdateState::Fetching(_, percent) => (format!("Downloading, {percent} %"), Some(*percent)),
            UpdateState::Ready => ("Starting again".to_owned(), Some(100)),
            UpdateState::Failed(_, problem) => (format!("{problem}."), None),
            _ => (install.advice().to_owned(), None),
        };
        let bar = busy.map(|percent| {
            div().h(px(4.)).rounded(px(2.)).bg(theme::veil(0.14)).child(
                div().h_full().rounded(px(2.)).bg(theme::accent()).w(relative(f32::from(percent) / 100.)),
            )
        });
        let (later, wanted, page) = (release.clone(), release.clone(), release.page());
        let buttons = div()
            .pt_1()
            .flex()
            .items_center()
            .justify_end()
            .gap_2()
            .when(install.updates_itself(), |d| {
                d.child(
                    option_chip("update-news", "What's new", false)
                        .border_color(gpui::transparent_black())
                        .on_click(move |_, _, cx| cx.open_url(&page)),
                )
                .child(div().flex_1())
            })
            .child(quiet_pill("update-later", "Later").on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| this.put_off(&later, cx)),
            ))
            .child(pill("update-now", get_label(install)).on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| this.get_update(install, &wanted, cx)),
            ));
        let popup = floating(fade)
            .w(px(360.))
            .bottom(px(112.))
            .bg(theme::sheet(0.97))
            .child(
                div().font_weight(FontWeight::SEMIBOLD).child(format!("Vitrine {} is available", release.version)),
            )
            .child(div().text_sm().text_color(theme::muted()).child(text))
            .children(bar)
            .when(busy.is_none(), |d| d.child(buttons));
        Some(fade.apply(popup))
    }

    pub(super) fn updates_card(&self, cx: &mut Context<Self>) -> Div {
        let version = format!("Vitrine {CURRENT}");
        let Some(install) = self.install else {
            return card("Updates").child(row(version, "New versions come from where you got this one.", div()));
        };
        let hint = match &self.update {
            UpdateState::Unknown => String::new(),
            UpdateState::Looking => "Looking for a new version".into(),
            UpdateState::Newest => "This is the newest version.".into(),
            UpdateState::Found(release) => format!("Vitrine {} is available.", release.version),
            UpdateState::Fetching(_, percent) => format!("Downloading, {percent} %"),
            UpdateState::Ready => "Starting again".into(),
            UpdateState::Failed(_, problem) => format!("{problem}."),
        };
        let button = match self.update.clone() {
            UpdateState::Looking | UpdateState::Fetching(..) | UpdateState::Ready => None,
            UpdateState::Found(release) | UpdateState::Failed(Some(release), _) => {
                Some(option_chip("get-update", get_label(install), true).on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.get_update(install, &release, cx)),
                ))
            }
            _ => Some(option_chip("look-for-update", "Check now", false).on_click(
                cx.listener(|this, _: &ClickEvent, _, _| this.look_for_update()),
            )),
        };
        let on = self.config.look_for_updates;
        let switch = toggle("look-for-updates", on).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.config.look_for_updates = !on;
            this.save_config();
            this.send(Command::WatchUpdates(!on));
            cx.notify();
        }));
        card("Updates")
            .child(row(version, hint, div().children(button)))
            .child(row("Look for new versions", "Asks GitHub at the start and twice a day.", switch))
    }
}

fn get_label(install: Install) -> &'static str {
    if install.updates_itself() { "Update now" } else { "Download" }
}
