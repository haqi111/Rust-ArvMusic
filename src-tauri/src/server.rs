use crate::db::Database;
use crate::engine::{AudioEngine, EngineAction, EngineReport};
use crate::models::TrackItem;
use crate::queue::{clean_text, is_valid_playlist_id, parse_youtube_input, ParsedYouTubeInput, QueueEngine};
use crate::ytm::{is_valid_video_id, YtmClient};
use axum::{
    body::Body,
    extract::{Query, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chrono::Utc;
use rusqlite::params;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub db: Arc<Database>,
    pub ytm: Arc<YtmClient>,
    pub queue: Arc<QueueEngine>,
    pub engine: Arc<AudioEngine>,
}

const INDEX_HTML: &str = include_str!("../../ui/index.html");
const APP_CSS: &str = include_str!("../../ui/css/app.css");
const APP_JS: &str = include_str!("../../ui/js/app.js");
const QUEUE_DND_JS: &str = include_str!("../../ui/js/queue-dnd.js");
const LYRICS_JS: &str = include_str!("../../ui/js/lyrics.js");
const RECAP_JS: &str = include_str!("../../ui/js/recap.js");
const RECAP_EXPORT_JS: &str = include_str!("../../ui/js/recap-story-export.js");

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(serve_index))
        .route("/css/app.css", get(serve_css))
        .route("/js/app.js", get(serve_app_js))
        .route("/js/queue-dnd.js", get(serve_dnd_js))
        .route("/js/lyrics.js", get(serve_lyrics_js))
        .route("/js/recap.js", get(serve_recap_js))
        .route("/js/recap-story-export.js", get(serve_recap_export_js))
        .route("/api/state", get(api_state))
        .route("/api/search", get(api_search))
        .route("/api/explore", get(api_explore))
        .route("/api/inspect_playlist", get(api_inspect_playlist))
        .route("/api/enqueue_track", post(api_enqueue_track))
        .route("/api/enqueue_playlist", post(api_enqueue_playlist))
        .route("/api/player_sync", post(api_player_sync))
        .route("/api/player_next", post(api_player_next))
        .route("/api/player_prev", post(api_player_prev))
        .route("/api/player_toggle", post(api_player_toggle))
        .route("/api/player_seek", post(api_player_seek))
        .route("/api/player_volume", post(api_player_volume))
        .route("/api/player_error", post(api_player_error))
        .route(
            "/api/engine_heartbeat",
            post(api_engine_heartbeat).options(api_engine_heartbeat_options),
        )
        .route("/api/queue_play_now", post(api_queue_play_now))
        .route("/api/queue_move_next", post(api_queue_move_next))
        .route("/api/queue_reorder", post(api_queue_reorder))
        .route("/api/queue_remove", post(api_queue_remove))
        .route("/api/queue_clear", post(api_queue_clear))
        .route("/api/radio_refresh", post(api_radio_refresh))
        .route("/api/save_settings", post(api_save_settings))
        .route("/api/banned_list", get(api_banned_list))
        .route("/api/ban_song", post(api_ban_song))
        .route("/api/unban_song", post(api_unban_song))
        .route("/api/recap", get(api_recap))
        .route("/api/thumb_proxy", get(api_thumb_proxy))
        .route("/api/lyrics", get(api_lyrics))
        .route("/api/lyrics_search", get(api_lyrics_search))
        .route("/api/lyrics_pick", post(api_lyrics_pick))
        .with_state(state)
}

async fn serve_index() -> impl IntoResponse {
    Html(INDEX_HTML)
}

fn serve_asset(content_type: &'static str, body: &'static str) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, HeaderValue::from_static(content_type))
        .header(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))
        .body(Body::from(body))
        .unwrap()
}

async fn serve_css() -> impl IntoResponse {
    serve_asset("text/css; charset=utf-8", APP_CSS)
}
async fn serve_app_js() -> impl IntoResponse {
    serve_asset("application/javascript; charset=utf-8", APP_JS)
}
async fn serve_dnd_js() -> impl IntoResponse {
    serve_asset("application/javascript; charset=utf-8", QUEUE_DND_JS)
}
async fn serve_lyrics_js() -> impl IntoResponse {
    serve_asset("application/javascript; charset=utf-8", LYRICS_JS)
}
async fn serve_recap_js() -> impl IntoResponse {
    serve_asset("application/javascript; charset=utf-8", RECAP_JS)
}
async fn serve_recap_export_js() -> impl IntoResponse {
    serve_asset("application/javascript; charset=utf-8", RECAP_EXPORT_JS)
}

fn err_json(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "ok": false, "error": msg.into() })))
}

async fn api_state(State(st): State<AppState>) -> impl IntoResponse {
    let settings = st.db.get_settings();
    let snapshot = st.queue.get_queue_snapshot(true).await;
    st.engine.sync_from_snapshot(&snapshot);
    let banned = st.queue.list_banned_songs();
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "settings": settings,
            "queue": snapshot,
            "engine": st.engine.get_telemetry(),
            "banned_songs": banned,
        })),
    )
}

#[derive(Deserialize)]
struct SearchParams {
    q: Option<String>,
    #[serde(rename = "type")]
    search_type: Option<String>,
    limit: Option<usize>,
}

