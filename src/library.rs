use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, PoisonError},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result, anyhow, bail};
use futures::{StreamExt, stream};
use http::{HeaderMap, HeaderValue, Method, header::{ACCEPT, CONTENT_TYPE}};
use librespot_core::{SpotifyId, session::Session};
use librespot_protocol::{
    extended_metadata::{BatchedEntityRequest, EntityRequest, ExtensionQuery},
    extension_kind::ExtensionKind,
    metadata as proto,
    playlist4_external::{self as lists, Add, CreateListReply, Delta, Item, ListAttributes, ListAttributesPartialState,
        ListChanges, ListUpdateRequest, Op, Rem, SelectedListContent, UpdateListAttributes,
    },
};
use protobuf::{EnumOrUnknown, Message as _, MessageField};
use serde_json::{Value, json};

use crate::{backend::Source, search::Show};

pub const PAGE: usize = 100;
const LIST_PAGE: usize = 500;
/// Lookups at the same time, more would only invite a rate limit.
const PARALLEL: usize = 6;

/// Made for you and Your top mixes.
const SHELVES: [&str; 2] =
    ["spotify:section:0JQ5DAUnp4wcj0bCb3wh3S", "spotify:section:0JQ5DAnM3wGh0gz1MXnu89"];
const SHELF_LIMIT: usize = 50;
// Names a stored query on Spotify's side.
const SHELF_QUERY: &str = "eb3fba2d388cf4fc4d696b1757a58584e9538a3b515ea742e9cc9465807340be";
const COLLECTION_TYPE: HeaderValue =
    HeaderValue::from_static("application/vnd.collection-v2.spotify.proto");

#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub url: String,
    pub width: i32,
}

#[derive(Clone, Debug, Default)]
pub struct Artist {
    pub uri: String,
    pub name: String,
    pub images: Vec<Image>,
}

#[derive(Clone, Debug, Default)]
pub struct Album {
    pub uri: String,
    pub name: String,
    pub artists: Vec<Artist>,
    pub images: Vec<Image>,
    pub year: Option<i32>,
}

/// A song or a podcast episode, lists can hold both.
#[derive(Clone, Debug, Default)]
pub struct Track {
    pub uri: String,
    pub name: String,
    pub byline: String,
    pub artists: Vec<Artist>,
    pub album: Album,
    pub duration_ms: u32,
    pub explicit: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Playlist {
    pub uri: String,
    pub name: String,
    pub owner: String,
    pub cover: Option<String>,
    pub editable: bool,
}

#[derive(Clone, Debug, Default)]
pub struct ArtistPage {
    pub popular: Vec<Track>,
    pub albums: Vec<Album>,
}

/// A row of playlists Spotify puts together for this account.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shelf {
    pub title: String,
    pub playlists: Vec<Playlist>,
}

/// Everything saved, newest first.
#[derive(Clone, Debug, Default)]
pub struct Saved {
    pub tracks: Vec<String>,
    pub albums: Vec<String>,
}

