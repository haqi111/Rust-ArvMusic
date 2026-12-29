use crate::models::{
    ExploreSection, LyricLine, LyricsResult, LyricsSearchItem, PlaylistData, TrackItem,
};
use anyhow::{anyhow, Result};
use regex::Regex;
use reqwest::Client;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::Duration;

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const LRCLIB_UA: &str = "ArvMusic/0.1 (Desktop YouTube Music Player)";
const YTM_CLIENT_VERSION: &str = "1.20250101.01.00";

static VIDEO_ID_RE: OnceLock<Regex> = OnceLock::new();
static LRC_TAG_RE: OnceLock<Regex> = OnceLock::new();
static BRACKET_RE: OnceLock<Regex> = OnceLock::new();
static NOISE_WORDS_RE: OnceLock<Regex> = OnceLock::new();
static VIEW_SUFFIX_RE: OnceLock<Regex> = OnceLock::new();
static NON_ALNUM_RE: OnceLock<Regex> = OnceLock::new();
static ARTIST_SPLIT_RE: OnceLock<Regex> = OnceLock::new();

fn video_id_re() -> &'static Regex {
    VIDEO_ID_RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9_-]{11}$").unwrap())
}

fn lrc_tag_re() -> &'static Regex {
    LRC_TAG_RE.get_or_init(|| Regex::new(r"\[(\d{1,3}):(\d{2})(?:[.:](\d{1,3}))?\]").unwrap())
}

fn bracket_re() -> &'static Regex {
    BRACKET_RE.get_or_init(|| Regex::new(r"\([^)]*\)|\[[^\]]*\]").unwrap())
}

fn noise_words_re() -> &'static Regex {
    NOISE_WORDS_RE.get_or_init(|| {
        Regex::new(r"(?i)\b(official|music|video|lyric|lyrics|audio|hd|4k|remastered|mv|visualizer|live)\b").unwrap()
    })
}

fn view_suffix_re() -> &'static Regex {
    VIEW_SUFFIX_RE.get_or_init(|| {
        Regex::new(r"(?i)\s*•\s*[\d,.]+\s*(?:rb|jt|k|m)?\s*x?\s*(?:ditonton|views|plays)?$").unwrap()
    })
}

fn non_alnum_re() -> &'static Regex {
    NON_ALNUM_RE.get_or_init(|| Regex::new(r"[^a-z0-9]+").unwrap())
}

fn artist_split_re() -> &'static Regex {
    ARTIST_SPLIT_RE
        .get_or_init(|| Regex::new(r"(?i)[,&•]+|\s+[x×]\s+|\bfeat\.?\b|\bft\.?\b").unwrap())
}

pub fn is_valid_video_id(id: &str) -> bool {
    video_id_re().is_match(id.trim())
}

#[derive(Clone)]
pub struct YtmClient {
    http: Client,
}

impl YtmClient {
    pub fn new() -> Result<Self> {
        let mut builder = Client::builder()
            .timeout(Duration::from_secs(12))
            .connect_timeout(Duration::from_secs(6))
            .user_agent(USER_AGENT);

        // If an explicit SSL_CERT_FILE exists in the environment (e.g. corporate/dev proxy), trust it cleanly.
        if let Some(cert_path) = std::env::var_os("SSL_CERT_FILE") {
            if let Ok(pem_bytes) = std::fs::read(&cert_path) {
                for cert in reqwest::Certificate::from_pem_bundle(&pem_bytes).unwrap_or_default() {
                    builder = builder.add_root_certificate(cert);
                }
            }
        }

        let http = builder.build()?;
        Ok(Self { http })
    }

    async fn innertube_post(&self, endpoint: &str, mut body: Value) -> Result<Value> {
        if let Some(obj) = body.as_object_mut() {
            obj.insert(
                "context".to_string(),
                json!({
                    "client": {
                        "clientName": "WEB_REMIX",
                        "clientVersion": YTM_CLIENT_VERSION,
                        "hl": "id",
                        "gl": "ID"
                    }
                }),
            );
        }

        let url = format!(
            "https://music.youtube.com/youtubei/v1/{}?prettyPrint=false",
            endpoint.trim_start_matches('/')
        );

        let resp = self
            .http
            .post(&url)
            .header("Origin", "https://music.youtube.com")
            .header("Referer", "https://music.youtube.com/")
            .header("X-YouTube-Client-Name", "67")
            .header("X-YouTube-Client-Version", YTM_CLIENT_VERSION)
            .header("Accept-Language", "id-ID,id;q=0.9,en-US;q=0.8,en;q=0.7")
            .json(&body)
            .send()
            .await?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(anyhow!(
                "YouTube Music API error {}: {}",
                status,
                text.chars().take(200).collect::<String>()
            ));
        }

