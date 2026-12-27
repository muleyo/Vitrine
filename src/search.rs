use std::collections::{HashMap, HashSet};

use anyhow::{Context as _, Result};
use serde_json::{Value, json};

use crate::library::{Album, Artist, Image, Library, Playlist, Track, playlist_card};

/// Results per request, Spotify allows no more than this for songs.
pub const PAGE: usize = 50;
const EACH_ON_ALL: usize = 10;
const SHOWS_FIRST: usize = 10;
const EVERYTHING: (&str, &str) =
    ("searchDesktop", "dd4baf2c2759133c5422531bda654eadd8363589991778e0496abb8b9d9a40bc");

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Filter {
    #[default]
    All,
    Playlists,
    Songs,
    Artists,
    Albums,
    Podcasts,
    Profiles,
    Audiobooks,
}

impl Filter {
    /// Everything but `All`, in the order used until Spotify suggests one.
    pub const PARTS: [Self; 7] = [
        Self::Playlists,
        Self::Songs,
        Self::Artists,
        Self::Albums,
        Self::Podcasts,
        Self::Profiles,
        Self::Audiobooks,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Playlists => "Playlists",
            Self::Songs => "Songs",
            Self::Artists => "Artists",
            Self::Albums => "Albums",
            Self::Podcasts => "Podcasts & shows",
            Self::Profiles => "Profiles",
            Self::Audiobooks => "Audiobooks",
        }
    }

    /// What goes on loading while its page is scrolled.
    pub fn endless(self) -> Option<Kind> {
        Some(match self {
            Self::All => return None,
            Self::Playlists => Kind::Playlists,
            Self::Songs => Kind::Songs,
            Self::Artists => Kind::Artists,
            Self::Albums => Kind::Albums,
            Self::Podcasts => Kind::Episodes,
            Self::Profiles => Kind::Profiles,
            Self::Audiobooks => Kind::Audiobooks,
        })
    }

    /// What stands for this filter in the overview.
    pub fn in_overview(self) -> Option<Kind> {
        if self == Self::Podcasts { Some(Kind::Shows) } else { self.endless() }
    }

    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "PLAYLISTS" => Self::Playlists,
            "TRACKS" => Self::Songs,
            "ARTISTS" => Self::Artists,
            "ALBUMS" => Self::Albums,
            "PODCASTS" | "SHOWS" | "EPISODES" => Self::Podcasts,
            "USERS" => Self::Profiles,
            "AUDIOBOOKS" => Self::Audiobooks,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Playlists,
    Songs,
    Artists,
    Albums,
    Shows,
    Episodes,
    Profiles,
    Audiobooks,
}

impl Kind {
    const ALL: [Self; 8] = [
        Self::Playlists,
        Self::Songs,
        Self::Artists,
        Self::Albums,
        Self::Shows,
        Self::Episodes,
        Self::Profiles,
        Self::Audiobooks,
    ];

    /// Name and hash of the stored query.
    fn query(self) -> (&'static str, &'static str) {
        match self {
            Self::Playlists => {
                ("searchPlaylists", "d520014e748f9ea44f7707d8df1819867ac1205e8b7f3e28f22fe5fc858921b1")
            }
            Self::Songs => ("searchTracks", "b02683192a98dde7966b5e6655a79eeb62713eab703eda9902c932818dd52751"),
            Self::Artists => ("searchArtists", "7bf95d754fdbe32c8b161fbbe54d1ae50974900df4dce4c8f1afcbcad153224d"),
            Self::Albums => ("searchAlbums", "202cb3305e31e5a0767ba7925f28bd728cf8f8b0217e6da43909056071cd70e9"),
            Self::Shows => ("searchPodcasts", "0195d9f61b43606d490bca64c3456e3593528cea6cc05c7e822c7c42beed0f4e"),
            Self::Episodes => {
                ("searchFullEpisodes", "397a4e93a21d140d088cfd26641133c5146a2f5f08e420654868153e720f5571")
            }
            Self::Profiles => ("searchUsers", "8f358dd82e62f61dd4ceaa9f8cd0889e644c9b707f1b724fbfb356a757cb7e5a"),
            Self::Audiobooks => {
                ("searchAudiobooks", "746e53ae535715e82f62e7c9d45a40b7eba3f42e458d9b50b839c5b177e079af")
            }
        }
    }

    fn part(self) -> &'static str {
        match self {
            Self::Playlists => "playlists",
            Self::Songs => "tracksV2",
            Self::Artists => "artists",
            Self::Albums => "albumsV2",
            Self::Shows => "podcasts",
            Self::Episodes => "episodes",
            Self::Profiles => "users",
            Self::Audiobooks => "audiobooks",
        }
    }
}

