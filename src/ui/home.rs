use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, MouseButton, Pixels, Stateful, div, prelude::*, px,
};

use super::{GAP, Shell, artwork, chip, grid, icon_button, indicator::playing_bars, right_click, scroller, section, target_of, tile};
use crate::{
    backend::Source,
    home::{Card, Facet, Home, Shelf},
    smooth::Smooth,
    theme,
};

const QUICK_ROWS: usize = 2;
const QUICK_WIDTH: Pixels = px(190.);
const QUICK_GAP: Pixels = px(8.);
/// So much of the next cover peeks out at the end of a row.
const PEEK: Pixels = px(56.);

impl Shell {
    pub(super) fn facets(&self, chosen: Facet, cx: &mut Context<Self>) -> Div {
        div().flex_none().flex().gap_2().children(Facet::ALL.into_iter().map(|facet| {
            chip(("facet", facet as usize), facet.label(), facet == chosen)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.show_facet(facet, cx)))
        }))
    }

    fn show_facet(&mut self, facet: Facet, cx: &mut Context<Self>) {
        let source = Source::Home(facet);
        if source.key() != self.source.key() {
            self.show(source, cx);
        }
    }

    pub(super) fn home_page(&self, home: &Home, cx: &mut Context<Self>) -> AnyElement {
        let mut page = scroller("home", &self.page_motion).gap_6().child(self.quick_tiles(&home.quick, cx));
        // A single row would leave the page empty, podcasts often come like that.
        if let [only] = home.shelves.as_slice() {
            let tiles = only.cards.iter().enumerate().map(|(ix, card)| card_tile(card, ix, self.tile_width, cx));
            return page.child(shelf_title(&only.title).pl_2()).child(grid().children(tiles)).into_any_element();
        }
        for (row, shelf) in home.shelves.iter().enumerate() {
            // Hundreds of covers would make every frame slow, out of view a row only keeps its place.
            page = match self.height_out_of_view(row) {
                Some(height) => page.child(div().flex_none().h(height)),
                None => page.child(self.shelf(row, shelf, cx)),
            };
        }
        self.measured.set(home.shelves.len());
        page.when(home.shelves.is_empty() && !self.playlists.is_empty(), |d| {
            d.child(section("Your playlists")).child(self.playlist_grid(&self.playlists, cx))
        })
        .into_any_element()
    }

    fn quick_tiles(&self, cards: &[Card], cx: &mut Context<Self>) -> Div {
        let gap = QUICK_GAP;
        let (across, width) = quick_columns(self.page_width);
        let cards = cards.iter().take(across * QUICK_ROWS).enumerate();
        // Without tiles the gap below them has to go as well.
        let tiles = div().flex_none().flex().flex_wrap().gap(gap).when(cards.len() == 0, |d| d.mb(px(-24.)));
        tiles.children(cards.map(|(ix, card)| {
            let (source, uri) = (card.source.clone(), card.uri.clone());
            let playing = self.is_playing_from(&card.source) && self.now.since.is_some();
            div()
                .id(("quick", ix))
                .w(width)
                .h(px(52.))
                .pr_3()
                .flex()
                .items_center()
                .gap_2()
                .rounded(px(10.))
                .bg(theme::veil(0.07))
                .cursor_pointer()
                .hover(|s| s.bg(theme::veil(0.13)))
                .when_some(target_of(&source), |d, target| {
                    d.on_mouse_down(MouseButton::Right, right_click(target, cx))
                })
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    this.cover_clicked(event.click_count(), source.clone(), &uri, cx)
                }))
                .child(artwork(&card.source, card.cover.clone(), px(52.)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .line_height(px(17.))
                        .line_clamp(2)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(card.title.clone()),
                )
                .child(playing_bars("playing", playing))
        }))
    }

    fn shelf(&self, row: usize, shelf: &Shelf, cx: &mut Context<Self>) -> Div {
        let width = self.tile_width - PEEK / self.columns as f32;
        let motion = self.sideways(&shelf.title);
        // Tiles are told apart by number, so every row gets its own range.
        let first = (row + 1) * 1000;
        let tiles = shelf.cards.iter().enumerate().map(|(ix, card)| card_tile(card, first + ix, width, cx));
        let tiles = div()
            .id(("shelf", row))
            .flex()
            .gap(GAP)
            .overflow_x_scroll()
            // Scrolling the page with a touchpad must not move the row.
            .restrict_scroll_to_axis()
            .track_scroll(motion.handle())
            .children(tiles.map(|tile| tile.flex_none()));
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .child(self.shelf_heading(row, shelf, &motion, cx))
            .child(div().relative().child(tiles).child(motion.catcher()))
    }

    fn shelf_heading(&self, row: usize, shelf: &Shelf, motion: &Smooth, cx: &mut Context<Self>) -> Div {
        let (offset, end) = (motion.handle().offset().x, motion.handle().max_offset().x);
        let step = self.page_width - PEEK;
        let arrow = |id: &'static str, icon: &'static str, by: Pixels, usable: bool, cx: &mut Context<Self>| {
            let motion = motion.clone();
            icon_button((id, row), icon, false)
                .when(!usable, |d| d.opacity(0.35))
                .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                    let view = cx.entity_id();
                    motion.push(by.into(), view, window, cx);
                }))
        };
        let all = shelf.section.clone().map(|uri| {
            let source = Source::Section { uri, title: shelf.title.clone() };
            show_all(row).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.open(source.clone(), cx)))
        });
        div()
            .flex()
            .items_center()
            .pl_2()
            .child(shelf_title(&shelf.title).flex_1().min_w_0())
            .when(end > px(1.), |d| {
                d.child(arrow("shelf-back", "back", step, offset < px(0.), cx))
                    .child(arrow("shelf-on", "forward", -step, offset > -end, cx))
            })
            .children(all)
    }

    /// Every row remembers how far it was moved.
    fn sideways(&self, title: &str) -> Smooth {
        let key = format!("{}/{title}", self.source.key());
        self.shelf_motions.borrow_mut().entry(key).or_insert_with(Smooth::sideways).clone()
    }

    pub(super) fn cards_page(&self, cards: &[Card], cx: &mut Context<Self>) -> AnyElement {
        let tiles = cards.iter().enumerate().map(|(ix, card)| card_tile(card, ix, self.tile_width, cx));
        scroller("cards", &self.page_motion).child(grid().children(tiles)).into_any_element()
    }
}

