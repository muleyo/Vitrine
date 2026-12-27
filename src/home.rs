use anyhow::{Context as _, Result};
use serde_json::{Value, json};

use crate::{
    backend::Source,
    library::{Library, Playlist, names, pick_image, playlist_card, time_zone},
    search::{Show, album, artist, largest, show},
};

// One stored query on Spotify's side answers for the page and for a single row.
const HOME_QUERY: &str = "b15801631eddd11480e2ffff75f2e7e68678c3f2fa4e9893829ee6b7dff1ff0b";
const LIBRARY_QUERY: &str = "83c39c86ce0bd2f045ba068154ef1bf7a75483951fa1c7f1bf28a77b9540f38c";
const PER_SHELF: usize = 10;
/// Rows come in parts of 20, no row is endless.
const MOST_PARTS: usize = 6;
const LIBRARY_LIMIT: usize = 500;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Facet {
    #[default]
    All,
    Music,
    Podcasts,
    Audiobooks,
}

impl Facet {
    pub const ALL: [Self; 4] = [Self::All, Self::Music, Self::Podcasts, Self::Audiobooks];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Music => "Music",
            Self::Podcasts => "Podcasts",
            Self::Audiobooks => "Audiobooks",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::All => "",
            Self::Music => "music-chip",
            Self::Podcasts => "podcasts-chip",
            Self::Audiobooks => "audiobooks-chip",
        }
    }
}

/// A cover that leads to a page.
#[derive(Clone, Debug)]
pub struct Card {
    pub source: Source,
    /// What a double click plays.
    pub uri: String,
    pub title: String,
    pub note: String,
    pub cover: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Shelf {
    pub title: String,
    /// Set when there is more than the page shows.
    pub section: Option<String>,
    pub cards: Vec<Card>,
}

#[derive(Clone, Debug, Default)]
pub struct Home {
    pub quick: Vec<Card>,
    pub shelves: Vec<Shelf>,
}

/// Something kept in the library.
#[derive(Clone, Debug)]
pub struct Entry {
    pub source: Source,
    pub pinned: bool,
}

impl Library {
    pub async fn home(&self, facet: Facet) -> Result<Home> {
        let mut variables = home_variables(PER_SHELF);
        variables["facet"] = facet.id().into();
        let reply = self.stored_query("home", HOME_QUERY, variables).await?;
        home_in(&reply, &self.liked_uri()).context("unexpected home answer")
    }

    /// Everything in one row of the home page.
    pub async fn section(&self, uri: &str) -> Result<Vec<Card>> {
        let mut cards = Vec::new();
        let mut offset = 0;
        for _ in 0..MOST_PARTS {
            let mut variables = home_variables(50);
            variables["uri"] = uri.into();
            variables["sectionItemsOffset"] = offset.into();
            let reply = self.stored_query("homeSection", HOME_QUERY, variables).await?;
            let items = &reply["data"]["homeSections"]["sections"][0]["sectionItems"];
            items.as_object().context("Spotify sent an unexpected answer")?;
            cards.extend(cards_in(items, &self.liked_uri()));
            match items["pagingInfo"]["nextOffset"].as_u64() {
                Some(next) if next > offset => offset = next,
                _ => break,
            }
        }
        Ok(cards)
    }