/// A podcast or an audiobook.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Show {
    pub uri: String,
    pub name: String,
    pub by: String,
    pub cover: Option<String>,
    pub audiobook: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub uri: String,
    pub name: String,
    pub cover: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Top {
    Song(Track),
    Playlist(Playlist),
    Artist(Artist),
    Album(Album),
    Show(Show),
    Profile(Profile),
}

#[derive(Clone, Debug, Default)]
pub struct Found {
    pub top: Option<Top>,
    pub playlists: Vec<Playlist>,
    pub songs: Vec<Track>,
    pub artists: Vec<Artist>,
    pub albums: Vec<Album>,
    pub shows: Vec<Show>,
    pub episodes: Vec<Track>,
    pub profiles: Vec<Profile>,
    pub audiobooks: Vec<Show>,
    /// The filters, best match first. Empty when only one was searched.
    pub order: Vec<Filter>,
    /// Where the next page starts, missing at the end of the results.
    pub next: HashMap<Kind, usize>,
    /// What came in below the overview: the kind and how many of it there were then.
    pub blocks: Vec<(Filter, usize)>,
}

impl Found {
    pub fn amount(&self, filter: Filter) -> usize {
        match filter {
            Filter::All => 0,
            Filter::Playlists => self.playlists.len(),
            Filter::Songs => self.songs.len(),
            Filter::Artists => self.artists.len(),
            Filter::Albums => self.albums.len(),
            Filter::Podcasts => self.shows.len(),
            Filter::Profiles => self.profiles.len(),
            Filter::Audiobooks => self.audiobooks.len(),
        }
    }

    /// The kinds take turns, so none has to wait for the end of another.
    pub fn next_in_overview(&self) -> Option<Kind> {
        let last = self.blocks.last().and_then(|(last, _)| self.order.iter().position(|f| f == last));
        let start = last.map_or(0, |at| at + 1);
        let turns = self.order.iter().cycle().skip(start).take(self.order.len());
        turns.filter_map(|f| f.in_overview()).find(|kind| self.next.contains_key(kind))
    }

    /// Adds a page to the end of the overview.
    pub fn append_below(&mut self, kind: Kind, more: Self) {
        self.append(more);
        let Some(filter) = self.order.iter().copied().find(|f| f.in_overview() == Some(kind)) else { return };
        // Kept even when nothing new came, or the same kind would be asked again.
        self.blocks.push((filter, self.amount(filter)));
    }

    /// Pages can overlap, so what is already there is left out.
    pub fn append(&mut self, more: Self) {
        extend(&mut self.playlists, more.playlists, |p| &p.uri);
        extend(&mut self.songs, more.songs, |t| &t.uri);
        extend(&mut self.artists, more.artists, |a| &a.uri);
        extend(&mut self.albums, more.albums, |a| &a.uri);
        extend(&mut self.shows, more.shows, |s| &s.uri);
        extend(&mut self.episodes, more.episodes, |t| &t.uri);
        extend(&mut self.profiles, more.profiles, |p| &p.uri);
        extend(&mut self.audiobooks, more.audiobooks, |s| &s.uri);
        self.next.extend(more.next);
    }

    /// Reads one part of an answer, songs and episodes are only named in it.
    fn read(&mut self, kind: Kind, part: &Value, named: &mut Named) {
        if let Some(next) = part["pagingInfo"]["nextOffset"].as_u64() {
            self.next.insert(kind, next as usize);
        }
        let data = cards(part);
        match kind {
            Kind::Playlists => self.playlists.extend(data.filter_map(playlist_card)),
            Kind::Songs => named.songs.extend(data.filter_map(uri_of)),
            Kind::Artists => self.artists.extend(data.filter_map(artist)),
            Kind::Albums => self.albums.extend(data.filter_map(album)),
            Kind::Shows => self.shows.extend(data.filter_map(|d| show(d, false))),
            Kind::Episodes => named.episodes.extend(data.filter_map(uri_of)),
            Kind::Profiles => self.profiles.extend(data.filter_map(profile)),
            Kind::Audiobooks => self.audiobooks.extend(data.filter_map(|d| show(d, true))),
        }
    }
}

#[derive(Default)]
struct Named {
    songs: Vec<String>,
    episodes: Vec<String>,
}

impl Library {
    pub async fn find(&self, text: &str, filter: Filter) -> Result<Found> {
        match filter.endless() {
            None => self.find_everything(text).await,
            Some(Kind::Episodes) => {
                let shows = self.find_page(text, Kind::Shows, 0, SHOWS_FIRST);
                let episodes = self.find_page(text, Kind::Episodes, 0, PAGE);
                let (mut found, episodes) = futures::try_join!(shows, episodes)?;
                found.append(episodes);
                Ok(found)
            }
            Some(kind) => self.find_page(text, kind, 0, PAGE).await,
        }
    }

