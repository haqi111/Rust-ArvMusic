use crate::models::QueueSnapshot;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use tauri::Manager;

pub const ENGINE_INIT_JS: &str = include_str!("../../ui/js/engine-bridge.js");

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EngineCommand {
    pub track_seq: u64,
    pub queue_id: Option<i64>,
    pub video_id: String,
    pub is_playing: bool,
    pub seek_seq: u64,
    pub seek_sec: f64,
    pub volume: f64,
    pub muted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EngineTelemetry {
    pub connected: bool,
    pub loaded_video_id: String,
    pub is_playing: bool,
    pub is_buffering: bool,
    pub is_ad: bool,
    pub current_time: f64,
    pub duration: f64,
    pub host: String,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EngineReport {
    pub event: String,
    pub track_seq: u64,
    #[serde(default)]
    pub loaded_video_id: String,
    #[serde(default)]
    pub is_playing: bool,
    #[serde(default)]
    pub is_buffering: bool,
    #[serde(default)]
    pub is_ad: bool,
    #[serde(default)]
    pub current_time: f64,
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EngineAction {
    Progress {
        queue_id: Option<i64>,
        is_playing: bool,
        current_time: f64,
        duration: f64,
        is_ad: bool,
    },
    Ended {
        queue_id: i64,
    },
    Error {
        queue_id: i64,
        reason: String,
    },
    None,
}

struct EngineInner {
    desired: EngineCommand,
    telemetry: EngineTelemetry,
    last_command_seq: i64,
    last_ended_seq: u64,
    last_error_seq: u64,
}

pub struct AudioEngine {
    inner: Mutex<EngineInner>,
    app: Mutex<Option<tauri::AppHandle>>,
}

impl AudioEngine {
    pub fn new(initial_volume: f64, initial_muted: bool) -> Self {
        Self {
            inner: Mutex::new(EngineInner {
                desired: EngineCommand {
                    track_seq: 0,
                    queue_id: None,
                    video_id: String::new(),
                    is_playing: false,
                    seek_seq: 0,
                    seek_sec: 0.0,
                    volume: initial_volume.clamp(0.0, 1.0),
                    muted: initial_muted,
                },
                telemetry: EngineTelemetry::default(),
                last_command_seq: -1,
                last_ended_seq: 0,
                last_error_seq: 0,
            }),
            app: Mutex::new(None),
        }
    }

    pub fn attach_app(&self, app: tauri::AppHandle) {
        if let Ok(mut guard) = self.app.lock() {
            *guard = Some(app);
        }
    }

    pub fn sync_from_snapshot(&self, snapshot: &QueueSnapshot) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let ps = &snapshot.player_state;
            let seq_changed = ps.command_seq != inner.last_command_seq;
            inner.last_command_seq = ps.command_seq;

            match &snapshot.current {
                None => {
                    let was_active = !inner.desired.video_id.is_empty() || inner.desired.queue_id.is_some();
                    inner.desired.queue_id = None;
                    inner.desired.video_id.clear();
                    inner.desired.is_playing = false;
                    inner.desired.seek_sec = 0.0;
                    if was_active {
                        inner.desired.track_seq = inner.desired.track_seq.saturating_add(1);
                    }
                    inner.telemetry.is_playing = false;
                    inner.telemetry.is_buffering = false;
                    inner.telemetry.is_ad = false;
                    inner.telemetry.current_time = 0.0;
                    inner.telemetry.duration = 0.0;
                }
                Some(cur) => {
                    let track_changed = inner.desired.queue_id != Some(cur.id)
                        || inner.desired.video_id != cur.video_id;
                    let force_reload = seq_changed
                        && matches!(ps.last_command.as_str(), "load" | "replay");

                    if track_changed || force_reload {
                        inner.desired.queue_id = Some(cur.id);
                        inner.desired.video_id = cur.video_id.clone();
                        inner.desired.is_playing = ps.is_playing;
                        inner.desired.seek_sec = 0.0;
                        inner.desired.track_seq = inner.desired.track_seq.saturating_add(1).max(1);

                        inner.telemetry.current_time = 0.0;
                        inner.telemetry.duration = cur.duration_sec.max(0) as f64;
                        inner.telemetry.is_buffering = ps.is_playing;
                        inner.telemetry.is_ad = false;
                    } else if seq_changed {
                        if ps.last_command == "seek" {
                            let target = ps.playback_time.max(0.0);
                            inner.desired.seek_sec = target;
                            inner.desired.seek_seq = inner.desired.seek_seq.saturating_add(1);
                            inner.telemetry.current_time = target;
                        }
                        inner.desired.is_playing = ps.is_playing;
                    }
                }
            }
        }
        self.nudge();
    }

    pub fn set_volume(&self, volume: f64, muted: bool) {
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.desired.volume = volume.clamp(0.0, 1.0);
            inner.desired.muted = muted;
        }
        self.nudge();
    }

    pub fn nudge(&self) {
        let app_opt = self.app.lock().ok().and_then(|g| g.clone());
        if let Some(app) = app_opt {
            if let Some(win) = app.get_webview_window("audio-engine") {
                let _ = win.eval("window.__arvEngine && window.__arvEngine.pull();");
            }
        }
    }

    pub fn get_command(&self) -> EngineCommand {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.desired.clone()
    }

    pub fn get_telemetry(&self) -> EngineTelemetry {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.telemetry.clone()
    }

    pub fn apply_report(&self, report: EngineReport) -> EngineAction {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now_ms = Utc::now().timestamp_millis();

        inner.telemetry.connected = true;
        inner.telemetry.updated_at_ms = now_ms;
        inner.telemetry.host = report.host;
        inner.telemetry.loaded_video_id = report.loaded_video_id.clone();
        inner.telemetry.is_ad = report.is_ad;

        let target_matches = !inner.desired.video_id.is_empty()
            && report.loaded_video_id == inner.desired.video_id;

        if report.is_ad {
            inner.telemetry.is_playing = false;
            inner.telemetry.is_buffering = true;
        } else if target_matches {
            inner.telemetry.is_playing = report.is_playing;
            inner.telemetry.is_buffering = report.is_buffering;
            if report.current_time.is_finite() && report.current_time >= 0.0 {
                inner.telemetry.current_time = report.current_time;
            }
            if report.duration.is_finite() && report.duration > 0.0 {
                inner.telemetry.duration = report.duration;
            }
        } else if inner.desired.video_id.is_empty() {
            inner.telemetry.is_playing = false;
            inner.telemetry.is_buffering = false;
            inner.telemetry.current_time = 0.0;
            inner.telemetry.duration = 0.0;
        }

        match report.event.as_str() {
            "ended" => {
                if report.track_seq == inner.desired.track_seq
                    && report.track_seq != 0
                    && report.track_seq != inner.last_ended_seq
                {
                    if let Some(qid) = inner.desired.queue_id {
                        inner.last_ended_seq = report.track_seq;
                        return EngineAction::Ended { queue_id: qid };
                    }
                }
                EngineAction::None
            }
            "error" => {
                if report.track_seq == inner.desired.track_seq
                    && report.track_seq != 0
                    && report.track_seq != inner.last_error_seq
                {
                    if let Some(qid) = inner.desired.queue_id {
                        inner.last_error_seq = report.track_seq;
                        let reason = report
                            .error
                            .unwrap_or_else(|| "Gagal memutar audio di YouTube Music.".to_string());
                        return EngineAction::Error {
                            queue_id: qid,
                            reason,
                        };
                    }
                }
                EngineAction::None
            }
            _ => EngineAction::Progress {
                queue_id: if target_matches {
                    inner.desired.queue_id
                } else {
                    None
                },
                is_playing: inner.telemetry.is_playing,
                current_time: inner.telemetry.current_time,
                duration: inner.telemetry.duration,
                is_ad: report.is_ad,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{AutoRadioSeedInfo, PlayerState, QueueItem};

    fn make_snapshot(qid: Option<i64>, vid: &str, cmd_seq: i64, cmd: &str, is_playing: bool, playback_time: f64) -> QueueSnapshot {
        QueueSnapshot {
            player_state: PlayerState {
                current_queue_id: qid,
                is_playing,
                playback_time,
                command_seq: cmd_seq,
                last_command: cmd.to_string(),
                ..Default::default()
            },
            autoradio_seed: AutoRadioSeedInfo {
                video_id: vid.to_string(),
                title: "Seed".to_string(),
                artist: "Artist".to_string(),
                mode: "same_vibe".to_string(),
                locked: false,
            },
            current: qid.map(|id| QueueItem {
                id,
                video_id: vid.to_string(),
                title: "Song".to_string(),
                artist: "Artist".to_string(),
                album: "".to_string(),
                duration_text: "3:53".to_string(),
                duration_sec: 233,
                thumbnail_url: "".to_string(),
                source_type: "request".to_string(),
                playlist_id: "".to_string(),
                seed_video_id: "".to_string(),
                status: "playing".to_string(),
                priority_order: None,
                retry_count: 0,
                error_note: "".to_string(),
                created_at: "".to_string(),
                played_at: None,
                is_banned: false,
            }),
            requests: vec![],
            autoradio: vec![],
            history: vec![],
        }
    }

    #[test]
    fn test_sync_from_snapshot_transitions() {
        let engine = AudioEngine::new(0.85, false);

        // Initial track load
        let snap1 = make_snapshot(Some(10), "t1aco3ogmEM", 1, "load", true, 0.0);
        engine.sync_from_snapshot(&snap1);
        let cmd1 = engine.get_command();
        assert_eq!(cmd1.track_seq, 1);
        assert_eq!(cmd1.queue_id, Some(10));
        assert_eq!(cmd1.video_id, "t1aco3ogmEM");
        assert!(cmd1.is_playing);

        // Pause command without track reload
        let snap2 = make_snapshot(Some(10), "t1aco3ogmEM", 2, "pause", false, 12.5);
        engine.sync_from_snapshot(&snap2);
        let cmd2 = engine.get_command();
        assert_eq!(cmd2.track_seq, 1);
        assert!(!cmd2.is_playing);
        assert_eq!(cmd2.seek_seq, 0);

        // Seek command
        let snap3 = make_snapshot(Some(10), "t1aco3ogmEM", 3, "seek", true, 45.0);
        engine.sync_from_snapshot(&snap3);
        let cmd3 = engine.get_command();
        assert_eq!(cmd3.track_seq, 1);
        assert_eq!(cmd3.seek_seq, 1);
        assert_eq!(cmd3.seek_sec, 45.0);
        assert!(cmd3.is_playing);

        // Stop / idle queue
        let snap4 = make_snapshot(None, "", 4, "stop", false, 0.0);
        engine.sync_from_snapshot(&snap4);
        let cmd4 = engine.get_command();
        assert_eq!(cmd4.track_seq, 2);
        assert_eq!(cmd4.queue_id, None);
        assert_eq!(cmd4.video_id, "");
        assert!(!cmd4.is_playing);
    }

    #[test]
    fn test_apply_report_dedup_ended_and_ad_suppression() {
        let engine = AudioEngine::new(0.8, false);
        let snap = make_snapshot(Some(42), "t1aco3ogmEM", 1, "load", true, 0.0);
        engine.sync_from_snapshot(&snap);
        let seq = engine.get_command().track_seq;

        // Progress during matching track updates telemetry
        let act_prog = engine.apply_report(EngineReport {
            event: "tick".into(),
            track_seq: seq,
            loaded_video_id: "t1aco3ogmEM".into(),
            is_playing: true,
            is_buffering: false,
            is_ad: false,
            current_time: 18.4,
            duration: 233.6,
            host: "music.youtube.com".into(),
            error: None,
        });
        assert!(matches!(
            act_prog,
            EngineAction::Progress {
                queue_id: Some(42),
                is_playing: true,
                ..
            }
        ));
        assert_eq!(engine.get_telemetry().current_time, 18.4);

        // Ad report must not overwrite song progress telemetry
        let _ = engine.apply_report(EngineReport {
            event: "tick".into(),
            track_seq: seq,
            loaded_video_id: "ad_video_id".into(),
            is_playing: true,
            is_buffering: false,
            is_ad: true,
            current_time: 5.0,
            duration: 15.0,
            host: "music.youtube.com".into(),
            error: None,
        });
        assert!(engine.get_telemetry().is_ad);
        assert_eq!(engine.get_telemetry().current_time, 18.4);

        // Ended fires once per track_seq and deduplicates duplicates
        let end1 = engine.apply_report(EngineReport {
            event: "ended".into(),
            track_seq: seq,
            loaded_video_id: "t1aco3ogmEM".into(),
            is_playing: false,
            is_buffering: false,
            is_ad: false,
            current_time: 233.0,
            duration: 233.6,
            host: "music.youtube.com".into(),
            error: None,
        });
        assert_eq!(end1, EngineAction::Ended { queue_id: 42 });

        let end2 = engine.apply_report(EngineReport {
            event: "ended".into(),
            track_seq: seq,
            loaded_video_id: "t1aco3ogmEM".into(),
            is_playing: false,
            is_buffering: false,
            is_ad: false,
            current_time: 233.0,
            duration: 233.6,
            host: "music.youtube.com".into(),
            error: None,
        });
        assert_eq!(end2, EngineAction::None);
    }
}