async fn api_search(
    State(st): State<AppState>,
    Query(p): Query<SearchParams>,
) -> impl IntoResponse {
    let q = p.q.unwrap_or_default().trim().to_string();
    let stype = p
        .search_type
        .unwrap_or_else(|| "song".to_string())
        .to_lowercase();
    let stype = match stype.as_str() {
        "song" | "video" | "playlist" | "lyrics" | "all" => stype,
        _ => "song".to_string(),
    };
    let limit = p.limit.unwrap_or(20).clamp(5, 30);

    if q.is_empty() {
        return (
            StatusCode::OK,
            Json(json!({ "ok": true, "mode": "empty", "items": [] })),
        );
    }

    match parse_youtube_input(&q) {
        ParsedYouTubeInput::Playlist { playlist_id } => {
            let cache_key = format!("playlist:{}", playlist_id);
            let pl = if let Some(cached) = st.db.get_cached_api(&cache_key) {
                cached
            } else {
                match st.ytm.get_playlist(&playlist_id, 50).await {
                    Ok(data) => {
                        if !data.items.is_empty() {
                            st.db.put_cached_api(&cache_key, &data, 600);
                        }
                        data
                    }
                    Err(e) => return err_json(StatusCode::BAD_REQUEST, e.to_string()),
                }
            };
            let items = st.queue.annotate_tracks(pl.items);
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "mode": "url_playlist",
                    "playlist": {
                        "playlistId": playlist_id,
                        "title": pl.title,
                        "author": pl.author,
                        "thumbnail": pl.thumbnail,
                        "trackCount": items.len(),
                        "items": items
                    }
                })),
            )
        }
        ParsedYouTubeInput::Video {
            video_id,
            playlist_id,
        } => {
            let cache_key = format!("track:{}", video_id);
            let tr = if let Some(cached) = st.db.get_cached_api(&cache_key) {
                cached
            } else {
                match st.ytm.get_track_info(&video_id).await {
                    Ok(info) => {
                        st.db.put_cached_api(&cache_key, &info, 900);
                        info
                    }
                    Err(_) => TrackItem {
                        video_id: video_id.clone(),
                        title: format!("YouTube Track ({})", video_id),
                        thumbnail: format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", video_id),
                        ..Default::default()
                    },
                }
            };
            let annotated = st.queue.annotate_tracks(vec![tr]);
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "mode": "url_video",
                    "track": annotated.into_iter().next(),
                    "playlist_id": playlist_id,
                })),
            )
        }
        ParsedYouTubeInput::Search { query } => {
            let cache_key = format!("search:{}:v1:{}:{}", stype, query.to_lowercase(), limit);
            let items = if let Some(cached) = st.db.get_cached_api::<Vec<TrackItem>>(&cache_key) {
                cached
            } else {
                match st.ytm.search(&query, &stype, limit).await {
                    Ok(list) => {
                        if !list.is_empty() {
                            st.db.put_cached_api(&cache_key, &list, 300);
                        }
                        list
                    }
                    Err(e) => return err_json(StatusCode::BAD_REQUEST, e.to_string()),
                }
            };
            let annotated = st.queue.annotate_tracks(items);
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "mode": "search",
                    "type": stype,
                    "items": annotated,
                })),
            )
        }
    }
}

async fn api_explore(State(st): State<AppState>) -> impl IntoResponse {
    let cache_key = "explore:v1";
    let mut sections = if let Some(cached) = st.db.get_cached_api(cache_key) {
        cached
    } else {
        match st.ytm.explore().await {
            Ok(secs) => {
                if !secs.is_empty() {
                    st.db.put_cached_api(cache_key, &secs, 900);
                }
                secs
            }
            Err(e) => return err_json(StatusCode::BAD_REQUEST, e.to_string()),
        }
    };

    for sec in &mut sections {
        let items = std::mem::take(&mut sec.items);
        sec.items = st.queue.annotate_tracks(items);
    }

    (
        StatusCode::OK,
        Json(json!({ "ok": true, "sections": sections })),
    )
}

#[derive(Deserialize)]
struct InspectPlaylistParams {
    id: Option<String>,
    url: Option<String>,
}

async fn api_inspect_playlist(
    State(st): State<AppState>,
    Query(p): Query<InspectPlaylistParams>,
) -> impl IntoResponse {
    let raw = p.id.or(p.url).unwrap_or_default().trim().to_string();
    let pl_id = match parse_youtube_input(&raw) {
        ParsedYouTubeInput::Playlist { playlist_id } => playlist_id,
        ParsedYouTubeInput::Video { playlist_id, .. } if !playlist_id.is_empty() => playlist_id,
        _ => raw,
    };

    if !is_valid_playlist_id(&pl_id) {
        return err_json(StatusCode::BAD_REQUEST, "Playlist ID atau link tidak valid.");
    }

    let cache_key = format!("playlist:{}", pl_id);
    let pl = if let Some(cached) = st.db.get_cached_api(&cache_key) {
        cached
    } else {
        match st.ytm.get_playlist(&pl_id, 50).await {
            Ok(data) => {
                if !data.items.is_empty() {
                    st.db.put_cached_api(&cache_key, &data, 600);
                }
                data
            }
            Err(e) => return err_json(StatusCode::BAD_REQUEST, e.to_string()),
        }
    };

    let items = st.queue.annotate_tracks(pl.items);
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "playlistId": pl_id,
            "title": pl.title,
            "author": pl.author,
            "thumbnail": pl.thumbnail,
            "items": items,
        })),
    )
}