        let val: Value = resp.json().await?;
        Ok(val)
    }

    pub async fn search(&self, query: &str, search_type: &str, limit: usize) -> Result<Vec<TrackItem>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(vec![]);
        }
        if search_type == "lyrics" {
            return self.search_by_lyrics(q, limit).await;
        }
        self.search_direct(q, search_type, limit).await
    }

    async fn search_direct(&self, q: &str, search_type: &str, limit: usize) -> Result<Vec<TrackItem>> {

        let limit = limit.clamp(5, 30);
        let params_opt = match search_type {
            "song" => Some("EgWKAQIIAWoMEAMQBBAJEAoQBRAV"),
            "video" => Some("EgWKAQIQAWoMEAMQBBAJEAoQBRAV"),
            "playlist" => Some("EgeKAQQoAEABagwQAxAEEAkQChAFEBV"),
            _ => None,
        };

        let mut payload = json!({ "query": q });
        if let Some(p) = params_opt {
            payload["params"] = json!(p);
        }

        let res = self.innertube_post("search", payload).await?;
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        collect_list_items_recursive(&res, &mut items, &mut seen, limit);

        if items.is_empty() && params_opt.is_some() {
            // Fallback to unfiltered search if filter param returns empty.
            let res2 = self.innertube_post("search", json!({ "query": q })).await?;
            collect_list_items_recursive(&res2, &mut items, &mut seen, limit);
        }

        items.truncate(limit);
        Ok(items)
    }

    pub async fn explore(&self) -> Result<Vec<ExploreSection>> {
        let mut sections = Vec::new();

        if let Ok(res) = self
            .innertube_post("browse", json!({ "browseId": "FEmusic_explore" }))
            .await
        {
            sections = extract_sections(&res, "Explore");
        }

        if sections.is_empty() {
            if let Ok(res) = self
                .innertube_post("browse", json!({ "browseId": "FEmusic_home" }))
                .await
            {
                sections = extract_sections(&res, "Trending");
            }
        }

        Ok(sections)
    }

    pub async fn get_playlist(&self, playlist_id: &str, limit: usize) -> Result<PlaylistData> {
        let raw_id = playlist_id.trim();
        if raw_id.is_empty() {
            return Err(anyhow!("Playlist ID kosong"));
        }
        let limit = limit.clamp(1, 80);

        let browse_candidates = if raw_id.starts_with("VL") {
            vec![raw_id.to_string(), raw_id[2..].to_string()]
        } else {
            vec![format!("VL{}", raw_id), raw_id.to_string()]
        };

        for bid in browse_candidates {
            if let Ok(res) = self
                .innertube_post("browse", json!({ "browseId": bid }))
                .await
            {
                let mut items = Vec::new();
                let mut seen = HashSet::new();
                collect_list_items_recursive(&res, &mut items, &mut seen, limit);
                items.retain(|it| !it.video_id.is_empty());

                if !items.is_empty() {
                    let (title, author, thumbnail) = extract_playlist_header(&res, raw_id);
                    return Ok(PlaylistData {
                        playlist_id: raw_id.to_string(),
                        title,
                        author,
                        thumbnail,
                        track_count: items.len(),
                        items,
                    });
                }
            }
        }

        Err(anyhow!("Playlist tidak ditemukan atau kosong"))
    }

    pub async fn get_track_info(&self, video_id: &str) -> Result<TrackItem> {
        let vid = video_id.trim();
        if !is_valid_video_id(vid) {
            return Err(anyhow!("Video ID tidak valid"));
        }

        if let Ok(res) = self
            .innertube_post(
                "next",
                json!({
                    "videoId": vid,
                    "isAudioOnly": true
                }),
            )
            .await
        {
            let items = extract_playlist_panel_items(&res);
            if let Some(found) = items.into_iter().find(|t| t.video_id == vid) {
                return Ok(found);
            }
        }

        if let Some(oe) = self.fetch_oembed(vid).await {
            let title = oe
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let author = oe
                .get("author_name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .trim_end_matches("- Topic")
                .trim()
                .to_string();
            let thumb = oe
                .get("thumbnail_url")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", vid));

            return Ok(TrackItem {
                video_id: vid.to_string(),
                item_type: "song".to_string(),
                title: if title.is_empty() {
                    format!("YouTube Track ({})", vid)
                } else {
                    title
                },
                artist: author,
                thumbnail: thumb,
                ..Default::default()
            });
        }

        Ok(TrackItem {
            video_id: vid.to_string(),
            item_type: "song".to_string(),
            title: format!("YouTube Track ({})", vid),
            artist: "YouTube Music".to_string(),
            thumbnail: format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", vid),
            ..Default::default()
        })
    }

    async fn fetch_oembed(&self, video_id: &str) -> Option<Value> {
        let url = format!(
            "https://www.youtube.com/oembed?url=https%3A%2F%2Fwww.youtube.com%2Fwatch%3Fv%3D{}&format=json",
            video_id
        );
        let resp = self
            .http
            .get(&url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        resp.json::<Value>().await.ok()
    }

    pub async fn get_radio(&self, video_id: &str, limit: usize, mode: &str) -> Result<Vec<TrackItem>> {
        let vid = video_id.trim();
        if !is_valid_video_id(vid) {
            return Err(anyhow!("Seed Video ID tidak valid"));
        }
        let limit = limit.clamp(5, 40);
        let radio_playlist_id = format!("RDAMVM{}", vid);

        let up_next_fut = self.innertube_post(
            "next",
            json!({
                "videoId": vid,
                "playlistId": radio_playlist_id,
                "isAudioOnly": true,
                "enablePersistentPlaylistPanel": true
            }),
        );
        let related_fut = self.fetch_related_signals(vid);

        let (up_next_res, rel) = tokio::join!(up_next_fut, related_fut);

        let mut seed_title = rel.seed_title;
        let mut seed_artist = rel.seed_artist;
        let mut up_next_tracks = Vec::new();

        if let Ok(val) = up_next_res {
            for t in extract_playlist_panel_items(&val) {
                if t.video_id == vid {
                    if seed_title.is_empty() {
                        seed_title = t.title.clone();
                    }
                    if seed_artist.is_empty() {
                        seed_artist = t.artist.clone();
                    }
                    continue;
                }
                up_next_tracks.push(t);
            }
        }

        let mut playlist_tracks = Vec::new();
        if !rel.official_playlist_ids.is_empty()
            && (up_next_tracks.len() + rel.related_tracks.len()) < 16
        {
            if let Ok(pl) = self.get_playlist(&rel.official_playlist_ids[0], 15).await {
                playlist_tracks = pl.items;
            }
        }

        let seed_artist_tokens: HashSet<String> =
            normalize_artist_tokens(&seed_artist).into_iter().collect();
        let seed_song_key = normalize_song_key(&seed_title, &seed_artist);

        struct Candidate {
            track: TrackItem,
            score: f64,
            sources: HashSet<&'static str>,
        }

        let mut candidate_map: HashMap<String, Candidate> = HashMap::new();
        let mut seen_song_keys: HashSet<String> = HashSet::new();

        let mut add_batch =
            |tracks: Vec<TrackItem>, source_name: &'static str, base_score: f64| {
                for (rank, track) in tracks.into_iter().enumerate() {
                    if track.video_id.is_empty() || track.video_id == vid {
                        continue;
                    }
                    if track.duration_sec > 0
                        && (track.duration_sec < 45 || track.duration_sec > 600)
                    {
                        continue;
                    }
                    if is_track_noise(&track.title, &seed_title) {
                        continue;
                    }

                    let sk = normalize_song_key(&track.title, &track.artist);
                    if !seed_song_key.is_empty() && sk == seed_song_key {
                        continue;
                    }

                    let cand_vid = track.video_id.clone();
                    if let Some(existing) = candidate_map.get_mut(&cand_vid) {
                        if existing.track.duration_text.is_empty() && !track.duration_text.is_empty()
                        {
                            existing.track.duration_text = track.duration_text;
                            existing.track.duration_sec = track.duration_sec;
                        }
                        if existing.track.artist.is_empty() && !track.artist.is_empty() {
                            existing.track.artist = track.artist;
                        }
                        existing.sources.insert(source_name);
                        existing.score += (base_score - (rank as f64) * 1.5).max(4.0);
                    } else {
                        if !sk.is_empty() && seen_song_keys.contains(&sk) {
                            continue;
                        }
                        if !sk.is_empty() {
                            seen_song_keys.insert(sk);
                        }
                        let mut sources = HashSet::new();
                        sources.insert(source_name);
                        candidate_map.insert(
                            cand_vid,
                            Candidate {
                                track,
                                score: (base_score - (rank as f64) * 1.5).max(4.0),
                                sources,
                            },
                        );
                    }
                }
            };

        add_batch(rel.related_tracks, "related", 62.0);
        add_batch(up_next_tracks, "upnext", 54.0);
        add_batch(playlist_tracks, "mood_playlist", 36.0);

        let mut scored: Vec<(f64, String, TrackItem)> = candidate_map
            .into_values()
            .map(|mut entry| {
                let artist_tokens = normalize_artist_tokens(&entry.track.artist);
                let is_same_artist = artist_tokens.iter().any(|t| seed_artist_tokens.contains(t));
                let is_similar_artist = artist_tokens.iter().any(|t| rel.similar_artists.contains(t));

                if entry.sources.contains("related") && entry.sources.contains("upnext") {
                    entry.score += 28.0;
                }
                if is_similar_artist {
                    entry.score += if mode == "artist_radio" { 28.0 } else { 22.0 };
                }
                if is_same_artist {
                    entry.score += if mode == "artist_radio" { 34.0 } else { 6.0 };
                }
                let artist_key = artist_tokens
                    .first()
                    .cloned()
                    .unwrap_or_else(|| entry.track.artist.to_lowercase());
                (entry.score, artist_key, entry.track)
            })
            .collect();

        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

        let per_batch_cap = if mode == "artist_radio" { 4 } else { 2 };
        let mut artist_counts: HashMap<String, usize> = HashMap::new();
        let mut ordered = Vec::new();
        let mut overflow = Vec::new();

        for (_, ak, item) in scored {
            let cnt = if ak.is_empty() {
                0
            } else {
                *artist_counts.get(&ak).unwrap_or(&0)
            };
            if !ak.is_empty() && cnt >= per_batch_cap {
                overflow.push(item);
                continue;
            }
            if !ak.is_empty() {
                *artist_counts.entry(ak).or_insert(0) += 1;
            }
            ordered.push(item);
        }

        ordered.extend(overflow);
        ordered.truncate(limit);
        Ok(ordered)
    }

    async fn fetch_related_signals(&self, video_id: &str) -> RelatedSignals {
        let mut out = RelatedSignals::default();
        let Ok(next_res) = self
            .innertube_post(
                "next",
                json!({
                    "videoId": video_id,
                    "isAudioOnly": true
                }),
            )
            .await
        else {
            return out;
        };

        let items = extract_playlist_panel_items(&next_res);
        if let Some(seed_item) = items.iter().find(|t| t.video_id == video_id) {
            out.seed_title = seed_item.title.clone();
            out.seed_artist = seed_item.artist.clone();
        }

        if let Some(rel_browse_id) = find_tab_browse_id(&next_res, "MPTRt_") {
            if let Ok(browse_res) = self
                .innertube_post("browse", json!({ "browseId": rel_browse_id }))
                .await
            {
                let mut seen = HashSet::new();
                collect_related_browse_signals(&browse_res, &mut out, &mut seen);
            }
        }

        out
    }

    pub async fn find_alternative(
        &self,
        title: &str,
        artist: &str,
        exclude_ids: &[String],
    ) -> Option<TrackItem> {
        let t = title.trim();
        if t.is_empty() {
            return None;
        }
        let exclude: HashSet<&str> = exclude_ids.iter().map(|s| s.as_str()).collect();
        let queries = [
            format!("{} {} official video", t, artist).trim().to_string(),
            format!("{} {} lyrics", t, artist).trim().to_string(),
        ];

        let mut candidates = Vec::new();
        for q in queries {
            if let Ok(items) = self.search(&q, "video", 8).await {
                for item in items {
                    if !item.video_id.is_empty() && !exclude.contains(item.video_id.as_str()) {
                        candidates.push(item);
                    }
                    if candidates.len() >= 6 {
                        break;
                    }
                }
            }
            if candidates.len() >= 4 {
                break;
            }
        }

        for cand in candidates.iter().take(5) {
            if self.fetch_oembed(&cand.video_id).await.is_some() {
                return Some(cand.clone());
            }
        }

        candidates.into_iter().next()
    }

    pub async fn get_lyrics(
        &self,
        video_id: &str,
        mut title: String,
        mut artist: String,
        mut duration_sec: i64,
    ) -> Result<LyricsResult> {
        let vid = video_id.trim();
        if !is_valid_video_id(vid) {
            return Err(anyhow!("Video ID tidak valid"));
        }

        if title.trim().is_empty() {
            if let Ok(tr) = self.get_track_info(vid).await {
                title = tr.title;
                if artist.trim().is_empty() {
                    artist = tr.artist;
                }
                if duration_sec == 0 {
                    duration_sec = tr.duration_sec;
                }
            }
        }

        let pairs = build_title_artist_candidates(&title, &artist);
        let primary = pairs.first().cloned().unwrap_or_else(|| {
            (
                clean_track_text_for_lyrics(&title),
                clean_artist_for_lyrics(&artist),
            )
        });

        let (lrc_res, ytm_res) = tokio::join!(
            self.fetch_lrclib_lyrics(&primary.0, &primary.1, duration_sec, false),
            self.fetch_ytm_lyrics(vid)
        );

        let mut best_lrc = lrc_res;
        let mut best_ytm = ytm_res;

        if best_lrc
            .as_ref()
            .map(|l| l.synced_lines.len() < 3)
            .unwrap_or(true)
            && pairs.len() > 1
        {
            for pair in &pairs[1..] {
                if let Some(alt_lrc) = self
                    .fetch_lrclib_lyrics(&pair.0, &pair.1, duration_sec, false)
                    .await
                {
                    let replace = best_lrc
                        .as_ref()
                        .map(|cur| alt_lrc.synced_lines.len() > cur.synced_lines.len())
                        .unwrap_or(true);
                    if replace {
                        best_lrc = Some(alt_lrc);
                    }
                    if best_lrc
                        .as_ref()
                        .map(|l| l.synced_lines.len() >= 3)
                        .unwrap_or(false)
                    {
                        break;
                    }
                }
            }
        }

        if let Some(lrc) = &best_lrc {
            if lrc.synced_lines.len() >= 3 {
                let res_title = if title.is_empty() {
                    lrc.matched_title.clone()
                } else {
                    title.clone()
                };
                let cleaned_artist = clean_artist_for_lyrics(&artist);
                let res_artist = if cleaned_artist.is_empty() {
                    lrc.matched_artist.clone()
                } else {
                    cleaned_artist
                };
                return Ok(build_lyrics_result(
                    vid,
                    &res_title,
                    &res_artist,
                    "LRCLIB (Synced)",
                    lrc.synced_lines.clone(),
                    lrc.plain_lines.clone(),
                ));
            }
        }

        // Tier 2: alternate YT Music song uploads with same title
        if best_ytm.is_none() && !primary.0.is_empty() {
            if let Ok(items) = self.search(&primary.0, "song", 10).await {
                let candidates: Vec<TrackItem> = items
                    .into_iter()
                    .filter(|n| {
                        !n.video_id.is_empty()
                            && n.video_id != vid
                            && word_overlap_score(&primary.0, &n.title) >= 0.85
                    })
                    .take(3)
                    .collect();

                for cand in candidates {
                    let cand_artist = clean_artist_for_lyrics(&cand.artist);
                    let lrc_fut = if !cand_artist.is_empty()
                        && cand_artist.to_lowercase() != primary.1.to_lowercase()
                    {
                        Some(self.fetch_lrclib_lyrics(
                            &primary.0,
                            &cand_artist,
                            if cand.duration_sec > 0 {
                                cand.duration_sec
                            } else {
                                duration_sec
                            },
                            false,
                        ))
                    } else {
                        None
                    };

                    let (c_ytm, c_lrc) = match lrc_fut {
                        Some(f) => tokio::join!(self.fetch_ytm_lyrics(&cand.video_id), f),
                        None => (self.fetch_ytm_lyrics(&cand.video_id).await, None),
                    };

                    if let Some(cl) = c_lrc {
                        if cl.synced_lines.len() >= 3 {
                            return Ok(build_lyrics_result(
                                vid,
                                &title,
                                &clean_artist_for_lyrics(&artist),
                                &format!("LRCLIB (Synced • {})", cl.matched_artist),
                                cl.synced_lines,
                                cl.plain_lines,
                            ));
                        }
                    }
                    if best_ytm.is_none() {
                        if let Some((lines, src)) = c_ytm {
                            best_ytm = Some((
                                lines,
                                format!(
                                    "{} ({})",
                                    if src.is_empty() { "YouTube Music" } else { &src },
                                    if cand_artist.is_empty() {
                                        &cand.title
                                    } else {
                                        &cand_artist
                                    }
                                ),
                            ));
                        }
                    }
                }
            }
        }

        // Tier 3: title-only LRCLIB fallback
        let title_words = normalize_words(&primary.0);
        if title_words.len() >= 2 && primary.0.len() >= 8 {
            if let Some(title_only) = self
                .fetch_lrclib_lyrics(&primary.0, "", duration_sec, true)
                .await
            {
                if title_only.synced_lines.len() >= 3 {
                    return Ok(build_lyrics_result(
                        vid,
                        if title.is_empty() {
                            &title_only.matched_title
                        } else {
                            &title
                        },
                        &clean_artist_for_lyrics(&artist),
                        &format!("LRCLIB (Synced • {})", title_only.matched_artist),
                        title_only.synced_lines,
                        title_only.plain_lines,
                    ));
                }
                if best_lrc.is_none()
                    && title_only
                        .plain_lines
                        .iter()
                        .filter(|l| !l.trim().is_empty())
                        .count()
                        >= 2
                {
                    best_lrc = Some(title_only);
                }
            }
        }

        // Tier 4: Plain lyrics fallback
        if let Some((plain, src)) = best_ytm {
            if !plain.is_empty() {
                return Ok(build_lyrics_result(
                    vid,
                    &title,
                    &clean_artist_for_lyrics(&artist),
                    if src.is_empty() { "YouTube Music" } else { &src },
                    vec![],
                    plain,
                ));
            }
        }

        if let Some(lrc) = best_lrc {
            if lrc.plain_lines.iter().filter(|l| !l.trim().is_empty()).count() >= 2 {
                return Ok(build_lyrics_result(
                    vid,
                    if title.is_empty() {
                        &lrc.matched_title
                    } else {
                        &title
                    },
                    &clean_artist_for_lyrics(&artist),
                    &format!("LRCLIB ({})", lrc.matched_artist),
                    vec![],
                    lrc.plain_lines,
                ));
            }
        }

        Ok(LyricsResult {
            found: false,
            synced: false,
            video_id: vid.to_string(),
            title,
            artist: clean_artist_for_lyrics(&artist),
            source: String::new(),
            lines: vec![],
            plain_lines: vec![],
        })
    }

    pub async fn search_lyrics(&self, query: &str) -> Result<Vec<LyricsSearchItem>> {
        let cleaned = clean_track_text_for_lyrics(query);
        let q = if cleaned.is_empty() {
            query.trim().to_string()
        } else {
            cleaned
        };
        if q.is_empty() {
            return Ok(vec![]);
        }

        let lrc_fut = async {
            let url = format!("https://lrclib.net/api/search?q={}", urlencoding_simple(&q));
            let resp = self
                .http
                .get(&url)
                .header("User-Agent", LRCLIB_UA)
                .timeout(Duration::from_secs(5))
                .send()
                .await
                .ok()?;
            if !resp.status().is_success() {
                return None;
            }
            resp.json::<Value>().await.ok()
        };

        let ytm_fut = self.search(&q, "song", 6);

        let (lrc_val, ytm_res) = tokio::join!(lrc_fut, ytm_fut);
        let mut results = Vec::new();

        if let Some(Value::Array(arr)) = lrc_val {
            for item in arr.into_iter().take(8) {
                let synced_str = item
                    .get("syncedLyrics")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let plain_str = item
                    .get("plainLyrics")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if synced_str.is_empty() && plain_str.is_empty() {
                    continue;
                }
                let has_synced = !synced_str.is_empty();
                results.push(LyricsSearchItem {
                    kind: "lrclib".to_string(),
                    lrclib_id: item.get("id").and_then(|v| v.as_i64()).unwrap_or(0),
                    video_id: String::new(),
                    title: item
                        .get("trackName")
                        .or_else(|| item.get("name"))
                        .and_then(|v| v.as_str())
                        .unwrap_or(&q)
                        .to_string(),
                    artist: item
                        .get("artistName")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    album: item
                        .get("albumName")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    duration_sec: item
                        .get("duration")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0)
                        .round() as i64,
                    synced: has_synced,
                    source: if has_synced {
                        "LRCLIB (Synced)".to_string()
                    } else {
                        "LRCLIB (Teks)".to_string()
                    },
                });
            }
        }

        if let Ok(items) = ytm_res {
            for it in items.into_iter().filter(|i| !i.video_id.is_empty()).take(4) {
                results.push(LyricsSearchItem {
                    kind: "ytm".to_string(),
                    lrclib_id: 0,
                    video_id: it.video_id,
                    title: it.title,
                    artist: clean_artist_for_lyrics(&it.artist),
                    album: it.album,
                    duration_sec: it.duration_sec,
                    synced: false,
                    source: "YouTube Music".to_string(),
                });
            }
        }

        Ok(results)
    }

    pub async fn pick_lyrics(
        &self,
        kind: &str,
        target_video_id: &str,
        lrclib_id: i64,
        ytm_vid: &str,
    ) -> Result<LyricsResult> {
        if kind == "lrclib" && lrclib_id > 0 {
            let url = format!("https://lrclib.net/api/get/{}", lrclib_id);
            let resp = self
                .http
                .get(&url)
                .header("User-Agent", LRCLIB_UA)
                .timeout(Duration::from_secs(5))
                .send()
                .await?;
            if !resp.status().is_success() {
                return Err(anyhow!("Data lirik LRCLIB tidak ditemukan."));
            }
            let rec: Value = resp.json().await?;
            let synced_lines =
                parse_lrc(rec.get("syncedLyrics").and_then(|v| v.as_str()).unwrap_or(""));
            let plain_lines: Vec<String> = rec
                .get("plainLyrics")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .lines()
                .map(|s| s.trim_end().to_string())
                .collect();
            if synced_lines.len() < 3
                && plain_lines.iter().filter(|l| !l.trim().is_empty()).count() < 2
            {
                return Err(anyhow!("Entri lirik kosong."));
            }
            let track_name = rec
                .get("trackName")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let artist_name = rec
                .get("artistName")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let src = if synced_lines.len() >= 3 {
                format!("LRCLIB (Synced • {})", artist_name)
            } else {
                format!("LRCLIB ({})", artist_name)
            };
            return Ok(build_lyrics_result(
                target_video_id,
                track_name,
                artist_name,
                &src,
                synced_lines,
                plain_lines,
            ));
        }

        if kind == "ytm" && is_valid_video_id(ytm_vid) {
            if let Some((plain, src)) = self.fetch_ytm_lyrics(ytm_vid).await {
                if !plain.is_empty() {
                    return Ok(build_lyrics_result(
                        if target_video_id.is_empty() {
                            ytm_vid
                        } else {
                            target_video_id
                        },
                        "",
                        "",
                        if src.is_empty() { "YouTube Music" } else { &src },
                        vec![],
                        plain,
                    ));
                }
            }
            return Err(anyhow!("Lagu YouTube Music tersebut tidak memiliki lirik."));
        }

        Err(anyhow!("Pilihan lirik tidak valid."))
    }

    pub async fn search_by_lyrics(&self, raw_q: &str, limit: usize) -> Result<Vec<TrackItem>> {
        let limit = limit.clamp(5, 25);
        let stripped = Regex::new(r"(?i)\b(lirik|lyrics|lyric)\b")
            .unwrap()
            .replace_all(raw_q, " ")
            .to_string();
        let base_q = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
        let base_q = if base_q.is_empty() {
            raw_q.trim().to_string()
        } else {
            base_q
        };

        let q1 = base_q.clone();
        let q2 = format!("{} lyrics", base_q);
        let q3 = format!("{} lirik", base_q);

        let (r1, r2, r3) = tokio::join!(
            self.search_direct(&q1, "song", 14),
            self.search_direct(&q2, "song", 14),
            self.search_direct(&q3, "song", 14),
        );

        struct Cand {
            track: TrackItem,
            search_score: f64,
            hits: usize,
            lyric_matched: bool,
            lyric_score: i32,
            lyric_snippet: String,
            lyric_source: String,
        }

        let mut cand_map: HashMap<String, Cand> = HashMap::new();
        let mut seen_keys: HashSet<String> = HashSet::new();

        for (res, weight) in [(r1, 36.0), (r2, 28.0), (r3, 28.0)] {
            if let Ok(list) = res {
                for (rank, norm) in list.into_iter().take(12).enumerate() {
                    if norm.video_id.is_empty() || is_track_noise(&norm.title, &base_q) {
                        continue;
                    }
                    let sk = normalize_song_key(&norm.title, &norm.artist);
                    let vid = norm.video_id.clone();
                    if let Some(existing) = cand_map.get_mut(&vid) {
                        existing.hits += 1;
                        existing.search_score += (weight - (rank as f64) * 2.5).max(6.0);
                    } else {
                        if !sk.is_empty() && seen_keys.contains(&sk) {
                            continue;
                        }
                        if !sk.is_empty() {
                            seen_keys.insert(sk);
                        }
                        cand_map.insert(
                            vid,
                            Cand {
                                track: norm,
                                search_score: (weight - (rank as f64) * 2.5).max(6.0),
                                hits: 1,
                                lyric_matched: false,
                                lyric_score: 0,
                                lyric_snippet: String::new(),
                                lyric_source: String::new(),
                            },
                        );
                    }
                }
            }
        }

        let mut cands: Vec<Cand> = cand_map.into_values().collect();
        for c in &mut cands {
            if c.hits >= 2 {
                c.search_score += (c.hits as f64) * 12.0;
            }
        }
        cands.sort_by(|a, b| {
            b.search_score
                .partial_cmp(&a.search_score)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let verify_count = cands.len().min(8);
        let mut futures = Vec::with_capacity(verify_count);
        for (idx, c) in cands.iter().take(verify_count).enumerate() {
            let vid = c.track.video_id.clone();
            let t = c.track.title.clone();
            let a = c.track.artist.clone();
            let d = c.track.duration_sec;
            let q_ref = base_q.clone();
            let this = self.clone();

            futures.push(tokio::spawn(async move {
                let mut plain_lines: Option<Vec<String>> = None;
                let mut source = String::new();

                if let Ok(Some((lines, _))) =
                    tokio::time::timeout(Duration::from_millis(2600), this.fetch_ytm_lyrics(&vid))
                        .await
                {
                    if !lines.is_empty() {
                        plain_lines = Some(lines);
                        source = "YouTube Music".to_string();
                    }
                }

                if plain_lines.is_none() && idx < 4 {
                    if let Ok(Some(lrc)) = tokio::time::timeout(
                        Duration::from_millis(2400),
                        this.fetch_lrclib_lyrics(&t, &a, d, false),
                    )
                    .await
                    {
                        let lines = if !lrc.plain_lines.is_empty() {
                            lrc.plain_lines
                        } else {
                            lrc.synced_lines.into_iter().map(|l| l.text).collect()
                        };
                        if !lines.is_empty() {
                            plain_lines = Some(lines);
                            source = "LRCLIB".to_string();
                        }
                    }
                }

                if let Some(lines) = plain_lines {
                    let m = match_lyrics_snippet(&lines, &q_ref);
                    if m.matched {
                        return (idx, true, m.score, m.snippet, source);
                    }
                }
                (idx, false, 0, String::new(), String::new())
            }));
        }

        for handle in futures {
            if let Ok((idx, matched, score, snippet, source)) = handle.await {
                if matched {
                    if let Some(c) = cands.get_mut(idx) {
                        c.lyric_matched = true;
                        c.lyric_score = score;
                        c.lyric_snippet = snippet;
                        c.lyric_source = source;
                    }
                }
            }
        }

        cands.sort_by(|a, b| {
            let sa = (if a.lyric_matched {
                500.0 + (a.lyric_score as f64) * 2.0
            } else {
                0.0
            }) + a.search_score;
            let sb = (if b.lyric_matched {
                500.0 + (b.lyric_score as f64) * 2.0
            } else {
                0.0
            }) + b.search_score;
            sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
        });

        Ok(cands
            .into_iter()
            .take(limit)
            .map(|c| {
                let mut tr = c.track;
                tr.lyric_matched = Some(c.lyric_matched);
                tr.lyric_snippet = if c.lyric_snippet.is_empty() {
                    None
                } else {
                    Some(c.lyric_snippet)
                };
                tr.lyric_source = if c.lyric_source.is_empty() {
                    None
                } else {
                    Some(c.lyric_source)
                };
                tr
            })
            .collect())
    }

    async fn fetch_ytm_lyrics(&self, video_id: &str) -> Option<(Vec<String>, String)> {
        let next_res = tokio::time::timeout(
            Duration::from_millis(4500),
            self.innertube_post(
                "next",
                json!({
                    "videoId": video_id,
                    "isAudioOnly": true
                }),
            ),
        )
        .await
        .ok()?
        .ok()?;

        let browse_id = find_tab_browse_id(&next_res, "MPLYt_")?;
        let browse_res = tokio::time::timeout(
            Duration::from_millis(4500),
            self.innertube_post("browse", json!({ "browseId": browse_id })),
        )
        .await
        .ok()?
        .ok()?;

        extract_lyrics_from_browse(&browse_res)
    }

    async fn fetch_lrclib_lyrics(
        &self,
        title: &str,
        artist: &str,
        duration_sec: i64,
        allow_title_only: bool,
    ) -> Option<LrclibRecord> {
        let clean_title = {
            let c = clean_track_text_for_lyrics(title);
            if c.is_empty() {
                title.trim().to_string()
            } else {
                c
            }
        };
        if clean_title.is_empty() {
            return None;
        }
        let clean_artist = clean_artist_for_lyrics(artist);
        let primary_artist = normalize_artist_tokens(&clean_artist)
            .into_iter()
            .next()
            .unwrap_or_else(|| clean_artist.clone());

        let parse_record = |rec: &Value| -> Option<LrclibRecord> {
            let obj = rec.as_object()?;
            let synced_lines =
                parse_lrc(obj.get("syncedLyrics").and_then(|v| v.as_str()).unwrap_or(""));
            let plain_lines: Vec<String> = obj
                .get("plainLyrics")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .lines()
                .map(|s| s.trim_end().to_string())
                .collect();
            if synced_lines.len() < 3
                && plain_lines.iter().filter(|l| !l.trim().is_empty()).count() < 2
            {
                return None;
            }
            Some(LrclibRecord {
                synced_lines,
                plain_lines,
                matched_title: obj
                    .get("trackName")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&clean_title)
                    .to_string(),
                matched_artist: obj
                    .get("artistName")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&clean_artist)
                    .to_string(),
            })
        };

        if !clean_artist.is_empty() && !allow_title_only {
            let mut url = format!(
                "https://lrclib.net/api/get?track_name={}&artist_name={}",
                urlencoding_simple(&clean_title),
                urlencoding_simple(&clean_artist)
            );
            if duration_sec > 0 {
                url.push_str(&format!("&duration={}", duration_sec));
            }
            if let Ok(resp) = self
                .http
                .get(&url)
                .header("User-Agent", LRCLIB_UA)
                .timeout(Duration::from_secs(4))
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(val) = resp.json::<Value>().await {
                        if let Some(parsed) = parse_record(&val) {
                            if parsed.synced_lines.len() >= 3 {
                                return Some(parsed);
                            }
                        }
                    }
                }
            }
        }

        let search_url = if allow_title_only {
            format!(
                "https://lrclib.net/api/search?track_name={}",
                urlencoding_simple(&clean_title)
            )
        } else {
            let q = format!("{} {}", clean_title, primary_artist).trim().to_string();
            format!("https://lrclib.net/api/search?q={}", urlencoding_simple(&q))
        };

        let resp = self
            .http
            .get(&search_url)
            .header("User-Agent", LRCLIB_UA)
            .timeout(Duration::from_secs(4))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let Value::Array(list) = resp.json::<Value>().await.ok()? else {
            return None;
        };

        let mut best: Option<LrclibRecord> = None;
        let mut best_score: f64 = -999.0;

        for item in list.into_iter().take(12) {
            let Some(cand) = parse_record(&item) else {
                continue;
            };
            let item_title = item
                .get("trackName")
                .or_else(|| item.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let title_sim = word_overlap_score(&clean_title, item_title);
            if allow_title_only && title_sim < 0.85 {
                continue;
            }
            if title_sim < 0.34 {
                continue;
            }

            let mut score = title_sim * 60.0;
            if !clean_artist.is_empty() && !allow_title_only {
                let item_artist = item.get("artistName").and_then(|v| v.as_str()).unwrap_or("");
                let artist_sim = word_overlap_score(&clean_artist, item_artist);
                if artist_sim == 0.0
                    && !item_artist
                        .to_lowercase()
                        .contains(&primary_artist.to_lowercase())
                {
                    score -= 25.0;
                } else {
                    score += artist_sim * 40.0;
                }
            }

            if cand.synced_lines.len() >= 3 {
                score += 50.0;
            }
            let item_dur = item.get("duration").and_then(|v| v.as_f64()).unwrap_or(0.0);
            if duration_sec > 0 && item_dur > 0.0 {
                let diff = (item_dur - (duration_sec as f64)).abs();
                if !allow_title_only && diff > 25.0 {
                    continue;
                }
                score += (25.0 - diff.min(25.0)).max(0.0);
            }

            if score > best_score {
                best_score = score;
                best = Some(cand);
            }
        }

        let min_score = if allow_title_only { 55.0 } else { 30.0 };
        if best_score >= min_score {
            best
        } else {
            None
        }
    }

    pub async fn fetch_thumbnail_bytes(&self, url: &str) -> Option<(String, Vec<u8>)> {
        let parsed = url::Url::parse(url).ok()?;
        if parsed.scheme() != "https" {
            return None;
        }
        let host = parsed.host_str()?.to_lowercase();
        const ALLOWED: [&str; 5] = [
            "i.ytimg.com",
            "i9.ytimg.com",
            "yt3.googleusercontent.com",
            "lh3.googleusercontent.com",
            "yt3.ggpht.com",
        ];
        if !ALLOWED.contains(&host.as_str()) {
            return None;
        }

        let resp = self
            .http
            .get(url)
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let ctype = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("image/jpeg")
            .to_lowercase();
        if !ctype.starts_with("image/") {
            return None;
        }
        let mime = ctype.split(';').next().unwrap_or("image/jpeg").to_string();
        let bytes = resp.bytes().await.ok()?.to_vec();
        if bytes.len() <= 100 {
            return None;
        }
        Some((mime, bytes))
    }
}