    pub async fn find_more(&self, text: &str, kind: Kind, offset: usize, limit: usize) -> Result<Found> {
        self.find_page(text, kind, offset, limit).await
    }

    async fn find_page(&self, text: &str, kind: Kind, offset: usize, limit: usize) -> Result<Found> {
        let (name, hash) = kind.query();
        let reply = self.stored_query(name, hash, variables(text, offset, limit)).await?;
        let part = &reply["data"]["searchV2"][kind.part()];
        part.as_object().context("Spotify sent an unexpected search answer")?;
        let (mut found, mut named) = (Found::default(), Named::default());
        found.read(kind, part, &mut named);
        self.name(&mut found, named).await?;
        Ok(found)
    }

    async fn find_everything(&self, text: &str) -> Result<Found> {
        let (name, hash) = EVERYTHING;
        let reply = self.stored_query(name, hash, variables(text, 0, EACH_ON_ALL)).await?;
        let parts = &reply["data"]["searchV2"];
        parts.as_object().context("Spotify sent an unexpected search answer")?;
        let (mut found, mut named) = (Found::default(), Named::default());
        for kind in Kind::ALL {
            found.read(kind, &parts[kind.part()], &mut named);
        }
        found.order = order(&parts["chipOrder"]);
        // The overview is only a taste, below it every kind goes on from its start.
        found.next = found.order.iter().filter_map(|f| Some((f.in_overview()?, 0))).collect();
        if let Some(best) = cards(&parts["topResultsV2"]).next() {
            found.top = match best["__typename"].as_str() {
                Some("Track" | "Episode") => {
                    let uri: Vec<_> = uri_of(best).into_iter().collect();
                    self.tracks(&uri).await?.pop().map(Top::Song)
                }
                Some("Playlist") => playlist_card(best).map(Top::Playlist),
                Some("Artist") => artist(best).map(Top::Artist),
                Some("Album") => album(best).map(Top::Album),
                Some("Podcast") => show(best, false).map(Top::Show),
                Some("Audiobook") => show(best, true).map(Top::Show),
                Some("User") => profile(best).map(Top::Profile),
                _ => None,
            };
        }
        self.name(&mut found, named).await?;
        Ok(found)
    }

    async fn name(&self, found: &mut Found, named: Named) -> Result<()> {
        let (songs, episodes) = futures::try_join!(self.tracks(&named.songs), self.tracks(&named.episodes))?;
        found.songs.extend(songs);
        found.episodes.extend(episodes);
        Ok(())
    }
}

fn variables(text: &str, offset: usize, limit: usize) -> Value {
    json!({
        "searchTerm": text,
        "offset": offset,
        "limit": limit,
        "numberOfTopResults": 5,
        "includeAudiobooks": true,
        "includeArtistHasConcertsField": false,
        "includePreReleases": false,
        "includeAuthors": false,
        "includeEpisodeContentRatingsV2": false,
        "includeLocalConcertsField": false,
    })
}

fn extend<T>(list: &mut Vec<T>, more: Vec<T>, uri: impl Fn(&T) -> &String) {
    if more.is_empty() {
        return;
    }
    let mut seen: HashSet<String> = list.iter().map(|x| uri(x).clone()).collect();
    list.extend(more.into_iter().filter(|x| seen.insert(uri(x).clone())));
}

/// Songs and top results are wrapped once more than the rest.
fn cards(part: &Value) -> impl Iterator<Item = &Value> {
    let items = part["items"].as_array().or(part["itemsV2"].as_array());
    items.into_iter().flatten().map(|entry| {
        let entry = if entry["item"].is_object() { &entry["item"] } else { entry };
        &entry["data"]
    })
}

