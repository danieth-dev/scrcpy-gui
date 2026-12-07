pub mod adb;
pub mod commands;
#[cfg(target_os = "windows")]
pub mod decoder;
pub mod health;
pub mod mdns;
pub mod profile;
pub mod scrcpy;
pub mod tools;
pub mod vcam;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};

use crate::commands::*;
use crate::mdns::QrPairingManager;
use crate::scrcpy::ScrcpyManager;
use crate::vcam::VcamManager;

/// Indica si hay alguna sesión de ventana, cámara virtual o reconexión activa.
pub fn has_active_work(app: &AppHandle) -> bool {
    app.state::<ScrcpyManager>().has_active_sessions()
        || app.state::<VcamManager>().has_active_session()
}

/// Cierra de forma limpia todas las sesiones de scrcpy y la cámara virtual
/// (matando procesos hijos y eliminando túneles `adb forward`) antes de salir.
pub fn graceful_exit(app: AppHandle) {
    static EXITING: AtomicBool = AtomicBool::new(false);
    if EXITING.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
    tauri::async_runtime::spawn(async move {
        let scrcpy = app.state::<ScrcpyManager>().inner().clone();
        let vcam = app.state::<VcamManager>().inner().clone();
        let qr = app.state::<QrPairingManager>().inner().clone();
        tokio::join!(
            scrcpy.stop_all(),
            vcam.stop_and_wait(Duration::from_secs(2)),
            qr.cancel(),
        );
        app.exit(0);
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let scrcpy_manager = ScrcpyManager::new();
    let vcam_manager = VcamManager::new();
    let qr_manager = QrPairingManager::new();
    let start_hidden = std::env::args().any(|a| a == "--autostart");

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .manage(scrcpy_manager)
        .manage(vcam_manager)
        .manage(qr_manager)
        .manage(crate::health::HealthMonitor::new())

        .setup(move |app| {
            if cfg!(debug_assertions) {
                app.handle().plugin(
                    tauri_plugin_log::Builder::default()
                        .level(log::LevelFilter::Info)
                        .build(),
                )?;
            }

            // Configuración del System Tray (Bandeja del sistema)
            let show_i = MenuItem::with_id(app, "show", "Mostrar scrcpy GUI", true, None::<&str>)?;
            let quit_i = MenuItem::with_id(app, "quit", "Salir completamente", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_i, &quit_i])?;

            let mut tray_builder = TrayIconBuilder::new()
                .menu(&menu)
                .show_menu_on_left_click(false)
                .tooltip("scrcpy GUI — Control de Android");

            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }

            let _tray = tray_builder
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.unminimize();
                            let _ = window.set_focus();
                        }
                    }
                    "quit" => {
                        graceful_exit(app.clone());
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
                        if let Some(window) = app.get_webview_window("main")
                            && let Ok(visible) = window.is_visible()
                        {
                            if visible {
                                let _ = window.hide();
                            } else {
                                let _ = window.show();
                                let _ = window.unminimize();
                                let _ = window.set_focus();
                            }
                        }
                    }
                })
                .build(app);

            if let Some(window) = app.get_webview_window("main") {
                if let Some(icon) = app.default_window_icon() {
                    let _ = window.set_icon(icon.clone());
                }
                if !start_hidden {
                    let _ = window.show();
                    let _ = window.unminimize();
                    let _ = window.set_focus();
                }
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle();
                api.prevent_close();
                if has_active_work(app) {
                    let _ = window.hide();
                } else {
                    graceful_exit(app.clone());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            win_minimize,
            win_maximize,
            win_close,
            get_tools_status,
            get_app_info,
            check_updates,
            open_external,
            adb_get_devices,
            adb_pair,
            adb_connect,
            adb_disconnect,
            adb_enable_tcpip,
            wifi_qr_start,
            wifi_qr_cancel,
            get_autostart,
            set_autostart,
            scrcpy_launch,
            scrcpy_stop,
            scrcpy_get_sessions,
            vcam_get_status,
            vcam_start,
            vcam_stop,
            vcam_install_driver,
            device_profile,
            apply_settings
        ])

        .run(tauri::generate_context!())
        .expect("error while building tauri application");
}
