use std::{ops::Range, rc::Rc};

use gpui::{
    ClickEvent, Context, Div, Focusable, FontWeight, IntoElement, MouseButton, Stateful, Window, div, prelude::*, px,
    uniform_list,
};

use super::{SIDEBAR, Shell, Dialog, artwork, chip, glyph, gliding, icon_button, indicator::playing_speaker, right_click, target_of};
use crate::{
    backend::Source,
    home::Entry,
    library::{Playlist, names},
    theme,
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Group {
    Playlists,
    Podcasts,
    Albums,
    Artists,
}

impl Group {
    const ALL: [Self; 4] = [Self::Playlists, Self::Podcasts, Self::Albums, Self::Artists];

    fn label(self) -> &'static str {
        match self {
            Self::Playlists => "Playlists",
            Self::Podcasts => "Podcasts",
            Self::Albums => "Albums",
            Self::Artists => "Artists",
        }
    }

    fn of(source: &Source) -> Self {
        match source {
            Source::Show(_) => Self::Podcasts,
            Source::Album(_) => Self::Albums,
            Source::Artist(_) => Self::Artists,
            _ => Self::Playlists,
        }
    }
}

/// What the sidebar shows, and how it is narrowed down.
#[derive(Default)]
pub(super) struct Library {
    pub(super) entries: Vec<Entry>,
    /// False while only the plain list of playlists is known.
    pub(super) complete: bool,
    group: Option<Group>,
    by_name: bool,
    searching: bool,
    pub(super) wanted: String,
}

impl Library {
    /// Until the real order arrives, and in case it never does.
    pub(super) fn fill(&mut self, playlists: &[Playlist]) {
        if !self.complete {
            let liked = Entry { source: Source::Liked, pinned: true };
            let playlists = playlists.iter().map(|p| Entry { source: Source::Playlist(p.clone()), pinned: false });
            self.entries = std::iter::once(liked).chain(playlists).collect();
        }
    }

    fn rows(&self) -> Vec<usize> {
        let wanted = self.wanted.trim().to_lowercase();
        let fits = |entry: &Entry| {
            self.group.is_none_or(|group| Group::of(&entry.source) == group)
                && (wanted.is_empty() || entry.source.title().to_lowercase().contains(&wanted))
        };
        let mut rows: Vec<_> = (0..self.entries.len()).filter(|ix| fits(&self.entries[*ix])).collect();
        if self.by_name {
            rows.sort_by_cached_key(|ix| (!self.entries[*ix].pinned, self.entries[*ix].source.title().to_lowercase()));
        }
        rows
    }
}

