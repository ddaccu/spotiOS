//! Spotify catalog reads directly over the authenticated `librespot` session:
//! - User playlist library (`spclient.get_rootlist` + `playlist4`)
//! - Liked Songs (`spclient.get_collection_page("collection", ...)`)
//! - Playlist tracks (`SessionPlaylist::get_range` + batched `TRACK_V4` metadata)
//! - Album tracks & Artist top tracks (`librespot-metadata`)
//! - Spotify link/URI resolution (`https://open.spotify.com/...`, `spotify:...`)
//! - Search via Spotify `spclient` searchview with `login5` token (plus optional Web API token)

use std::collections::{BTreeSet, HashMap};

use anyhow::{anyhow, bail, Context, Result};
use librespot_core::{Session, SpotifyUri, spotify_id::SpotifyId};
use librespot_metadata::{
    Album as SessionAlbum, Artist as SessionArtist, Metadata, Playlist as SessionPlaylist,
    Track as SessionTrack, playlist::attribute::PlaylistAttributes,
};
use librespot_protocol::{
    extended_metadata::{BatchedEntityRequest, EntityRequest, ExtensionQuery},
    extension_kind::ExtensionKind,
    playlist4_external::SelectedListContent,
};
use protobuf::{EnumOrUnknown, Message as _};
use serde::{Deserialize, Serialize};