async fn api_enqueue_track(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let mut video_id = body
        .get("video_id")
        .or_else(|| body.get("videoId"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let raw_url = body
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    if video_id.is_empty() && !raw_url.is_empty() {
        match parse_youtube_input(&raw_url) {
            ParsedYouTubeInput::Playlist { .. } => {
                return err_json(
                    StatusCode::BAD_REQUEST,
                    "Link ini adalah playlist, gunakan import playlist.",
                );
            }
            ParsedYouTubeInput::Video { video_id: vid, .. } => video_id = vid,
            ParsedYouTubeInput::Search { .. } => {
                return err_json(StatusCode::BAD_REQUEST, "Link YouTube tidak dikenali.");
            }
        }
    }

    if !is_valid_video_id(&video_id) {
        return err_json(StatusCode::BAD_REQUEST, "Video ID YouTube tidak valid.");
    }

    let mut title = body
        .get("title")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let mut artist = body
        .get("artist")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let mut album = body
        .get("album")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let mut duration_text = body
        .get("duration_text")
        .or_else(|| body.get("durationText"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let mut duration_sec = body
        .get("duration_sec")
        .or_else(|| body.get("durationSec"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let mut thumbnail = body
        .get("thumbnail")
        .or_else(|| body.get("thumbnail_url"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    if title.is_empty() {
        if let Ok(tr) = st.ytm.get_track_info(&video_id).await {
            title = tr.title;
            artist = tr.artist;
            album = tr.album;
            duration_text = tr.duration_text;
            duration_sec = tr.duration_sec;
            thumbnail = tr.thumbnail;
        }
    }

    let play_now = body
        .get("play_now")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let track = TrackItem {
        video_id,
        title,
        artist,
        album,
        duration_text,
        duration_sec,
        thumbnail,
        ..Default::default()
    };

    match st.queue.enqueue_track(track, "request", play_now).await {
        Ok((item, promoted)) => {
            let snapshot = st.queue.get_queue_snapshot(true).await;
            st.engine.sync_from_snapshot(&snapshot);
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "promoted": promoted,
                    "item": item,
                    "queue": snapshot,
                    "engine": st.engine.get_telemetry(),
                })),
            )
        }
        Err(e) => err_json(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

async fn api_enqueue_playlist(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let raw = body
        .get("playlist_id")
        .or_else(|| body.get("url"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let pl_id = match parse_youtube_input(&raw) {
        ParsedYouTubeInput::Playlist { playlist_id } => playlist_id,
        ParsedYouTubeInput::Video { playlist_id, .. } if !playlist_id.is_empty() => playlist_id,
        _ => raw,
    };

    let selected: Vec<String> = body
        .get("video_ids")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();

    match st.queue.enqueue_playlist(&pl_id, &selected).await {
        Ok((title, added_count, skipped_dup, skipped_banned, items)) => {
            let snapshot = st.queue.get_queue_snapshot(true).await;
            st.engine.sync_from_snapshot(&snapshot);
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "playlist_title": title,
                    "added_count": added_count,
                    "skipped_duplicates": skipped_dup,
                    "skipped_banned": skipped_banned,
                    "items": items,
                    "queue": snapshot,
                    "engine": st.engine.get_telemetry(),
                })),
            )
        }
        Err(e) => err_json(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

async fn api_player_sync(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let queue_id = body.get("queue_id").and_then(|v| v.as_i64()).unwrap_or(0);
    let is_playing = if body
        .get("is_playing")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        1
    } else {
        0
    };
    let playback_time = body
        .get("playback_time")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
        .max(0.0);
    let duration_sec = body
        .get("duration_sec")
        .and_then(|v| v.as_i64())
        .unwrap_or(0)
        .max(0);

    {
        let conn = st.db.lock();
        let state = Database::get_player_state_conn(&conn);
        if queue_id > 0 && state.current_queue_id == Some(queue_id) {
            let now_ms = Utc::now().timestamp_millis();
            let _ = conn.execute(
                "UPDATE player_state SET is_playing = ?1, playback_time = ?2, updated_at_ms = ?3 WHERE id = 1",
                params![is_playing, playback_time, now_ms],
            );
            if duration_sec > 0 {
                let dur_text = format!("{}:{:02}", duration_sec / 60, duration_sec % 60);
                let _ = conn.execute(
                    "UPDATE queue_items
                     SET duration_sec = ?1,
                         duration_text = CASE WHEN duration_text = '' THEN ?2 ELSE duration_text END
                     WHERE id = ?3 AND duration_sec = 0",
                    params![duration_sec, dur_text, queue_id],
                );
            }
        }
    }

    let snapshot = st.queue.get_queue_snapshot(true).await;
    (StatusCode::OK, Json(json!({ "ok": true, "queue": snapshot })))
}

async fn api_player_next(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let expected = body.get("expected_queue_id").and_then(|v| v.as_i64());
    let from_end = body
        .get("from_natural_end")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let done_status = if from_end { "played" } else { "skipped" };
    let next = st.queue.advance_next(true, done_status, expected, from_end).await;
    let snapshot = st.queue.get_queue_snapshot(true).await;
    st.engine.sync_from_snapshot(&snapshot);
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "next": next,
            "queue": snapshot,
            "engine": st.engine.get_telemetry(),
        })),
    )
}

async fn api_player_prev(State(st): State<AppState>) -> impl IntoResponse {
    let prev = st.queue.play_previous();
    let snapshot = st.queue.get_queue_snapshot(true).await;
    st.engine.sync_from_snapshot(&snapshot);
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "prev": prev,
            "queue": snapshot,
            "engine": st.engine.get_telemetry(),
        })),
    )
}

