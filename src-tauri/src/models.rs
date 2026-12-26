use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const ART_TRACK_DESCRIPTION: &str = "Provided to YouTube by";
pub const LIKED_PLAYLIST_ID: &str = "LM";
pub const MAX_PLAYLIST_NAME_LENGTH: usize = 150;
pub const MAX_PLAYLIST_DESCRIPTION_LENGTH: usize = 5000;
pub const MAX_QUERY_LENGTH: usize = 100;

pub fn is_video_id(value: &str) -> bool {
    value.len() == 11
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn is_music_id(value: &str) -> bool {
    (2..=100).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'%' | b'=' | b'.' | b'-')
}

fn is_continuation_byte(b: u8) -> bool {
    is_token_byte(b) || matches!(b, b'+' | b'/')
}

pub fn is_browse_params(value: &str) -> bool {
    value.len() <= 2000 && value.bytes().all(is_token_byte)
}

pub fn is_feedback_token(value: &str) -> bool {
    (1..=4000).contains(&value.len()) && value.bytes().all(is_token_byte)
}

pub fn is_continuation_token(value: &str) -> bool {
    (1..=4000).contains(&value.len()) && value.bytes().all(is_continuation_byte)
}

pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

const MAX_RFC3339_UNIX_MS: u64 = 253_402_300_799_999; // 9999-12-31T23:59:59.999Z

fn format_unix_ms_iso(unix_ms: u64) -> String {
    let unix_ms = unix_ms.min(MAX_RFC3339_UNIX_MS);
    let total_secs = unix_ms / 1_000;
    let millis = unix_ms % 1_000;
    let days = (total_secs / 86_400) as i64;
    let secs_of_day = total_secs % 86_400;
    let hour = secs_of_day / 3_600;
    let min = (secs_of_day % 3_600) / 60;
    let sec = secs_of_day % 60;

    // Howard Hinnant's civil_from_days (proleptic Gregorian calendar, days since 1970-01-01).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}.{millis:03}Z")
}

