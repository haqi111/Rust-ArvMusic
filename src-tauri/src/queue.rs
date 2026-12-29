use crate::db::Database;
use crate::models::{
    AutoRadioSeedInfo, BannedSong, QueueItem, QueueSnapshot, RecapData, RecapMonthInfo,
    RecapPeakDay, RecapSkippedSong, RecapSummary, RecapTopArtist, RecapTopSong, RecapVibe,
    TrackItem,
};
use crate::ytm::{is_valid_video_id, normalize_artist_tokens, normalize_song_key, YtmClient};
use anyhow::{anyhow, Result};
use chrono::{DateTime, FixedOffset, Timelike, Utc};
use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

static PLAYLIST_ID_RE: OnceLock<Regex> = OnceLock::new();
static WS_RE: OnceLock<Regex> = OnceLock::new();

fn playlist_id_re() -> &'static Regex {
    PLAYLIST_ID_RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9_-]{10,80}$").unwrap())
}

fn ws_re() -> &'static Regex {
    WS_RE.get_or_init(|| Regex::new(r"\s+").unwrap())
}

pub fn is_valid_playlist_id(id: &str) -> bool {
    playlist_id_re().is_match(id.trim())
}

pub fn clean_text(value: &str, max_len: usize) -> String {
    let normalized = ws_re().replace_all(value.trim(), " ").trim().to_string();
    if normalized.is_empty() {
        return String::new();
    }
    normalized.chars().take(max_len).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedYouTubeInput {
    Video {
        video_id: String,
        playlist_id: String,
    },
    Playlist {
        playlist_id: String,
    },
    Search {
        query: String,
    },
}

pub fn parse_youtube_input(input: &str) -> ParsedYouTubeInput {
    let mut raw = input.trim().to_string();
    if raw.is_empty() {
        return ParsedYouTubeInput::Search {
            query: String::new(),
        };
    }

    if is_valid_video_id(&raw) {
        return ParsedYouTubeInput::Video {
            video_id: raw,
            playlist_id: String::new(),
        };
    }

    let yt_prefix_re =
        Regex::new(r"(?i)^(?:www\.|m\.|music\.)?(?:youtube\.com|youtu\.be)/").unwrap();
    if !Regex::new(r"(?i)^https?://").unwrap().is_match(&raw) && yt_prefix_re.is_match(&raw) {
        raw = format!("https://{}", raw);
    }

    let Ok(parsed) = url::Url::parse(&raw) else {
        return ParsedYouTubeInput::Search { query: raw };
    };
    let Some(host_raw) = parsed.host_str() else {
        return ParsedYouTubeInput::Search { query: raw };
    };
    let host = host_raw.to_lowercase();
    let is_yt_host = host.contains("youtube.com")
        || host.contains("youtu.be")
        || host.contains("youtube-nocookie.com");
    if !is_yt_host {
        return ParsedYouTubeInput::Search { query: raw };
    }

    let mut video_id = String::new();
    let mut playlist_id = String::new();
    for (k, v) in parsed.query_pairs() {
        if k == "v" && is_valid_video_id(&v) {
            video_id = v.to_string();
        } else if k == "list" && is_valid_playlist_id(&v) {
            playlist_id = v.to_string();
        }
    }

    let path = parsed.path().trim_matches('/');
    if video_id.is_empty() && host.contains("youtu.be") && !path.is_empty() {
        if let Some(seg) = path.split('/').next() {
            if is_valid_video_id(seg) {
                video_id = seg.to_string();
            }
        }
    }
    if video_id.is_empty() {
        if let Some(cap) = Regex::new(r"^(?:embed|v|shorts|live)/([A-Za-z0-9_-]{11})")
            .unwrap()
            .captures(path)
        {
            video_id = cap[1].to_string();
        }
    }

    if !playlist_id.is_empty() && (video_id.is_empty() || path.starts_with("playlist")) {
        return ParsedYouTubeInput::Playlist { playlist_id };
    }
    if !video_id.is_empty() {
        return ParsedYouTubeInput::Video {
            video_id,
            playlist_id,
        };
    }
    if !playlist_id.is_empty() {
        return ParsedYouTubeInput::Playlist { playlist_id };
    }

    ParsedYouTubeInput::Search { query: raw }
}

pub fn build_ban_key(title: &str, artist: &str) -> String {
    let clean_title = normalize_song_key(title, artist);
    if clean_title.is_empty() {
        return String::new();
    }
    let primary = normalize_artist_tokens(artist).into_iter().next().unwrap_or_default();
    if primary.is_empty() {
        return String::new();
    }
    clean_title
}

#[derive(Default)]
pub struct BannedSets {
    pub video_ids: HashSet<String>,
    pub song_keys: HashSet<String>,
}

#[derive(Clone)]
pub struct QueueEngine {
    pub db: Arc<Database>,
    pub ytm: Arc<YtmClient>,
    autoradio_inflight: Arc<AtomicBool>,
}

struct AutoRadioInflightGuard(Arc<AtomicBool>);

impl Drop for AutoRadioInflightGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl QueueEngine {
    pub fn new(db: Arc<Database>, ytm: Arc<YtmClient>) -> Self {
        Self {
            db,
            ytm,
            autoradio_inflight: Arc::new(AtomicBool::new(false)),
        }
    }

    fn row_to_queue_item(row: &Row<'_>) -> rusqlite::Result<QueueItem> {
        Ok(QueueItem {
            id: row.get("id")?,
            video_id: row.get("video_id")?,
            title: row.get("title")?,
            artist: row.get("artist")?,
            album: row.get("album")?,
            duration_text: row.get("duration_text")?,
            duration_sec: row.get("duration_sec")?,
            thumbnail_url: row.get("thumbnail_url")?,
            source_type: row.get("source_type")?,
            playlist_id: row.get("playlist_id")?,
            seed_video_id: row.get("seed_video_id")?,
            status: row.get("status")?,
            priority_order: row.get("priority_order")?,
            retry_count: row.get("retry_count")?,
            error_note: row.get("error_note")?,
            created_at: row.get("created_at")?,
            played_at: row.get("played_at")?,
            is_banned: false,
        })
    }

    pub fn load_banned_sets(&self) -> BannedSets {
        let conn = self.db.lock();
        Self::load_banned_sets_conn(&conn)
    }

    fn load_banned_sets_conn(conn: &Connection) -> BannedSets {
        let mut out = BannedSets::default();
        if let Ok(mut stmt) = conn.prepare("SELECT video_id, song_key, title, artist FROM banned_songs")
        {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            }) {
                for (vid, sk, title, artist) in rows.flatten() {
                    if !vid.is_empty() {
                        out.video_ids.insert(vid);
                    }
                    let key = if sk.trim().is_empty() {
                        build_ban_key(&title, &artist)
                    } else {
                        sk
                    };
                    if !key.is_empty() {
                        out.song_keys.insert(key);
                    }
                }
            }
        }
        out
    }

    pub fn matches_banned_sets(
        sets: &BannedSets,
        video_id: &str,
        title: &str,
        artist: &str,
    ) -> bool {
        if !video_id.is_empty() && sets.video_ids.contains(video_id) {
            return true;
        }
        let bk = build_ban_key(title, artist);
        !bk.is_empty() && sets.song_keys.contains(&bk)
    }

    fn find_banned_match_conn(
        conn: &Connection,
        video_id: &str,
        title: &str,
        artist: &str,
    ) -> Option<BannedSong> {
        if let Ok(Some(song)) = conn
            .query_row(
                "SELECT id, video_id, song_key, title, artist, thumbnail_url, reason, created_at
                 FROM banned_songs WHERE video_id = ?1 LIMIT 1",
                params![video_id],
                |r| {
                    Ok(BannedSong {
                        id: r.get(0)?,
                        video_id: r.get(1)?,
                        song_key: r.get(2)?,
                        title: r.get(3)?,
                        artist: r.get(4)?,
                        thumbnail_url: r.get(5)?,
                        reason: r.get(6)?,
                        created_at: r.get(7)?,
                    })
                },
            )
            .optional()
        {
            return Some(song);
        }

        let bk = build_ban_key(title, artist);
        if !bk.is_empty() {
            if let Ok(Some(song)) = conn
                .query_row(
                    "SELECT id, video_id, song_key, title, artist, thumbnail_url, reason, created_at
                     FROM banned_songs WHERE song_key = ?1 LIMIT 1",
                    params![bk],
                    |r| {
                        Ok(BannedSong {
                            id: r.get(0)?,
                            video_id: r.get(1)?,
                            song_key: r.get(2)?,
                            title: r.get(3)?,
                            artist: r.get(4)?,
                            thumbnail_url: r.get(5)?,
                            reason: r.get(6)?,
                            created_at: r.get(7)?,
                        })
                    },
                )
                .optional()
            {
                return Some(song);
            }
        }
        None
    }

    pub fn active_video_id_map(&self) -> HashMap<String, String> {
        let conn = self.db.lock();
        let mut map = HashMap::new();
        if let Ok(mut stmt) =
            conn.prepare("SELECT video_id, status FROM queue_items WHERE status IN ('playing', 'pending')")
        {
            if let Ok(rows) =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            {
                for (vid, st) in rows.flatten() {
                    map.insert(vid, st);
                }
            }
        }
        map
    }

    pub fn annotate_tracks(&self, mut items: Vec<TrackItem>) -> Vec<TrackItem> {
        let active_map = self.active_video_id_map();
        let banned = self.load_banned_sets();
        for it in &mut items {
            let mut st = if !it.video_id.is_empty() {
                active_map.get(&it.video_id).cloned()
            } else {
                None
            };
            if st.is_none()
                && !it.video_id.is_empty()
                && Self::matches_banned_sets(&banned, &it.video_id, &it.title, &it.artist)
            {
                st = Some("banned".to_string());
            }
            it.queue_status = st;
        }
        items
    }

    pub async fn get_queue_snapshot(&self, auto_start_if_idle: bool) -> QueueSnapshot {
        let (mut state, mut current) = {
            let conn = self.db.lock();
            let mut st = Database::get_player_state_conn(&conn);
            let mut cur: Option<QueueItem> = None;
            if let Some(qid) = st.current_queue_id {
                let found = conn
                    .query_row(
                        "SELECT * FROM queue_items WHERE id = ?1",
                        params![qid],
                        Self::row_to_queue_item,
                    )
                    .optional()
                    .ok()
                    .flatten();
                if let Some(row) = found {
                    if row.status == "playing" {
                        cur = Some(row);
                    }
                }
                if cur.is_none() {
                    let _ = conn.execute(
                        "UPDATE player_state SET current_queue_id = NULL, is_playing = 0, playback_time = 0 WHERE id = 1",
                        [],
                    );
                    st = Database::get_player_state_conn(&conn);
                }
            }
            (st, cur)
        };

        if current.is_none() && auto_start_if_idle {
            let has_pending: bool = {
                let conn = self.db.lock();
                conn.query_row(
                    "SELECT COUNT(*) FROM queue_items WHERE status = 'pending'",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0)
                    > 0
            };
            if has_pending {
                current = self.advance_next(false, "played", None, false).await;
                state = self.db.get_player_state();
            }
        }

        let cur_vid = current
            .as_ref()
            .map(|c| c.video_id.clone())
            .unwrap_or_default();
        let active_seed = {
            let conn = self.db.lock();
            Self::resolve_active_seed_info_conn(&conn, &state, &cur_vid)
        };

        if state.autoradio_enabled {
            let target_buffer = self.db.get_settings().autoradio_buffer_size as usize;
            let (manual_count, pending_radios) = {
                let conn = self.db.lock();
                let mc: i64 = conn
                    .query_row(
                        "SELECT COUNT(*) FROM queue_items WHERE status = 'pending' AND source_type IN ('request','playlist')",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap_or(0);
                let mut pr = Vec::new();
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT seed_video_id FROM queue_items WHERE status = 'pending' AND source_type = 'autoradio' ORDER BY id ASC",
                ) {
                    if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                        for s in rows.flatten() {
                            pr.push(s);
                        }
                    }
                }
                (mc, pr)
            };

            let radio_count = pending_radios.len();
            let mut seed_drifted = false;
            if radio_count > 0 && !active_seed.video_id.is_empty() {
                let first_buf_seed = pending_radios[0].as_str();
                if state.autoradio_mode == "locked" {
                    seed_drifted = first_buf_seed != active_seed.video_id;
                } else if let Some(cur) = &current {
                    if cur.source_type != "autoradio" {
                        seed_drifted = first_buf_seed != cur.video_id;
                    }
                }
            }

            if manual_count == 0
                && (seed_drifted
                    || (radio_count < target_buffer
                        && (current.is_some()
                            || radio_count > 0
                            || !active_seed.video_id.is_empty())))
            {
                let engine_bg = self.clone();
                let seed_bg = active_seed.video_id.clone();
                tokio::spawn(async move {
                    let _ = engine_bg
                        .replenish_autoradio_buffer(seed_drifted, &seed_bg)
                        .await;
                });
            }
        }

        let conn = self.db.lock();
        let state = Database::get_player_state_conn(&conn);
        let requests = Self::query_items_conn(
            &conn,
            "SELECT * FROM queue_items
             WHERE status = 'pending' AND source_type IN ('request', 'playlist')
             ORDER BY COALESCE(priority_order, 999999) ASC, id ASC",
        );
        let autoradio = Self::query_items_conn(
            &conn,
            "SELECT * FROM queue_items
             WHERE status = 'pending' AND source_type = 'autoradio'
             ORDER BY id ASC",
        );
        let mut history = Self::query_items_conn(
            &conn,
            "SELECT * FROM queue_items
             WHERE status IN ('played', 'skipped', 'error')
             ORDER BY COALESCE(played_at, created_at) DESC, id DESC
             LIMIT 25",
        );

        let banned_sets = Self::load_banned_sets_conn(&conn);
        for hr in &mut history {
            hr.is_banned =
                Self::matches_banned_sets(&banned_sets, &hr.video_id, &hr.title, &hr.artist);
        }

        QueueSnapshot {
            player_state: state,
            autoradio_seed: active_seed,
            current,
            requests,
            autoradio,
            history,
        }
    }

    fn query_items_conn(conn: &Connection, sql: &str) -> Vec<QueueItem> {
        let mut out = Vec::new();
        if let Ok(mut stmt) = conn.prepare(sql) {
            if let Ok(rows) = stmt.query_map([], Self::row_to_queue_item) {
                for r in rows.flatten() {
                    out.push(r);
                }
            }
        }
        out
    }

    pub async fn enqueue_track(
        &self,
        track: TrackItem,
        source_type: &str,
        play_now: bool,
    ) -> Result<(QueueItem, bool)> {
        let video_id = track.video_id.trim().to_string();
        if !is_valid_video_id(&video_id) {
            return Err(anyhow!("Video ID YouTube tidak valid."));
        }

        let mut title = clean_text(&track.title, 140);
        if title.is_empty() {
            title = format!("YouTube Track ({})", video_id);
        }
        let artist = clean_text(&track.artist, 100);
        let album = clean_text(&track.album, 100);
        let duration_text = clean_text(&track.duration_text, 20);
        let duration_sec = track.duration_sec.max(0);
        let thumbnail = if track.thumbnail.trim().is_empty() {
            format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", video_id)
        } else {
            track.thumbnail.trim().to_string()
        };
        let playlist_id = track.playlist_id.trim().to_string();
        let stype = if matches!(source_type, "request" | "playlist") {
            source_type
        } else {
            "request"
        };

        enum Action {
            Promoted(i64),
            PlayExisting(i64),
            Inserted(i64, bool),
        }

        let action = {
            let conn = self.db.lock();
            if let Some(banned) =
                Self::find_banned_match_conn(&conn, &video_id, &title, &artist)
            {
                let suffix = if banned.reason.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", banned.reason)
                };
                return Err(anyhow!("Lagu \"{}\" sedang di-ban{}.", banned.title, suffix));
            }

            let existing = conn
                .query_row(
                    "SELECT * FROM queue_items WHERE video_id = ?1 AND status IN ('playing', 'pending') LIMIT 1",
                    params![video_id],
                    Self::row_to_queue_item,
                )
                .optional()?;

            if let Some(ex) = existing {
                if ex.status == "pending" && ex.source_type == "autoradio" {
                    conn.execute(
                        "UPDATE queue_items SET source_type = ?1, created_at = ?2 WHERE id = ?3",
                        params![stype, Utc::now().to_rfc3339(), ex.id],
                    )?;
                    Action::Promoted(ex.id)
                } else if play_now {
                    Action::PlayExisting(ex.id)
                } else {
                    return Err(anyhow!(
                        "Lagu \"{}\" sudah ada di antrean atau sedang diputar.",
                        ex.title
                    ));
                }
            } else {
                conn.execute(
                    "INSERT INTO queue_items (
                        video_id, title, artist, album, duration_text, duration_sec, thumbnail_url,
                        source_type, playlist_id, seed_video_id, status, created_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, '', 'pending', ?10)",
                    params![
                        video_id,
                        title,
                        artist,
                        album,
                        duration_text,
                        duration_sec,
                        thumbnail,
                        stype,
                        playlist_id,
                        Utc::now().to_rfc3339()
                    ],
                )?;
                let new_id = conn.last_insert_rowid();
                let _ = conn.execute(
                    "DELETE FROM queue_items WHERE status = 'pending' AND source_type = 'autoradio'",
                    [],
                );
                let state = Database::get_player_state_conn(&conn);
                Action::Inserted(new_id, state.current_queue_id.is_none())
            }
        };

        match action {
            Action::Promoted(id) => {
                if play_now {
                    let item = self.play_specific(id)?;
                    return Ok((item, true));
                }
                let is_idle = self.db.get_player_state().current_queue_id.is_none();
                if is_idle {
                    let _ = self.advance_next(false, "played", None, false).await;
                }
                let item = self.get_item_by_id(id)?;
                Ok((item, true))
            }
            Action::PlayExisting(id) => {
                let item = self.play_specific(id)?;
                Ok((item, false))
            }
            Action::Inserted(id, was_idle) => {
                if play_now {
                    let item = self.play_specific(id)?;
                    return Ok((item, false));
                }
                if was_idle {
                    let _ = self.advance_next(false, "played", None, false).await;
                }
                let item = self.get_item_by_id(id)?;
                Ok((item, false))
            }
        }
    }

    pub async fn enqueue_playlist(
        &self,
        playlist_id: &str,
        selected_video_ids: &[String],
    ) -> Result<(String, usize, usize, usize, Vec<QueueItem>)> {
        if !is_valid_playlist_id(playlist_id) {
            return Err(anyhow!("Playlist ID tidak valid."));
        }

        let cache_key = format!("playlist:{}", playlist_id);
        let pl_data = if let Some(cached) = self.db.get_cached_api(&cache_key) {
            cached
        } else {
            let fetched = self.ytm.get_playlist(playlist_id, 50).await?;
            if !fetched.items.is_empty() {
                self.db.put_cached_api(&cache_key, &fetched, 600);
            }
            fetched
        };

        if pl_data.items.is_empty() {
            return Err(anyhow!("Playlist kosong atau tidak ditemukan."));
        }

        let filter_set: Option<HashSet<&str>> = if selected_video_ids.is_empty() {
            None
        } else {
            Some(selected_video_ids.iter().map(|s| s.as_str()).collect())
        };
        let max_import = self.db.get_settings().max_playlist_import as usize;

        let mut added = Vec::new();
        let mut skipped_dup = 0usize;
        let mut skipped_banned = 0usize;
        let banned = self.load_banned_sets();

        for mut tr in pl_data.items {
            if added.len() >= max_import {
                break;
            }
            if tr.video_id.is_empty() {
                continue;
            }
            if let Some(ref f) = filter_set {
                if !f.contains(tr.video_id.as_str()) {
                    continue;
                }
            }
            if Self::matches_banned_sets(&banned, &tr.video_id, &tr.title, &tr.artist) {
                skipped_banned += 1;
                continue;
            }
            tr.playlist_id = playlist_id.to_string();
            match self.enqueue_track(tr, "playlist", false).await {
                Ok((item, _)) => added.push(item),
                Err(_) => skipped_dup += 1,
            }
        }

        if added.is_empty() {
            if skipped_banned > 0 && skipped_dup == 0 {
                return Err(anyhow!("Semua lagu pilihan dari playlist tersebut sedang di-ban."));
            }
            if skipped_banned > 0 {
                return Err(anyhow!(
                    "Semua lagu pilihan sudah ada di antrean atau sedang di-ban."
                ));
            }
            return Err(anyhow!("Semua lagu dari playlist tersebut sudah ada di antrean."));
        }

        let pl_title = clean_text(&pl_data.title, 80);
        Ok((pl_title, added.len(), skipped_dup, skipped_banned, added))
    }

    pub async fn advance_next(
        &self,
        mark_current_done: bool,
        done_status: &str,
        expected_queue_id: Option<i64>,
        from_natural_end: bool,
    ) -> Option<QueueItem> {
        enum AdvancePrep {
            Picked(QueueItem),
            NeedAutoRadio(String),
            RepeatAllOrDone,
        }

        let prep = {
            let conn = self.db.lock();
            let state = Database::get_player_state_conn(&conn);
            let current_id = state.current_queue_id;

            if let Some(exp) = expected_queue_id {
                if current_id != Some(exp) {
                    let cur = current_id.and_then(|id| {
                        conn.query_row(
                            "SELECT * FROM queue_items WHERE id = ?1 AND status = 'playing'",
                            params![id],
                            Self::row_to_queue_item,
                        )
                        .optional()
                        .ok()
                        .flatten()
                    });
                    return cur;
                }
            }

            if from_natural_end && state.repeat_mode == "one" {
                if let Some(cid) = current_id {
                    let now_ms = Utc::now().timestamp_millis();
                    let _ = conn.execute(
                        "UPDATE player_state
                         SET is_playing = 1, playback_time = 0, updated_at_ms = ?1,
                             command_seq = command_seq + 1, last_command = 'replay'
                         WHERE id = 1",
                        params![now_ms],
                    );
                    let cur = conn
                        .query_row(
                            "SELECT * FROM queue_items WHERE id = ?1",
                            params![cid],
                            Self::row_to_queue_item,
                        )
                        .optional()
                        .ok()
                        .flatten();
                    if let Some(ref c) = cur {
                        Self::record_playback_history_conn(&conn, c, "played", &Utc::now().to_rfc3339());
                    }
                    return cur;
                }
            }

            let mut last_seed_vid = String::new();
            if mark_current_done {
                if let Some(cid) = current_id {
                    let cur_info = conn
                        .query_row(
                            "SELECT * FROM queue_items WHERE id = ?1",
                            params![cid],
                            Self::row_to_queue_item,
                        )
                        .optional()
                        .ok()
                        .flatten();
                    if let Some(ref info) = cur_info {
                        if done_status != "error" {
                            last_seed_vid = info.video_id.clone();
                        }
                    }
                    let valid_done = match done_status {
                        "played" | "skipped" | "error" => done_status,
                        _ => "played",
                    };
                    let played_at = Utc::now().to_rfc3339();
                    let _ = conn.execute(
                        "UPDATE queue_items SET status = ?1, priority_order = NULL, played_at = ?2 WHERE id = ?3",
                        params![valid_done, played_at, cid],
                    );
                    if let Some(ref info) = cur_info {
                        Self::record_playback_history_conn(&conn, info, valid_done, &played_at);
                    }
                }
            }

            if let Some(next_manual) = Self::pick_next_manual_track_conn(&conn, state.shuffle_mode) {
                AdvancePrep::Picked(next_manual)
            } else if state.autoradio_enabled {
                let next_radio = conn
                    .query_row(
                        "SELECT * FROM queue_items WHERE status = 'pending' AND source_type = 'autoradio' ORDER BY id ASC LIMIT 1",
                        [],
                        Self::row_to_queue_item,
                    )
                    .optional()
                    .ok()
                    .flatten();
                if let Some(r) = next_radio {
                    AdvancePrep::Picked(r)
                } else {
                    AdvancePrep::NeedAutoRadio(last_seed_vid)
                }
            } else if state.repeat_mode == "all" {
                let _ = conn.execute(
                    "UPDATE queue_items SET status = 'pending'
                     WHERE status IN ('played', 'skipped')
                       AND source_type IN ('request', 'playlist')
                       AND video_id NOT IN (SELECT video_id FROM banned_songs)",
                    [],
                );
                if let Some(next_manual) = Self::pick_next_manual_track_conn(&conn, state.shuffle_mode) {
                    AdvancePrep::Picked(next_manual)
                } else {
                    AdvancePrep::RepeatAllOrDone
                }
            } else {
                AdvancePrep::RepeatAllOrDone
            }
        };

        let next_item = match prep {
            AdvancePrep::Picked(item) => Some(item),
            AdvancePrep::NeedAutoRadio(seed_vid) => {
                let _ = self.replenish_autoradio_buffer(false, &seed_vid).await;
                let conn = self.db.lock();
                conn.query_row(
                    "SELECT * FROM queue_items WHERE status = 'pending' AND source_type = 'autoradio' ORDER BY id ASC LIMIT 1",
                    [],
                    Self::row_to_queue_item,
                )
                .optional()
                .ok()
                .flatten()
            }
            AdvancePrep::RepeatAllOrDone => None,
        };

        let Some(next) = next_item else {
            let conn = self.db.lock();
            let now_ms = Utc::now().timestamp_millis();
            let _ = conn.execute(
                "UPDATE player_state
                 SET current_queue_id = NULL, is_playing = 0, playback_time = 0, updated_at_ms = ?1,
                     command_seq = command_seq + 1, last_command = 'stop'
                 WHERE id = 1",
                params![now_ms],
            );
            return None;
        };

        let is_autoradio = next.source_type == "autoradio";
        let next_vid = next.video_id.clone();
        let next_id = next.id;
        let autoradio_enabled = {
            let conn = self.db.lock();
            if !is_autoradio {
                let _ = conn.execute(
                    "DELETE FROM queue_items WHERE status = 'pending' AND source_type = 'autoradio'",
                    [],
                );
            }
            let _ = conn.execute(
                "UPDATE queue_items SET status = 'playing', priority_order = NULL, played_at = ?1 WHERE id = ?2",
                params![Utc::now().to_rfc3339(), next_id],
            );
            let now_ms = Utc::now().timestamp_millis();
            let _ = conn.execute(
                "UPDATE player_state
                 SET current_queue_id = ?1, is_playing = 1, playback_time = 0, updated_at_ms = ?2,
                     command_seq = command_seq + 1, last_command = 'load', last_error = ''
                 WHERE id = 1",
                params![next_id, now_ms],
            );
            Database::get_player_state_conn(&conn).autoradio_enabled
        };

        if is_autoradio && autoradio_enabled {
            let _ = self.replenish_autoradio_buffer(false, &next_vid).await;
        }

        self.get_item_by_id(next_id).ok()
    }

    pub async fn replenish_autoradio_buffer(
        &self,
        force_regenerate: bool,
        preferred_seed_video_id: &str,
    ) -> Result<Vec<QueueItem>> {
        if self
            .autoradio_inflight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Ok(vec![]);
        }
        let _inflight_guard = AutoRadioInflightGuard(self.autoradio_inflight.clone());

        let (state, settings, existing_count, mut seed_candidates, mut exclude_ids, mut exclude_song_keys) = {
            let conn = self.db.lock();
            let state = Database::get_player_state_conn(&conn);
            let settings = Database::get_settings_conn(&conn);
            if force_regenerate {
                let _ = conn.execute(
                    "DELETE FROM queue_items WHERE status = 'pending' AND source_type = 'autoradio'",
                    [],
                );
            }
            let existing: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM queue_items WHERE status = 'pending' AND source_type = 'autoradio'",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let seeds = Self::choose_seed_candidates_conn(&conn, &state, preferred_seed_video_id);
            let (ex_ids, ex_keys) =
                Self::build_exclusion_set_conn(&conn, settings.history_dedupe_limit);
            (state, settings, existing as usize, seeds, ex_ids, ex_keys)
        };

        let target_count = settings.autoradio_buffer_size as usize;
        if !force_regenerate && existing_count >= target_count {
            return Ok(vec![]);
        }

        if seed_candidates.is_empty() {
            if let Ok(sections) = self.ytm.explore().await {
                'outer: for sec in sections {
                    for it in sec.items {
                        if is_valid_video_id(&it.video_id) {
                            seed_candidates.push(it.video_id);
                            break 'outer;
                        }
                    }
                }
            }
        }

        let needed = target_count.saturating_sub(existing_count).max(1);
        let radio_mode = if state.autoradio_mode == "artist_radio" {
            "artist_radio"
        } else {
            "same_vibe"
        };

        let mut inserted = Vec::new();
        for seed_vid in seed_candidates {
            if inserted.len() >= needed {
                break;
            }
            if !is_valid_video_id(&seed_vid) {
                continue;
            }

            let cache_key = format!("radio_v3:{}:{}", radio_mode, seed_vid);
            let tracks: Vec<TrackItem> = if let Some(cached) = self.db.get_cached_api(&cache_key) {
                cached
            } else {
                let fetched = self.ytm.get_radio(&seed_vid, 30, radio_mode).await?;
                if !fetched.is_empty() {
                    self.db.put_cached_api(&cache_key, &fetched, 600);
                }
                fetched
            };

            if tracks.is_empty() {
                continue;
            }

            let conn = self.db.lock();
            for track in tracks {
                if inserted.len() >= needed {
                    break;
                }
                let vid = track.video_id.trim().to_string();
                if !is_valid_video_id(&vid) || vid == seed_vid || exclude_ids.contains(&vid) {
                    continue;
                }
                let title = {
                    let t = clean_text(&track.title, 140);
                    if t.is_empty() {
                        format!("Track {}", vid)
                    } else {
                        t
                    }
                };
                let artist = clean_text(&track.artist, 100);
                let sk = normalize_song_key(&title, &artist);
                if !sk.is_empty() && exclude_song_keys.contains(&sk) {
                    continue;
                }
                let album = clean_text(&track.album, 100);
                let dtext = clean_text(&track.duration_text, 20);
                let dsec = track.duration_sec.max(0);
                let thumb = if track.thumbnail.trim().is_empty() {
                    format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", vid)
                } else {
                    track.thumbnail.trim().to_string()
                };

                conn.execute(
                    "INSERT INTO queue_items (
                        video_id, title, artist, album, duration_text, duration_sec, thumbnail_url,
                        source_type, playlist_id, seed_video_id, status, created_at
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'autoradio', '', ?8, 'pending', ?9)",
                    params![
                        vid,
                        title,
                        artist,
                        album,
                        dtext,
                        dsec,
                        thumb,
                        seed_vid,
                        Utc::now().to_rfc3339()
                    ],
                )?;
                let new_id = conn.last_insert_rowid();
                exclude_ids.insert(vid);
                if !sk.is_empty() {
                    exclude_song_keys.insert(sk);
                }
                if let Ok(item) = conn.query_row(
                    "SELECT * FROM queue_items WHERE id = ?1",
                    params![new_id],
                    Self::row_to_queue_item,
                ) {
                    inserted.push(item);
                }
            }
        }

        Ok(inserted)
    }

    pub async fn handle_playback_error(
        &self,
        queue_item_id: i64,
        error_code: i64,
        note: &str,
    ) -> (bool, Option<QueueItem>, Option<QueueItem>) {
        let item_opt = self.get_item_by_id(queue_item_id).ok();
        let Some(item) = item_opt else {
            let next = self.advance_next(false, "played", None, false).await;
            return (false, None, next);
        };

        let is_embed_blocked = matches!(error_code, 101 | 150 | 153 | 2 | 5);
        if is_embed_blocked && item.retry_count < 1 {
            if let Some(alt) = self
                .ytm
                .find_alternative(&item.title, &item.artist, &[item.video_id.clone()])
                .await
            {
                if is_valid_video_id(&alt.video_id) {
                    let thumb = if alt.thumbnail.is_empty() {
                        format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", alt.video_id)
                    } else {
                        alt.thumbnail
                    };
                    let conn = self.db.lock();
                    let now_ms = Utc::now().timestamp_millis();
                    let _ = conn.execute(
                        "UPDATE queue_items
                         SET video_id = ?1, retry_count = retry_count + 1, error_note = ?2, thumbnail_url = ?3
                         WHERE id = ?4",
                        params![
                            alt.video_id,
                            format!("Auto-fallback dari {} (Error {})", item.video_id, error_code),
                            thumb,
                            queue_item_id
                        ],
                    );
                    let alt_msg = if matches!(error_code, 101 | 150 | 153) {
                        format!("Embed diblokir ({}), dialihkan ke versi alternatif.", error_code)
                    } else {
                        "Audio asli tidak tersedia, dialihkan ke versi alternatif.".to_string()
                    };
                    let _ = conn.execute(
                        "UPDATE player_state
                         SET is_playing = 1, playback_time = 0, updated_at_ms = ?1,
                             command_seq = command_seq + 1, last_command = 'load', last_error = ?2
                         WHERE id = 1",
                        params![now_ms, alt_msg],
                    );
                    if let Ok(updated) = conn.query_row(
                        "SELECT * FROM queue_items WHERE id = ?1",
                        params![queue_item_id],
                        Self::row_to_queue_item,
                    ) {
                        return (true, Some(updated), None);
                    }
                }
            }
        }

        {
            let conn = self.db.lock();
            let err_note = clean_text(
                if note.trim().is_empty() {
                    format!("YouTube Player Error {}", error_code)
                } else {
                    note.to_string()
                }
                .as_str(),
                160,
            );
            let _ = conn.execute(
                "UPDATE queue_items SET error_note = ?1 WHERE id = ?2",
                params![err_note, queue_item_id],
            );
        }

        let next = self
            .advance_next(true, "error", Some(queue_item_id), false)
            .await;
        (false, None, next)
    }

    pub fn play_specific(&self, queue_item_id: i64) -> Result<QueueItem> {
        let conn = self.db.lock();
        let target = conn
            .query_row(
                "SELECT * FROM queue_items WHERE id = ?1",
                params![queue_item_id],
                Self::row_to_queue_item,
            )
            .optional()?
            .ok_or_else(|| anyhow!("Item antrean tidak ditemukan."))?;

        let state = Database::get_player_state_conn(&conn);
        if let Some(cid) = state.current_queue_id {
            if cid != queue_item_id {
                let prev_row = conn
                    .query_row(
                        "SELECT * FROM queue_items WHERE id = ?1 AND status = 'playing'",
                        params![cid],
                        Self::row_to_queue_item,
                    )
                    .optional()?;
                let played_at = Utc::now().to_rfc3339();
                conn.execute(
                    "UPDATE queue_items SET status = 'played', played_at = ?1 WHERE id = ?2 AND status = 'playing'",
                    params![played_at, cid],
                )?;
                if let Some(prev) = prev_row {
                    Self::record_playback_history_conn(&conn, &prev, "played", &played_at);
                }
            }
        }

        if target.source_type != "autoradio" {
            conn.execute(
                "DELETE FROM queue_items WHERE status = 'pending' AND source_type = 'autoradio'",
                [],
            )?;
        }

        let now_ms = Utc::now().timestamp_millis();
        conn.execute(
            "UPDATE queue_items SET status = 'playing', priority_order = NULL, played_at = ?1 WHERE id = ?2",
            params![Utc::now().to_rfc3339(), queue_item_id],
        )?;
        conn.execute(
            "UPDATE player_state
             SET current_queue_id = ?1, is_playing = 1, playback_time = 0, updated_at_ms = ?2,
                 command_seq = command_seq + 1, last_command = 'load', last_error = ''
             WHERE id = 1",
            params![queue_item_id, now_ms],
        )?;

        Ok(conn.query_row(
            "SELECT * FROM queue_items WHERE id = ?1",
            params![queue_item_id],
            Self::row_to_queue_item,
        )?)
    }

    pub fn move_to_next(&self, queue_item_id: i64) -> Result<()> {
        let conn = self.db.lock();
        let status: Option<String> = conn
            .query_row(
                "SELECT status FROM queue_items WHERE id = ?1",
                params![queue_item_id],
                |r| r.get(0),
            )
            .optional()?;
        if status.as_deref() != Some("pending") {
            return Err(anyhow!(
                "Hanya lagu berstatus pending yang bisa dinaikkan ke antrean berikutnya."
            ));
        }

        let min_order: i64 = conn
            .query_row(
                "SELECT COALESCE(MIN(priority_order), 0) FROM queue_items WHERE status = 'pending' AND priority_order IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0);

        conn.execute(
            "UPDATE queue_items
             SET priority_order = ?1,
                 source_type = CASE WHEN source_type = 'autoradio' THEN 'request' ELSE source_type END
             WHERE id = ?2",
            params![min_order - 1, queue_item_id],
        )?;
        Ok(())
    }

    pub fn reorder_requests(&self, ordered_ids: &[i64]) -> Result<bool> {
        let mut conn = self.db.lock();
        let tx = conn.transaction()?;

        let mut current_ids = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT id FROM queue_items
                 WHERE status = 'pending' AND source_type IN ('request', 'playlist')
                 ORDER BY COALESCE(priority_order, 999999) ASC, id ASC",
            )?;
            let rows = stmt.query_map([], |r| r.get::<_, i64>(0))?;
            for id in rows.flatten() {
                current_ids.push(id);
            }
        }

        if current_ids.len() < 2 {
            tx.commit()?;
            return Ok(false);
        }

        let valid_set: HashSet<i64> = current_ids.iter().copied().collect();
        let mut final_order = Vec::new();
        let mut seen = HashSet::new();

        for &id in ordered_ids {
            if id > 0 && valid_set.contains(&id) && seen.insert(id) {
                final_order.push(id);
            }
        }
        for &id in &current_ids {
            if seen.insert(id) {
                final_order.push(id);
            }
        }

        if final_order == current_ids {
            tx.commit()?;
            return Ok(false);
        }

        {
            let mut upd = tx.prepare("UPDATE queue_items SET priority_order = ?1 WHERE id = ?2")?;
            for (idx, id) in final_order.iter().enumerate() {
                upd.execute(params![(idx as i64) + 1, id])?;
            }
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn play_previous(&self) -> Option<QueueItem> {
        let prev_id = {
            let conn = self.db.lock();
            let state = Database::get_player_state_conn(&conn);
            let candidates = Self::query_items_conn(
                &conn,
                "SELECT * FROM queue_items
                 WHERE status IN ('played', 'skipped')
                   AND video_id NOT IN (SELECT video_id FROM banned_songs)
                 ORDER BY COALESCE(played_at, created_at) DESC, id DESC
                 LIMIT 25",
            );
            let banned = Self::load_banned_sets_conn(&conn);
            let prev = candidates
                .into_iter()
                .find(|c| !Self::matches_banned_sets(&banned, &c.video_id, &c.title, &c.artist))?;

            if let Some(cid) = state.current_queue_id {
                let _ = conn.execute(
                    "UPDATE queue_items SET status = 'pending', priority_order = -99999 WHERE id = ?1",
                    params![cid],
                );
            }
            prev.id
        };
        self.play_specific(prev_id).ok()
    }

    pub fn clear_queue(&self, scope: &str) -> Result<()> {
        let conn = self.db.lock();
        if scope == "all" {
            conn.execute("DELETE FROM queue_items", [])?;
            let now_ms = Utc::now().timestamp_millis();
            conn.execute(
                "UPDATE player_state
                 SET current_queue_id = NULL, is_playing = 0, playback_time = 0, updated_at_ms = ?1,
                     command_seq = command_seq + 1, last_command = 'stop'
                 WHERE id = 1",
                params![now_ms],
            )?;
        } else if scope == "autoradio" {
            conn.execute(
                "DELETE FROM queue_items WHERE status = 'pending' AND source_type = 'autoradio'",
                [],
            )?;
        } else {
            conn.execute(
                "DELETE FROM queue_items WHERE status = 'pending' AND source_type IN ('request', 'playlist')",
                [],
            )?;
        }
        Ok(())
    }

    pub async fn remove_item(&self, id: i64) -> Result<()> {
        let is_current = {
            let conn = self.db.lock();
            Database::get_player_state_conn(&conn).current_queue_id == Some(id)
        };
        if is_current {
            self.advance_next(true, "skipped", Some(id), false).await;
        } else {
            let conn = self.db.lock();
            conn.execute("DELETE FROM queue_items WHERE id = ?1", params![id])?;
        }
        Ok(())
    }

    pub async fn ban_song(&self, track: TrackItem, reason: &str) -> Result<BannedSong> {
        let video_id = track.video_id.trim().to_string();
        if !is_valid_video_id(&video_id) {
            return Err(anyhow!("Video ID tidak valid untuk di-ban."));
        }

        let mut title = clean_text(&track.title, 140);
        let mut artist = clean_text(&track.artist, 100);
        let mut thumb = track.thumbnail.trim().to_string();

        if title.is_empty() {
            if let Ok(info) = self.ytm.get_track_info(&video_id).await {
                title = clean_text(&info.title, 140);
                if artist.is_empty() {
                    artist = clean_text(&info.artist, 100);
                }
                if thumb.is_empty() {
                    thumb = info.thumbnail;
                }
            }
        }
        if title.is_empty() {
            title = format!("YouTube Track ({})", video_id);
        }
        if thumb.is_empty() {
            thumb = format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", video_id);
        }

        let song_key = build_ban_key(&title, &artist);
        let clean_reason = clean_text(reason, 120);

        let (banned, current_matches) = {
            let conn = self.db.lock();
            conn.execute(
                "INSERT INTO banned_songs (video_id, song_key, title, artist, thumbnail_url, reason, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(video_id) DO UPDATE SET
                     song_key = excluded.song_key,
                     title = excluded.title,
                     artist = excluded.artist,
                     thumbnail_url = excluded.thumbnail_url,
                     reason = excluded.reason",
                params![
                    video_id,
                    song_key,
                    title,
                    artist,
                    thumb,
                    clean_reason,
                    Utc::now().to_rfc3339()
                ],
            )?;

            let pending = Self::query_items_conn(
                &conn,
                "SELECT * FROM queue_items WHERE status = 'pending'",
            );
            let sets = Self::load_banned_sets_conn(&conn);
            for p in pending {
                if Self::matches_banned_sets(&sets, &p.video_id, &p.title, &p.artist) {
                    let _ = conn.execute("DELETE FROM queue_items WHERE id = ?1", params![p.id]);
                }
            }

            let state = Database::get_player_state_conn(&conn);
            let mut cur_match = None;
            if let Some(cid) = state.current_queue_id {
                if let Ok(Some(cur)) = conn
                    .query_row(
                        "SELECT * FROM queue_items WHERE id = ?1 AND status = 'playing'",
                        params![cid],
                        Self::row_to_queue_item,
                    )
                    .optional()
                {
                    if Self::matches_banned_sets(&sets, &cur.video_id, &cur.title, &cur.artist) {
                        cur_match = Some(cur.id);
                    }
                }
            }

            let banned_row = conn.query_row(
                "SELECT id, video_id, song_key, title, artist, thumbnail_url, reason, created_at
                 FROM banned_songs WHERE video_id = ?1 LIMIT 1",
                params![video_id],
                |r| {
                    Ok(BannedSong {
                        id: r.get(0)?,
                        video_id: r.get(1)?,
                        song_key: r.get(2)?,
                        title: r.get(3)?,
                        artist: r.get(4)?,
                        thumbnail_url: r.get(5)?,
                        reason: r.get(6)?,
                        created_at: r.get(7)?,
                    })
                },
            )?;

            (banned_row, cur_match)
        };

        if let Some(cid) = current_matches {
            self.advance_next(true, "skipped", Some(cid), false).await;
        }

        Ok(banned)
    }

    pub fn unban_song(&self, id: i64) -> bool {
        let conn = self.db.lock();
        conn.execute("DELETE FROM banned_songs WHERE id = ?1", params![id])
            .map(|n| n > 0)
            .unwrap_or(false)
    }

    pub fn list_banned_songs(&self) -> Vec<BannedSong> {
        let conn = self.db.lock();
        let mut out = Vec::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT id, video_id, song_key, title, artist, thumbnail_url, reason, created_at
             FROM banned_songs ORDER BY id DESC",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok(BannedSong {
                    id: r.get(0)?,
                    video_id: r.get(1)?,
                    song_key: r.get(2)?,
                    title: r.get(3)?,
                    artist: r.get(4)?,
                    thumbnail_url: r.get(5)?,
                    reason: r.get(6)?,
                    created_at: r.get(7)?,
                })
            }) {
                for row in rows.flatten() {
                    out.push(row);
                }
            }
        }
        out
    }

    pub fn get_item_by_id(&self, id: i64) -> Result<QueueItem> {
        let conn = self.db.lock();
        Ok(conn.query_row(
            "SELECT * FROM queue_items WHERE id = ?1",
            params![id],
            Self::row_to_queue_item,
        )?)
    }

    fn pick_next_manual_track_conn(conn: &Connection, shuffle: bool) -> Option<QueueItem> {
        if let Ok(Some(prio)) = conn
            .query_row(
                "SELECT * FROM queue_items
                 WHERE status = 'pending' AND source_type IN ('request', 'playlist') AND priority_order IS NOT NULL
                 ORDER BY priority_order ASC, id ASC LIMIT 1",
                [],
                Self::row_to_queue_item,
            )
            .optional()
        {
            return Some(prio);
        }

        let sql = if shuffle {
            "SELECT * FROM queue_items WHERE status = 'pending' AND source_type IN ('request', 'playlist') ORDER BY RANDOM() LIMIT 1"
        } else {
            "SELECT * FROM queue_items WHERE status = 'pending' AND source_type IN ('request', 'playlist') ORDER BY id ASC LIMIT 1"
        };
        conn.query_row(sql, [], Self::row_to_queue_item)
            .optional()
            .ok()
            .flatten()
    }

    fn resolve_active_seed_info_conn(
        conn: &Connection,
        state: &crate::models::PlayerState,
        preferred_seed_video_id: &str,
    ) -> AutoRadioSeedInfo {
        let mode = state.autoradio_mode.clone();
        let locked_seed = state.autoradio_seed_video_id.trim();
        let locked_label = state.autoradio_seed_label.trim();

        let pick_by_vid = |vid: &str| -> Option<(String, String, String)> {
            if !is_valid_video_id(vid) {
                return None;
            }
            let row = conn
                .query_row(
                    "SELECT video_id, title, artist FROM queue_items WHERE video_id = ?1 ORDER BY id DESC LIMIT 1",
                    params![vid],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
                )
                .optional()
                .ok()
                .flatten();
            Some(row.unwrap_or_else(|| (vid.to_string(), vid.to_string(), String::new())))
        };

        let mut resolved: Option<(String, String, String)> = None;

        if mode == "locked" && is_valid_video_id(locked_seed) {
            resolved = pick_by_vid(locked_seed);
            if let Some(ref mut r) = resolved {
                if !locked_label.is_empty() && r.1 == locked_seed {
                    r.1 = locked_label.to_string();
                }
            }
        } else if mode == "last_request" {
            resolved = conn
                .query_row(
                    "SELECT video_id, title, artist FROM queue_items
                     WHERE source_type IN ('request', 'playlist') AND status IN ('playing', 'played', 'skipped')
                     ORDER BY CASE WHEN status = 'playing' THEN 0 ELSE 1 END, COALESCE(played_at, created_at) DESC, id DESC
                     LIMIT 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .ok()
                .flatten();
        }

        if resolved.is_none() && !preferred_seed_video_id.is_empty() {
            resolved = pick_by_vid(preferred_seed_video_id);
        }
        if resolved.is_none() {
            resolved = conn
                .query_row(
                    "SELECT video_id, title, artist FROM queue_items WHERE status = 'playing' LIMIT 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .ok()
                .flatten();
        }
        if resolved.is_none() {
            resolved = conn
                .query_row(
                    "SELECT video_id, title, artist FROM queue_items
                     WHERE status IN ('played', 'skipped')
                     ORDER BY COALESCE(played_at, created_at) DESC, id DESC LIMIT 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .ok()
                .flatten();
        }
        if resolved.is_none() {
            resolved = conn
                .query_row(
                    "SELECT video_id, title, artist FROM queue_items
                     WHERE source_type IN ('request', 'playlist') AND status != 'error'
                     ORDER BY id DESC LIMIT 1",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .ok()
                .flatten();
        }

        let (vid, title, artist) = resolved.unwrap_or_default();
        AutoRadioSeedInfo {
            video_id: vid,
            title,
            artist,
            mode: mode.clone(),
            locked: mode == "locked" && is_valid_video_id(locked_seed),
        }
    }

    fn choose_seed_candidates_conn(
        conn: &Connection,
        state: &crate::models::PlayerState,
        preferred_seed_video_id: &str,
    ) -> Vec<String> {
        let mut candidates = Vec::new();
        if state.autoradio_mode == "locked" && is_valid_video_id(&state.autoradio_seed_video_id) {
            candidates.push(state.autoradio_seed_video_id.clone());
        } else if state.autoradio_mode == "last_request" {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT video_id FROM queue_items
                 WHERE source_type IN ('request', 'playlist') AND status IN ('playing', 'played', 'skipped')
                 ORDER BY CASE WHEN status = 'playing' THEN 0 ELSE 1 END, COALESCE(played_at, created_at) DESC, id DESC
                 LIMIT 3",
            ) {
                if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                    for v in rows.flatten() {
                        candidates.push(v);
                    }
                }
            }
        }

        if !preferred_seed_video_id.is_empty() {
            candidates.push(preferred_seed_video_id.to_string());
        }
        if let Ok(Some(playing_vid)) = conn
            .query_row(
                "SELECT video_id FROM queue_items WHERE status = 'playing' LIMIT 1",
                [],
                |r| r.get::<_, String>(0),
            )
            .optional()
        {
            candidates.push(playing_vid);
        }

        for sql in [
            "SELECT video_id FROM queue_items WHERE status IN ('played', 'skipped') ORDER BY COALESCE(played_at, created_at) DESC, id DESC LIMIT 4",
            "SELECT video_id FROM queue_items WHERE source_type IN ('request', 'playlist') AND status != 'error' ORDER BY id DESC LIMIT 2",
        ] {
            if let Ok(mut stmt) = conn.prepare(sql) {
                if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                    for v in rows.flatten() {
                        candidates.push(v);
                    }
                }
            }
        }

        let mut seen = HashSet::new();
        candidates
            .into_iter()
            .filter(|v| is_valid_video_id(v) && seen.insert(v.clone()))
            .collect()
    }

    fn build_exclusion_set_conn(
        conn: &Connection,
        history_limit: i64,
    ) -> (HashSet<String>, HashSet<String>) {
        let mut video_ids = HashSet::new();
        let mut song_keys = HashSet::new();

        for sql in [
            "SELECT video_id, title, artist FROM queue_items WHERE status IN ('pending', 'playing')",
            "SELECT video_id, title, artist FROM banned_songs",
        ] {
            if let Ok(mut stmt) = conn.prepare(sql) {
                if let Ok(rows) = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                }) {
                    for (vid, title, artist) in rows.flatten() {
                        video_ids.insert(vid);
                        let sk = normalize_song_key(&title, &artist);
                        if !sk.is_empty() {
                            song_keys.insert(sk);
                        }
                    }
                }
            }
        }

        if let Ok(mut stmt) = conn.prepare(
            "SELECT video_id, title, artist FROM queue_items
             WHERE status IN ('played', 'skipped', 'error')
             ORDER BY COALESCE(played_at, created_at) DESC, id DESC LIMIT ?1",
        ) {
            if let Ok(rows) = stmt.query_map(params![history_limit], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            }) {
                for (vid, title, artist) in rows.flatten() {
                    video_ids.insert(vid);
                    let sk = normalize_song_key(&title, &artist);
                    if !sk.is_empty() {
                        song_keys.insert(sk);
                    }
                }
            }
        }

        (video_ids, song_keys)
    }

    fn record_playback_history_conn(
        conn: &Connection,
        item: &QueueItem,
        outcome: &str,
        played_at: &str,
    ) {
        if item.video_id.trim().is_empty() {
            return;
        }
        let valid_outcome = match outcome {
            "played" | "skipped" | "error" => outcome,
            _ => "played",
        };
        let _ = conn.execute(
            "INSERT INTO playback_history (
                queue_item_id, video_id, title, artist, album, duration_sec, thumbnail_url,
                source_type, outcome, played_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                item.id,
                item.video_id,
                item.title,
                item.artist,
                item.album,
                item.duration_sec.max(0),
                item.thumbnail_url,
                item.source_type,
                valid_outcome,
                played_at
            ],
        );
    }

    pub fn get_recap(&self, month: Option<&str>, tz_offset_minutes: i32) -> RecapData {
        let tz_min = tz_offset_minutes.clamp(-720, 840);
        let offset = FixedOffset::east_opt(tz_min * 60).unwrap_or_else(|| FixedOffset::east_opt(0).unwrap());
        let current_month_key = Utc::now().with_timezone(&offset).format("%Y-%m").to_string();

        let conn = self.db.lock();
        let active_map = {
            let mut map = HashMap::new();
            if let Ok(mut stmt) = conn.prepare("SELECT video_id, status FROM queue_items WHERE status IN ('playing', 'pending')") {
                if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
                    for (vid, st) in rows.flatten() {
                        map.insert(vid, st);
                    }
                }
            }
            map
        };
        let banned_sets = Self::load_banned_sets_conn(&conn);

        struct HistRow {
            video_id: String,
            title: String,
            artist: String,
            duration_sec: i64,
            thumbnail_url: String,
            source_type: String,
            outcome: String,
            ym: String,
            local_day: String,
            local_hour: usize,
        }

        let mut all_rows = Vec::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT video_id, title, artist, duration_sec, thumbnail_url, source_type, outcome, played_at
             FROM playback_history WHERE played_at != '' ORDER BY played_at ASC, id ASC",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                ))
            }) {
                for (vid, title, artist, dur, thumb, stype, outcome, pat) in rows.flatten() {
                    if let Ok(dt) = DateTime::parse_from_rfc3339(&pat) {
                        let local = dt.with_timezone(&offset);
                        all_rows.push(HistRow {
                            video_id: vid,
                            title,
                            artist,
                            duration_sec: dur.max(0),
                            thumbnail_url: thumb,
                            source_type: stype,
                            outcome,
                            ym: local.format("%Y-%m").to_string(),
                            local_day: local.format("%Y-%m-%d").to_string(),
                            local_hour: local.hour() as usize,
                        });
                    }
                }
            }
        }

        let mut month_agg: HashMap<String, (i64, i64)> = HashMap::new();
        for r in &all_rows {
            let entry = month_agg.entry(r.ym.clone()).or_insert((0, 0));
            if r.outcome == "played" {
                entry.0 += 1;
            }
            entry.1 += 1;
        }
        let mut months: Vec<RecapMonthInfo> = month_agg
            .into_iter()
            .map(|(ym, (plays, total))| RecapMonthInfo {
                label: format_month_label(&ym),
                key: ym,
                plays,
                total,
            })
            .collect();
        months.sort_by(|a, b| b.key.cmp(&a.key));

        let has_current_plays = months
            .iter()
            .any(|m| m.key == current_month_key && m.plays > 0);

        let req_month = month.unwrap_or("").trim();
        let selected_month = if req_month == "all" {
            "all".to_string()
        } else if Regex::new(r"^\d{4}-\d{2}$").unwrap().is_match(req_month) {
            req_month.to_string()
        } else if has_current_plays || months.is_empty() {
            current_month_key.clone()
        } else {
            months[0].key.clone()
        };

        let mut total_plays = 0i64;
        let mut total_skips = 0i64;
        let mut total_errors = 0i64;
        let mut known_duration_sec = 0i64;
        let mut duration_tracked_plays = 0i64;
        let mut request_plays = 0i64;
        let mut autoradio_plays = 0i64;

        struct SongAcc {
            video_id: String,
            title: String,
            artist: String,
            thumbnail_url: String,
            plays: i64,
            total_duration_sec: i64,
        }
        struct ArtistAcc {
            artist: String,
            plays: i64,
            track_counts: HashMap<String, i64>,
            thumbnail_url: String,
            sample_video_id: String,
        }
        let mut songs_map: HashMap<String, SongAcc> = HashMap::new();
        let mut artists_map: HashMap<String, ArtistAcc> = HashMap::new();
        let mut skipped_map: HashMap<String, RecapSkippedSong> = HashMap::new();
        let mut day_counts: HashMap<String, i64> = HashMap::new();
        let mut hourly_counts = vec![0i64; 24];

        for r in all_rows
            .into_iter()
            .filter(|r| selected_month == "all" || r.ym == selected_month)
        {
            let thumb = if r.thumbnail_url.trim().is_empty() && !r.video_id.is_empty() {
                format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", r.video_id)
            } else {
                r.thumbnail_url
            };
            match r.outcome.as_str() {
                "played" => {
                    total_plays += 1;
                    if r.duration_sec > 0 {
                        known_duration_sec += r.duration_sec;
                        duration_tracked_plays += 1;
                    }
                    if r.source_type == "autoradio" {
                        autoradio_plays += 1;
                    } else {
                        request_plays += 1;
                    }
                    *day_counts.entry(r.local_day).or_insert(0) += 1;
                    if r.local_hour < 24 {
                        hourly_counts[r.local_hour] += 1;
                    }

                    let s_ent = songs_map.entry(r.video_id.clone()).or_insert(SongAcc {
                        video_id: r.video_id.clone(),
                        title: r.title.clone(),
                        artist: r.artist.clone(),
                        thumbnail_url: thumb.clone(),
                        plays: 0,
                        total_duration_sec: 0,
                    });
                    s_ent.plays += 1;
                    s_ent.total_duration_sec += r.duration_sec;
                    if s_ent.artist.is_empty() && !r.artist.is_empty() {
                        s_ent.artist = r.artist.clone();
                    }
                    if !thumb.is_empty() {
                        s_ent.thumbnail_url = thumb.clone();
                    }

                    let artist_clean = r.artist.trim();
                    if !artist_clean.is_empty() {
                        let ak = artist_clean.to_lowercase();
                        let a_ent = artists_map.entry(ak).or_insert(ArtistAcc {
                            artist: artist_clean.to_string(),
                            plays: 0,
                            track_counts: HashMap::new(),
                            thumbnail_url: thumb.clone(),
                            sample_video_id: r.video_id.clone(),
                        });
                        a_ent.plays += 1;
                        *a_ent.track_counts.entry(r.title.clone()).or_insert(0) += 1;
                        if a_ent.thumbnail_url.is_empty() && !thumb.is_empty() {
                            a_ent.thumbnail_url = thumb;
                            a_ent.sample_video_id = r.video_id;
                        }
                    }
                }
                "skipped" => {
                    total_skips += 1;
                    let sk_ent = skipped_map
                        .entry(r.video_id.clone())
                        .or_insert(RecapSkippedSong {
                            video_id: r.video_id,
                            title: r.title,
                            artist: r.artist,
                            thumbnail_url: thumb,
                            skips: 0,
                        });
                    sk_ent.skips += 1;
                }
                "error" => total_errors += 1,
                _ => {}
            }
        }

        let unique_songs = songs_map.len();
        let unique_artists = artists_map.len();

        let mut top_songs: Vec<RecapTopSong> = songs_map
            .into_values()
            .map(|s| {
                let mut qst = active_map.get(&s.video_id).cloned();
                if qst.is_none()
                    && Self::matches_banned_sets(&banned_sets, &s.video_id, &s.title, &s.artist)
                {
                    qst = Some("banned".to_string());
                }
                RecapTopSong {
                    video_id: s.video_id,
                    title: s.title,
                    artist: s.artist,
                    thumbnail_url: s.thumbnail_url,
                    plays: s.plays,
                    total_duration_sec: s.total_duration_sec,
                    queue_status: qst,
                }
            })
            .collect();
        top_songs.sort_by(|a, b| {
            b.plays
                .cmp(&a.plays)
                .then_with(|| b.total_duration_sec.cmp(&a.total_duration_sec))
                .then_with(|| a.title.cmp(&b.title))
        });
        top_songs.truncate(10);

        let mut top_artists: Vec<RecapTopArtist> = artists_map
            .into_values()
            .map(|a| {
                let unique_tracks = a.track_counts.len();
                let top_song = a
                    .track_counts
                    .into_iter()
                    .max_by(|x, y| x.1.cmp(&y.1).then_with(|| y.0.cmp(&x.0)))
                    .map(|(t, _)| t)
                    .unwrap_or_default();
                RecapTopArtist {
                    artist: a.artist,
                    plays: a.plays,
                    unique_tracks,
                    top_song,
                    thumbnail_url: a.thumbnail_url,
                    sample_video_id: a.sample_video_id,
                }
            })
            .collect();
        top_artists.sort_by(|a, b| {
            b.plays
                .cmp(&a.plays)
                .then_with(|| b.unique_tracks.cmp(&a.unique_tracks))
                .then_with(|| a.artist.cmp(&b.artist))
        });
        top_artists.truncate(6);

        let mut top_skipped: Vec<RecapSkippedSong> = skipped_map.into_values().collect();
        top_skipped.sort_by(|a, b| b.skips.cmp(&a.skips).then_with(|| a.title.cmp(&b.title)));
        top_skipped.truncate(3);

        let mut peak_hour = None;
        let mut peak_hour_count = 0i64;
        if total_plays > 0 {
            for (hr, &cnt) in hourly_counts.iter().enumerate() {
                if cnt > peak_hour_count {
                    peak_hour_count = cnt;
                    peak_hour = Some(hr);
                }
            }
        }

        let peak_day = day_counts
            .iter()
            .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
            .map(|(date, &plays)| RecapPeakDay {
                label: format_date_label(date),
                date: date.clone(),
                plays,
            });

        let total_outcomes = total_plays + total_skips;
        let skip_rate = if total_outcomes > 0 {
            ((total_skips as f64 / total_outcomes as f64) * 100.0).round() as i64
        } else {
            0
        };
        let top_song_plays = top_songs.first().map(|s| s.plays).unwrap_or(0);
        let vibe = compute_recap_vibe(
            total_plays,
            unique_songs,
            unique_artists,
            request_plays,
            autoradio_plays,
            skip_rate,
            top_song_plays,
            peak_hour,
        );

        let selected_month_label = if selected_month == "all" {
            "Semua Waktu".to_string()
        } else {
            format_month_label(&selected_month)
        };

        RecapData {
            selected_month,
            selected_month_label,
            current_month: current_month_key,
            months,
            summary: RecapSummary {
                total_plays,
                total_skips,
                total_errors,
                unique_songs,
                unique_artists,
                known_duration_sec,
                duration_tracked_plays,
                request_plays,
                autoradio_plays,
                skip_rate,
                active_days: day_counts.len(),
                peak_hour,
                peak_hour_count,
                peak_day,
                vibe,
            },
            top_songs,
            top_artists,
            top_skipped,
            hourly_counts,
        }
    }
}