async fn api_player_toggle(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    {
        let conn = st.db.lock();
        let state = Database::get_player_state_conn(&conn);
        let new_playing = match body.get("is_playing").and_then(|v| v.as_bool()) {
            Some(b) => b,
            None => !state.is_playing,
        };
        let now_ms = Utc::now().timestamp_millis();
        let _ = conn.execute(
            "UPDATE player_state
             SET is_playing = ?1, updated_at_ms = ?2, command_seq = command_seq + 1, last_command = ?3
             WHERE id = 1",
            params![
                if new_playing { 1 } else { 0 },
                now_ms,
                if new_playing { "play" } else { "pause" }
            ],
        );
    }
    let snapshot = st.queue.get_queue_snapshot(false).await;
    st.engine.sync_from_snapshot(&snapshot);
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "queue": snapshot, "engine": st.engine.get_telemetry() })),
    )
}

async fn api_player_seek(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let time = body
        .get("playback_time")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0)
        .max(0.0);
    {
        let conn = st.db.lock();
        let now_ms = Utc::now().timestamp_millis();
        let _ = conn.execute(
            "UPDATE player_state
             SET playback_time = ?1, updated_at_ms = ?2, command_seq = command_seq + 1, last_command = 'seek'
             WHERE id = 1",
            params![time, now_ms],
        );
    }
    let snapshot = st.queue.get_queue_snapshot(false).await;
    st.engine.sync_from_snapshot(&snapshot);
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "queue": snapshot, "engine": st.engine.get_telemetry() })),
    )
}

async fn api_player_volume(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let cur_cmd = st.engine.get_command();
    let vol = body
        .get("volume")
        .and_then(|v| v.as_f64())
        .unwrap_or(cur_cmd.volume)
        .clamp(0.0, 1.0);
    let muted = body
        .get("muted")
        .and_then(|v| v.as_bool())
        .unwrap_or(cur_cmd.muted);
    st.engine.set_volume(vol, muted);
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "volume": vol, "muted": muted })),
    )
}

fn allowed_engine_origin(headers: &HeaderMap) -> &'static str {
    match headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        Some("https://www.youtube.com") => "https://www.youtube.com",
        _ => "https://music.youtube.com",
    }
}

fn apply_engine_cors(
    mut builder: axum::http::response::Builder,
    origin: &'static str,
) -> axum::http::response::Builder {
    builder = builder
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static(origin))
        .header(
            header::ACCESS_CONTROL_ALLOW_METHODS,
            HeaderValue::from_static("POST, OPTIONS"),
        )
        .header(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("Content-Type"),
        )
        .header(
            HeaderName::from_static("access-control-allow-private-network"),
            HeaderValue::from_static("true"),
        )
        .header(header::VARY, HeaderValue::from_static("Origin"));
    builder
}

async fn api_engine_heartbeat_options(headers: HeaderMap) -> Response {
    let origin = allowed_engine_origin(&headers);
    apply_engine_cors(Response::builder().status(StatusCode::NO_CONTENT), origin)
        .body(Body::empty())
        .unwrap()
}

async fn api_engine_heartbeat(
    State(st): State<AppState>,
    headers: HeaderMap,
    Json(report): Json<EngineReport>,
) -> Response {
    let origin = allowed_engine_origin(&headers);
    let action = st.engine.apply_report(report);
    match action {
        EngineAction::Progress {
            queue_id: Some(qid),
            is_playing,
            current_time,
            duration,
            is_ad: false,
        } => {
            let conn = st.db.lock();
            let ps = Database::get_player_state_conn(&conn);
            if ps.current_queue_id == Some(qid) {
                let now_ms = Utc::now().timestamp_millis();
                if is_playing {
                    let _ = conn.execute(
                        "UPDATE player_state
                         SET playback_time = ?1, updated_at_ms = ?2, last_error = ''
                         WHERE id = 1",
                        params![current_time, now_ms],
                    );
                } else {
                    let _ = conn.execute(
                        "UPDATE player_state
                         SET playback_time = ?1, updated_at_ms = ?2
                         WHERE id = 1",
                        params![current_time, now_ms],
                    );
                }
                if duration >= 1.0 {
                    let dur_sec = duration.round() as i64;
                    let dur_text = format!("{}:{:02}", dur_sec / 60, dur_sec % 60);
                    let _ = conn.execute(
                        "UPDATE queue_items
                         SET duration_sec = ?1,
                             duration_text = CASE WHEN duration_text = '' THEN ?2 ELSE duration_text END
                         WHERE id = ?3 AND duration_sec = 0",
                        params![dur_sec, dur_text, qid],
                    );
                }
            }
        }
        EngineAction::Ended { queue_id } => {
            st.queue
                .advance_next(true, "played", Some(queue_id), false)
                .await;
            let snapshot = st.queue.get_queue_snapshot(true).await;
            st.engine.sync_from_snapshot(&snapshot);
        }
        EngineAction::Error { queue_id, reason } => {
            st.queue
                .handle_playback_error(queue_id, 5, &reason)
                .await;
            let snapshot = st.queue.get_queue_snapshot(true).await;
            st.engine.sync_from_snapshot(&snapshot);
        }
        _ => {}
    }

    let cmd = st.engine.get_command();
    let json_bytes = serde_json::to_vec(&cmd).unwrap_or_else(|_| b"{}".to_vec());
    apply_engine_cors(
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, HeaderValue::from_static("application/json")),
        origin,
    )
    .body(Body::from(json_bytes))
    .unwrap()
}