#[derive(Default)]
struct RelatedSignals {
    seed_title: String,
    seed_artist: String,
    related_tracks: Vec<TrackItem>,
    similar_artists: HashSet<String>,
    official_playlist_ids: Vec<String>,
}

struct LrclibRecord {
    synced_lines: Vec<LyricLine>,
    plain_lines: Vec<String>,
    matched_title: String,
    matched_artist: String,
}

fn build_lyrics_result(
    video_id: &str,
    title: &str,
    artist: &str,
    source: &str,
    synced_lines: Vec<LyricLine>,
    plain_lines: Vec<String>,
) -> LyricsResult {
    let has_synced = synced_lines.len() >= 3;
    let final_plain = if !plain_lines.is_empty() {
        plain_lines
    } else if has_synced {
        synced_lines.iter().map(|l| l.text.clone()).collect()
    } else {
        vec![]
    };

    LyricsResult {
        found: true,
        synced: has_synced,
        video_id: video_id.to_string(),
        title: title.to_string(),
        artist: artist.to_string(),
        source: source.to_string(),
        lines: if has_synced { synced_lines } else { vec![] },
        plain_lines: final_plain,
    }
}

fn extract_runs_text(val: Option<&Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    if let Some(s) = v.as_str() {
        return s.trim().to_string();
    }
    if let Some(runs) = v.get("runs").and_then(|r| r.as_array()) {
        let mut out = String::new();
        for r in runs {
            if let Some(t) = r.get("text").and_then(|x| x.as_str()) {
                out.push_str(t);
            }
        }
        return out.trim().to_string();
    }
    if let Some(s) = v.get("simpleText").and_then(|x| x.as_str()) {
        return s.trim().to_string();
    }
    String::new()
}