fn quick_columns(page: Pixels) -> (usize, Pixels) {
    let across = ((page / QUICK_WIDTH) as usize).clamp(2, 4);
    // Whole pixels, a fraction too much would push the last tile to the next line.
    (across, ((page - QUICK_GAP * (across - 1) as f32) / across as f32).floor())
}

fn shelf_title(title: &str) -> Div {
    div().flex_none().truncate().text_xl().font_weight(FontWeight::BOLD).child(title.to_owned())
}

pub(super) fn show_all(ix: usize) -> Stateful<Div> {
    div()
        .id(("show-all", ix))
        .flex_none()
        .px_2()
        .text_sm()
        .text_color(theme::muted())
        .cursor_pointer()
        .hover(|s| s.text_color(theme::text()))
        .child("Show all")
}

fn card_tile(card: &Card, ix: usize, width: Pixels, cx: &mut Context<Shell>) -> Stateful<Div> {
    let source = card.source.clone();
    tile(("card", ix), width, card.cover.as_deref(), &card.title, card.note.clone(), source, &card.uri, cx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_tiles_never_need_more_room_than_there_is() {
        for page in (500..2400).map(|w| px(w as f32)) {
            let (across, width) = quick_columns(page);
            let used = width * across as f32 + QUICK_GAP * (across - 1) as f32;
            assert!(used <= page && page - used < px(across as f32));
        }
    }
}