async fn api_player_error(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let queue_id = body.get("queue_id").and_then(|v| v.as_i64()).unwrap_or(0);
    let error_code = body.get("error_code").and_then(|v| v.as_i64()).unwrap_or(0);
    let note = body.get("note").and_then(|v| v.as_str()).unwrap_or("");
    let (recovered, item, next) = st.queue.handle_playback_error(queue_id, error_code, note).await;
    let snapshot = st.queue.get_queue_snapshot(true).await;
    st.engine.sync_from_snapshot(&snapshot);
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "recovered": recovered,
            "item": item,
            "next": next,
            "queue": snapshot,
            "engine": st.engine.get_telemetry(),
        })),
    )
}

async fn api_queue_play_now(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let id = body.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    match st.queue.play_specific(id) {
        Ok(item) => {
            let snapshot = st.queue.get_queue_snapshot(false).await;
            st.engine.sync_from_snapshot(&snapshot);
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "item": item,
                    "queue": snapshot,
                    "engine": st.engine.get_telemetry(),
                })),
            )
        }
        Err(e) => err_json(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

async fn api_queue_move_next(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let id = body.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    match st.queue.move_to_next(id) {
        Ok(()) => {
            let snapshot = st.queue.get_queue_snapshot(false).await;
            (StatusCode::OK, Json(json!({ "ok": true, "queue": snapshot })))
        }
        Err(e) => err_json(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

async fn api_queue_reorder(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let ordered_ids: Vec<i64> = body
        .get("ordered_ids")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|x| x.as_i64()).collect())
        .unwrap_or_default();
    match st.queue.reorder_requests(&ordered_ids) {
        Ok(changed) => {
            let snapshot = st.queue.get_queue_snapshot(false).await;
            (
                StatusCode::OK,
                Json(json!({ "ok": true, "changed": changed, "queue": snapshot })),
            )
        }
        Err(e) => err_json(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

async fn api_queue_remove(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let id = body.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    if let Err(e) = st.queue.remove_item(id).await {
        return err_json(StatusCode::BAD_REQUEST, e.to_string());
    }
    let snapshot = st.queue.get_queue_snapshot(true).await;
    st.engine.sync_from_snapshot(&snapshot);
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "queue": snapshot, "engine": st.engine.get_telemetry() })),
    )
}

async fn api_queue_clear(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let scope = body
        .get("scope")
        .and_then(|v| v.as_str())
        .unwrap_or("requests");
    if let Err(e) = st.queue.clear_queue(scope) {
        return err_json(StatusCode::BAD_REQUEST, e.to_string());
    }
    let snapshot = st.queue.get_queue_snapshot(false).await;
    st.engine.sync_from_snapshot(&snapshot);
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "queue": snapshot, "engine": st.engine.get_telemetry() })),
    )
}

async fn api_radio_refresh(State(st): State<AppState>) -> impl IntoResponse {
    match st.queue.replenish_autoradio_buffer(true, "").await {
        Ok(inserted) => {
            let snapshot = st.queue.get_queue_snapshot(true).await;
            (
                StatusCode::OK,
                Json(json!({ "ok": true, "added": inserted.len(), "queue": snapshot })),
            )
        }
        Err(e) => err_json(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

async fn api_save_settings(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    if let Some(vol) = body.get("master_volume").and_then(|v| v.as_f64()) {
        let clamped = (vol.clamp(0.0, 1.0) * 100.0).round() / 100.0;
        let _ = st.db.set_setting("master_volume", &format!("{:.2}", clamped));
    }
    if let Some(muted) = body.get("muted").and_then(|v| v.as_bool()) {
        let _ = st.db.set_setting("muted", if muted { "1" } else { "0" });
    }
    if let Some(buf) = body.get("autoradio_buffer_size").and_then(|v| v.as_i64()) {
        let _ = st
            .db
            .set_setting("autoradio_buffer_size", &buf.clamp(1, 10).to_string());
    }
    if let Some(dedupe) = body.get("history_dedupe_limit").and_then(|v| v.as_i64()) {
        let _ = st
            .db
            .set_setting("history_dedupe_limit", &dedupe.clamp(5, 200).to_string());
    }
    if let Some(max_pl) = body.get("max_playlist_import").and_then(|v| v.as_i64()) {
        let _ = st
            .db
            .set_setting("max_playlist_import", &max_pl.clamp(1, 100).to_string());
    }

    let mut radio_changed = false;
    {
        let conn = st.db.lock();
        if let Some(shuf) = body.get("shuffle_mode").and_then(|v| v.as_bool()) {
            let _ = conn.execute(
                "UPDATE player_state SET shuffle_mode = ?1 WHERE id = 1",
                params![if shuf { 1 } else { 0 }],
            );
        }
        if let Some(rep) = body.get("repeat_mode").and_then(|v| v.as_str()) {
            if matches!(rep, "off" | "all" | "one") {
                let _ = conn.execute(
                    "UPDATE player_state SET repeat_mode = ?1 WHERE id = 1",
                    params![rep],
                );
            }
        }
        if let Some(ar_en) = body.get("autoradio_enabled").and_then(|v| v.as_bool()) {
            let _ = conn.execute(
                "UPDATE player_state SET autoradio_enabled = ?1 WHERE id = 1",
                params![if ar_en { 1 } else { 0 }],
            );
        }
        if let Some(ar_mode) = body.get("autoradio_mode").and_then(|v| v.as_str()) {
            let norm = match ar_mode {
                "smart" | "session_mix" => "same_vibe",
                "last_track" => "last_request",
                "preset" => "locked",
                other => other,
            };
            if matches!(norm, "same_vibe" | "last_request" | "artist_radio" | "locked") {
                let _ = conn.execute(
                    "UPDATE player_state SET autoradio_mode = ?1 WHERE id = 1",
                    params![norm],
                );
                if norm != "locked" {
                    let _ = conn.execute(
                        "UPDATE player_state SET autoradio_seed_video_id = '', autoradio_seed_label = '' WHERE id = 1",
                        [],
                    );
                }
                radio_changed = true;
            }
        }
        if let Some(seed_vid) = body.get("autoradio_seed_video_id").and_then(|v| v.as_str()) {
            let s = seed_vid.trim();
            if s.is_empty() {
                let _ = conn.execute(
                    "UPDATE player_state SET autoradio_seed_video_id = '', autoradio_seed_label = '' WHERE id = 1",
                    [],
                );
                radio_changed = true;
            } else if is_valid_video_id(s) {
                let _ = conn.execute(
                    "UPDATE player_state SET autoradio_seed_video_id = ?1 WHERE id = 1",
                    params![s],
                );
                radio_changed = true;
            }
        }
        if let Some(lbl) = body.get("autoradio_seed_label").and_then(|v| v.as_str()) {
            let clean = clean_text(lbl, 80);
            let _ = conn.execute(
                "UPDATE player_state SET autoradio_seed_label = ?1 WHERE id = 1",
                params![clean],
            );
        }
    }

    if radio_changed {
        let _ = st.queue.replenish_autoradio_buffer(true, "").await;
    }

    let settings = st.db.get_settings();
    st.engine.set_volume(settings.master_volume, settings.muted);
    let snapshot = st.queue.get_queue_snapshot(true).await;
    st.engine.sync_from_snapshot(&snapshot);
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "settings": settings,
            "queue": snapshot,
            "engine": st.engine.get_telemetry(),
        })),
    )
}