fn pick_best_thumbnail(val: Option<&Value>, video_id: &str) -> String {
    let mut best_url = String::new();
    let mut best_w = -1i64;

    let mut scan = |arr: &Vec<Value>| {
        for item in arr {
            if let Some(u) = item.get("url").and_then(|v| v.as_str()) {
                let w = item.get("width").and_then(|v| v.as_i64()).unwrap_or(0);
                if w >= best_w {
                    best_w = w;
                    best_url = u.to_string();
                }
            }
        }
    };

    if let Some(v) = val {
        if let Some(arr) = v.as_array() {
            scan(arr);
        } else if let Some(arr) = v.get("thumbnails").and_then(|t| t.as_array()) {
            scan(arr);
        } else if let Some(arr) = v
            .pointer("/musicThumbnailRenderer/thumbnail/thumbnails")
            .and_then(|t| t.as_array())
        {
            scan(arr);
        } else if let Some(arr) = v
            .pointer("/croppedSquareThumbnailRenderer/thumbnail/thumbnails")
            .and_then(|t| t.as_array())
        {
            scan(arr);
        }
    }

    if best_url.is_empty() && !video_id.is_empty() {
        return format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", video_id);
    }
    best_url
}

fn format_duration(seconds: i64) -> String {
    if seconds <= 0 {
        return String::new();
    }
    let m = seconds / 60;
    let s = seconds % 60;
    format!("{}:{:02}", m, s)
}