const IMAGE_HOST: &str = "https://i.scdn.co/image/";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TrackInfo {
    pub id: String,
    pub uri: String,
    pub title: String,
    pub artists: String,
    pub album: String,
    pub album_uri: Option<String>,
    pub art_url: Option<String>,
    pub duration_ms: u32,
    pub explicit: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PlaylistSummary {
    pub id: String,
    pub uri: String,
    pub name: String,
    pub description: Option<String>,
    pub owner: String,
    pub art_url: Option<String>,
    pub total_tracks: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TrackPage {
    pub items: Vec<TrackInfo>,
    pub total: u32,
    pub offset: u32,
    pub has_more: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SearchResponse {
    pub tracks: Vec<TrackInfo>,
    pub playlists: Vec<PlaylistSummary>,
}

fn image_url_from_raw(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        Some(trimmed.to_string())
    } else if let Some(id) = trimmed.strip_prefix("spotify:image:") {
        Some(format!("{IMAGE_HOST}{id}"))
    } else {
        Some(format!("{IMAGE_HOST}{trimmed}"))
    }
}

fn hex_bytes(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn playlist_cover_url(attrs: &PlaylistAttributes) -> Option<String> {
    if let Some(pic) = attrs
        .picture_sizes
        .iter()
        .find(|p| p.target_name == "default" || p.target_name == "large")
        .or_else(|| attrs.picture_sizes.first())
    {
        if let Some(url) = image_url_from_raw(&pic.url) {
            return Some(url);
        }
    }
    if !attrs.picture.is_empty() {
        return Some(format!("{IMAGE_HOST}{}", hex_bytes(&attrs.picture)));
    }
    None
}

fn track_from_session(track: SessionTrack) -> TrackInfo {
    let artists = track
        .artists
        .iter()
        .map(|a| a.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let art_url = track
        .album
        .covers
        .iter()
        .max_by_key(|c| c.width)
        .map(|c| format!("{IMAGE_HOST}{}", c.id));
    TrackInfo {
        id: track.id.to_id(),
        uri: track.id.to_uri(),
        title: track.name,
        artists,
        album: track.album.name,
        album_uri: Some(track.album.id.to_uri()),
        art_url,
        duration_ms: u32::try_from(track.duration).unwrap_or_default(),
        explicit: track.is_explicit,
    }
}

/// Fetches the user's saved/followed playlists in Spotify order via `spclient.get_rootlist`.
pub async fn fetch_library_playlists(session: &Session) -> Result<Vec<PlaylistSummary>> {
    let mut playlists = Vec::new();
    let mut from = 0usize;
    const PAGE_SIZE: usize = 500;

    loop {
        let bytes = session
            .spclient()
            .get_rootlist(from, Some(PAGE_SIZE))
            .await
            .map_err(|e| anyhow!("rootlist failed: {e}"))?;
        let response = SelectedListContent::parse_from_bytes(&bytes)
            .context("failed to parse rootlist protobuf")?;
        let Some(contents) = response.contents.into_option() else {
            break;
        };
        let count = contents.items.len();
        let truncated = contents.truncated();

        for (item, meta) in contents.items.iter().zip(contents.meta_items.iter()) {
            let Some(id) = item.uri().strip_prefix("spotify:playlist:") else {
                continue;
            };
            if !matches!(meta.status_code(), 0 | 200) {
                continue;
            }
            let Ok(attrs) = PlaylistAttributes::try_from(&*meta.attributes) else {
                continue;
            };
            let owner = meta.owner_username().to_string();
            playlists.push(PlaylistSummary {
                id: id.to_string(),
                uri: item.uri().to_string(),
                name: attrs.name.clone(),
                description: (!attrs.description.is_empty()).then_some(attrs.description.clone()),
                owner: if owner.is_empty() { "Spotify".to_string() } else { owner },
                art_url: playlist_cover_url(&attrs),
                total_tracks: u32::try_from(meta.length()).unwrap_or_default(),
            });
        }

        if !truncated || count == 0 {
            break;
        }
        from += count;
    }

    Ok(playlists)
}

/// Fetches Liked Songs via `spclient.get_collection_page("collection", ...)`.
pub async fn fetch_liked_songs(
    session: &Session,
    offset: u32,
    limit: u32,
) -> Result<TrackPage> {
    let mut all_uris: Vec<SpotifyUri> = Vec::new();
    let mut token = String::new();
    let target_end = (offset as usize).saturating_add(limit as usize);

    // Spotify's collection2v2 returns items in reverse-chronological order (newest likes first)
    for _ in 0..40 {
        let page = session
            .spclient()
            .get_collection_page("collection", &token, 300)
            .await
            .map_err(|e| anyhow!("collection read failed: {e}"))?;

        for item in &page.items {
            if item.is_removed {
                continue;
            }
            if let Ok(uri @ SpotifyUri::Track { .. }) = SpotifyUri::from_uri(&item.uri) {
                all_uris.push(uri);
            }
        }

        if page.next_page_token.is_empty()
            || page.next_page_token == token
            || all_uris.len() >= target_end + 1
        {
            break;
        }
        token = page.next_page_token;
    }

    let total = all_uris.len() as u32;
    let start = (offset as usize).min(all_uris.len());
    let end = target_end.min(all_uris.len());
    let slice = &all_uris[start..end];

    let resolved = fetch_tracks_metadata_batched(session, slice).await?;
    let items: Vec<TrackInfo> = slice
        .iter()
        .filter_map(|u| resolved.get(&u.to_uri()).cloned())
        .collect();

    Ok(TrackPage {
        has_more: end < all_uris.len() || !token.is_empty(),
        items,
        total,
        offset,
    })
}

/// Fetches a page of tracks from a playlist using `SessionPlaylist::get_range`.
pub async fn fetch_playlist_tracks(
    session: &Session,
    playlist_id: &str,
    offset: u32,
    limit: u32,
) -> Result<TrackPage> {
    let clean_id = playlist_id
        .strip_prefix("spotify:playlist:")
        .unwrap_or(playlist_id);
    let uri = SpotifyUri::Playlist {
        id: SpotifyId::from_base62(clean_id).map_err(|_| anyhow!("invalid playlist id"))?,
        user: None,
    };
    let list = SessionPlaylist::get_range(session, &uri, offset as usize, limit as usize)
        .await
        .map_err(|e| anyhow!("playlist read failed: {e}"))?;

    let total = u32::try_from(list.length).unwrap_or_default();
    let pos = list.contents.position as usize;
    let rel_start = (offset as usize).saturating_sub(pos);
    let rows = if rel_start < list.contents.items.len() {
        let end = (rel_start + limit as usize).min(list.contents.items.len());
        &list.contents.items[rel_start..end]
    } else {
        &[]
    };

    let track_uris: Vec<SpotifyUri> = rows
        .iter()
        .filter_map(|row| match &row.id {
            u @ SpotifyUri::Track { .. } => Some(u.clone()),
            _ => None,
        })
        .collect();

    let resolved = fetch_tracks_metadata_batched(session, &track_uris).await?;
    let items: Vec<TrackInfo> = track_uris
        .iter()
        .filter_map(|u| resolved.get(&u.to_uri()).cloned())
        .collect();

    Ok(TrackPage {
        has_more: offset.saturating_add(rows.len() as u32) < total,
        items,
        total,
        offset,
    })
}

/// Fetches all tracks of an album.
pub async fn fetch_album_tracks(session: &Session, album_id: &str) -> Result<Vec<TrackInfo>> {
    let clean_id = album_id
        .strip_prefix("spotify:album:")
        .unwrap_or(album_id);
    let uri = SpotifyUri::Album {
        id: SpotifyId::from_base62(clean_id).map_err(|_| anyhow!("invalid album id"))?,
    };
    let album = SessionAlbum::get(session, &uri)
        .await
        .map_err(|e| anyhow!("album read failed: {e}"))?;
    let uris: Vec<SpotifyUri> = album.tracks().cloned().collect();
    let resolved = fetch_tracks_metadata_batched(session, &uris).await?;
    Ok(uris
        .iter()
        .filter_map(|u| resolved.get(&u.to_uri()).cloned())
        .collect())
}

/// Fetches an artist's top tracks.
pub async fn fetch_artist_top_tracks(session: &Session, artist_id: &str) -> Result<Vec<TrackInfo>> {
    let clean_id = artist_id
        .strip_prefix("spotify:artist:")
        .unwrap_or(artist_id);
    let uri = SpotifyUri::Artist {
        id: SpotifyId::from_base62(clean_id).map_err(|_| anyhow!("invalid artist id"))?,
    };
    let artist = SessionArtist::get(session, &uri)
        .await
        .map_err(|e| anyhow!("artist read failed: {e}"))?;
    let country = session.country();
    let uris: Vec<SpotifyUri> = artist
        .top_tracks
        .iter()
        .find(|t| t.country == country)
        .or_else(|| artist.top_tracks.iter().find(|t| t.country == "ZZ"))
        .or_else(|| artist.top_tracks.first())
        .map(|t| t.tracks.iter().take(20).cloned().collect())
        .unwrap_or_default();
    let resolved = fetch_tracks_metadata_batched(session, &uris).await?;
    Ok(uris
        .iter()
        .filter_map(|u| resolved.get(&u.to_uri()).cloned())
        .collect())
}

/// Resolves a batch of Track URIs via `spclient.get_extended_metadata` in chunks of 100.
pub async fn fetch_tracks_metadata_batched(
    session: &Session,
    uris: &[SpotifyUri],
) -> Result<HashMap<String, TrackInfo>> {
    let mut map = HashMap::new();
    for chunk in uris.chunks(100) {
        let mut request = BatchedEntityRequest::new();
        let mut seen = BTreeSet::new();
        for uri in chunk {
            if !matches!(uri, SpotifyUri::Track { .. }) {
                continue;
            }
            let text = uri.to_uri();
            if !seen.insert(text.clone()) {
                continue;
            }
            request.entity_request.push(EntityRequest {
                entity_uri: text,
                query: vec![ExtensionQuery {
                    extension_kind: EnumOrUnknown::new(ExtensionKind::TRACK_V4),
                    ..Default::default()
                }],
                ..Default::default()
            });
        }
        if request.entity_request.is_empty() {
            continue;
        }
        let response = session
            .spclient()
            .get_extended_metadata(request)
            .await
            .map_err(|e| anyhow!("extended metadata failed: {e}"))?;

        for array in response.extended_metadata {
            if array.extension_kind.enum_value() != Ok(ExtensionKind::TRACK_V4) {
                continue;
            }
            for data in array.extension_data {
                if !matches!(data.header.status_code, 0 | 200) {
                    continue;
                }
                let Some(any) = data.extension_data.as_ref() else {
                    continue;
                };
                if let Ok(proto) = librespot_protocol::metadata::Track::parse_from_bytes(&any.value) {
                    if let Ok(sess_track) = SessionTrack::try_from(&proto) {
                        map.insert(data.entity_uri, track_from_session(sess_track));
                    }
                }
            }
        }
    }
    Ok(map)
}

/// Parses a `spotify:` URI or `https://open.spotify.com/...` URL into a canonical `spotify:...` URI.
pub fn parse_spotify_link(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.starts_with("spotify:") {
        let parts: Vec<&str> = trimmed.split(':').collect();
        if parts.len() >= 3 && matches!(parts[1], "track" | "album" | "playlist" | "artist") {
            return Some(format!("spotify:{}:{}", parts[1], parts[2]));
        }
    }
    if let Some(after) = trimmed
        .strip_prefix("https://open.spotify.com/")
        .or_else(|| trimmed.strip_prefix("http://open.spotify.com/"))
    {
        let path = after.split('?').next().unwrap_or(after);
        let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        // Skip optional locale like `intl-ru`
        let start = if segs.first().is_some_and(|s| s.starts_with("intl-")) {
            1
        } else {
            0
        };
        if segs.len() >= start + 2 {
            let kind = segs[start];
            let id = segs[start + 1];
            if matches!(kind, "track" | "album" | "playlist" | "artist") && !id.is_empty() {
                return Some(format!("spotify:{kind}:{id}"));
            }
        }
    }
    None
}

/// Searches Spotify using `spclient` searchview with the session's `login5` token.
pub async fn search_catalog(
    session: &Session,
    http: &reqwest::Client,
    query: &str,
) -> Result<SearchResponse> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(SearchResponse::default());
    }

    // If the user pasted a Spotify link/URI directly, resolve it cleanly
    if let Some(uri_str) = parse_spotify_link(trimmed) {
        if let Ok(uri) = SpotifyUri::from_uri(&uri_str) {
            match uri {
                SpotifyUri::Track { .. } => {
                    let map = fetch_tracks_metadata_batched(session, &[uri]).await?;
                    return Ok(SearchResponse {
                        tracks: map.into_values().collect(),
                        playlists: Vec::new(),
                    });
                }
                SpotifyUri::Album { id } => {
                    let tracks = fetch_album_tracks(session, &id.to_base62()).await?;
                    return Ok(SearchResponse {
                        tracks,
                        playlists: Vec::new(),
                    });
                }
                SpotifyUri::Artist { id } => {
                    let tracks = fetch_artist_top_tracks(session, &id.to_base62()).await?;
                    return Ok(SearchResponse {
                        tracks,
                        playlists: Vec::new(),
                    });
                }
                SpotifyUri::Playlist { id, .. } => {
                    let page = fetch_playlist_tracks(session, &id.to_base62(), 0, 50).await?;
                    return Ok(SearchResponse {
                        tracks: page.items,
                        playlists: Vec::new(),
                    });
                }
                _ => {}
            }
        }
    }

    // Try Spotify's internal searchview endpoint with login5 bearer + client-token
    let login = session
        .login5()
        .auth_token()
        .await
        .map_err(|e| anyhow!("login5 auth_token failed: {e}"))?;
    let client_token = session
        .spclient()
        .client_token()
        .await
        .ok();

    let mut req = http
        .get("https://spclient.wg.spotify.com/searchview/v3/search")
        .query(&[
            ("query", trimmed),
            ("entityType", "tracks,playlists"),
            ("limit", "25"),
            ("catalogue", "premium"),
            ("country", &session.country()),
            ("locale", "en"),
        ])
        .bearer_auth(&login.access_token)
        .header("Accept", "application/json");
    if let Some(ct) = client_token {
        req = req.header("client-token", ct);
    }

    let resp = req.send().await.context("search request failed")?;
    if !resp.status().is_success() {
        bail!("Spotify search returned HTTP {}", resp.status());
    }
    let json: serde_json::Value = resp.json().await.context("invalid search JSON")?;
    Ok(parse_searchview_json(&json))
}

fn parse_searchview_json(json: &serde_json::Value) -> SearchResponse {
    let mut tracks = Vec::new();
    let mut playlists = Vec::new();

    if let Some(hits) = json
        .pointer("/results/tracks/hits")
        .and_then(serde_json::Value::as_array)
    {
        for hit in hits {
            let uri = hit.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            if !uri.starts_with("spotify:track:") {
                continue;
            }
            let id = uri.strip_prefix("spotify:track:").unwrap_or("").to_string();
            let title = hit.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let artists = hit
                .get("artists")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|a| a.get("name").and_then(|n| n.as_str()))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            let album = hit
                .pointer("/album/name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let album_uri = hit
                .pointer("/album/uri")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let art_url = hit
                .get("image")
                .and_then(|v| v.as_str())
                .and_then(image_url_from_raw);
            let duration_ms = hit
                .get("duration")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            let explicit = hit
                .get("explicit")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            tracks.push(TrackInfo {
                id,
                uri: uri.to_string(),
                title,
                artists,
                album,
                album_uri,
                art_url,
                duration_ms,
                explicit,
            });
        }
    }

    if let Some(hits) = json
        .pointer("/results/playlists/hits")
        .and_then(serde_json::Value::as_array)
    {
        for hit in hits {
            let uri = hit.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            let Some(id) = uri.strip_prefix("spotify:playlist:") else {
                continue;
            };
            let name = hit.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let owner = hit
                .pointer("/author/name")
                .and_then(|v| v.as_str())
                .unwrap_or("Spotify")
                .to_string();
            let art_url = hit
                .get("image")
                .and_then(|v| v.as_str())
                .and_then(image_url_from_raw);
            playlists.push(PlaylistSummary {
                id: id.to_string(),
                uri: uri.to_string(),
                name,
                description: None,
                owner,
                art_url,
                total_tracks: 0,
            });
        }
    }

    SearchResponse { tracks, playlists }
}