async fn api_banned_list(State(st): State<AppState>) -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "banned_songs": st.queue.list_banned_songs() })),
    )
}

async fn api_ban_song(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let queue_id = body.get("queue_id").and_then(|v| v.as_i64()).unwrap_or(0);
    let reason = body.get("reason").and_then(|v| v.as_str()).unwrap_or("");

    let track = if queue_id > 0 {
        match st.queue.get_item_by_id(queue_id) {
            Ok(item) => TrackItem {
                video_id: item.video_id,
                title: item.title,
                artist: item.artist,
                thumbnail: item.thumbnail_url,
                ..Default::default()
            },
            Err(_) => return err_json(StatusCode::NOT_FOUND, "Item lagu tidak ditemukan di antrean."),
        }
    } else {
        let mut vid = body
            .get("video_id")
            .or_else(|| body.get("videoId"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let raw_url = body.get("url").and_then(|v| v.as_str()).unwrap_or("").trim();
        if vid.is_empty() && !raw_url.is_empty() {
            match parse_youtube_input(raw_url) {
                ParsedYouTubeInput::Playlist { .. } => {
                    return err_json(
                        StatusCode::BAD_REQUEST,
                        "Masukkan link lagu atau Video ID (bukan playlist).",
                    );
                }
                ParsedYouTubeInput::Video { video_id, .. } => vid = video_id,
                ParsedYouTubeInput::Search { .. } => {
                    return err_json(
                        StatusCode::BAD_REQUEST,
                        "Link YouTube atau Video ID tidak dikenali.",
                    );
                }
            }
        }
        if !is_valid_video_id(&vid) {
            return err_json(StatusCode::BAD_REQUEST, "Video ID YouTube tidak valid.");
        }
        TrackItem {
            video_id: vid,
            title: body
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string(),
            artist: body
                .get("artist")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string(),
            thumbnail: body
                .get("thumbnail")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string(),
            ..Default::default()
        }
    };

    match st.queue.ban_song(track, reason).await {
        Ok(banned) => {
            let banned_songs = st.queue.list_banned_songs();
            let snapshot = st.queue.get_queue_snapshot(true).await;
            st.engine.sync_from_snapshot(&snapshot);
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "banned": banned,
                    "banned_songs": banned_songs,
                    "queue": snapshot,
                    "engine": st.engine.get_telemetry(),
                })),
            )
        }
        Err(e) => err_json(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

async fn api_unban_song(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let id = body.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
    if id <= 0 || !st.queue.unban_song(id) {
        return err_json(StatusCode::NOT_FOUND, "Data lagu ter-ban tidak ditemukan.");
    }
    let banned_songs = st.queue.list_banned_songs();
    let snapshot = st.queue.get_queue_snapshot(false).await;
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "banned_songs": banned_songs,
            "queue": snapshot,
        })),
    )
}

#[derive(Deserialize)]
struct RecapParams {
    month: Option<String>,
    tz_offset: Option<i32>,
}

async fn api_recap(
    State(st): State<AppState>,
    Query(p): Query<RecapParams>,
) -> impl IntoResponse {
    let tz = p.tz_offset.unwrap_or(420);
    let recap = st.queue.get_recap(p.month.as_deref(), tz);
    (StatusCode::OK, Json(json!({ "ok": true, "recap": recap })))
}