pub fn parse_duration_sec(text: &str) -> i64 {
    let clean = text.trim();
    if clean.is_empty() {
        return 0;
    }
    let parts: Vec<i64> = clean
        .split([':', '.'])
        .filter_map(|p| p.trim().parse::<i64>().ok())
        .collect();
    match parts.len() {
        2 => parts[0] * 60 + parts[1],
        3 => parts[0] * 3600 + parts[1] * 60 + parts[2],
        _ => 0,
    }
}

fn parse_music_responsive_list_item(item: &Value) -> Option<TrackItem> {
    let mut video_id = item
        .pointer("/playlistItemData/videoId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    if video_id.is_empty() {
        video_id = item
            .pointer("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
    }

    let mut playlist_id = item
        .pointer("/navigationEndpoint/browseEndpoint/browseId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    if playlist_id.is_empty() {
        playlist_id = item
            .pointer("/overlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchPlaylistEndpoint/playlistId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
    }

    if playlist_id.starts_with("VL") && playlist_id.len() > 4 {
        playlist_id = playlist_id[2..].to_string();
    }

    let is_playlist_browse = playlist_id.starts_with("PL")
        || playlist_id.starts_with("RD")
        || playlist_id.starts_with("OLAK");

    if video_id.is_empty() && !is_playlist_browse {
        return None;
    }

    let cols = item.get("flexColumns").and_then(|v| v.as_array())?;
    let title = cols
        .first()
        .map(|c| extract_runs_text(c.pointer("/musicResponsiveListItemFlexColumnRenderer/text")))
        .unwrap_or_default();
    let title = if title.is_empty() {
        "Untitled".to_string()
    } else {
        title
    };

    let mut artist = String::new();
    let mut album = String::new();
    let mut duration_text = String::new();
    let mut duration_sec = 0i64;
    let mut item_type = if video_id.is_empty() {
        "playlist".to_string()
    } else {
        "song".to_string()
    };

    if let Some(col1) = cols.get(1) {
        if let Some(runs) = col1
            .pointer("/musicResponsiveListItemFlexColumnRenderer/text/runs")
            .and_then(|r| r.as_array())
        {
            let mut artists = Vec::new();
            for run in runs {
                let txt = run.get("text").and_then(|v| v.as_str()).unwrap_or("").trim();
                if txt.is_empty() || txt == "•" || txt == "," || txt == "&" {
                    continue;
                }
                if let Some(page_type) = run
                    .pointer("/navigationEndpoint/browseEndpoint/browseEndpointContextSupportedConfigs/browseEndpointContextMusicConfig/pageType")
                    .and_then(|v| v.as_str())
                {
                    if page_type.contains("ARTIST") {
                        artists.push(txt.to_string());
                        continue;
                    } else if page_type.contains("ALBUM") {
                        album = txt.to_string();
                        continue;
                    }
                }
                let lower = txt.to_lowercase();
                if lower == "video" {
                    item_type = "video".to_string();
                    continue;
                }
                if lower == "song" || lower == "lagu" || lower == "playlist" || lower == "album" {
                    if lower == "playlist" {
                        item_type = "playlist".to_string();
                    }
                    continue;
                }
                if Regex::new(r"^\d{1,2}:\d{2}(?::\d{2})?$")
                    .unwrap()
                    .is_match(txt)
                {
                    duration_text = txt.to_string();
                    duration_sec = parse_duration_sec(txt);
                    continue;
                }
                if lower.contains("ditonton") || lower.contains("views") || lower.contains("plays")
                {
                    continue;
                }
                if artists.is_empty() {
                    artists.push(txt.to_string());
                }
            }
            if !artists.is_empty() {
                artist = artists.join(", ");
            }
        }
    }

    if duration_sec == 0 {
        if let Some(fixed) = item.get("fixedColumns").and_then(|v| v.as_array()) {
            for fc in fixed {
                let txt = extract_runs_text(
                    fc.pointer("/musicResponsiveListItemFixedColumnRenderer/text"),
                );
                let sec = parse_duration_sec(&txt);
                if sec > 0 {
                    duration_sec = sec;
                    duration_text = format_duration(sec);
                    break;
                }
            }
        }
    }

    let thumb = pick_best_thumbnail(item.get("thumbnail"), &video_id);
    if video_id.is_empty() && playlist_id.is_empty() {
        return None;
    }

    Some(TrackItem {
        video_id: video_id.clone(),
        playlist_id: if video_id.is_empty() {
            playlist_id
        } else {
            String::new()
        },
        item_type,
        title,
        artist,
        album,
        duration_text,
        duration_sec,
        thumbnail: thumb,
        queue_status: None,
        lyric_matched: None,
        lyric_snippet: None,
        lyric_source: None,
    })
}

fn parse_two_row_item(item: &Value) -> Option<TrackItem> {
    let mut video_id = item
        .pointer("/navigationEndpoint/watchEndpoint/videoId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if video_id.is_empty() {
        video_id = item
            .pointer("/thumbnailOverlay/musicItemThumbnailOverlayRenderer/content/musicPlayButtonRenderer/playNavigationEndpoint/watchEndpoint/videoId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
    }

    let mut playlist_id = item
        .pointer("/navigationEndpoint/browseEndpoint/browseId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if playlist_id.is_empty() {
        playlist_id = item
            .pointer("/navigationEndpoint/watchPlaylistEndpoint/playlistId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
    }
    if playlist_id.starts_with("VL") && playlist_id.len() > 4 {
        playlist_id = playlist_id[2..].to_string();
    }

    if video_id.is_empty()
        && !(playlist_id.starts_with("PL")
            || playlist_id.starts_with("RD")
            || playlist_id.starts_with("OLAK"))
    {
        return None;
    }

    let title = extract_runs_text(item.get("title"));
    let artist = view_suffix_re()
        .replace(&extract_runs_text(item.get("subtitle")), "")
        .trim()
        .to_string();
    let thumb = pick_best_thumbnail(item.get("thumbnailRenderer"), &video_id);

    Some(TrackItem {
        video_id: video_id.clone(),
        playlist_id: if video_id.is_empty() {
            playlist_id
        } else {
            String::new()
        },
        item_type: if video_id.is_empty() {
            "playlist".to_string()
        } else {
            "song".to_string()
        },
        title: if title.is_empty() {
            "Untitled".to_string()
        } else {
            title
        },
        artist,
        thumbnail: thumb,
        ..Default::default()
    })
}

fn collect_list_items_recursive(
    node: &Value,
    out: &mut Vec<TrackItem>,
    seen: &mut HashSet<String>,
    limit: usize,
) {
    if out.len() >= limit {
        return;
    }
    match node {
        Value::Object(map) => {
            if let Some(li) = map.get("musicResponsiveListItemRenderer") {
                if let Some(track) = parse_music_responsive_list_item(li) {
                    let key = if !track.video_id.is_empty() {
                        format!("v:{}", track.video_id)
                    } else {
                        format!("p:{}", track.playlist_id)
                    };
                    if seen.insert(key) {
                        out.push(track);
                    }
                }
            }
            for v in map.values() {
                if out.len() >= limit {
                    break;
                }
                collect_list_items_recursive(v, out, seen, limit);
            }
        }
        Value::Array(arr) => {
            for v in arr {
                if out.len() >= limit {
                    break;
                }
                collect_list_items_recursive(v, out, seen, limit);
            }
        }
        _ => {}
    }
}

fn extract_sections(root: &Value, default_title: &str) -> Vec<ExploreSection> {
    let mut sections = Vec::new();
    let sec_list = find_first_section_list(root);
    let Some(contents) = sec_list else {
        return sections;
    };

    for sec in contents {
        let (title, items_arr) = if let Some(car) = sec.get("musicCarouselShelfRenderer") {
            let t = extract_runs_text(
                car.pointer("/header/musicCarouselShelfBasicHeaderRenderer/title"),
            );
            let arr = car
                .get("contents")
                .and_then(|c| c.as_array())
                .cloned()
                .unwrap_or_default();
            (t, arr)
        } else if let Some(shelf) = sec.get("musicShelfRenderer") {
            let t = extract_runs_text(shelf.get("title"));
            let arr = shelf
                .get("contents")
                .and_then(|c| c.as_array())
                .cloned()
                .unwrap_or_default();
            (t, arr)
        } else {
            continue;
        };

        let mut sec_items = Vec::new();
        let mut seen = HashSet::new();
        for c in items_arr {
            let parsed = if let Some(li) = c.get("musicResponsiveListItemRenderer") {
                parse_music_responsive_list_item(li)
            } else if let Some(tw) = c.get("musicTwoRowItemRenderer") {
                parse_two_row_item(tw)
            } else {
                None
            };
            if let Some(tr) = parsed {
                let key = if !tr.video_id.is_empty() {
                    format!("v:{}", tr.video_id)
                } else {
                    format!("p:{}", tr.playlist_id)
                };
                if seen.insert(key) {
                    sec_items.push(tr);
                }
            }
            if sec_items.len() >= 16 {
                break;
            }
        }

        if !sec_items.is_empty() {
            sections.push(ExploreSection {
                title: if title.is_empty() {
                    default_title.to_string()
                } else {
                    title
                },
                items: sec_items,
            });
        }
    }

    sections
}

fn find_first_section_list(val: &Value) -> Option<&Vec<Value>> {
    match val {
        Value::Object(map) => {
            if let Some(arr) = map
                .get("sectionListRenderer")
                .and_then(|s| s.get("contents"))
                .and_then(|c| c.as_array())
            {
                return Some(arr);
            }
            for v in map.values() {
                if let Some(found) = find_first_section_list(v) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(arr) => {
            for v in arr {
                if let Some(found) = find_first_section_list(v) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

fn extract_playlist_header(val: &Value, fallback_id: &str) -> (String, String, String) {
    let mut title = fallback_id.to_string();
    let mut author = String::new();
    let mut thumb = String::new();

    fn walk(node: &Value, title: &mut String, author: &mut String, thumb: &mut String) {
        if let Value::Object(map) = node {
            if let Some(h) = map
                .get("musicResponsiveHeaderRenderer")
                .or_else(|| map.get("musicDetailHeaderRenderer"))
            {
                let t = extract_runs_text(h.get("title"));
                if !t.is_empty() {
                    *title = t;
                }
                let a = extract_runs_text(h.get("straplineTextOne").or_else(|| h.get("subtitle")));
                if !a.is_empty() {
                    *author = a;
                }
                let th = pick_best_thumbnail(h.get("thumbnail"), "");
                if !th.is_empty() {
                    *thumb = th;
                }
            }
            for v in map.values() {
                walk(v, title, author, thumb);
            }
        } else if let Value::Array(arr) = node {
            for v in arr {
                walk(v, title, author, thumb);
            }
        }
    }

    walk(val, &mut title, &mut author, &mut thumb);
    (title, author, thumb)
}

fn extract_playlist_panel_items(root: &Value) -> Vec<TrackItem> {
    let mut items = Vec::new();
    let mut seen = HashSet::new();

    fn walk(node: &Value, items: &mut Vec<TrackItem>, seen: &mut HashSet<String>) {
        match node {
            Value::Object(map) => {
                if let Some(pp) = map.get("playlistPanelVideoRenderer") {
                    let vid = pp
                        .get("videoId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim();
                    if is_valid_video_id(vid) && seen.insert(vid.to_string()) {
                        let title = extract_runs_text(pp.get("title"));
                        let artist = view_suffix_re()
                            .replace(&extract_runs_text(pp.get("shortBylineText").or_else(|| pp.get("longBylineText"))), "")
                            .trim()
                            .to_string();
                        let dtext = extract_runs_text(pp.get("lengthText"));
                        let dsec = parse_duration_sec(&dtext);
                        let thumb = pick_best_thumbnail(pp.get("thumbnail"), vid);
                        items.push(TrackItem {
                            video_id: vid.to_string(),
                            item_type: "song".to_string(),
                            title: if title.is_empty() {
                                format!("Track {}", vid)
                            } else {
                                title
                            },
                            artist,
                            duration_text: if dtext.is_empty() {
                                format_duration(dsec)
                            } else {
                                dtext
                            },
                            duration_sec: dsec,
                            thumbnail: thumb,
                            ..Default::default()
                        });
                    }
                }
                for v in map.values() {
                    walk(v, items, seen);
                }
            }
            Value::Array(arr) => {
                for v in arr {
                    walk(v, items, seen);
                }
            }
            _ => {}
        }
    }

    walk(root, &mut items, &mut seen);
    items
}

fn find_tab_browse_id(node: &Value, prefix: &str) -> Option<String> {
    match node {
        Value::Object(map) => {
            if let Some(bid) = node
                .pointer("/tabRenderer/endpoint/browseEndpoint/browseId")
                .and_then(|v| v.as_str())
            {
                if bid.starts_with(prefix) {
                    return Some(bid.to_string());
                }
            }
            for v in map.values() {
                if let Some(found) = find_tab_browse_id(v, prefix) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(arr) => {
            for v in arr {
                if let Some(found) = find_tab_browse_id(v, prefix) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

fn collect_related_browse_signals(
    root: &Value,
    out: &mut RelatedSignals,
    seen_tracks: &mut HashSet<String>,
) {
    let Some(sections) = find_first_section_list(root) else {
        return;
    };

    for sec in sections {
        let car = sec.get("musicCarouselShelfRenderer");
        let shelf = sec.get("musicShelfRenderer");
        let title = if let Some(c) = car {
            extract_runs_text(c.pointer("/header/musicCarouselShelfBasicHeaderRenderer/title"))
        } else if let Some(s) = shelf {
            extract_runs_text(s.get("title"))
        } else {
            continue;
        };
        let lower = title.to_lowercase();
        let contents = car
            .and_then(|c| c.get("contents"))
            .or_else(|| shelf.and_then(|s| s.get("contents")))
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();

        if lower.contains("penampilan")
            || lower.contains("other performance")
            || lower.contains("live version")
            || lower.contains("cover")
        {
            continue;
        }

        if lower.contains("artis serupa") || lower.contains("similar artist") {
            for c in contents {
                let name = if let Some(tw) = c.get("musicTwoRowItemRenderer") {
                    extract_runs_text(tw.get("title"))
                } else if let Some(li) = c.get("musicResponsiveListItemRenderer") {
                    extract_runs_text(
                        li.pointer("/flexColumns/0/musicResponsiveListItemFlexColumnRenderer/text"),
                    )
                } else {
                    String::new()
                };
                for tok in normalize_artist_tokens(&name) {
                    out.similar_artists.insert(tok);
                }
            }
            continue;
        }

        if lower.contains("playlist") {
            for c in contents {
                if let Some(tw) = c.get("musicTwoRowItemRenderer") {
                    let bid = tw
                        .pointer("/navigationEndpoint/browseEndpoint/browseId")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let sub = extract_runs_text(tw.get("subtitle")).to_lowercase();
                    if !bid.is_empty()
                        && (sub.contains("youtube music")
                            || bid.starts_with("VLRDCLAK")
                            || bid.starts_with("RDCLAK"))
                    {
                        out.official_playlist_ids.push(bid.to_string());
                    }
                }
            }
            continue;
        }

        for c in contents {
            if let Some(li) = c.get("musicResponsiveListItemRenderer") {
                if let Some(tr) = parse_music_responsive_list_item(li) {
                    if !tr.video_id.is_empty() && seen_tracks.insert(tr.video_id.clone()) {
                        out.related_tracks.push(tr);
                    }
                }
            }
        }
    }
}

fn extract_lyrics_from_browse(val: &Value) -> Option<(Vec<String>, String)> {
    fn walk(node: &Value) -> Option<(Vec<String>, String)> {
        match node {
            Value::Object(map) => {
                if let Some(shelf) = map.get("musicDescriptionShelfRenderer") {
                    let desc = extract_runs_text(shelf.get("description"));
                    let lines: Vec<String> = desc
                        .lines()
                        .map(|l| l.trim_end().to_string())
                        .collect();
                    if lines.iter().filter(|l| !l.trim().is_empty()).count() >= 2 {
                        let footer = extract_runs_text(shelf.get("footer"));
                        return Some((
                            lines,
                            if footer.is_empty() {
                                "YouTube Music".to_string()
                            } else {
                                footer
                            },
                        ));
                    }
                }
                for v in map.values() {
                    if let Some(res) = walk(v) {
                        return Some(res);
                    }
                }
                None
            }
            Value::Array(arr) => {
                for v in arr {
                    if let Some(res) = walk(v) {
                        return Some(res);
                    }
                }
                None
            }
            _ => None,
        }
    }
    walk(val)
}

pub fn is_track_noise(title: &str, seed_title: &str) -> bool {
    let t = title.to_lowercase();
    let s = seed_title.to_lowercase();
    const GUARD_WORDS: [&str; 19] = [
        "karaoke",
        "minus one",
        "backing track",
        "instrumental",
        "teaser",
        "trailer",
        "reaction",
        "tutorial",
        "1 hour",
        "10 hour",
        "full album",
        "tracklist",
        "sped up",
        "slowed",
        "nightcore",
        "funkot",
        "jedag jedug",
        "koplo",
        "mashup",
    ];
    for w in GUARD_WORDS {
        if t.contains(w) && !s.contains(w) {
            return true;
        }
    }
    let dj_re = Regex::new(r"\bdj\b").unwrap();
    if dj_re.is_match(&t) && !dj_re.is_match(&s) {
        return true;
    }
    false
}

pub fn normalize_artist_tokens(artist: &str) -> Vec<String> {
    let lower = artist.to_lowercase();
    artist_split_re()
        .split(&lower)
        .map(|s| s.trim().to_string())
        .filter(|s| s.chars().count() >= 2)
        .collect()
}

pub fn normalize_song_key(title: &str, artist: &str) -> String {
    let lower = title.to_lowercase();
    let no_brackets = bracket_re().replace_all(&lower, " ");
    let no_noise = noise_words_re().replace_all(&no_brackets, " ");
    let clean_title = non_alnum_re()
        .replace_all(&no_noise, " ")
        .trim()
        .to_string();
    if clean_title.is_empty() {
        return String::new();
    }
    let primary_artist = normalize_artist_tokens(artist).into_iter().next().unwrap_or_default();
    format!("{}::{}", clean_title, primary_artist)
}

fn clean_track_text_for_lyrics(text: &str) -> String {
    let no_brackets = bracket_re().replace_all(text, " ");
    let no_noise = noise_words_re().replace_all(&no_brackets, " ");
    no_noise.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_artist_for_lyrics(artist: &str) -> String {
    let parts: Vec<&str> = artist
        .split('•')
        .map(|s| s.trim())
        .filter(|s| {
            if s.is_empty() {
                return false;
            }
            let lower = s.to_lowercase();
            if Regex::new(r"^\d{1,2}[:.]\d{2}$").unwrap().is_match(s) {
                return false;
            }
            if lower.contains("ditonton") || lower.contains("views") || lower.contains("plays") {
                return false;
            }
            !matches!(lower.as_str(), "lagu" | "song" | "video" | "single" | "ep")
        })
        .collect();
    let first = parts.first().copied().unwrap_or(artist);
    Regex::new(r"(?i)\s*-\s*Topic$")
        .unwrap()
        .replace(first, "")
        .trim()
        .to_string()
}

fn build_title_artist_candidates(title: &str, artist: &str) -> Vec<(String, String)> {
    let base_title = {
        let c = clean_track_text_for_lyrics(title);
        if c.is_empty() {
            title.trim().to_string()
        } else {
            c
        }
    };
    let base_artist = clean_artist_for_lyrics(artist);

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push_pair = |t: &str, a: &str| {
        let ct = {
            let c = clean_track_text_for_lyrics(t);
            if c.is_empty() {
                t.trim().to_string()
            } else {
                c
            }
        };
        if ct.is_empty() {
            return;
        }
        let ca = clean_artist_for_lyrics(a);
        let key = format!("{}::{}", ct.to_lowercase(), ca.to_lowercase());
        if seen.insert(key) {
            out.push((ct, ca));
        }
    };

    push_pair(&base_title, &base_artist);

    let dash_parts: Vec<&str> = Regex::new(r"\s+[-–—]\s+")
        .unwrap()
        .split(title)
        .collect();
    if dash_parts.len() == 2 {
        let left = dash_parts[0].trim();
        let right = dash_parts[1].trim();
        if !left.is_empty() && !right.is_empty() {
            push_pair(right, left);
            push_pair(left, right);
        }
    }

    out
}

pub fn parse_lrc(lrc_text: &str) -> Vec<LyricLine> {
    if lrc_text.trim().is_empty() {
        return vec![];
    }
    let re = lrc_tag_re();
    let mut raw_entries: Vec<(i64, String)> = Vec::new();

    for raw_line in lrc_text.lines() {
        let matches: Vec<_> = re.captures_iter(raw_line).collect();
        if matches.is_empty() {
            continue;
        }
        let text = re.replace_all(raw_line, "").trim().to_string();
        for cap in matches {
            let min = cap[1].parse::<i64>().unwrap_or(0);
            let sec = cap[2].parse::<i64>().unwrap_or(0);
            let frac_raw = cap.get(3).map(|m| m.as_str()).unwrap_or("0");
            let ms = match frac_raw.len() {
                1 => frac_raw.parse::<i64>().unwrap_or(0) * 100,
                2 => frac_raw.parse::<i64>().unwrap_or(0) * 10,
                _ => frac_raw[..3.min(frac_raw.len())].parse::<i64>().unwrap_or(0),
            };
            let time_ms = (min * 60 + sec) * 1000 + ms;
            raw_entries.push((time_ms, text.clone()));
        }
    }

    raw_entries.sort_by_key(|e| e.0);

    let mut cleaned: Vec<LyricLine> = Vec::new();
    for i in 0..raw_entries.len() {
        let (time_ms, ref text) = raw_entries[i];
        if text.is_empty() {
            let next_ms = raw_entries.get(i + 1).map(|n| n.0);
            let prev_is_break = cleaned.last().map(|p| p.is_break).unwrap_or(true);
            if !cleaned.is_empty() && !prev_is_break {
                if let Some(n_ms) = next_ms {
                    if n_ms - time_ms >= 4500 {
                        cleaned.push(LyricLine {
                            time_ms,
                            text: "♪  •  •  •  ♪".to_string(),
                            is_break: true,
                        });
                    }
                }
            }
            continue;
        }
        cleaned.push(LyricLine {
            time_ms,
            text: text.clone(),
            is_break: false,
        });
    }
    cleaned
}

fn normalize_words(s: &str) -> Vec<String> {
    let lower = s.to_lowercase();
    non_alnum_re()
        .replace_all(&lower, " ")
        .split_whitespace()
        .filter(|w| w.len() >= 2)
        .map(|w| w.to_string())
        .collect()
}

fn word_overlap_score(a: &str, b: &str) -> f64 {
    let wa: HashSet<String> = normalize_words(a).into_iter().collect();
    let wb: HashSet<String> = normalize_words(b).into_iter().collect();
    if wa.is_empty() || wb.is_empty() {
        return 0.0;
    }
    let hits = wa.iter().filter(|w| wb.contains(*w)).count();
    (hits as f64) / (wa.len().max(wb.len()) as f64)
}

fn tokenize_lyric_text(s: &str) -> Vec<String> {
    let lower = s
        .to_lowercase()
        .replace(['\'', '’', '`'], "");
    non_alnum_re()
        .replace_all(&lower, " ")
        .split_whitespace()
        .map(|w| w.to_string())
        .collect()
}

fn consonant_skeleton(word: &str) -> String {
    word.chars()
        .filter(|c| !matches!(c, 'a' | 'e' | 'i' | 'o' | 'u'))
        .collect()
}

fn is_edit_dist_at_most_one(a: &str, b: &str) -> bool {
    let ab: Vec<char> = a.chars().collect();
    let bb: Vec<char> = b.chars().collect();
    let la = ab.len();
    let lb = bb.len();
    if la.abs_diff(lb) > 1 {
        return false;
    }
    let (mut i, mut j, mut diffs) = (0usize, 0usize, 0usize);
    while i < la && j < lb {
        if ab[i] == bb[j] {
            i += 1;
            j += 1;
        } else {
            diffs += 1;
            if diffs > 1 {
                return false;
            }
            if la > lb {
                i += 1;
            } else if lb > la {
                j += 1;
            } else {
                i += 1;
                j += 1;
            }
        }
    }
    if i < la || j < lb {
        diffs += 1;
    }
    diffs <= 1
}

fn lyric_token_similarity(q_tok: &str, l_tok: &str) -> f64 {
    if q_tok.is_empty() || l_tok.is_empty() {
        return 0.0;
    }
    if q_tok == l_tok {
        return 1.0;
    }
    if matches!(
        (q_tok, l_tok),
        ("ku", "aku")
            | ("aku", "ku")
            | ("tak", "tidak")
            | ("tidak", "tak")
            | ("kau", "engkau")
            | ("engkau", "kau")
            | ("cause", "because")
            | ("because", "cause")
    ) {
        return 0.9;
    }
    if q_tok.len() >= 3 && l_tok.len() >= 3 {
        let sk_q = consonant_skeleton(q_tok);
        let sk_l = consonant_skeleton(l_tok);
        if sk_q.len() >= 3 && sk_q == sk_l {
            return 0.85;
        }
    }
    if q_tok.len() >= 4 && l_tok.len() >= 4 && is_edit_dist_at_most_one(q_tok, l_tok) {
        return 0.82;
    }
    0.0
}

pub struct LyricSnippetMatch {
    pub matched: bool,
    pub score: i32,
    pub snippet: String,
}

pub fn match_lyrics_snippet(plain_lines: &[String], query: &str) -> LyricSnippetMatch {
    let clean_q = Regex::new(r"(?i)\b(lirik|lyrics|lyric)\b")
        .unwrap()
        .replace_all(query, " ")
        .to_string();
    let q_tokens = tokenize_lyric_text(&clean_q);
    if q_tokens.is_empty() || plain_lines.is_empty() {
        return LyricSnippetMatch {
            matched: false,
            score: 0,
            snippet: String::new(),
        };
    }

    let q_norm = q_tokens.join(" ");
    let non_empty: Vec<String> = plain_lines
        .iter()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty() && !(l.starts_with('[') && l.ends_with(']')))
        .collect();

    if non_empty.is_empty() {
        return LyricSnippetMatch {
            matched: false,
            score: 0,
            snippet: String::new(),
        };
    }

    let mut windows = Vec::new();
    for i in 0..non_empty.len() {
        windows.push(non_empty[i].clone());
        if i + 1 < non_empty.len() {
            windows.push(format!("{} / {}", non_empty[i], non_empty[i + 1]));
        }
    }

    let mut best_score = 0.0f64;
    let mut best_snippet = String::new();

    for win in windows {
        let win_tokens = tokenize_lyric_text(&win);
        if win_tokens.is_empty() {
            continue;
        }
        let win_norm = win_tokens.join(" ");

        if q_norm.len() >= 4 && win_norm.contains(&q_norm) {
            let exact_score = 110.0 - if win.contains(" / ") { 4.0 } else { 0.0 };
            if exact_score > best_score {
                best_score = exact_score;
                best_snippet = win;
            }
            continue;
        }

        let mut matched_weight = 0.0f64;
        let mut matched_count = 0usize;
        let mut last_pos: isize = -1;
        let mut in_order_hits = 0usize;

        for qt in &q_tokens {
            let mut best_sim = 0.0f64;
            let mut best_pos: isize = -1;
            for (j, wt) in win_tokens.iter().enumerate() {
                let sim = lyric_token_similarity(qt, wt);
                let j_i = j as isize;
                if sim > best_sim
                    || (sim == best_sim && sim > 0.0 && last_pos >= 0 && j_i > last_pos && best_pos <= last_pos)
                {
                    best_sim = sim;
                    best_pos = j_i;
                }
            }
            if best_sim >= 0.8 {
                matched_weight += best_sim;
                matched_count += 1;
                if best_pos > last_pos {
                    in_order_hits += 1;
                    last_pos = best_pos;
                }
            }
        }

        let min_needed = if q_tokens.len() == 1 {
            1
        } else {
            ((q_tokens.len() as f64) * 0.6).ceil().max(2.0) as usize
        };
        if matched_count < min_needed {
            continue;
        }

        let coverage = matched_weight / (q_tokens.len() as f64);
        let order_ratio = (in_order_hits as f64) / (q_tokens.len() as f64);
        let score =
            coverage * 75.0 + order_ratio * 25.0 - if win.contains(" / ") { 3.0 } else { 0.0 };
        if score > best_score {
            best_score = score;
            best_snippet = win;
        }
    }

    let threshold = if q_tokens.len() == 1 { 85.0 } else { 58.0 };
    if best_score >= threshold && !best_snippet.is_empty() {
        let trimmed = if best_snippet.chars().count() > 140 {
            let s: String = best_snippet.chars().take(139).collect();
            format!("{}…", s.trim_end())
        } else {
            best_snippet
        };
        return LyricSnippetMatch {
            matched: true,
            score: best_score.round() as i32,
            snippet: trimmed,
        };
    }

    LyricSnippetMatch {
        matched: false,
        score: 0,
        snippet: String::new(),
    }
}

fn urlencoding_simple(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_lrc_and_breaks() {
        let lrc = "[00:10.50]Halo dunia\n[00:12.00]\n[00:20.00]Baris kedua\n";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].time_ms, 10500);
        assert_eq!(lines[0].text, "Halo dunia");
        assert!(!lines[0].is_break);
        assert!(lines[1].is_break);
        assert_eq!(lines[2].time_ms, 20000);
        assert_eq!(lines[2].text, "Baris kedua");
    }

    #[test]
    fn test_match_lyrics_snippet_contraction() {
        let plain = vec![
            "Aku tak bisa tanpamu".to_string(),
            "Menunggu di ujung malam".to_string(),
        ];
        let m = match_lyrics_snippet(&plain, "ku tidak bisa tanpamu");
        assert!(m.matched);
        assert!(m.snippet.contains("Aku tak bisa"));
    }

    #[tokio::test]
    #[ignore]
    async fn live_smoke_test_ytm_and_lrclib() {
        let ytm = YtmClient::new().expect("client init");
        let songs = ytm
            .search("tulus hati hati di jalan", "song", 5)
            .await
            .expect("search failed");
        println!("search count: {}", songs.len());
        assert!(!songs.is_empty(), "search returned empty");
        let first = &songs[0];
        println!(
            "first song: {} | {} ({})",
            first.video_id, first.title, first.artist
        );
        assert!(is_valid_video_id(&first.video_id));
        assert!(!first.title.is_empty());

        let sections = ytm.explore().await.expect("explore failed");
        println!("explore sections: {}", sections.len());
        assert!(!sections.is_empty(), "explore returned empty");

        let radio = ytm
            .get_radio(&first.video_id, 10, "same_vibe")
            .await
            .expect("radio failed");
        println!("radio count: {}", radio.len());
        assert!(!radio.is_empty(), "radio returned empty");

        let lyr = ytm
            .get_lyrics(
                &first.video_id,
                first.title.clone(),
                first.artist.clone(),
                first.duration_sec,
            )
            .await
            .expect("lyrics failed");
        println!(
            "lyrics found={} synced={} source={} lines={} plain={}",
            lyr.found,
            lyr.synced,
            lyr.source,
            lyr.lines.len(),
            lyr.plain_lines.len()
        );
    }
}