fn order(chips: &Value) -> Vec<Filter> {
    let named = chips["items"].as_array().into_iter().flatten();
    let named = named.filter_map(|chip| Filter::from_name(chip["typeName"].as_str()?));
    let mut order = Vec::with_capacity(Filter::PARTS.len());
    for filter in named.chain(Filter::PARTS) {
        if !order.contains(&filter) {
            order.push(filter);
        }
    }
    order
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn uri_of(data: &Value) -> Option<String> {
    text(&data["uri"])
}

fn images(sources: &Value) -> Vec<Image> {
    let sources = sources.as_array().into_iter().flatten();
    sources
        .filter_map(|s| Some(Image { url: text(&s["url"])?, width: s["width"].as_i64().unwrap_or(300) as i32 }))
        .collect()
}

pub fn largest(sources: &Value) -> Option<String> {
    images(sources).into_iter().max_by_key(|i| i.width).map(|i| i.url)
}

pub fn artist(data: &Value) -> Option<Artist> {
    Some(Artist {
        uri: uri_of(data)?,
        name: text(&data["profile"]["name"])?,
        images: images(&data["visuals"]["avatarImage"]["sources"]),
    })
}

pub fn album(data: &Value) -> Option<Album> {
    let artists = data["artists"]["items"].as_array().into_iter().flatten();
    Some(Album {
        uri: uri_of(data)?,
        name: text(&data["name"])?,
        artists: artists.filter_map(artist).collect(),
        images: images(&data["coverArt"]["sources"]),
        year: data["date"]["year"].as_i64().map(|y| y as i32).or_else(|| {
            // The library names the whole day.
            data["date"]["isoString"].as_str()?.get(..4)?.parse().ok()
        }),
    })
}

pub fn show(data: &Value, audiobook: bool) -> Option<Show> {
    let by = if audiobook { &data["authorsV2"][0]["name"] } else { &data["publisher"]["name"] };
    Some(Show {
        uri: uri_of(data)?,
        name: text(&data["name"])?,
        by: text(by).unwrap_or_default(),
        cover: largest(&data["coverArt"]["sources"]),
        audiobook,
    })
}

fn profile(data: &Value) -> Option<Profile> {
    Some(Profile {
        uri: uri_of(data)?,
        name: text(&data["displayName"]).or_else(|| text(&data["username"]))?,
        cover: largest(&data["avatar"]["sources"]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playlist(id: &str) -> Value {
        json!({ "data": { "uri": format!("spotify:playlist:{id}"), "name": id } })
    }

    #[test]
    fn pages_join_without_doubles_and_know_when_to_stop() {
        let mut named = Named::default();
        let (mut first, mut second) = (Found::default(), Found::default());
        let page = json!({ "items": [playlist("a"), playlist("b")], "pagingInfo": { "nextOffset": 50 } });
        first.read(Kind::Playlists, &page, &mut named);
        assert_eq!(first.next.remove(&Kind::Playlists), Some(50));
        let page = json!({ "items": [playlist("b"), playlist("c")], "pagingInfo": { "nextOffset": null } });
        second.read(Kind::Playlists, &page, &mut named);
        first.append(second);
        let names: Vec<_> = first.playlists.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "c"]);
        assert!(first.next.is_empty());
    }

    #[test]
    fn below_the_overview_every_kind_gets_its_turn_until_the_end() {
        let page = |ids: &[&str], next: Option<usize>| {
            let playlists = ids.iter().map(|id| Playlist { uri: (*id).into(), ..Default::default() }).collect();
            Found { playlists, next: next.map(|n| (Kind::Playlists, n)).into_iter().collect(), ..Default::default() }
        };
        let mut found = Found {
            order: vec![Filter::Playlists, Filter::Songs],
            next: [(Kind::Playlists, 0), (Kind::Songs, 0)].into(),
            ..page(&["a"], None)
        };
        found.next = [(Kind::Playlists, 0), (Kind::Songs, 0)].into();
        assert_eq!(found.next_in_overview(), Some(Kind::Playlists));
        found.next.remove(&Kind::Playlists);
        found.append_below(Kind::Playlists, page(&["a", "b"], Some(20)));
        assert_eq!((found.blocks.last(), found.next_in_overview()), (Some(&(Filter::Playlists, 2)), Some(Kind::Songs)));
        found.next.remove(&Kind::Songs);
        found.append_below(Kind::Songs, Found::default());
        assert_eq!(found.next_in_overview(), Some(Kind::Playlists));
        found.next.remove(&Kind::Playlists);
        found.append_below(Kind::Playlists, page(&["c"], None));
        assert_eq!(found.next_in_overview(), None);
    }

    #[test]
    fn songs_are_found_inside_their_extra_wrapper() {
        let (mut found, mut named) = (Found::default(), Named::default());
        let part = json!({ "items": [{ "item": { "data": { "uri": "spotify:track:x" } } }] });
        found.read(Kind::Songs, &part, &mut named);
        assert_eq!(named.songs, ["spotify:track:x"]);
    }

    #[test]
    fn suggested_order_comes_first_and_no_filter_is_lost() {
        let chips = json!({ "items": [
            { "typeName": "TOP_RESULTS" }, { "typeName": "ALBUMS" }, { "typeName": "PODCASTS" },
            { "typeName": "EPISODES" },
        ] });
        let order = order(&chips);
        assert_eq!(order[..2], [Filter::Albums, Filter::Podcasts]);
        assert_eq!(order.len(), Filter::PARTS.len());
    }
}
