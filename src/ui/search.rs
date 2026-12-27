use std::ops::Range;

use gpui::{
    AnyElement, ClickEvent, Context, Div, FontWeight, MouseButton, Pixels, Stateful, div, prelude::*, px, uniform_list,
};

use super::{
    Body, GAP, Shell, Source, Target, album_tile, centered, cover, grid, pill, right_click, scroller, section,
    tile,
};
use crate::{
    backend::Command,
    library::{Playlist, names, pick_image},
    search::{Filter, Found, Kind, PAGE, Show, Top},
    theme,
};

const SONGS_ON_ALL: usize = 5;
/// Smaller pages below the overview, so the kinds change more often.
const BELOW: usize = 20;
/// More results are fetched this long before the end comes into view.
const AHEAD: f32 = 1200.;

impl Shell {
    pub(super) fn filters(&self, cx: &mut Context<Self>) -> Div {
        let Source::Search { text, filter: chosen } = &self.source else { return div() };
        let order = std::iter::once(Filter::All).chain(self.filter_order.iter().copied());
        div().flex_none().flex().flex_wrap().gap_2().children(order.enumerate().map(|(ix, filter)| {
            let active = filter == *chosen;
            let source = Source::Search { text: text.clone(), filter };
            div()
                .id(("filter", ix))
                .px_3()
                .py_1p5()
                .rounded(px(10.))
                .text_sm()
                .cursor_pointer()
                .map(|d| {
                    if active {
                        d.bg(theme::accent().opacity(0.9)).text_color(theme::sheet(1.0))
                    } else {
                        d.bg(theme::veil(0.09)).hover(|s| s.bg(theme::veil(0.15)))
                    }
                })
                .child(filter.label())
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.show(source.clone(), cx)))
        }))
    }

    pub(super) fn found(&self, found: &Found, cx: &mut Context<Self>) -> AnyElement {
        let Source::Search { filter, .. } = self.source else { return div().into_any_element() };
        let count = match filter {
            Filter::All => usize::from(found.top.is_some()),
            Filter::Podcasts => found.shows.len() + found.episodes.len(),
            part => found.amount(part),
        };
        if count == 0 {
            return centered(if self.searching { "Loading" } else { "No matches" }).into_any_element();
        }
        match filter {
            Filter::All => self.found_everything(found, cx),
            // Only this one draws just the visible rows, it can get very long.
            Filter::Songs => uniform_list(
                "found-songs",
                found.songs.len(),
                cx.processor(|this, range: Range<usize>, _, cx| {
                    let Body::Search(found) = &this.body else { return Vec::new() };
                    let near_end = range.end + 20 >= found.songs.len();
                    let rows = this.song_rows(&found.songs, range, cx);
                    if near_end {
                        this.find_more(Kind::Songs);
                    }
                    rows
                }),
            )
            .track_scroll(&self.scroll)
            .size_full()
            .into_any_element(),
            Filter::Podcasts => scroller("found-podcasts", &self.page_motion)
                .when(!found.shows.is_empty(), |d| {
                    d.child(section("Shows")).child(grid().children(self.found_tiles(found, Filter::Podcasts, 0..usize::MAX, cx)))
                })
                .when(found.next.contains_key(&Kind::Shows), |d| {
                    d.child(div().flex_none().flex().child(pill("more-shows", "More shows").on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.find_more(Kind::Shows);
                            cx.notify();
                        }),
                    )))
                })
                .when(!found.episodes.is_empty(), |d| {
                    d.child(section("Episodes")).children(self.loose_rows(&found.episodes, None, cx))
                })
                .into_any_element(),
            // Row by row, hundreds of covers at once would stutter.
            part => uniform_list(
                "found-part",
                found.amount(part).div_ceil(self.columns),
                cx.processor(move |this, rows: Range<usize>, _, cx| {
                    let Body::Search(found) = &this.body else { return Vec::new() };
                    let columns = this.columns;
                    let near_end = (rows.end + 4) * columns >= found.amount(part);
                    let drawn = rows
                        .map(|row| {
                            let tiles = this.found_tiles(found, part, row * columns..(row + 1) * columns, cx);
                            div().flex().gap(GAP).pb(GAP).children(tiles)
                        })
                        .collect();
                    if near_end && let Some(kind) = part.endless() {
                        this.find_more(kind);
                    }
                    drawn
                }),
            )
            .track_scroll(&self.scroll)
            .size_full()
            .into_any_element(),
        }
    }

    fn found_everything(&self, found: &Found, cx: &mut Context<Self>) -> AnyElement {
        let mut overview = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_3()
            .children(found.top.as_ref().map(|top| top_card(top, cx)));
        for filter in &found.order {
            let filter = *filter;
            if found.amount(filter) == 0 {
                continue;
            }
            let heading = div()
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .child(section(filter.label()).text_lg().text_color(theme::text()).font_weight(FontWeight::SEMIBOLD))
                .child(
                    div()
                        .id(("show-all", filter as usize))
                        .px_2()
                        .text_sm()
                        .text_color(theme::muted())
                        .cursor_pointer()
                        .hover(|s| s.text_color(theme::text()))
                        .child("Show all")
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            if let Source::Search { text, .. } = &this.source {
                                this.show(Source::Search { text: text.clone(), filter }, cx);
                            }
                        })),
                );
            let first = self.found_block(found, filter, 0..self.in_overview(filter), cx);
            overview = overview.child(heading).children(first);
        }
        let mut page = scroller("found-all", &self.page_motion).child(overview);
        for (at, (filter, until)) in found.blocks.iter().enumerate() {
            // Thousands of covers would make every frame slow, out of view a block only keeps its place.
            if let Some(height) = self.height_out_of_view(at) {
                page = page.child(div().flex_none().h(height));
                continue;
            }
            let before = found.blocks[..at].iter().rev().find(|(f, _)| f == filter);
            let from = before.map_or(self.in_overview(*filter), |(_, until)| *until);
            let goes_on = at > 0 && found.blocks[at - 1].0 == *filter;
            page = page.child(div().flex_none().flex().flex_col().gap_3().when(from < *until, |d| {
                d.when(!goes_on, |d| d.child(section(format!("More {}", filter.label().to_lowercase()))))
                    .children(self.found_block(found, *filter, from..*until, cx))
            }));
        }
        self.measured.set(found.blocks.len());
        page.into_any_element()
    }

    fn height_out_of_view(&self, block: usize) -> Option<Pixels> {
        if block >= self.measured.get() {
            return None;
        }
        let handle = self.page_motion.handle();
        // The overview comes first.
        let (own, view) = (handle.bounds_for_item(block + 1)?, handle.bounds());
        let top = own.top() + handle.offset().y - view.top();
        let screen = view.size.height;
        (top + own.size.height < -screen || top > screen * 2.).then_some(own.size.height)
    }

    /// How many of each kind the overview shows.
    fn in_overview(&self, filter: Filter) -> usize {
        if filter == Filter::Songs { SONGS_ON_ALL } else { self.columns }
    }

    fn found_block(
        &self,
        found: &Found,
        filter: Filter,
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if filter == Filter::Songs {
            let rows = self.song_rows(&found.songs, range, cx).into_iter();
            return rows.map(IntoElement::into_any_element).collect();
        }
        vec![grid().children(self.found_tiles(found, filter, range, cx)).into_any_element()]
    }

    /// The tiles of one kind, numbered by their place so they stay themselves in every block.
    fn found_tiles(
        &self,
        found: &Found,
        filter: Filter,
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let width = self.tile_width;
        let range = range.start..range.end.min(found.amount(filter));
        range
            .filter_map(|ix| {
                Some(match filter {
                    Filter::Playlists => self.playlist_tile(found.playlists.get(ix)?, ix, cx),
                    Filter::Albums => album_tile(found.albums.get(ix)?, ix, width, cx),
                    Filter::Podcasts => show_tile(found.shows.get(ix)?, ix, width, cx),
                    Filter::Audiobooks => show_tile(found.audiobooks.get(ix)?, ix, width, cx),
                    Filter::Artists => {
                        let artist = found.artists.get(ix)?;
                        let (source, image) = (Source::Artist(artist.clone()), pick_image(&artist.images, 200));
                        let id = ("found-artist", ix);
                        tile(id, width, image, &artist.name, "Artist".into(), source, &artist.uri, cx)
                    }
                    Filter::Profiles => {
                        let profile = found.profiles.get(ix)?;
                        let (source, image) = (Source::Profile(profile.clone()), profile.cover.as_deref());
                        let id = ("found-profile", ix);
                        tile(id, width, image, &profile.name, "Profile".into(), source, &profile.uri, cx)
                    }
                    Filter::All | Filter::Songs => return None,
                })
            })
            .collect()
    }

    /// Asks for the next page, once per page.
    fn find_more(&mut self, kind: Kind) {
        if self.searching {
            return;
        }
        let Source::Search { text, filter } = &self.source else { return };
        let Body::Search(found) = &mut self.body else { return };
        if let Some(offset) = found.next.remove(&kind) {
            let limit = if *filter == Filter::All { BELOW } else { PAGE };
            let (key, text) = (self.source.key(), text.clone());
            self.send(Command::FindMore { key, text, kind, offset, limit });
        }
    }

    /// Called before drawing, so results keep coming while the page is scrolled.
    pub(super) fn find_more_near_end(&mut self) {
        let Source::Search { filter, .. } = self.source else { return };
        let handle = self.page_motion.handle();
        let left = f32::from(handle.max_offset().y) + f32::from(handle.offset().y);
        if left >= AHEAD {
            return;
        }
        match filter {
            // One after the other, or the blocks would arrive in any order.
            Filter::All if !self.finding => {
                let next = if let Body::Search(found) = &self.body { found.next_in_overview() } else { None };
                if let Some(kind) = next.filter(|_| !self.searching) {
                    self.finding = true;
                    self.find_more(kind);
                }
            }
            Filter::Podcasts => self.find_more(Kind::Episodes),
            // The others know their visible rows and ask by themselves.
            _ => {}
        }
    }
}