impl Shell {
    pub(super) fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let rows = Rc::new(self.library.rows());
        let list = uniform_list(
            "library",
            rows.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                // The library can shrink between two frames.
                let shown = range.filter_map(|at| Some((at, this.library.entries.get(*rows.get(at)?)?)));
                shown.map(|(at, entry)| this.library_row(at, entry, cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.sidebar_scroll)
        .size_full();
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(SIDEBAR)
            .h_full()
            .ml_3()
            .p_2()
            .gap_2()
            .rounded(px(14.))
            .bg(theme::veil(0.04))
            .child(self.library_heading(cx))
            .child(self.library_groups(cx))
            .child(self.library_tools(cx))
            .child(gliding(&self.sidebar_motion, list))
    }

    fn library_heading(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .items_center()
            .gap_2()
            .pl_2()
            .pt_1()
            .child(glyph("library", theme::muted()))
            .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Your library"))
            .child(
                div()
                    .id("new-playlist")
                    .flex()
                    .items_center()
                    .gap_1()
                    .pl_2()
                    .pr_3()
                    .py_1()
                    .rounded(px(10.))
                    .text_sm()
                    .bg(theme::veil(0.09))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::veil(0.15)))
                    .child(glyph("add", theme::text()))
                    .child("Create")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.ask(Dialog::New { first: None }, window, cx)
                    })),
            )
    }

    fn library_groups(&self, cx: &mut Context<Self>) -> Div {
        let library = &self.library;
        let filled = Group::ALL.into_iter().filter(|g| library.entries.iter().any(|e| Group::of(&e.source) == *g));
        // Wide desktop fonts may not fit all four in one row.
        div().flex().flex_none().flex_wrap().gap_2().px_1().children(filled.map(|group| {
            let active = library.group == Some(group);
            chip(("group", group as usize), group.label(), active).px_2().on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    this.library.group = (!active).then_some(group);
                    this.sidebar_motion.to_top();
                    cx.notify();
                },
            ))
        }))
    }

    fn library_tools(&self, cx: &mut Context<Self>) -> Div {
        let searching = self.library.searching;
        let order = div()
            .id("library-order")
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_2()
            .text_sm()
            .text_color(theme::muted())
            .cursor_pointer()
            .hover(|s| s.text_color(theme::text()))
            .child(if self.library.by_name { "A to Z" } else { "Recents" })
            .child(glyph("queue", theme::muted()))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.library.by_name = !this.library.by_name;
                this.sidebar_motion.to_top();
                cx.notify();
            }));
        div()
            .flex()
            .items_center()
            .h(px(32.))
            .child(icon_button("library-search", "search", searching).on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| this.search_library(window, cx),
            )))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px_1()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when(searching, |d| d.child(self.library_field.clone())),
            )
            .child(order)
    }

    fn search_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.library.searching = !self.library.searching;
        self.library.wanted.clear();
        self.library_field.update(cx, |field, cx| field.set(String::new(), cx));
        let focus = if self.library.searching { self.library_field.focus_handle(cx) } else { self.focus.clone() };
        window.focus(&focus, cx);
        cx.notify();
    }

    fn library_row(&self, at: usize, entry: &Entry, cx: &mut Context<Self>) -> Stateful<Div> {
        let source = entry.source.clone();
        let (key, title) = (source.key(), source.title());
        let kind = match &source {
            Source::Playlist(p) => format!("Playlist · {}", p.owner),
            Source::Album(a) => format!("Album · {}", names(&a.artists)),
            Source::Artist(_) => "Artist".into(),
            Source::Show(s) if s.audiobook => format!("Audiobook · {}", s.by),
            Source::Show(s) => format!("Podcast · {}", s.by),
            _ => "Playlist".into(),
        };
        let uri = if matches!(source, Source::Liked) { self.liked.clone() } else { key.clone() };
        let playing = self.is_playing_from(&source);
        div()
            .id(("entry", at))
            .w_full()
            .h(px(58.))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded(px(10.))
            .cursor_pointer()
            .when(key == self.source.key(), |d| d.bg(theme::veil(0.07)))
            .hover(|s| s.bg(theme::veil(0.09)))
            .when_some(target_of(&source), |d, target| {
                d.on_mouse_down(MouseButton::Right, right_click(target, cx))
            })
            .child(artwork(&source, source.cover(64), px(44.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().when(playing, |d| d.text_color(theme::accent())).child(title))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_sm()
                            .text_color(theme::muted())
                            .when(entry.pinned, |d| d.child(glyph("pin", theme::accent()).size(px(13.))))
                            .child(div().min_w_0().truncate().child(kind)),
                    ),
            )
            .child(playing_speaker("playing", playing && self.now.since.is_some()))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.cover_clicked(event.click_count(), source.clone(), &uri, cx);
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::Artist;

    fn library() -> Library {
        let playlist = |name: &str| Playlist { uri: name.into(), name: name.into(), ..Default::default() };
        let mut library = Library::default();
        library.fill(&[playlist("Zebra"), playlist("apple")]);
        let artist = Artist { name: "Metrik".into(), ..Default::default() };
        library.entries.push(Entry { source: Source::Artist(artist), pinned: false });
        library
    }

    #[test]
    fn sorting_by_name_keeps_pinned_entries_on_top() {
        let mut library = library();
        assert_eq!(library.rows(), [0, 1, 2, 3]);
        library.by_name = true;
        assert_eq!(library.rows(), [0, 2, 3, 1]);
    }

    #[test]
    fn group_and_search_narrow_the_library_down() {
        let mut library = library();
        library.group = Some(Group::Artists);
        assert_eq!(library.rows(), [3]);
        library.group = None;
        library.wanted = " APP ".into();
        assert_eq!(library.rows(), [2]);
    }

    #[test]
    fn the_plain_list_never_replaces_the_real_one() {
        let mut library = library();
        library.complete = true;
        library.fill(&[]);
        assert_eq!(library.entries.len(), 4);
    }
}