// librespot does not generate these collection/v2 messages.
mod collection {
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct PageRequest {
        #[prost(string, tag = "1")]
        pub username: String,
        #[prost(string, tag = "2")]
        pub set: String,
        #[prost(string, tag = "3")]
        pub pagination_token: String,
        #[prost(int32, tag = "4")]
        pub limit: i32,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Entry {
        #[prost(string, tag = "1")]
        pub uri: String,
        #[prost(int64, tag = "2")]
        pub added_at: i64,
        #[prost(bool, tag = "3")]
        pub is_removed: bool,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct PageResponse {
        #[prost(message, repeated, tag = "1")]
        pub items: Vec<Entry>,
        #[prost(string, tag = "2")]
        pub next_page_token: String,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct WriteRequest {
        #[prost(string, tag = "1")]
        pub username: String,
        #[prost(string, tag = "2")]
        pub set: String,
        #[prost(message, repeated, tag = "3")]
        pub items: Vec<Entry>,
    }
}

/// Song and artist details do not change while the app runs.
#[derive(Default)]
struct Known {
    tracks: HashMap<String, Track>,
}

#[derive(Clone)]
pub struct Library {
    session: Session,
    /// Kept open, a new connection for every search would cost time.
    http: reqwest::Client,
    known: Arc<Mutex<Known>>,
}

impl Library {
    pub fn new(session: Session) -> Self {
        Self { session, http: reqwest::Client::new(), known: Arc::default() }
    }

    fn known(&self) -> std::sync::MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn username(&self) -> String {
        self.session.username()
    }

    pub fn liked_uri(&self) -> String {
        format!("spotify:user:{}:collection", self.session.username())
    }

    pub async fn playlists(&self) -> Result<Vec<Playlist>> {
        let mut found = Vec::new();
        let mut from = 0;
        loop {
            let bytes = self.session.spclient().get_rootlist(from, Some(LIST_PAGE)).await?;
            let list = SelectedListContent::parse_from_bytes(&bytes)?;
            let count = list.contents.items.len();
            found.extend(playlists_in(&list, &self.session.username()));
            from += count;
            if count == 0 || !list.contents.truncated() {
                return Ok(found);
            }
        }
    }

    /// The personal rows of the home page. One that fails is left out.
    pub async fn shelves(&self) -> Vec<Shelf> {
        let found = futures::future::join_all(SHELVES.map(|section| self.shelf(section))).await;
        let shelves = found.into_iter().filter_map(|shelf| {
            shelf.inspect_err(|e| log::warn!("home shelf: {e:#}")).ok()
        });
        shelves.filter(|shelf| !shelf.playlists.is_empty()).collect()
    }

    async fn shelf(&self, section: &str) -> Result<Shelf> {
        let variables = json!({
            "uri": section,
            "country": self.session.country(),
            "timeZone": time_zone(),
            "sp_t": "",
            "sectionItemsLimit": SHELF_LIMIT,
            "sectionItemsOffset": 0,
        });
        let reply = self.stored_query("homeSection", SHELF_QUERY, variables).await?;
        shelf_in(&reply).context("unexpected answer")
    }

    /// Runs a query Spotify keeps on its side, named by its hash.
    pub async fn stored_query(&self, name: &str, hash: &str, variables: Value) -> Result<Value> {
        let body = json!({
            "operationName": name,
            "variables": variables,
            "extensions": { "persistedQuery": { "version": 1, "sha256Hash": hash } },
        });
        let response = self
            .http
            .post("https://api-partner.spotify.com/pathfinder/v2/query")
            .timeout(std::time::Duration::from_secs(15))
            .bearer_auth(self.session.login5().auth_token().await?.access_token)
            .header("client-token", self.session.spclient().client_token().await?)
            .header("content-type", "application/json")
            .body(body.to_string())
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        if !response.status().is_success() {
            bail!("Spotify answered {}", response.status());
        }
        Ok(serde_json::from_slice(&response.bytes().await?)?)
    }

    /// Adds what the playlist list leaves out: owner names and missing covers.
    pub async fn complete_playlists(&self, mut playlists: Vec<Playlist>) -> Vec<Playlist> {
        let owners: HashSet<_> = playlists.iter().map(|p| p.owner.clone()).collect();
        let names: HashMap<_, _> = stream::iter(owners)
            .map(|owner| async move { (owner.clone(), self.display_name(&owner).await) })
            .buffer_unordered(PARALLEL)
            .collect()
            .await;
        let bare: Vec<_> =
            playlists.iter().filter(|p| p.cover.is_none()).map(|p| p.uri.clone()).collect();
        let covers: HashMap<_, _> = stream::iter(bare)
            .map(|uri| async move { (uri.clone(), self.first_cover(&uri).await) })
            .buffer_unordered(PARALLEL)
            .collect()
            .await;
        for playlist in &mut playlists {
            if let Some(Ok(name)) = names.get(&playlist.owner) {
                playlist.owner = name.clone();
            }
            if let Some(Ok(cover)) = covers.get(&playlist.uri) {
                playlist.cover = cover.clone();
            }
        }
        playlists
    }

    async fn display_name(&self, user: &str) -> Result<String> {
        let bytes = self.session.spclient().get_user_profile(user, Some(0), Some(0)).await?;
        profile_name(&bytes).with_context(|| format!("no name for {user}"))
    }

    async fn first_cover(&self, playlist: &str) -> Result<Option<String>> {
        let id = bare_id(playlist, "playlist")?;
        let list = self.list(&format!("/playlist/v2/playlist/{id}?from=0&length=5")).await?;
        let uris: Vec<_> =
            list.contents.items.iter().map(|i| i.uri().to_owned()).filter(|u| is_playable(u)).collect();
        let tracks = self.tracks(&uris).await?;
        Ok(tracks.iter().find_map(|t| pick_image(&t.album.images, 300)).map(str::to_owned))
    }

    pub async fn playlist_uris(&self, uri: &str) -> Result<Vec<String>> {
        let id = bare_id(uri, "playlist")?;
        let mut uris = Vec::new();
        let mut from = 0;
        loop {
            let path = format!("/playlist/v2/playlist/{id}?from={from}&length={LIST_PAGE}");
            let list = self.list(&path).await?;
            let count = list.contents.items.len();
            uris.extend(list.contents.items.iter().map(|i| i.uri().to_owned()).filter(|u| is_playable(u)));
            from += count;
            if count == 0 || !list.contents.truncated() {
                return Ok(uris);
            }
        }
    }

    async fn list(&self, path: &str) -> Result<SelectedListContent> {
        let bytes = self.session.spclient().request(&Method::GET, path, None, None).await?;
        Ok(SelectedListContent::parse_from_bytes(&bytes)?)
    }

    pub async fn add_to_playlist(&self, playlist: &str, track: &str) -> Result<()> {
        let add = Add { items: vec![item(track)], add_last: Some(true), ..Default::default() };
        let op = Op {
            kind: Some(EnumOrUnknown::new(lists::op::Kind::ADD)),
            add: MessageField::some(add),
            ..Default::default()
        };
        self.change_playlist(playlist, op).await
    }

    pub async fn remove_from_playlist(&self, playlist: &str, track: &str) -> Result<()> {
        let rem = Rem { items: vec![item(track)], items_as_key: Some(true), ..Default::default() };
        let op = Op {
            kind: Some(EnumOrUnknown::new(lists::op::Kind::REM)),
            rem: MessageField::some(rem),
            ..Default::default()
        };
        self.change_playlist(playlist, op).await
    }

    /// Creates a playlist at the top of the library and returns its uri.
    pub async fn create_playlist(&self, name: &str) -> Result<String> {
        let request = ListUpdateRequest { attributes: MessageField::some(named(name)), ..Default::default() };
        let path = "/playlist/v2/playlist";
        let reply =
            self.session.spclient().request_with_protobuf(&Method::POST, path, None, &request).await?;
        let uri = CreateListReply::parse_from_bytes(&reply)?.uri().to_owned();
        self.set_in_library(&uri, true).await?;
        Ok(uri)
    }

    pub async fn rename_playlist(&self, playlist: &str, name: &str) -> Result<()> {
        let update = UpdateListAttributes {
            new_attributes: MessageField::some(ListAttributesPartialState {
                values: MessageField::some(named(name)),
                ..Default::default()
            }),
            ..Default::default()
        };
        let op = Op {
            kind: Some(EnumOrUnknown::new(lists::op::Kind::UPDATE_LIST_ATTRIBUTES)),
            update_list_attributes: MessageField::some(update),
            ..Default::default()
        };
        self.change_playlist(playlist, op).await
    }

    /// Spotify has no separate delete, a playlist leaves the library instead.
    pub async fn set_in_library(&self, playlist: &str, kept: bool) -> Result<()> {
        bare_id(playlist, "playlist")?;
        let items = vec![item(playlist)];
        let op = if kept {
            let add = Add { items, add_first: Some(true), ..Default::default() };
            Op {
                kind: Some(EnumOrUnknown::new(lists::op::Kind::ADD)),
                add: MessageField::some(add),
                ..Default::default()
            }
        } else {
            let rem = Rem { items, items_as_key: Some(true), ..Default::default() };
            Op {
                kind: Some(EnumOrUnknown::new(lists::op::Kind::REM)),
                rem: MessageField::some(rem),
                ..Default::default()
            }
        };
        self.change_list(&format!("/playlist/v2/user/{}/rootlist", self.session.username()), op).await
    }

    async fn change_playlist(&self, playlist: &str, op: Op) -> Result<()> {
        let id = bare_id(playlist, "playlist")?;
        self.change_list(&format!("/playlist/v2/playlist/{id}"), op).await
    }

    async fn change_list(&self, list: &str, op: Op) -> Result<()> {
        // Edits are made against a revision, a stale one could hit the wrong rows.
        let current = self.list(&format!("{list}?from=0&length=1")).await?;
        let changes = ListChanges {
            base_revision: current.revision,
            deltas: vec![Delta { ops: vec![op], ..Default::default() }],
            ..Default::default()
        };
        let path = format!("{list}/changes");
        self.session.spclient().request_with_protobuf(&Method::POST, &path, None, &changes).await?;
        Ok(())
    }

    pub async fn saved(&self) -> Result<Saved> {
        Ok(split_saved(self.collection_set("collection").await?))
    }

    pub async fn followed_artists(&self) -> Result<Vec<Artist>> {
        let entries = self.collection_set("artist").await?;
        let uris: Vec<_> = newest_first(entries).collect();
        let mut found = self.entities::<proto::Artist>(ExtensionKind::ARTIST_V4, &uris).await?;
        Ok(uris.iter().filter_map(|u| found.remove(u)).map(|a| artist(&a)).collect())
    }

    async fn collection_set(&self, set: &str) -> Result<Vec<collection::Entry>> {
        let mut entries = Vec::new();
        let mut token = String::new();
        loop {
            let request = collection::PageRequest {
                username: self.session.username(),
                set: set.to_owned(),
                pagination_token: token,
                limit: 300,
            };
            let bytes = self.collection_request("/collection/v2/paging", &request).await?;
            let page: collection::PageResponse = prost::Message::decode(bytes.as_slice())?;
            entries.extend(page.items);
            token = page.next_page_token;
            if token.is_empty() {
                return Ok(entries);
            }
        }
    }

    /// Likes a song, saves an album or follows an artist, or undoes it.
    pub async fn set_saved(&self, uri: &str, saved: bool) -> Result<()> {
        let set = if uri.starts_with("spotify:artist:") { "artist" } else { "collection" };
        let added_at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
        let request = collection::WriteRequest {
            username: self.session.username(),
            set: set.to_owned(),
            items: vec![collection::Entry { uri: uri.to_owned(), added_at, is_removed: !saved }],
        };
        self.collection_request("/collection/v2/write", &request).await?;
        Ok(())
    }

    async fn collection_request(&self, path: &str, message: &impl prost::Message) -> Result<Vec<u8>> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, COLLECTION_TYPE);
        headers.insert(ACCEPT, COLLECTION_TYPE);
        let body = message.encode_to_vec();
        let reply =
            self.session.spclient().request(&Method::POST, path, Some(headers), Some(&body)).await?;
        Ok(reply.to_vec())
    }

    async fn entities<M: protobuf::Message>(
        &self,
        kind: ExtensionKind,
        uris: &[String],
    ) -> Result<HashMap<String, M>> {
        let mut found = HashMap::with_capacity(uris.len());
        for chunk in uris.chunks(PAGE) {
            let request = BatchedEntityRequest {
                entity_request: chunk
                    .iter()
                    .map(|uri| EntityRequest {
                        entity_uri: uri.clone(),
                        query: vec![ExtensionQuery {
                            extension_kind: EnumOrUnknown::new(kind),
                            ..Default::default()
                        }],
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            };
            let response = self.session.spclient().get_extended_metadata(request).await?;
            for entry in response.extended_metadata.into_iter().flat_map(|a| a.extension_data) {
                // Removed songs come back without data.
                let Some(data) = entry.extension_data.as_ref() else { continue };
                match M::parse_from_bytes(&data.value) {
                    Ok(message) => drop(found.insert(entry.entity_uri, message)),
                    Err(e) => log::warn!("metadata for {}: {e}", entry.entity_uri),
                }
            }
        }
        Ok(found)
    }

    /// Looks up songs and episodes, keeping the order and dropping what is gone.
    pub async fn tracks(&self, uris: &[String]) -> Result<Vec<Track>> {
        let missing: Vec<_> = {
            let known = self.known();
            uris.iter().filter(|u| !known.tracks.contains_key(*u)).cloned().collect()
        };
        let (episodes, songs): (Vec<_>, Vec<_>) =
            missing.into_iter().partition(|u| u.starts_with("spotify:episode:"));
        let (songs, episodes) = futures::try_join!(
            self.entities::<proto::Track>(ExtensionKind::TRACK_V4, &songs),
            self.entities::<proto::Episode>(ExtensionKind::EPISODE_V4, &episodes),
        )?;
        let mut known = self.known();
        known.tracks.extend(songs.iter().map(|(uri, t)| (uri.clone(), track(uri, t))));
        known.tracks.extend(episodes.iter().map(|(uri, e)| (uri.clone(), episode(uri, e))));
        Ok(uris.iter().filter_map(|uri| known.tracks.get(uri).cloned()).collect())
    }

    pub async fn albums(&self, uris: &[String]) -> Result<Vec<Album>> {
        let found = self.entities::<proto::Album>(ExtensionKind::ALBUM_V4, uris).await?;
        Ok(uris.iter().filter_map(|u| found.get(u)).map(album).collect())
    }

    pub async fn album_uris(&self, uri: &str) -> Result<Vec<String>> {
        let found =
            self.entities::<proto::Album>(ExtensionKind::ALBUM_V4, &[uri.to_owned()]).await?;
        let album = found.get(uri).ok_or_else(|| anyhow!("This album is not available"))?;
        Ok(album.disc.iter().flat_map(|d| &d.track).filter_map(|t| make_uri("track", t.gid())).collect())
    }

    /// The episodes of a podcast or the chapters of an audiobook.
    pub async fn show_uris(&self, uri: &str) -> Result<Vec<String>> {
        let found = self.entities::<proto::Show>(ExtensionKind::SHOW_V4, &[uri.to_owned()]).await?;
        let show = found.get(uri).ok_or_else(|| anyhow!("This show is not available"))?;
        Ok(show.episode.iter().filter_map(|e| make_uri("episode", e.gid())).collect())
    }

    /// The page a song is played from, `None` for lists that have none.
    pub async fn origin(&self, uri: &str) -> Result<Option<Source>> {
        if uri == self.liked_uri() {
            return Ok(Some(Source::Liked));
        }
        let one = [uri.to_owned()];
        Ok(match uri.split(':').nth(1) {
            Some("playlist") => {
                let id = bare_id(uri, "playlist")?;
                let list = self.list(&format!("/playlist/v2/playlist/{id}?from=0&length=1")).await?;
                let owner = list.owner_username().to_owned();
                // Spotify also keeps the liked songs as a playlist nobody can edit.
                if list.attributes.format() == "liked-songs" && owner == self.session.username() {
                    return Ok(Some(Source::Liked));
                }
                let playlist = Playlist {
                    uri: uri.to_owned(),
                    name: list.attributes.name().to_owned(),
                    editable: owner == self.session.username() || list.attributes.collaborative(),
                    owner,
                    cover: playlist_cover(&list.attributes),
                };
                self.complete_playlists(vec![playlist]).await.pop().map(Source::Playlist)
            }
            Some("album") => self.albums(&one).await?.pop().map(Source::Album),
            Some("artist") => {
                let found = self.entities::<proto::Artist>(ExtensionKind::ARTIST_V4, &one).await?;
                found.get(uri).map(|a| Source::Artist(artist(a)))
            }
            Some("show") => {
                let found = self.entities::<proto::Show>(ExtensionKind::SHOW_V4, &one).await?;
                found.get(uri).map(|show| {
                    Source::Show(Show {
                        uri: uri.to_owned(),
                        name: show.name().to_owned(),
                        by: show.publisher().to_owned(),
                        cover: pick_image(&images(&show.cover_image, &[]), 300).map(str::to_owned),
                        audiobook: false,
                    })
                })
            }
            _ => None,
        })
    }

    /// The playlists someone shows on their profile.
    pub async fn profile_playlists(&self, uri: &str) -> Result<Vec<Playlist>> {
        let user = uri.strip_prefix("spotify:user:").context("not a profile")?;
        let reply = self.session.spclient().get_user_profile(user, Some(200), None).await?;
        let reply: Value = serde_json::from_slice(&reply)?;
        Ok(reply["public_playlists"].as_array().into_iter().flatten().filter_map(public_playlist).collect())
    }

    pub async fn artist(&self, uri: &str) -> Result<ArtistPage> {
        let found =
            self.entities::<proto::Artist>(ExtensionKind::ARTIST_V4, &[uri.to_owned()]).await?;
        let artist = found.get(uri).ok_or_else(|| anyhow!("This artist is not available"))?;
        let popular = top_tracks(artist, &self.session.country());
        // The first album in a group is the current release, the rest are older pressings.
        let albums: Vec<_> = artist
            .album_group
            .iter()
            .chain(&artist.single_group)
            .filter_map(|g| make_uri("album", g.album.first()?.gid()))
            .take(PAGE)
            .collect();
        let (popular, albums) = futures::try_join!(self.tracks(&popular), self.albums(&albums))?;
        Ok(ArtistPage { popular, albums })
    }

}

fn shelf_in(reply: &Value) -> Option<Shelf> {
    let section = &reply["data"]["homeSections"]["sections"][0];
    let items = section["sectionItems"]["items"].as_array()?;
    Some(Shelf {
        title: section["data"]["title"]["text"].as_str().unwrap_or("Made for you").to_owned(),
        playlists: items.iter().filter_map(|item| playlist_card(&item["content"]["data"])).collect(),
    })
}

fn public_playlist(data: &Value) -> Option<Playlist> {
    let cover = data["image_url"].as_str().map(|url| match url.strip_prefix("spotify:image:") {
        Some(id) => format!("https://i.scdn.co/image/{id}"),
        None => url.to_owned(),
    });
    Some(Playlist {
        uri: data["uri"].as_str()?.to_owned(),
        name: data["name"].as_str()?.to_owned(),
        owner: data["owner_name"].as_str().unwrap_or_default().to_owned(),
        cover: cover.filter(|url| url.starts_with("https://")),
        editable: false,
    })
}

/// `None` for albums, removed playlists and cards without a page.
pub fn playlist_card(data: &Value) -> Option<Playlist> {
    let uri = data["uri"].as_str().filter(|u| u.starts_with("spotify:playlist:"))?;
    Some(Playlist {
        uri: uri.to_owned(),
        name: data["name"].as_str()?.to_owned(),
        owner: data["ownerV2"]["data"]["name"].as_str().unwrap_or("Spotify").to_owned(),
        cover: data["images"]["items"][0]["sources"][0]["url"].as_str().map(str::to_owned),
        editable: false,
    })
}

/// Decides which mixes fit the time of day.
fn time_zone() -> String {
    let zone = std::fs::read_link("/etc/localtime").ok();
    zone.and_then(|path| Some(path.to_str()?.split_once("zoneinfo/")?.1.to_owned()))
        .unwrap_or_else(|| "UTC".into())
}

fn profile_name(json: &[u8]) -> Option<String> {
    let profile: Value = serde_json::from_slice(json).ok()?;
    profile["name"].as_str().filter(|n| !n.is_empty()).map(str::to_owned)
}

fn named(name: &str) -> ListAttributes {
    ListAttributes { name: Some(name.to_owned()), ..Default::default() }
}

fn item(uri: &str) -> Item {
    Item { uri: Some(uri.to_owned()), ..Default::default() }
}

fn is_playable(uri: &str) -> bool {
    uri.starts_with("spotify:track:") || uri.starts_with("spotify:episode:")
}

fn make_uri(kind: &str, gid: &[u8]) -> Option<String> {
    let id = SpotifyId::from_raw(gid).ok()?;
    Some(format!("spotify:{kind}:{}", id.to_base62()))
}

fn bare_id<'a>(uri: &'a str, kind: &str) -> Result<&'a str> {
    let id = uri
        .strip_prefix("spotify:")
        .and_then(|u| u.strip_prefix(kind))
        .and_then(|u| u.strip_prefix(':'))
        .with_context(|| format!("{uri} is not a {kind}"))?;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        bail!("{uri} is not a valid {kind}");
    }
    Ok(id)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn image_url(file_id: &[u8]) -> String {
    format!("https://i.scdn.co/image/{}", hex(file_id))
}

fn images(group: &proto::ImageGroup, loose: &[proto::Image]) -> Vec<Image> {
    let source = if group.image.is_empty() { loose } else { &group.image };
    source.iter().map(|i| Image { url: image_url(i.file_id()), width: i.width() }).collect()
}

/// Smallest image that is still wide enough, otherwise the largest one.
pub fn pick_image(images: &[Image], min_width: i32) -> Option<&str> {
    images
        .iter()
        .filter(|i| i.width >= min_width)
        .min_by_key(|i| i.width)
        .or_else(|| images.iter().max_by_key(|i| i.width))
        .map(|i| i.url.as_str())
}

pub fn names(artists: &[Artist]) -> String {
    artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")
}

fn artist(a: &proto::Artist) -> Artist {
    Artist {
        uri: make_uri("artist", a.gid()).unwrap_or_default(),
        name: a.name().to_owned(),
        images: images(&a.portrait_group, &a.portrait),
    }
}

fn album(a: &proto::Album) -> Album {
    Album {
        uri: make_uri("album", a.gid()).unwrap_or_default(),
        name: a.name().to_owned(),
        artists: a.artist.iter().map(artist).collect(),
        images: images(&a.cover_group, &a.cover),
        year: a.date.as_ref().and_then(|d| d.year),
    }
}

fn track(uri: &str, t: &proto::Track) -> Track {
    let artists: Vec<_> = t.artist.iter().map(artist).collect();
    Track {
        uri: uri.to_owned(),
        name: t.name().to_owned(),
        byline: names(&artists),
        artists,
        album: album(&t.album),
        duration_ms: t.duration().max(0) as u32,
        explicit: t.explicit(),
    }
}

fn episode(uri: &str, e: &proto::Episode) -> Track {
    let show = e.show.name().to_owned();
    Track {
        uri: uri.to_owned(),
        name: e.name().to_owned(),
        byline: show.clone(),
        artists: Vec::new(),
        // No album uri, so the row does not link to an album page.
        album: Album { name: show, images: images(&e.cover_image, &[]), ..Default::default() },
        duration_ms: e.duration().max(0) as u32,
        explicit: e.explicit(),
    }
}

fn top_tracks(artist: &proto::Artist, country: &str) -> Vec<String> {
    let lists = &artist.top_track;
    let list = lists
        .iter()
        .find(|t| t.country() == country)
        .or_else(|| lists.iter().find(|t| t.country().is_empty()));
    list.iter().flat_map(|l| &l.track).filter_map(|t| make_uri("track", t.gid())).take(10).collect()
}

fn playlists_in(list: &SelectedListContent, user: &str) -> Vec<Playlist> {
    let contents = &list.contents;
    contents
        .items
        .iter()
        .zip(&contents.meta_items)
        // Folder markers and deleted playlists sit in the same list.
        .filter(|(item, meta)| {
            item.uri().starts_with("spotify:playlist:") && !meta.attributes.name().is_empty()
        })
        .map(|(item, meta)| Playlist {
            uri: item.uri().to_owned(),
            name: meta.attributes.name().to_owned(),
            owner: meta.owner_username().to_owned(),
            cover: playlist_cover(&meta.attributes),
            editable: meta.owner_username() == user || meta.attributes.collaborative(),
        })
        .collect()
}

fn playlist_cover(attributes: &lists::ListAttributes) -> Option<String> {
    let sized = attributes.picture_size.iter().map(|p| p.url()).find(|u| u.starts_with("https://"));
    sized
        .map(str::to_owned)
        .or_else(|| attributes.picture.as_deref().filter(|p| p.len() == 20).map(image_url))
}

fn newest_first(mut entries: Vec<collection::Entry>) -> impl Iterator<Item = String> {
    entries.retain(|e| !e.is_removed);
    entries.sort_by_key(|e| std::cmp::Reverse(e.added_at));
    entries.into_iter().map(|e| e.uri)
}

fn split_saved(entries: Vec<collection::Entry>) -> Saved {
    let mut saved = Saved::default();
    for uri in newest_first(entries) {
        if uri.starts_with("spotify:track:") {
            saved.tracks.push(uri);
        } else if uri.starts_with("spotify:album:") {
            saved.albums.push(uri);
        }
    }
    saved
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(uri: &str, added_at: i64, is_removed: bool) -> collection::Entry {
        collection::Entry { uri: uri.into(), added_at, is_removed }
    }

    #[test]
    fn saved_items_are_split_and_newest_first() {
        let saved = split_saved(vec![
            entry("spotify:track:old", 1, false),
            entry("spotify:album:lp", 2, false),
            entry("spotify:track:gone", 9, true),
            entry("spotify:track:new", 5, false),
        ]);
        assert_eq!(saved.tracks, ["spotify:track:new", "spotify:track:old"]);
        assert_eq!(saved.albums, ["spotify:album:lp"]);
    }

    #[test]
    fn collection_write_matches_the_wire_format() {
        let request = collection::WriteRequest {
            username: "u".into(),
            set: "s".into(),
            items: vec![entry("x", 1, true)],
        };
        let bytes = prost::Message::encode_to_vec(&request);
        assert_eq!(bytes, [10, 1, b'u', 18, 1, b's', 26, 7, 10, 1, b'x', 16, 1, 24, 1]);
    }

    #[test]
    fn a_shelf_keeps_its_order_and_skips_other_cards() {
        let card = |uri: &str, name: &str| {
            serde_json::json!({ "content": { "data": {
                "uri": uri, "name": name,
                "images": { "items": [{ "sources": [{ "url": "https://cover" }] }] },
                "ownerV2": { "data": { "name": "Someone" } },
            } } })
        };
        let reply = serde_json::json!({ "data": { "homeSections": { "sections": [{
            "data": { "title": { "text": "Row" } },
            "sectionItems": { "items": [
                card("spotify:playlist:b", "B"),
                card("spotify:album:x", "Not a playlist"),
                serde_json::json!({ "content": null }),
                card("spotify:playlist:a", "A"),
            ] },
        }] } } });
        let shelf = shelf_in(&reply).unwrap();
        assert_eq!(shelf.title, "Row");
        assert_eq!(shelf.playlists.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["B", "A"]);
        assert_eq!(shelf.playlists[0].cover.as_deref(), Some("https://cover"));
        assert_eq!(shelf_in(&serde_json::json!({ "errors": [] })), None);
    }

    #[test]
    fn a_profile_without_a_name_keeps_the_account_id() {
        assert_eq!(profile_name(br#"{"uri":"spotify:user:x","name":"Max"}"#).as_deref(), Some("Max"));
        assert_eq!(profile_name(br#"{"uri":"spotify:user:x","name":""}"#), None);
        assert_eq!(profile_name(b"not json"), None);
    }

    #[test]
    fn ids_are_checked_before_they_reach_a_path() {
        assert_eq!(bare_id("spotify:playlist:abc123", "playlist").unwrap(), "abc123");
        assert!(bare_id("spotify:album:abc", "playlist").is_err());
        assert!(bare_id("spotify:playlist:", "playlist").is_err());
        assert!(bare_id("spotify:playlist:a/../b", "playlist").is_err());
    }

    #[test]
    fn folders_and_deleted_playlists_are_skipped() {
        let meta = |name: &str, owner: &str| lists::MetaItem {
            attributes: MessageField::some(lists::ListAttributes {
                name: Some(name.into()),
                ..Default::default()
            }),
            owner_username: Some(owner.into()),
            ..Default::default()
        };
        let list = SelectedListContent {
            contents: MessageField::some(lists::ListItems {
                items: vec![
                    item("spotify:start-group:1:Folder"),
                    item("spotify:playlist:mine"),
                    item("spotify:playlist:theirs"),
                    item("spotify:playlist:deleted"),
                ],
                meta_items: vec![meta("", ""), meta("Mine", "me"), meta("Theirs", "them"), meta("", "me")],
                ..Default::default()
            }),
            ..Default::default()
        };
        let found = playlists_in(&list, "me");
        assert_eq!(found.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Mine", "Theirs"]);
        assert!(found[0].editable && !found[1].editable);
    }

    #[test]
    fn image_choice_prefers_the_smallest_sufficient_size() {
        let image = |url: &str, width| Image { url: url.into(), width };
        let images = [image("l", 640), image("m", 300), image("s", 64)];
        assert_eq!(pick_image(&images, 100), Some("m"));
        assert_eq!(pick_image(&images, 2000), Some("l"));
        assert_eq!(pick_image(&[], 100), None);
    }

    #[test]
    fn top_tracks_fall_back_to_the_worldwide_list() {
        let list = |country: &str, id: u8| proto::TopTracks {
            country: Some(country.into()),
            track: vec![proto::Track { gid: Some(vec![id; 16]), ..Default::default() }],
            ..Default::default()
        };
        let artist = proto::Artist { top_track: vec![list("", 1), list("DE", 2)], ..Default::default() };
        assert_eq!(top_tracks(&artist, "DE"), [make_uri("track", &[2; 16]).unwrap()]);
        assert_eq!(top_tracks(&artist, "US"), [make_uri("track", &[1; 16]).unwrap()]);
    }
}