fn format_month_label(ym: &str) -> String {
    let parts: Vec<&str> = ym.split('-').collect();
    if parts.len() != 2 {
        return ym.to_string();
    }
    let name = match parts[1] {
        "01" => "Januari",
        "02" => "Februari",
        "03" => "Maret",
        "04" => "April",
        "05" => "Mei",
        "06" => "Juni",
        "07" => "Juli",
        "08" => "Agustus",
        "09" => "September",
        "10" => "Oktober",
        "11" => "November",
        "12" => "Desember",
        other => other,
    };
    format!("{} {}", name, parts[0])
}

fn format_date_label(ymd: &str) -> String {
    let parts: Vec<&str> = ymd.split('-').collect();
    if parts.len() != 3 {
        return ymd.to_string();
    }
    let name = match parts[1] {
        "01" => "Jan",
        "02" => "Feb",
        "03" => "Mar",
        "04" => "Apr",
        "05" => "Mei",
        "06" => "Jun",
        "07" => "Jul",
        "08" => "Agu",
        "09" => "Sep",
        "10" => "Okt",
        "11" => "Nov",
        "12" => "Des",
        other => other,
    };
    let day = parts[2].trim_start_matches('0');
    format!("{} {} {}", if day.is_empty() { "0" } else { day }, name, parts[0])
}