#[derive(Deserialize)]
struct ThumbParams {
    vid: Option<String>,
    hi: Option<String>,
}

async fn api_thumb_proxy(
    State(st): State<AppState>,
    Query(p): Query<ThumbParams>,
) -> Response {
    let vid = p.vid.unwrap_or_default().trim().to_string();
    if !is_valid_video_id(&vid) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let hi = p.hi.as_deref().map(|v| !v.is_empty() && v != "0").unwrap_or(false);

    let db_thumb: String = {
        let conn = st.db.lock();
        conn.query_row(
            "SELECT thumbnail_url FROM playback_history WHERE video_id = ?1 AND thumbnail_url != '' ORDER BY id DESC LIMIT 1",
            params![vid],
            |r| r.get::<_, String>(0),
        )
        .ok()
        .or_else(|| {
            conn.query_row(
                "SELECT thumbnail_url FROM queue_items WHERE video_id = ?1 AND thumbnail_url != '' ORDER BY id DESC LIMIT 1",
                params![vid],
                |r| r.get::<_, String>(0),
            )
            .ok()
        })
        .unwrap_or_default()
    };

    let mut candidates = Vec::new();
    if !db_thumb.is_empty() {
        if hi {
            let re = regex::Regex::new(r"=w\d+-h\d+[^&\s]*").unwrap();
            let upgraded = re.replace(&db_thumb, "=w600-h600-l90-rj").to_string();
            if upgraded != db_thumb {
                candidates.push(upgraded);
            }
        }
        candidates.push(db_thumb);
    }
    candidates.push(format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", vid));

    for url in candidates {
        if let Some((mime, bytes)) = st.ytm.fetch_thumbnail_bytes(&url).await {
            return Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, mime)
                .header(header::CACHE_CONTROL, "public, max-age=86400")
                .body(Body::from(bytes))
                .unwrap();
        }
    }

    StatusCode::NOT_FOUND.into_response()
}

#[derive(Deserialize)]
struct LyricsParams {
    video_id: Option<String>,
    #[serde(rename = "videoId")]
    video_id_camel: Option<String>,
    title: Option<String>,
    artist: Option<String>,
    duration_sec: Option<i64>,
    #[serde(rename = "durationSec")]
    duration_sec_camel: Option<i64>,
    refresh: Option<String>,
}

async fn api_lyrics(
    State(st): State<AppState>,
    Query(p): Query<LyricsParams>,
) -> impl IntoResponse {
    let mut video_id = p
        .video_id
        .or(p.video_id_camel)
        .unwrap_or_default()
        .trim()
        .to_string();
    let mut title = p.title.unwrap_or_default().trim().to_string();
    let mut artist = p.artist.unwrap_or_default().trim().to_string();
    let mut duration_sec = p.duration_sec.or(p.duration_sec_camel).unwrap_or(0).max(0);
    let refresh = p
        .refresh
        .as_deref()
        .map(|v| !v.is_empty() && v != "0")
        .unwrap_or(false);

    if video_id.is_empty() {
        let conn = st.db.lock();
        let ps = Database::get_player_state_conn(&conn);
        if let Some(cid) = ps.current_queue_id {
            if let Ok((v, t, a, d)) = conn.query_row(
                "SELECT video_id, title, artist, duration_sec FROM queue_items WHERE id = ?1 LIMIT 1",
                params![cid],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                },
            ) {
                video_id = v;
                if title.is_empty() {
                    title = t;
                }
                if artist.is_empty() {
                    artist = a;
                }
                if duration_sec == 0 {
                    duration_sec = d;
                }
            }
        }
    }

    if video_id.is_empty() {
        return (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "found": false,
                "synced": false,
                "videoId": "",
                "lines": [],
                "plainLines": [],
                "source": "",
            })),
        );
    }

    if !is_valid_video_id(&video_id) {
        return err_json(StatusCode::BAD_REQUEST, "Video ID tidak valid.");
    }

    if title.is_empty() || artist.is_empty() || duration_sec == 0 {
        let conn = st.db.lock();
        if let Ok((t, a, d)) = conn.query_row(
            "SELECT title, artist, duration_sec FROM queue_items WHERE video_id = ?1 ORDER BY id DESC LIMIT 1",
            params![video_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        ) {
            if title.is_empty() {
                title = t;
            }
            if artist.is_empty() {
                artist = a;
            }
            if duration_sec == 0 {
                duration_sec = d;
            }
        }
    }

    let cache_key = format!("lyrics:v2:{}", video_id);
    let res = if !refresh {
        st.db.get_cached_api(&cache_key)
    } else {
        None
    };

    let res = match res {
        Some(cached) => cached,
        None => match st.ytm.get_lyrics(&video_id, title, artist, duration_sec).await {
            Ok(data) => {
                let ttl = if data.found { 86400 } else { 180 };
                st.db.put_cached_api(&cache_key, &data, ttl);
                data
            }
            Err(e) => return err_json(StatusCode::BAD_REQUEST, e.to_string()),
        },
    };

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "found": res.found,
            "synced": res.synced,
            "videoId": res.video_id,
            "title": res.title,
            "artist": res.artist,
            "source": res.source,
            "lines": res.lines,
            "plainLines": res.plain_lines,
        })),
    )
}

#[derive(Deserialize)]
struct LyricsSearchParams {
    q: Option<String>,
}

