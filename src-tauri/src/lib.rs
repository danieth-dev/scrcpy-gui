pub mod adb;
pub mod commands;
pub mod decoder;
pub mod health;
pub mod mdns;
pub mod media;
pub mod profile;
pub mod scrcpy;
pub mod tools;
pub mod vcam;

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::*;
use crate::mdns::QrPairingManager;
use crate::scrcpy::ScrcpyManager;
use crate::vcam::VcamManager;

const TRAY_ID: &str = "main-tray";

/// Indica si hay alguna sesión de ventana, cámara virtual o reconexión activa.
pub fn has_active_work(app: &AppHandle) -> bool {
    app.state::<ScrcpyManager>().has_active_sessions()
        || app.state::<VcamManager>().has_active_session()
}

fn build_tray_menu(app: &AppHandle) -> tauri::Result<(Menu<tauri::Wry>, String)> {
    let has_scrcpy = app.state::<ScrcpyManager>().has_active_sessions();
    let vcam = app.state::<VcamManager>().tray_snapshot();

    let mut items: Vec<Box<dyn tauri::menu::IsMenuItem<tauri::Wry>>> = Vec::new();
    let tooltip: String;

    if vcam.running || has_scrcpy {
        let status_label = if vcam.running {
            if vcam.paused {
                "● Webcam en pausa (privacidad)"
            } else if vcam.consumer_active {
                if vcam.mf_active {
                    "● Webcam en uso (scrcpy Camera)"
                } else {
                    "● Webcam en uso (Unity Video Capture)"
                }
            } else if vcam.mf_active {
                "● Webcam activa (scrcpy Camera)"
            } else if cfg!(target_os = "windows") {
                "● Webcam activa (Unity Video Capture)"
            } else {
                "● Webcam activa (v4l2loopback)"
            }
        } else {
            "● Sesión de pantalla activa"
        };
        tooltip = format!("scrcpy GUI — {}", status_label.trim_start_matches("● "));
        items.push(Box::new(MenuItem::with_id(app, "tray_status", status_label, false, None::<&str>)?));
        if vcam.running {
            let win_label = if vcam.show_window {
                "Ocultar vista previa (seguir como webcam)"
            } else {
                "Mostrar vista previa (scrcpy Cámara)"
            };
            items.push(Box::new(MenuItem::with_id(app, "tray_toggle_preview", win_label, true, None::<&str>)?));
            if vcam.supports_live_controls {
                let pause_label = if vcam.paused { "Reanudar webcam" } else { "Pausar webcam (privacidad)" };
                items.push(Box::new(MenuItem::with_id(app, "tray_toggle_pause", pause_label, true, None::<&str>)?));
            }
            let screen_label = if vcam.screen_off {
                "Encender pantalla del teléfono"
            } else {
                "Apagar pantalla del teléfono (ahorro)"
            };
            items.push(Box::new(MenuItem::with_id(app, "tray_toggle_screen_off", screen_label, true, None::<&str>)?));
        }
        items.push(Box::new(MenuItem::with_id(app, "tray_stop_all", "Detener sesiones activas", true, None::<&str>)?));
        items.push(Box::new(PredefinedMenuItem::separator(app)?));
    } else {
        tooltip = "scrcpy GUI — Control de Android".to_string();
    }

    items.push(Box::new(MenuItem::with_id(app, "show", "Mostrar scrcpy GUI", true, None::<&str>)?));
    items.push(Box::new(MenuItem::with_id(app, "quit", "Salir completamente", true, None::<&str>)?));

    let refs: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> = items.iter().map(|b| b.as_ref()).collect();
    let menu = Menu::with_items(app, &refs)?;
    Ok((menu, tooltip))
}

/// Refresca el menú y el tooltip de la bandeja según el estado real de sesiones.
pub fn refresh_tray(app: &AppHandle) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    if let Ok((menu, tooltip)) = build_tray_menu(app) {
        let _ = tray.set_menu(Some(menu));
        let _ = tray.set_tooltip(Some(tooltip));
    }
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

            // Configuración del System Tray (Bandeja del sistema dinámica)
            let (menu, tooltip) = build_tray_menu(app.handle())?;

            let mut tray_builder = TrayIconBuilder::with_id(TRAY_ID)
                .menu(&menu)
                .show_menu_on_left_click(false)
                .tooltip(tooltip);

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
                    "tray_toggle_preview" => {
                        let app_c = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let vcam = app_c.state::<VcamManager>().inner().clone();
                            let _ = vcam.toggle_window_visible(&app_c).await;
                        });
                    }
                    "tray_toggle_pause" => {
                        let app_c = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let vcam = app_c.state::<VcamManager>().inner().clone();
                            let _ = vcam.toggle_paused(&app_c).await;
                        });
                    }
                    "tray_toggle_screen_off" => {
                        let app_c = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let vcam = app_c.state::<VcamManager>().inner().clone();
                            let _ = vcam.toggle_screen_off(&app_c).await;
                        });
                    }
                    "tray_stop_all" => {
                        let app_c = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let scrcpy = app_c.state::<ScrcpyManager>().inner().clone();
                            let vcam = app_c.state::<VcamManager>().inner().clone();
                            let serial = vcam.active_serial().await;
                            tokio::join!(scrcpy.stop_all(), vcam.stop_and_wait(Duration::from_secs(3)));
                            if let Some(s) = serial {
                                let _ = app_c.emit("vcam:stopped", serde_json::json!({ "serial": s, "error": null }));
                            }
                            refresh_tray(&app_c);
                        });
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
                    let _ = app.emit("app:hidden-to-tray", serde_json::json!({}));
                    let _ = window.hide();
                    refresh_tray(app);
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
            run_diagnostics,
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
            scrcpy_start_recording,
            scrcpy_stop_recording,
            take_screenshot,
            pick_file_for_device,
            adb_send_file,
            open_path,
            scrcpy_get_sessions,
            vcam_get_status,
            vcam_start,
            vcam_stop,
            vcam_set_paused,
            vcam_set_window_visible,
            vcam_set_always_on_top,
            vcam_set_mirror,
            vcam_set_screen_off,
            vcam_install_driver,
            device_profile,
            apply_settings
        ])

        .run(tauri::generate_context!())
        .expect("error while building tauri application");
}