fn compute_recap_vibe(
    total_plays: i64,
    unique_songs: usize,
    unique_artists: usize,
    request_plays: i64,
    autoradio_plays: i64,
    skip_rate: i64,
    top_song_plays: i64,
    peak_hour: Option<usize>,
) -> RecapVibe {
    if total_plays == 0 {
        return RecapVibe {
            badge: "Standby".into(),
            title: "Belum Ada Jejak Musik".into(),
            desc: "Putar atau antrekan lagu dulu untuk membuka Recap periode ini.".into(),
        };
    }
    if top_song_plays >= 4 && (top_song_plays as f64 / total_plays as f64) >= 0.08 {
        return RecapVibe {
            badge: "Replay Addict".into(),
            title: "Lagu Andalan Favorit".into(),
            desc: format!(
                "Ada lagu favorit yang diputar ulang {}x dan jadi anthem sesi kamu.",
                top_song_plays
            ),
        };
    }
    if (autoradio_plays as f64) > (request_plays as f64) * 1.5 {
        return RecapVibe {
            badge: "Auto-Radio Explorer".into(),
            title: "Mengalir Bareng YT Music".into(),
            desc: "Sebagian besar lagu berasal dari kurasi otomatis Auto-Radio yang nyambung terus.".into(),
        };
    }
    if skip_rate >= 30 {
        return RecapVibe {
            badge: "Mood Switcher".into(),
            title: "Cepat Ganti Suasana".into(),
            desc: format!(
                "Skip rate mencapai {}% — selalu cari lagu berikutnya yang paling pas.",
                skip_rate
            ),
        };
    }
    if matches!(peak_hour, Some(h) if h >= 21 || h <= 4) {
        return RecapVibe {
            badge: "Night Owl".into(),
            title: "Sesi Larut Malam".into(),
            desc: "Puncak pemutaran musik terjadi di jam malam hingga dini hari.".into(),
        };
    }
    if unique_artists >= 15 && (unique_songs as f64 / total_plays as f64) >= 0.6 {
        return RecapVibe {
            badge: "Genre Hopper".into(),
            title: "Eksplorasi Banyak Artis".into(),
            desc: format!(
                "{} artis berbeda diputar sepanjang periode ini dengan variasi lagu tinggi.",
                unique_artists
            ),
        };
    }
    RecapVibe {
        badge: "Steady Selector".into(),
        title: "Playlist Pilihan Pas".into(),
        desc: "Ritme lagu pilihan dan Auto-Radio berjalan seimbang tanpa banyak skip.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_youtube_input_variants() {
        assert_eq!(
            parse_youtube_input("dQw4w9WgXcQ"),
            ParsedYouTubeInput::Video {
                video_id: "dQw4w9WgXcQ".into(),
                playlist_id: "".into(),
            }
        );
        assert_eq!(
            parse_youtube_input("https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=RDAMVMdQw4w9WgXcQ"),
            ParsedYouTubeInput::Video {
                video_id: "dQw4w9WgXcQ".into(),
                playlist_id: "RDAMVMdQw4w9WgXcQ".into(),
            }
        );
        assert_eq!(
            parse_youtube_input("https://youtu.be/dQw4w9WgXcQ?t=42"),
            ParsedYouTubeInput::Video {
                video_id: "dQw4w9WgXcQ".into(),
                playlist_id: "".into(),
            }
        );
        assert_eq!(
            parse_youtube_input("https://www.youtube.com/shorts/dQw4w9WgXcQ"),
            ParsedYouTubeInput::Video {
                video_id: "dQw4w9WgXcQ".into(),
                playlist_id: "".into(),
            }
        );
        assert_eq!(
            parse_youtube_input("https://music.youtube.com/playlist?list=PL1234567890ABCDEF"),
            ParsedYouTubeInput::Playlist {
                playlist_id: "PL1234567890ABCDEF".into(),
            }
        );
        assert_eq!(
            parse_youtube_input("tulus hati hati di jalan"),
            ParsedYouTubeInput::Search {
                query: "tulus hati hati di jalan".into(),
            }
        );
    }

    #[tokio::test]
    async fn test_queue_priority_ban_and_recap() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let ytm = Arc::new(YtmClient::new().unwrap());
        let engine = QueueEngine::new(db.clone(), ytm);

        // Disable autoradio so offline tests don't hit network
        {
            let conn = db.lock();
            conn.execute("UPDATE player_state SET autoradio_enabled = 0 WHERE id = 1", [])
                .unwrap();
        }

        let t1 = TrackItem {
            video_id: "aaaaaaaaaaa".into(),
            title: "First Song".into(),
            artist: "Artist One".into(),
            duration_sec: 180,
            ..Default::default()
        };
        let t2 = TrackItem {
            video_id: "bbbbbbbbbbb".into(),
            title: "Second Song".into(),
            artist: "Artist Two".into(),
            duration_sec: 200,
            ..Default::default()
        };
        let t3 = TrackItem {
            video_id: "ccccccccccc".into(),
            title: "Third Song".into(),
            artist: "Artist Three".into(),
            duration_sec: 210,
            ..Default::default()
        };

        // Enqueue first -> starts playing immediately
        let (q1, _) = engine.enqueue_track(t1, "request", false).await.unwrap();
        let (q2, _) = engine.enqueue_track(t2, "request", false).await.unwrap();
        let (q3, _) = engine.enqueue_track(t3, "request", false).await.unwrap();

        let snap = engine.get_queue_snapshot(false).await;
        assert_eq!(snap.current.as_ref().unwrap().id, q1.id);
        assert_eq!(snap.requests.len(), 2);

        // Reorder q3 before q2
        assert!(engine.reorder_requests(&[q3.id, q2.id]).unwrap());
        let snap2 = engine.get_queue_snapshot(false).await;
        assert_eq!(snap2.requests[0].id, q3.id);

        // Ban q2 -> removed from pending and blocked from re-enqueue
        let _ = engine
            .ban_song(
                TrackItem {
                    video_id: "bbbbbbbbbbb".into(),
                    title: "Second Song".into(),
                    artist: "Artist Two".into(),
                    ..Default::default()
                },
                "Too loud",
            )
            .await
            .unwrap();
        assert!(engine
            .enqueue_track(
                TrackItem {
                    video_id: "bbbbbbbbbbb".into(),
                    title: "Second Song".into(),
                    artist: "Artist Two".into(),
                    ..Default::default()
                },
                "request",
                false
            )
            .await
            .is_err());

        // Advance natural end -> logs q1 to playback_history and plays q3
        let next = engine.advance_next(true, "played", Some(q1.id), true).await;
        assert_eq!(next.as_ref().unwrap().id, q3.id);

        // Repeat one -> replays q3
        {
            let conn = db.lock();
            conn.execute("UPDATE player_state SET repeat_mode = 'one' WHERE id = 1", [])
                .unwrap();
        }
        let replayed = engine.advance_next(true, "played", Some(q3.id), true).await;
        assert_eq!(replayed.as_ref().unwrap().id, q3.id);

        let recap = engine.get_recap(Some("all"), 420);
        assert_eq!(recap.summary.total_plays, 2);
        assert_eq!(recap.top_songs.len(), 2);
    }

    #[tokio::test]
    async fn test_autoradio_replenish_no_deadlock() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let ytm = Arc::new(YtmClient::new().unwrap());
        let engine = QueueEngine::new(db.clone(), ytm);

        let radio_tracks = vec![
            TrackItem {
                video_id: "ddddddddddd".into(),
                title: "Radio One".into(),
                artist: "Artist Radio".into(),
                duration_sec: 190,
                ..Default::default()
            },
            TrackItem {
                video_id: "eeeeeeeeeee".into(),
                title: "Radio Two".into(),
                artist: "Artist Radio 2".into(),
                duration_sec: 205,
                ..Default::default()
            },
        ];
        db.put_cached_api("radio_v3:same_vibe:aaaaaaaaaaa", &radio_tracks, 600);

        let seed = TrackItem {
            video_id: "aaaaaaaaaaa".into(),
            title: "Seed Song".into(),
            artist: "Seed Artist".into(),
            duration_sec: 180,
            ..Default::default()
        };

        let (q1, _) = engine.enqueue_track(seed, "request", true).await.unwrap();
        assert_eq!(q1.status, "playing");

        let inserted = engine
            .replenish_autoradio_buffer(false, "aaaaaaaaaaa")
            .await
            .unwrap();
        assert_eq!(inserted.len(), 2);

        let snap = engine.get_queue_snapshot(true).await;
        assert_eq!(snap.current.as_ref().unwrap().video_id, "aaaaaaaaaaa");
        assert_eq!(snap.autoradio.len(), 2);
    }
}