fn show_tile(show: &Show, ix: usize, width: Pixels, cx: &mut Context<Shell>) -> Stateful<Div> {
    let id = (if show.audiobook { "found-book" } else { "found-show" }, ix);
    let source = Source::Show(show.clone());
    tile(id, width, show.cover.as_deref(), &show.name, show.by.clone(), source, &show.uri, cx)
}

fn top_card(top: &Top, cx: &mut Context<Shell>) -> Stateful<Div> {
    let by = |kind: &str, by: &str| if by.is_empty() { kind.to_owned() } else { format!("{kind} · {by}") };
    let playlist = |p: &Playlist| (p.name.clone(), by("Playlist", &p.owner), p.cover.clone());
    let picture = |images: &[_]| pick_image(images, 300).map(str::to_owned);
    let (uri, (name, details, art), source, target) = match top {
        Top::Playlist(p) => {
            (&p.uri, playlist(p), Some(Source::Playlist(p.clone())), Some(Target::Playlist(p.clone())))
        }
        Top::Song(t) => {
            let shown = (t.name.clone(), by("Song", &t.byline), picture(&t.album.images));
            (&t.uri, shown, None, Some(Target::Track(t.clone())))
        }
        Top::Artist(a) => {
            let shown = (a.name.clone(), "Artist".to_owned(), picture(&a.images));
            (&a.uri, shown, Some(Source::Artist(a.clone())), Some(Target::Artist(a.clone())))
        }
        Top::Album(a) => {
            let shown = (a.name.clone(), by("Album", &names(&a.artists)), picture(&a.images));
            (&a.uri, shown, Some(Source::Album(a.clone())), Some(Target::Album(a.clone())))
        }
        Top::Show(s) => {
            let kind = if s.audiobook { "Audiobook" } else { "Podcast" };
            (&s.uri, (s.name.clone(), by(kind, &s.by), s.cover.clone()), Some(Source::Show(s.clone())), None)
        }
        Top::Profile(p) => {
            let shown = (p.name.clone(), "Profile".to_owned(), p.cover.clone());
            (&p.uri, shown, Some(Source::Profile(p.clone())), None)
        }
    };
    let playable = !matches!(top, Top::Profile(_));
    let (played, clicked) = (uri.clone(), uri.clone());
    div()
        .id("top-result")
        .flex_none()
        .p_4()
        .flex()
        .items_center()
        .gap_4()
        .rounded(px(14.))
        .bg(theme::veil(0.06))
        .hover(|s| s.bg(theme::veil(0.1)))
        .cursor_pointer()
        .when_some(target, |d, target| d.on_mouse_down(MouseButton::Right, right_click(target, cx)))
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| match &source {
            Some(source) if playable => {
                this.cover_clicked(event.click_count(), source.clone(), &clicked, cx)
            }
            Some(source) => this.open(source.clone(), cx),
            None if event.click_count() >= 2 => this.play_uri(&clicked),
            None => {}
        }))
        .child(cover(art, px(84.), px(10.)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().truncate().text_2xl().font_weight(FontWeight::BOLD).child(name))
                .child(div().truncate().text_color(theme::muted()).child(details)),
        )
        .when(playable, |d| {
            d.child(pill("play-top", "Play").on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.play_uri(&played);
            })))
        })
}