pub fn now_iso_string() -> String {
    format_unix_ms_iso(now_unix_ms())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricLine {
    pub start_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<i64>,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub translation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stanza: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lyrics {
    pub synced: bool,
    pub lines: Vec<LyricLine>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicLyrics {
    #[serde(default)]
    pub synced: bool,
    pub lines: Vec<LyricLine>,
    pub credit: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Credit {
    pub role: String,
    pub names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackInfo {
    pub title: String,
    pub artists: Vec<String>,
    pub contributors: Vec<String>,
    pub album: String,
    pub album_id: Option<String>,
    pub artist_ids: BTreeMap<String, String>,
    pub distributor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    pub copyrights: Vec<String>,
    pub credits: Vec<Credit>,
    pub duration_sec: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LyricsSource {
    Manual,
    Lrclib,
    Ytmusic,
    Netease,
    Qqmusic,
}

impl LyricsSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Lrclib => "lrclib",
            Self::Ytmusic => "ytmusic",
            Self::Netease => "netease",
            Self::Qqmusic => "qqmusic",
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "manual" => Some(Self::Manual),
            "lrclib" => Some(Self::Lrclib),
            "ytmusic" => Some(Self::Ytmusic),
            "netease" => Some(Self::Netease),
            "qqmusic" => Some(Self::Qqmusic),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Song {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub artists: Vec<String>,
    pub art_track: Option<bool>,
    pub lines: Vec<LyricLine>,
    pub lyrics_synced: bool,
    pub lyrics_version: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub info: Option<TrackInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lyrics_source: Option<LyricsSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub music_lyrics: Option<MusicLyrics>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "source", rename_all = "lowercase")]
pub enum SaveLyricsRequest {
    Lrclib {
        #[serde(rename = "lrclibId")]
        lrclib_id: i64,
    },
    Netease {
        #[serde(rename = "songId")]
        song_id: i64,
    },
    Qqmusic {
        #[serde(rename = "songMid")]
        song_mid: String,
    },
    Manual {
        text: String,
        preview: Option<Lyrics>,
    },
    Ytmusic,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveLyricsResult {
    pub line_count: usize,
    pub carried: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LyricsProviderFilter {
    #[default]
    All,
    Lrclib,
    Netease,
    Qqmusic,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricsCandidate {
    pub provider: LyricsSource,
    pub id: String,
    pub track_name: String,
    pub artist_name: String,
    pub album_name: Option<String>,
    pub duration_sec: f64,
    pub synced: bool,
    pub line_count: usize,
    pub preview: Vec<LyricLine>,
}

#[derive(Debug, Clone)]
pub struct LyricsSearchRequest {
    pub query: LrclibSearch,
    pub provider: LyricsProviderFilter,
    pub video_id: Option<String>,
}

#[derive(Debug, Clone)]
pub enum LrclibSearch {
    Query(String),
    TrackArtist { track: String, artist: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricsHistoryEntry {
    pub id: i64,
    pub source: LyricsSource,
    pub saved_at: String,
    pub synced: bool,
    pub line_count: usize,
    pub translated_count: usize,
    pub preview: Vec<LyricLine>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongPreview {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub art_track: Option<bool>,
    pub has_lyrics: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RankTrend {
    Up,
    Down,
    Same,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub video_id: String,
    /// Identifies one occurrence, not the underlying video.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub set_video_id: Option<String>,
    pub title: String,
    pub artist: String,
    pub duration_sec: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub art_track: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub rank: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub rank_trend: Option<RankTrend>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub plays: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongSearchResult {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub duration_sec: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub art_track: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub plays: Option<String>,
    pub has_lyrics: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongSearchPage {
    pub results: Vec<SongSearchResult>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MusicLinkKind {
    Album,
    Artist,
    Playlist,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicLink {
    pub kind: MusicLinkKind,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub thumbnail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum MusicCard {
    Song {
        track: Track,
    },
    Album {
        id: String,
        title: String,
        subtitle: String,
        thumbnail: Option<String>,
    },
    Artist {
        id: String,
        title: String,
        subtitle: String,
        thumbnail: Option<String>,
    },
    Playlist {
        id: String,
        title: String,
        subtitle: String,
        thumbnail: Option<String>,
    },
    Browse {
        id: String,
        params: String,
        title: String,
    },
}

impl MusicCard {
    pub fn from_link(link: MusicLink) -> Self {
        match link.kind {
            MusicLinkKind::Album => Self::Album {
                id: link.id,
                title: link.title,
                subtitle: link.subtitle,
                thumbnail: link.thumbnail,
            },
            MusicLinkKind::Artist => Self::Artist {
                id: link.id,
                title: link.title,
                subtitle: link.subtitle,
                thumbnail: link.thumbnail,
            },
            MusicLinkKind::Playlist => Self::Playlist {
                id: link.id,
                title: link.title,
                subtitle: link.subtitle,
                thumbnail: link.thumbnail,
            },
        }
    }

    pub fn into_link(self) -> Option<MusicLink> {
        match self {
            Self::Album {
                id,
                title,
                subtitle,
                thumbnail,
            } => Some(MusicLink {
                kind: MusicLinkKind::Album,
                id,
                title,
                subtitle,
                thumbnail,
            }),
            Self::Artist {
                id,
                title,
                subtitle,
                thumbnail,
            } => Some(MusicLink {
                kind: MusicLinkKind::Artist,
                id,
                title,
                subtitle,
                thumbnail,
            }),
            Self::Playlist {
                id,
                title,
                subtitle,
                thumbnail,
            } => Some(MusicLink {
                kind: MusicLinkKind::Playlist,
                id,
                title,
                subtitle,
                thumbnail,
            }),
            _ => None,
        }
    }

    pub fn key(&self) -> String {
        match self {
            Self::Song { track } => format!("song:{}", track.video_id),
            Self::Album { id, .. } => format!("album:{id}"),
            Self::Artist { id, .. } => format!("artist:{id}"),
            Self::Playlist { id, .. } => format!("playlist:{id}"),
            Self::Browse { id, params, .. } => format!("browse:{id}:{params}"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ShelfMore {
    Playlist { id: String },
    Browse { id: String, params: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicShelf {
    pub title: String,
    pub cards: Vec<MusicCard>,
    pub more: Option<ShelfMore>,
    pub grid: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeChip {
    pub label: String,
    pub params: String,
    pub selected: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicHome {
    pub shelves: Vec<MusicShelf>,
    pub chips: Vec<HomeChip>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchSuggestionQuery {
    pub text: String,
    pub history: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchSuggestions {
    pub queries: Vec<SearchSuggestionQuery>,
    pub items: Vec<MusicCard>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicTopResult {
    pub card: MusicCard,
    pub subtitle: String,
    pub thumbnail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radio_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radio_params: Option<String>,
    pub sub_items: Vec<MusicCard>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicBrowse {
    pub title: String,
    pub shelves: Vec<MusicShelf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtistRun {
    pub text: String,
    pub id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CollectionKind {
    Album,
    Playlist,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlaylistPrivacy {
    Public,
    Unlisted,
    #[default]
    Private,
}

impl PlaylistPrivacy {
    pub fn as_innertube(self) -> &'static str {
        match self {
            Self::Public => "PUBLIC",
            Self::Unlisted => "UNLISTED",
            Self::Private => "PRIVATE",
        }
    }

    pub fn parse_str(value: &str) -> Option<Self> {
        let trimmed = value.trim();
        match trimmed.to_ascii_uppercase().as_str() {
            "PUBLIC" => Some(Self::Public),
            "UNLISTED" => Some(Self::Unlisted),
            "PRIVATE" => Some(Self::Private),
            _ => match trimmed {
                "공개" => Some(Self::Public),
                "일부 공개" => Some(Self::Unlisted),
                "비공개" => Some(Self::Private),
                _ => None,
            },
        }
    }
}

/// Only the loading status is sent to the UI. Continuation tokens stay in the session cache.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistProgress {
    pub retry: bool,
    #[serde(skip)]
    pub(crate) token: String,
    #[serde(skip)]
    pub(crate) visited: std::collections::HashSet<String>,
    #[serde(skip)]
    pub(crate) paging: std::sync::Arc<tokio::sync::Mutex<()>>,
    #[serde(skip)]
    pub(crate) empty_pages: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicCollection {
    pub kind: CollectionKind,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub artist: String,
    pub artist_runs: Vec<ArtistRun>,
    pub thumbnail: Option<String>,
    pub tracks: Vec<Track>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playlist_progress: Option<PlaylistProgress>,
    pub editable: bool,
    pub saved: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub privacy: Option<PlaylistPrivacy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radio_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub radio_params: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicArtist {
    pub id: String,
    pub name: String,
    pub thumbnail: Option<String>,
    pub subscribers: String,
    pub monthly_listeners: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subscribed: Option<bool>,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shuffle_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shuffle_params: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radio_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radio_params: Option<String>,
    pub songs: Vec<Track>,
    pub songs_more: Option<ShelfMore>,
    pub shelves: Vec<MusicShelf>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicSearch {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_sections: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_result: Option<MusicTopResult>,
    pub videos: Vec<Track>,
    pub artists: Vec<MusicLink>,
    pub albums: Vec<MusicLink>,
    pub playlists: Vec<MusicLink>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryPlaylist {
    pub kind: MusicLinkKind,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub thumbnail: Option<String>,
    pub editable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicLibrary {
    pub playlists: Vec<LibraryPlaylist>,
    pub albums: Vec<MusicLink>,
    pub artists: Vec<MusicLink>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditablePlaylist {
    pub id: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuToggle {
    pub on: bool,
    pub token: String,
    pub undo_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackMenuInfo {
    pub album_id: Option<String>,
    pub artist_id: Option<String>,
    pub disliked: bool,
    pub library: Option<MenuToggle>,
    pub pin: Option<MenuToggle>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryTrack {
    #[serde(flatten)]
    pub track: Track,
    pub remove_token: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistorySection {
    pub title: String,
    pub tracks: Vec<HistoryTrack>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MoveTarget {
    After { after: String },
    Before { before: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayerStatus {
    Idle,
    Loading,
    Playing,
    Buffering,
    Paused,
    Ended,
    Error,
}

impl PlayerStatus {
    pub fn is_playing(self) -> bool {
        matches!(self, Self::Playing | Self::Buffering | Self::Loading)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PlaybackError {
    Account,
    Offline,
    Unavailable,
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerState {
    pub video_id: Option<String>,
    pub status: PlayerStatus,
    pub position_ms: u64,
    pub at: u64,
    pub duration_ms: u64,
    pub volume: u8,
    pub muted: bool,
    pub error: Option<PlaybackError>,
    pub ad: bool,
}

impl Default for PlayerState {
    fn default() -> Self {
        Self {
            video_id: None,
            status: PlayerStatus::Idle,
            position_ms: 0,
            at: 0,
            duration_ms: 0,
            volume: 100,
            muted: false,
            error: None,
            ad: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioQuality {
    #[default]
    High,
    Normal,
    Low,
}

impl AudioQuality {
    pub fn to_u8(self) -> u8 {
        match self {
            Self::High => 0,
            Self::Normal => 1,
            Self::Low => 2,
        }
    }

    pub fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Normal,
            2 => Self::Low,
            _ => Self::High,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayerKey {
    Next,
    Previous,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountStatus {
    pub connected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[cfg(test)]
pub(crate) mod prop_bridge {
    pub(crate) const MAX_RFC3339_UNIX_MS: u64 = super::MAX_RFC3339_UNIX_MS;

    pub(crate) fn format_unix_ms_iso(unix_ms: u64) -> String {
        super::format_unix_ms_iso(unix_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_unix_ms_iso_matches_rfc3339_utc_across_leap_years() {
        assert_eq!(format_unix_ms_iso(0), "1970-01-01T00:00:00.000Z");
        // 2000-02-29T23:59:59.999Z (400-year leap day)
        assert_eq!(
            format_unix_ms_iso(951_868_799_999),
            "2000-02-29T23:59:59.999Z"
        );
        // 2024-02-29T12:34:56.789Z (regular leap day)
        assert_eq!(
            format_unix_ms_iso(1_709_210_096_789),
            "2024-02-29T12:34:56.789Z"
        );
        // 2026-12-01T05:13:18.042Z
        assert_eq!(
            format_unix_ms_iso(1_796_101_998_042),
            "2026-12-01T05:13:18.042Z"
        );
        // 2100-03-01T00:00:00.000Z (non-leap century year skips Feb 29)
        assert_eq!(
            format_unix_ms_iso(4_107_542_400_000),
            "2100-03-01T00:00:00.000Z"
        );
        // BE-07: year >= 10000 clamps to 9999-12-31T23:59:59.999Z preserving 4-digit RFC 3339 & lexical sort.
        assert_eq!(
            format_unix_ms_iso(253_402_300_799_999),
            "9999-12-31T23:59:59.999Z"
        );
        assert_eq!(
            format_unix_ms_iso(253_402_300_800_000),
            "9999-12-31T23:59:59.999Z"
        );
        assert_eq!(format_unix_ms_iso(u64::MAX), "9999-12-31T23:59:59.999Z");
    }

    #[test]
    fn is_continuation_token_validates_length_and_safe_ascii_bytes() {
        assert!(is_continuation_token("a"));
        assert!(is_continuation_token(
            "4qmFsgI2EgtGRW11c2ljX2hvbWUaJ0VnWjJhV1JsYjNNZ0FEZ0JFNkFFQ0FnUUFBJTNEJTNEmgIOZW11c2ljX2hvbWVfbw%3D%3D"
        ));
        assert!(is_continuation_token("abcXYZ019-_=%+.+/"));
        assert!(is_continuation_token(&"A".repeat(4000)));

        assert!(!is_continuation_token(""));
        assert!(!is_continuation_token(&"A".repeat(4001)));
        assert!(!is_continuation_token("tok with space"));
        assert!(!is_continuation_token("tok\twith\ttab"));
        assert!(!is_continuation_token("tok\nnewline"));
        assert!(!is_continuation_token("tok\rreturn"));
        assert!(!is_continuation_token("tok\0null"));
        assert!(!is_continuation_token("tok\"quote"));
        assert!(!is_continuation_token("tok<script>"));
        assert!(!is_continuation_token("한글토큰"));
    }

    #[test]
    fn music_home_continuation_serializes_optionally_and_defaults_to_none() {
        let without = MusicHome {
            shelves: Vec::new(),
            chips: Vec::new(),
            continuation: None,
        };
        let without_json = serde_json::to_value(&without).unwrap();
        assert!(without_json.get("continuation").is_none());

        let with = MusicHome {
            shelves: Vec::new(),
            chips: Vec::new(),
            continuation: Some("4qmFsg+next/token=1%3D".to_string()),
        };
        let with_json = serde_json::to_value(&with).unwrap();
        assert_eq!(
            with_json.get("continuation").and_then(|v| v.as_str()),
            Some("4qmFsg+next/token=1%3D")
        );

        let decoded_missing: MusicHome =
            serde_json::from_str(r#"{"shelves":[],"chips":[]}"#).unwrap();
        assert_eq!(decoded_missing.continuation, None);

        let decoded_present: MusicHome =
            serde_json::from_str(r#"{"shelves":[],"chips":[],"continuation":"tok_2"}"#).unwrap();
        assert_eq!(decoded_present.continuation.as_deref(), Some("tok_2"));
    }
}