async fn api_lyrics_search(
    State(st): State<AppState>,
    Query(p): Query<LyricsSearchParams>,
) -> impl IntoResponse {
    let q = p.q.unwrap_or_default().trim().to_string();
    if q.is_empty() {
        return (StatusCode::OK, Json(json!({ "ok": true, "items": [] })));
    }
    match st.ytm.search_lyrics(&q).await {
        Ok(items) => (StatusCode::OK, Json(json!({ "ok": true, "items": items }))),
        Err(e) => err_json(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

async fn api_lyrics_pick(
    State(st): State<AppState>,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let target_vid = body
        .get("video_id")
        .or_else(|| body.get("videoId"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if !is_valid_video_id(&target_vid) {
        return err_json(StatusCode::BAD_REQUEST, "Video ID target tidak valid.");
    }
    let kind = body
        .get("kind")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let lrclib_id = body.get("lrclib_id").and_then(|v| v.as_i64()).unwrap_or(0);
    let ytm_vid = body
        .get("ytm_vid")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();

    match st.ytm.pick_lyrics(kind, &target_vid, lrclib_id, ytm_vid).await {
        Ok(res) => {
            st.db
                .put_cached_api(&format!("lyrics:v2:{}", target_vid), &res, 86400);
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "found": res.found,
                    "synced": res.synced,
                    "videoId": target_vid,
                    "title": res.title,
                    "artist": res.artist,
                    "source": res.source,
                    "lines": res.lines,
                    "plainLines": res.plain_lines,
                })),
            )
        }
        Err(e) => err_json(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn test_http_state_enqueue_no_hang() {
        let db = Arc::new(Database::open_in_memory().unwrap());
        let ytm = Arc::new(YtmClient::new().unwrap());
        let queue = Arc::new(QueueEngine::new(db.clone(), ytm.clone()));
        let engine = Arc::new(AudioEngine::new(0.85, false));

        db.put_cached_api(
            "radio_v3:same_vibe:aaaaaaaaaaa",
            &vec![TrackItem {
                video_id: "ddddddddddd".into(),
                title: "Radio Track".into(),
                artist: "Radio Artist".into(),
                duration_sec: 190,
                ..Default::default()
            }],
            600,
        );

        let router = build_router(AppState {
            db,
            ytm,
            queue,
            engine: engine.clone(),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let base = format!("http://127.0.0.1:{}", port);

        let st1: Value = client
            .get(format!("{}/api/state", base))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(st1["ok"], true);
        assert!(st1["engine"].is_object());

        let vol_res: Value = client
            .post(format!("{}/api/player_volume", base))
            .json(&json!({ "volume": 0.45, "muted": true }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(vol_res["ok"], true);
        assert_eq!(engine.get_command().volume, 0.45);
        assert!(engine.get_command().muted);

        let enq: Value = client
            .post(format!("{}/api/enqueue_track", base))
            .json(&json!({
                "videoId": "aaaaaaaaaaa",
                "title": "Test Song",
                "artist": "Test Artist",
                "durationSec": 180,
                "play_now": true
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(enq["ok"], true);
        assert_eq!(enq["queue"]["current"]["video_id"], "aaaaaaaaaaa");
        assert_eq!(engine.get_command().video_id, "aaaaaaaaaaa");

        let st2: Value = client
            .get(format!("{}/api/state", base))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(st2["ok"], true);
        assert_eq!(st2["queue"]["current"]["video_id"], "aaaaaaaaaaa");

        // Verify CORS + Private Network Access preflight on /api/engine_heartbeat
        let opt_res = client
            .request(reqwest::Method::OPTIONS, format!("{}/api/engine_heartbeat", base))
            .header("Origin", "https://music.youtube.com")
            .header("Access-Control-Request-Method", "POST")
            .header("Access-Control-Request-Private-Network", "true")
            .send()
            .await
            .unwrap();
        assert_eq!(opt_res.status(), StatusCode::NO_CONTENT);
        assert_eq!(
            opt_res
                .headers()
                .get("access-control-allow-private-network")
                .and_then(|v| v.to_str().ok()),
            Some("true")
        );
        assert_eq!(
            opt_res
                .headers()
                .get("access-control-allow-origin")
                .and_then(|v| v.to_str().ok()),
            Some("https://music.youtube.com")
        );

        let hb1_res = client
            .post(format!("{}/api/engine_heartbeat", base))
            .header("Origin", "https://music.youtube.com")
            .json(&json!({
                "event": "tick",
                "track_seq": engine.get_command().track_seq,
                "loaded_video_id": "aaaaaaaaaaa",
                "is_playing": true,
                "is_buffering": false,
                "is_ad": false,
                "current_time": 12.5,
                "duration": 180.0,
                "host": "music.youtube.com"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(hb1_res.status(), StatusCode::OK);
        let hb1: Value = hb1_res.json().await.unwrap();
        assert_eq!(hb1["video_id"], "aaaaaaaaaaa");
        assert!(engine.get_telemetry().connected);
        assert_eq!(engine.get_telemetry().current_time, 12.5);

        let hb_end: Value = client
            .post(format!("{}/api/engine_heartbeat", base))
            .header("Origin", "https://music.youtube.com")
            .json(&json!({
                "event": "ended",
                "track_seq": engine.get_command().track_seq,
                "loaded_video_id": "aaaaaaaaaaa",
                "is_playing": false,
                "is_buffering": false,
                "is_ad": false,
                "current_time": 180.0,
                "duration": 180.0,
                "host": "music.youtube.com"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(hb_end["video_id"], "ddddddddddd");

        srv.abort();
    }
}
