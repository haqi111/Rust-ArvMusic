use crate::models::{AppSettings, PlayerState};
use anyhow::Result;
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{de::DeserializeOwned, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    pub fn open(db_path: &Path) -> Result<Self> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)?;
        let db = Self {
            conn: Mutex::new(conn),
        };
        db.init()?;
        Ok(db)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let db = Self {
            conn: Mutex::new(conn),
        };
        db.init()?;
        Ok(db)
    }

    pub fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().expect("database mutex poisoned")
    }

    fn init(&self) -> Result<()> {
        let conn = self.lock();
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA busy_timeout = 3000;

            CREATE TABLE IF NOT EXISTS queue_items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                video_id TEXT NOT NULL,
                title TEXT NOT NULL,
                artist TEXT NOT NULL DEFAULT '',
                album TEXT NOT NULL DEFAULT '',
                duration_text TEXT NOT NULL DEFAULT '',
                duration_sec INTEGER NOT NULL DEFAULT 0,
                thumbnail_url TEXT NOT NULL DEFAULT '',
                source_type TEXT NOT NULL DEFAULT 'request',
                playlist_id TEXT NOT NULL DEFAULT '',
                seed_video_id TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL DEFAULT 'pending',
                priority_order INTEGER DEFAULT NULL,
                retry_count INTEGER NOT NULL DEFAULT 0,
                error_note TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL,
                played_at TEXT DEFAULT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_queue_status_order
                ON queue_items (status, source_type, priority_order, id);
            CREATE INDEX IF NOT EXISTS idx_queue_video_status
                ON queue_items (video_id, status);

            CREATE TABLE IF NOT EXISTS player_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                current_queue_id INTEGER DEFAULT NULL,
                is_playing INTEGER NOT NULL DEFAULT 0,
                playback_time REAL NOT NULL DEFAULT 0,
                updated_at_ms INTEGER NOT NULL DEFAULT 0,
                shuffle_mode INTEGER NOT NULL DEFAULT 0,
                repeat_mode TEXT NOT NULL DEFAULT 'off',
                autoradio_enabled INTEGER NOT NULL DEFAULT 1,
                autoradio_mode TEXT NOT NULL DEFAULT 'same_vibe',
                autoradio_seed_video_id TEXT NOT NULL DEFAULT '',
                autoradio_seed_label TEXT NOT NULL DEFAULT '',
                command_seq INTEGER NOT NULL DEFAULT 0,
                last_command TEXT NOT NULL DEFAULT '',
                last_error TEXT NOT NULL DEFAULT ''
            );

            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS api_cache (
                cache_key TEXT PRIMARY KEY,
                payload_json TEXT NOT NULL,
                expires_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS playback_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                queue_item_id INTEGER DEFAULT NULL,
                video_id TEXT NOT NULL,
                title TEXT NOT NULL,
                artist TEXT NOT NULL DEFAULT '',
                album TEXT NOT NULL DEFAULT '',
                duration_sec INTEGER NOT NULL DEFAULT 0,
                thumbnail_url TEXT NOT NULL DEFAULT '',
                source_type TEXT NOT NULL DEFAULT 'request',
                outcome TEXT NOT NULL DEFAULT 'played',
                played_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_playback_history_played_at
                ON playback_history (played_at);
            CREATE INDEX IF NOT EXISTS idx_playback_history_video_outcome
                ON playback_history (video_id, outcome);

            CREATE TABLE IF NOT EXISTS banned_songs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                video_id TEXT NOT NULL UNIQUE,
                song_key TEXT NOT NULL DEFAULT '',
                title TEXT NOT NULL,
                artist TEXT NOT NULL DEFAULT '',
                thumbnail_url TEXT NOT NULL DEFAULT '',
                reason TEXT NOT NULL DEFAULT '',
                created_at TEXT NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_banned_songs_key ON banned_songs (song_key);
            ",
        )?;

        let now_ms = Utc::now().timestamp_millis();
        conn.execute(
            "INSERT OR IGNORE INTO player_state (
                id, current_queue_id, is_playing, playback_time, updated_at_ms,
                shuffle_mode, repeat_mode, autoradio_enabled, autoradio_mode,
                autoradio_seed_video_id, autoradio_seed_label, command_seq, last_command, last_error
            ) VALUES (
                1, NULL, 0, 0, ?1,
                0, 'off', 1, 'same_vibe',
                '', '', 0, '', ''
            )",
            params![now_ms],
        )?;

        let defaults = [
            ("master_volume", "0.85"),
            ("muted", "0"),
            ("autoradio_buffer_size", "3"),
            ("history_dedupe_limit", "40"),
            ("max_playlist_import", "50"),
        ];
        for (k, v) in defaults {
            conn.execute(
                "INSERT OR IGNORE INTO settings (key, value) VALUES (?1, ?2)",
                params![k, v],
            )?;
        }

        Ok(())
    }

    pub fn get_settings(&self) -> AppSettings {
        let conn = self.lock();
        Self::get_settings_conn(&conn)
    }

    pub fn get_settings_conn(conn: &Connection) -> AppSettings {
        let mut map: HashMap<String, String> = HashMap::new();
        if let Ok(mut stmt) = conn.prepare("SELECT key, value FROM settings") {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            }) {
                for r in rows.flatten() {
                    map.insert(r.0, r.1);
                }
            }
        }

        let master_volume = map
            .get("master_volume")
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.85)
            .clamp(0.0, 1.0);
        let muted = map.get("muted").map(|v| v == "1").unwrap_or(false);
        let autoradio_buffer_size = map
            .get("autoradio_buffer_size")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(3)
            .clamp(1, 10);
        let history_dedupe_limit = map
            .get("history_dedupe_limit")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(40)
            .clamp(5, 200);
        let max_playlist_import = map
            .get("max_playlist_import")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(50)
            .clamp(1, 100);

        AppSettings {
            master_volume,
            muted,
            autoradio_buffer_size,
            history_dedupe_limit,
            max_playlist_import,
        }
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        let conn = self.lock();
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn get_player_state(&self) -> PlayerState {
        let conn = self.lock();
        Self::get_player_state_conn(&conn)
    }

    pub fn get_player_state_conn(conn: &Connection) -> PlayerState {
        let now_ms = Utc::now().timestamp_millis();
        conn.query_row(
            "SELECT current_queue_id, is_playing, playback_time, updated_at_ms,
                    shuffle_mode, repeat_mode, autoradio_enabled, autoradio_mode,
                    autoradio_seed_video_id, autoradio_seed_label, command_seq, last_command, last_error
             FROM player_state WHERE id = 1",
            [],
            |row| {
                Ok(PlayerState {
                    current_queue_id: row.get(0)?,
                    is_playing: row.get::<_, i64>(1)? == 1,
                    playback_time: row.get(2)?,
                    updated_at_ms: row.get(3)?,
                    server_now_ms: now_ms,
                    shuffle_mode: row.get::<_, i64>(4)? == 1,
                    repeat_mode: row.get(5)?,
                    autoradio_enabled: row.get::<_, i64>(6)? == 1,
                    autoradio_mode: row.get(7)?,
                    autoradio_seed_video_id: row.get(8)?,
                    autoradio_seed_label: row.get(9)?,
                    command_seq: row.get(10)?,
                    last_command: row.get(11)?,
                    last_error: row.get(12)?,
                })
            },
        )
        .unwrap_or_default()
    }

    pub fn get_cached_api<T: DeserializeOwned>(&self, cache_key: &str) -> Option<T> {
        let conn = self.lock();
        let now = Utc::now().timestamp();
        let row: Option<(String, i64)> = conn
            .query_row(
                "SELECT payload_json, expires_at FROM api_cache WHERE cache_key = ?1",
                params![cache_key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()?;

        let (json_str, expires_at) = row?;
        if expires_at < now {
            return None;
        }
        serde_json::from_str::<T>(&json_str).ok()
    }

    pub fn put_cached_api<T: Serialize>(&self, cache_key: &str, payload: &T, ttl_secs: i64) {
        if let Ok(json_str) = serde_json::to_string(payload) {
            let conn = self.lock();
            let now = Utc::now().timestamp();
            let _ = conn.execute(
                "INSERT INTO api_cache (cache_key, payload_json, expires_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(cache_key) DO UPDATE SET payload_json = excluded.payload_json, expires_at = excluded.expires_at",
                params![cache_key, json_str, now + ttl_secs],
            );
            let _ = conn.execute(
                "DELETE FROM api_cache WHERE expires_at < ?1",
                params![now - 60],
            );
        }
    }
}
