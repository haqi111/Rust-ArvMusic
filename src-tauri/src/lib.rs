pub mod db;
pub mod engine;
pub mod models;
pub mod queue;
pub mod server;
pub mod ytm;

use db::Database;
use engine::AudioEngine;
use queue::QueueEngine;
use server::{build_router, AppState};
use std::sync::Arc;
use tauri::{
    menu::{MenuBuilder, MenuItemBuilder},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent,
};
use ytm::YtmClient;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let data_dir = app
                .path()
                .app_local_data_dir()
                .map_err(|e| anyhow::anyhow!("Gagal resolve app_local_data_dir: {}", e))?;
            let db_path = data_dir.join("arvmusic.sqlite");

            let db = Arc::new(Database::open(&db_path)?);
            // Clear stale errors and start paused on cold launch so audio doesn't blare unexpectedly.
            {
                let conn = db.lock();
                let _ = conn.execute(
                    "UPDATE player_state SET last_error = '', is_playing = 0 WHERE id = 1",
                    [],
                );
            }

            let init_settings = db.get_settings();
            let ytm = Arc::new(YtmClient::new()?);
            let queue = Arc::new(QueueEngine::new(db.clone(), ytm.clone()));
            let engine = Arc::new(AudioEngine::new(
                init_settings.master_volume,
                init_settings.muted,
            ));
            engine.attach_app(app.handle().clone());

            let initial_snapshot =
                tauri::async_runtime::block_on(queue.get_queue_snapshot(false));
            engine.sync_from_snapshot(&initial_snapshot);

            let app_state = AppState {
                db,
                ytm,
                queue,
                engine,
            };

            let router = build_router(app_state);

            let listener = tauri::async_runtime::block_on(async {
                tokio::net::TcpListener::bind("127.0.0.1:0").await
            })?;
            let port = listener.local_addr()?.port();

            tauri::async_runtime::spawn(async move {
                if let Err(e) = axum::serve(listener, router).await {
                    eprintln!("ArvMusic local server error: {}", e);
                }
            });

            let show_item = MenuItemBuilder::with_id("show", "Buka ArvMusic").build(app)?;
            let quit_item = MenuItemBuilder::with_id("quit", "Keluar").build(app)?;
            let tray_menu = MenuBuilder::new(app)
                .items(&[&show_item, &quit_item])
                .build()?;

            let mut tray_builder = TrayIconBuilder::new()
                .menu(&tray_menu)
                .tooltip("ArvMusic — YouTube Music Desktop")
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "show" => {
                        if let Some(win) = app.get_webview_window("main") {
                            let _ = win.unminimize();
                            let _ = win.show();
                            let _ = win.set_focus();
                        }
                    }
                    "quit" => {
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(win) = app.get_webview_window("main") {
                            let _ = win.unminimize();
                            let _ = win.show();
                            let _ = win.set_focus();
                        }
                    }
                });

            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            let _tray = tray_builder.build(app)?;

            // Hidden WebView2 audio engine (no taskbar entry, never visible on desktop).
            let engine_init_script = format!(
                "window.__ARV_API_BASE = 'http://127.0.0.1:{}';\n{}",
                port,
                engine::ENGINE_INIT_JS
            );
            let engine_url = "https://music.youtube.com/".parse::<tauri::Url>()?;
            let mut engine_builder = WebviewWindowBuilder::new(
                app,
                "audio-engine",
                WebviewUrl::External(engine_url),
            )
            .title("ArvMusic Audio Engine")
            .inner_size(640.0, 480.0)
            .visible(false)
            .skip_taskbar(true)
            .focused(false)
            .initialization_script(&engine_init_script);

            #[cfg(target_os = "windows")]
            {
                engine_builder = engine_builder
                    .data_directory(data_dir.join("audio-engine-webview"))
                    .additional_browser_args(
                        "--autoplay-policy=no-user-gesture-required --disable-background-timer-throttling --disable-backgrounding-occluded-windows --disable-renderer-backgrounding",
                    );
            }

            let _engine_win = engine_builder.build()?;

            let url_str = format!("http://127.0.0.1:{}/", port);
            let url = url_str.parse::<tauri::Url>()?;

            let mut win_builder =
                WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
                    .title("ArvMusic — YouTube Music Desktop")
                    .inner_size(1240.0, 820.0)
                    .min_inner_size(880.0, 600.0);

            #[cfg(target_os = "windows")]
            {
                win_builder = win_builder
                    .additional_browser_args("--autoplay-policy=no-user-gesture-required");
            }

            let main_win = win_builder.build()?;
            let app_handle = app.handle().clone();
            main_win.on_window_event(move |event| {
                if let WindowEvent::Destroyed = event {
                    app_handle.exit(0);
                }
            });

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running ArvMusic application");
}