    /// The library as Spotify sorts it: pinned first, then what was played last.
    pub async fn shelved(&self) -> Result<Vec<Entry>> {
        let variables = json!({
            "filters": [],
            "order": null,
            "textFilter": "",
            "features": ["LIKED_SONGS"],
            "limit": LIBRARY_LIMIT,
            "offset": 0,
            "flatten": true,
            "expandedFolders": [],
            "folderUri": null,
            "includeFoldersWhenFlattening": false,
        });
        let reply = self.stored_query("libraryV3", LIBRARY_QUERY, variables).await?;
        let items = reply["data"]["me"]["libraryV3"]["items"].as_array();
        Ok(items.context("unexpected library answer")?.iter().filter_map(entry).collect())
    }
}

fn home_variables(limit: usize) -> Value {
    json!({
        "includeHomeChapterVideoCards": false,
        "homeEndUserIntegration": "INTEGRATION_WEB_PLAYER",
        "includeEpisodeContentRatingsV2": false,
        "timeZone": time_zone(),
        "sp_t": "",
        "sectionItemsLimit": limit,
    })
}

fn home_in(reply: &Value, liked: &str) -> Option<Home> {
    let sections = reply["data"]["home"]["sectionContainer"]["sections"]["items"].as_array()?;
    let mut home = Home::default();
    let mut single = Vec::new();
    for section in sections {
        let items = &section["sectionItems"];
        let cards = cards_in(items, liked);
        let title = section["data"]["title"]["transformedLabel"].as_str().unwrap_or_default().trim();
        match section["data"]["__typename"].as_str() {
            Some("HomeShortsSectionData") => home.quick = cards,
            // Spotify mixes in many rows of just one card, they share one here.
            Some("HomeFeedBaselineSectionData") => single.extend(cards.into_iter().map(|mut card| {
                if !title.is_empty() {
                    card.note = title.to_owned();
                }
                card
            })),
            _ if cards.is_empty() => {}
            _ => home.shelves.push(Shelf {
                title: if title.is_empty() { "For you".into() } else { title.to_owned() },
                section: items["pagingInfo"]["nextOffset"].as_u64().and(section["uri"].as_str()).map(str::to_owned),
                cards,
            }),
        }
    }
    if !single.is_empty() {
        home.shelves.push(Shelf { title: "You might like".into(), section: None, cards: single });
    }
    Some(home)
}

fn cards_in(items: &Value, liked: &str) -> Vec<Card> {
    items["items"].as_array().into_iter().flatten().filter_map(|item| card(item, liked)).collect()
}

/// `None` for what is gone or has no page here.
fn card(item: &Value, liked: &str) -> Option<Card> {
    let data = &item["content"]["data"];
    let Some(kind) = data["__typename"].as_str() else {
        // The liked songs come without any details.
        return item["uri"].as_str()?.ends_with(":collection").then(|| Card {
            source: Source::Liked,
            uri: liked.to_owned(),
            title: Source::Liked.title(),
            note: String::new(),
            cover: None,
        });
    };
    if kind == "Episode" {
        let podcast = show(&data["podcastV2"]["data"], false)?;
        return Some(Card {
            uri: data["uri"].as_str()?.to_owned(),
            title: data["name"].as_str()?.to_owned(),
            note: podcast.name.clone(),
            cover: largest(&data["coverArt"]["sources"]).or_else(|| podcast.cover.clone()),
            source: Source::Show(podcast),
        });
    }
    let source = source(kind, data)?;
    let note = match &source {
        Source::Playlist(p) => {
            Some(plain(data["description"].as_str().unwrap_or_default())).filter(|n| !n.is_empty()).unwrap_or_else(|| p.owner.clone())
        }
        Source::Album(a) => names(&a.artists),
        Source::Show(Show { by, .. }) => by.clone(),
        _ => "Artist".into(),
    };
    Some(Card { uri: source.key(), title: source.title(), cover: source.cover(300), note, source })
}

fn entry(item: &Value) -> Option<Entry> {
    let data = &item["item"]["data"];
    let source = match data["__typename"].as_str()? {
        "PseudoPlaylist" => (data["uri"] == "spotify:collection:tracks").then_some(Source::Liked)?,
        kind => source(kind, data)?,
    };
    Some(Entry { source, pinned: item["pinned"].as_bool().unwrap_or_default() })
}

fn source(kind: &str, data: &Value) -> Option<Source> {
    Some(match kind {
        "Playlist" => Source::Playlist(Playlist {
            editable: data["currentUserCapabilities"]["canEditItems"].as_bool().unwrap_or_default(),
            ..playlist_card(data)?
        }),
        "Album" => Source::Album(album(data)?),
        "Artist" => Source::Artist(artist(data)?),
        "Podcast" => Source::Show(show(data, false)?),
        "Audiobook" => Source::Show(show(data, true)?),
        _ => return None,
    })
}

impl Source {
    /// The smallest picture that is still sharp at `width`.
    pub fn cover(&self, width: i32) -> Option<String> {
        match self {
            Self::Playlist(p) => p.cover.clone(),
            Self::Album(a) => pick_image(&a.images, width).map(str::to_owned),
            Self::Artist(a) => pick_image(&a.images, width).map(str::to_owned),
            Self::Show(s) => s.cover.clone(),
            Self::Profile(p) => p.cover.clone(),
            _ => None,
        }
    }
}

/// Descriptions come with links and escaped signs.
fn plain(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => text.push(c),
            _ => {}
        }
    }
    for (escaped, sign) in [("&#x27;", "'"), ("&#39;", "'"), ("&quot;", "\""), ("&#x2F;", "/"), ("&lt;", "<"), ("&gt;", ">"), ("&amp;", "&")] {
        if text.contains(escaped) {
            text = text.replace(escaped, sign);
        }
    }
    text.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playlist(id: &str, description: &str) -> Value {
        json!({ "uri": format!("spotify:playlist:{id}"), "content": { "data": {
            "__typename": "Playlist", "uri": format!("spotify:playlist:{id}"), "name": id, "description": description,
            "images": { "items": [{ "sources": [{ "url": "https://cover" }] }] },
            "ownerV2": { "data": { "name": "Someone" } },
        } } })
    }

    fn section(kind: &str, title: &str, next: Option<u32>, items: Vec<Value>) -> Value {
        json!({ "uri": "spotify:section:x", "data": { "__typename": kind, "title": { "transformedLabel": title } },
            "sectionItems": { "items": items, "pagingInfo": { "nextOffset": next } } })
    }

    #[test]
    fn the_home_page_has_quick_tiles_rows_and_one_row_for_single_cards() {
        let gone = json!({ "uri": "spotify:playlist:x", "content": { "data": { "__typename": "NotFound" } } });
        let liked = json!({ "uri": "spotify:user:@:collection", "content": { "__typename": "UnknownType" } });
        let reply = json!({ "data": { "home": { "sectionContainer": { "sections": { "items": [
            section("HomeShortsSectionData", "", None, vec![liked, playlist("a", "")]),
            section("HomeGenericSectionData", "Mixes", Some(10), vec![playlist("b", "<a href=x>NF</a> &amp; more"), gone]),
            section("HomeGenericSectionData", "Empty", None, vec![]),
            section("HomeFeedBaselineSectionData", "More like NF", None, vec![playlist("c", "")]),
        ] } } } } });
        let home = home_in(&reply, "liked").unwrap();
        assert_eq!(home.quick.iter().map(|c| c.uri.as_str()).collect::<Vec<_>>(), ["liked", "spotify:playlist:a"]);
        let rows: Vec<_> = home.shelves.iter().map(|s| (s.title.as_str(), s.section.is_some(), s.cards[0].note.as_str())).collect();
        assert_eq!(rows, [("Mixes", true, "NF & more"), ("You might like", false, "More like NF")]);
        assert!(home_in(&json!({ "errors": [] }), "liked").is_none());
    }

    #[test]
    fn library_entries_keep_their_kind_and_pin() {
        let of = |kind: &str, uri: &str| {
            json!({ "pinned": kind == "PseudoPlaylist", "item": { "data": { "__typename": kind, "uri": uri, "name": "N",
                "profile": { "name": "N" }, "currentUserCapabilities": { "canEditItems": true } } } })
        };
        let liked = entry(&of("PseudoPlaylist", "spotify:collection:tracks")).unwrap();
        assert!(liked.pinned && matches!(liked.source, Source::Liked));
        assert!(matches!(entry(&of("Playlist", "spotify:playlist:a")).unwrap().source, Source::Playlist(p) if p.editable));
        assert!(matches!(entry(&of("Artist", "spotify:artist:a")).unwrap().source, Source::Artist(_)));
        assert!(entry(&of("NotFound", "spotify:album:a")).is_none());
    }
}
