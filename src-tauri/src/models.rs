use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TrackItem {
    #[serde(rename = "videoId")]
    pub video_id: String,
    #[serde(rename = "playlistId", default)]
    pub playlist_id: String,
    #[serde(rename = "itemType", default)]
    pub item_type: String,
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(rename = "durationText", default)]
    pub duration_text: String,
    #[serde(rename = "durationSec", default)]
    pub duration_sec: i64,
    #[serde(default)]
    pub thumbnail: String,
    #[serde(default)]
    pub queue_status: Option<String>,
    #[serde(rename = "lyricMatched", skip_serializing_if = "Option::is_none")]
    pub lyric_matched: Option<bool>,
    #[serde(rename = "lyricSnippet", skip_serializing_if = "Option::is_none")]
    pub lyric_snippet: Option<String>,
    #[serde(rename = "lyricSource", skip_serializing_if = "Option::is_none")]
    pub lyric_source: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueItem {
    pub id: i64,
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_text: String,
    pub duration_sec: i64,
    pub thumbnail_url: String,
    pub source_type: String,
    pub playlist_id: String,
    pub seed_video_id: String,
    pub status: String,
    pub priority_order: Option<i64>,
    pub retry_count: i64,
    pub error_note: String,
    pub created_at: String,
    pub played_at: Option<String>,
    #[serde(default)]
    pub is_banned: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlayerState {
    pub current_queue_id: Option<i64>,
    pub is_playing: bool,
    pub playback_time: f64,
    pub updated_at_ms: i64,
    pub server_now_ms: i64,
    pub shuffle_mode: bool,
    pub repeat_mode: String,
    pub autoradio_enabled: bool,
    pub autoradio_mode: String,
    pub autoradio_seed_video_id: String,
    pub autoradio_seed_label: String,
    pub command_seq: i64,
    pub last_command: String,
    pub last_error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub master_volume: f64,
    pub muted: bool,
    pub autoradio_buffer_size: i64,
    pub history_dedupe_limit: i64,
    pub max_playlist_import: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoRadioSeedInfo {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub mode: String,
    pub locked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueSnapshot {
    pub player_state: PlayerState,
    pub autoradio_seed: AutoRadioSeedInfo,
    pub current: Option<QueueItem>,
    pub requests: Vec<QueueItem>,
    pub autoradio: Vec<QueueItem>,
    pub history: Vec<QueueItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BannedSong {
    pub id: i64,
    pub video_id: String,
    pub song_key: String,
    pub title: String,
    pub artist: String,
    pub thumbnail_url: String,
    pub reason: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExploreSection {
    pub title: String,
    pub items: Vec<TrackItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaylistData {
    #[serde(rename = "playlistId")]
    pub playlist_id: String,
    pub title: String,
    pub author: String,
    pub thumbnail: String,
    #[serde(rename = "trackCount")]
    pub track_count: usize,
    pub items: Vec<TrackItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricLine {
    #[serde(rename = "timeMs")]
    pub time_ms: i64,
    pub text: String,
    #[serde(rename = "isBreak")]
    pub is_break: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricsResult {
    pub found: bool,
    pub synced: bool,
    #[serde(rename = "videoId")]
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub source: String,
    pub lines: Vec<LyricLine>,
    #[serde(rename = "plainLines")]
    pub plain_lines: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricsSearchItem {
    pub kind: String,
    #[serde(rename = "lrclibId")]
    pub lrclib_id: i64,
    #[serde(rename = "videoId")]
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    #[serde(rename = "durationSec")]
    pub duration_sec: i64,
    pub synced: bool,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecapMonthInfo {
    pub key: String,
    pub label: String,
    pub plays: i64,
    pub total: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecapPeakDay {
    pub date: String,
    pub label: String,
    pub plays: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecapVibe {
    pub badge: String,
    pub title: String,
    pub desc: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecapSummary {
    pub total_plays: i64,
    pub total_skips: i64,
    pub total_errors: i64,
    pub unique_songs: usize,
    pub unique_artists: usize,
    pub known_duration_sec: i64,
    pub duration_tracked_plays: i64,
    pub request_plays: i64,
    pub autoradio_plays: i64,
    pub skip_rate: i64,
    pub active_days: usize,
    pub peak_hour: Option<usize>,
    pub peak_hour_count: i64,
    pub peak_day: Option<RecapPeakDay>,
    pub vibe: RecapVibe,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecapTopSong {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub thumbnail_url: String,
    pub plays: i64,
    pub total_duration_sec: i64,
    pub queue_status: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecapTopArtist {
    pub artist: String,
    pub plays: i64,
    pub unique_tracks: usize,
    pub top_song: String,
    pub thumbnail_url: String,
    pub sample_video_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecapSkippedSong {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub thumbnail_url: String,
    pub skips: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecapData {
    pub selected_month: String,
    pub selected_month_label: String,
    pub current_month: String,
    pub months: Vec<RecapMonthInfo>,
    pub summary: RecapSummary,
    pub top_songs: Vec<RecapTopSong>,
    pub top_artists: Vec<RecapTopArtist>,
    pub top_skipped: Vec<RecapSkippedSong>,
    pub hourly_counts: Vec<i64>,
}
