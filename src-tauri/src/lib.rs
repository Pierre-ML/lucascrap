mod auth;
mod ffmpeg;
mod pipeline;
mod queue;
mod settings;
mod sources;
mod updater;

use std::time::Duration;

use tauri::{Manager, RunEvent, WindowEvent};

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let handle = app.handle();
            settings::init(handle)?;
            queue::init(handle)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            settings::get_settings,
            settings::save_settings,
            queue::queue_add,
            queue::queue_list,
            queue::queue_cancel,
            queue::queue_clear_finished,
            queue::recent_media,
            ffmpeg::ffmpeg_status,
            auth::account_status,
            auth::account_login,
            auth::account_logout,
            updater::app_check_update,
            updater::app_install_update,
            updater::app_uninstall,
        ])
        .on_window_event(|window, event| {
            // La fenêtre Google hors écran ne doit pas garder l'app en vie, invisible
            if window.label() == "main" && matches!(event, WindowEvent::Destroyed) {
                window.app_handle().exit(0);
            }
        })
        .build(tauri::generate_context!())
        .expect("erreur au lancement de l'application Tauri")
        .run(|app, event| {
            // Arrête les jobs (ffmpeg tués, temporaires supprimés) et persiste downloaded.json
            if let RunEvent::Exit = event {
                tauri::async_runtime::block_on(queue::cancel_all(app, Duration::from_secs(2)));
            }
        });
}
