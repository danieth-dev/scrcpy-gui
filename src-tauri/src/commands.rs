use std::collections::HashSet;
use tauri::{AppHandle, Emitter, State, Window};

use crate::adb::{self, DevicesResult, SimpleResult};
use crate::mdns::{QrPairingManager, QrStartResult};
use crate::media::{self, MediaFileResult, SendFileResult};
use crate::scrcpy::{LaunchResult, ScrcpyManager, ScrcpyOptions};
use crate::tools::{self, AppInfo, ToolsStatus, UpdateCheckResult};
use crate::health::{self, HealthMonitor};
use crate::profile::{self, ProfileRequest, Target};
use crate::vcam::{VcamManager, VcamStatus};


#[tauri::command]
pub async fn win_minimize(window: Window) {
    let _ = window.minimize();
}

#[tauri::command]
pub async fn win_maximize(window: Window) {
    if let Ok(is_max) = window.is_maximized() {
        if is_max {
            let _ = window.unmaximize();
        } else {
            let _ = window.maximize();
        }
    }
}

#[tauri::command]
pub async fn win_close(window: Window, app: AppHandle) {
    if crate::has_active_work(&app) {
        let _ = app.emit("app:hidden-to-tray", serde_json::json!({}));
        let _ = window.hide();
        crate::refresh_tray(&app);
    } else {
        crate::graceful_exit(app);
    }
}




#[tauri::command]
pub async fn get_tools_status() -> ToolsStatus {
    tools::get_tools_status()
}

#[tauri::command]
pub async fn run_diagnostics(vcam: State<'_, VcamManager>) -> Result<serde_json::Value, String> {
    let mut checks: Vec<serde_json::Value> = Vec::new();
    let mut summary = vec![format!(
        "scrcpy GUI v{} ({})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS
    )];

    // 1. ADB
    let adb_path = tools::find_adb();
    if let Some(ref adb) = adb_path {
        let ver = tokio::task::spawn_blocking({
            let adb = adb.clone();
            move || {
                let mut cmd = std::process::Command::new(&adb);
                tools::sanitize_host_std_cmd(&mut cmd);
                #[cfg(target_os = "windows")]
                {
                    use std::os::windows::process::CommandExt;
                    cmd.creation_flags(0x0800_0000);
                }
                cmd.arg("--version")
                    .output()
                    .ok()
                    .and_then(|o| {
                        String::from_utf8_lossy(&o.stdout)
                            .lines()
                            .next()
                            .map(|l| l.trim().to_string())
                    })
                    .filter(|s| !s.is_empty())
            }
        })
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| "disponible".into());
        summary.push(format!("ADB: OK ({ver})"));
        checks.push(serde_json::json!({
            "id": "adb",
            "label": "ADB (puente Android)",
            "status": "ok",
            "detail": ver,
        }));
    } else {
        summary.push("ADB: FALTA".into());
        checks.push(serde_json::json!({
            "id": "adb",
            "label": "ADB (puente Android)",
            "status": "error",
            "detail": "No encontrado",
            "hint": if cfg!(target_os = "windows") {
                "Reinstala scrcpy GUI con el instalador oficial."
            } else {
                "Instálalo en Linux con: sudo apt install adb scrcpy"
            },
        }));
    }

    // 2. scrcpy
    let scrcpy_path = tools::find_scrcpy();
    if let Some(ref scrcpy) = scrcpy_path {
        let ver_str = profile::scrcpy_version(scrcpy).await.unwrap_or_default();
        let semver = profile::parse_scrcpy_semver(&ver_str);
        let status = if semver < (2, 2) { "warn" } else { "ok" };
        let detail = if ver_str.is_empty() {
            "Disponible (versión no detectada)".into()
        } else {
            format!("scrcpy v{ver_str}")
        };
        let hint = if semver > (0, 0) && semver < (2, 2) {
            Some("Funciona «Ver pantalla», pero el modo cámara/webcam requiere scrcpy 2.2 o superior.")
        } else {
            None
        };
        summary.push(format!("scrcpy: {status} ({detail})"));
        checks.push(serde_json::json!({
            "id": "scrcpy",
            "label": "Motor scrcpy",
            "status": status,
            "detail": detail,
            "hint": hint,
        }));
    } else {
        summary.push("scrcpy: FALTA".into());
        checks.push(serde_json::json!({
            "id": "scrcpy",
            "label": "Motor scrcpy",
            "status": "error",
            "detail": "No encontrado",
            "hint": if cfg!(target_os = "windows") {
                "Reinstala scrcpy GUI con el instalador oficial."
            } else {
                "Instálalo en Linux con: sudo apt install scrcpy"
            },
        }));
    }

    // 3. Cámara virtual y entorno específico del SO
    let vcam_st = vcam.get_status().await;
    #[cfg(target_os = "windows")]
    {
        let mf_ready = crate::vcam::win_mf::is_available();
        let mf_os = crate::vcam::win_mf::is_os_supported();
        let transport = vcam.active_mf_transport().await.unwrap_or_else(|| {
            if crate::vcam::win_mf::is_shm_ready() {
                "SHM NV12"
            } else {
                "Pipe NV12"
            }
        });
        let (status, detail, hint) = if mf_ready {
            (
                "ok",
                format!("scrcpy Camera (Win11 MF · {transport}) + Unity Video Capture"),
                None,
            )
        } else if vcam_st.is_driver_installed && vcam_st.is_driver32_installed {
            if mf_os {
                (
                    "warn",
                    "Unity Video Capture activo (falta registrar scrcpy Camera Win11)".to_string(),
                    Some("Pulsa «Reparar driver» en Ajustes › Cámara virtual para activar «scrcpy Camera» en la app Cámara de Windows 11 y Teams."),
                )
            } else {
                ("ok", "Unity Video Capture (64 y 32 bits)".to_string(), None)
            }
        } else if vcam_st.is_driver_installed {
            (
                "warn",
                "Solo 64 bits instalado".to_string(),
                Some("Pulsa «Instalar driver» en Ajustes para apps de 32 bits."),
            )
        } else {
            (
                "warn",
                "Driver no registrado".to_string(),
                Some("Pulsa «Instalar driver» en Ajustes › Cámara virtual."),
            )
        };
        summary.push(format!("Webcam: {status} ({detail})"));
        checks.push(serde_json::json!({
            "id": "vcam",
            "label": "Driver de webcam virtual",
            "status": status,
            "detail": detail,
            "hint": hint,
        }));

        // 4. FFmpeg (Windows)
        let ffmpeg_res = scrcpy_path
            .as_ref()
            .and_then(|p| p.parent())
            .map(crate::decoder::available)
            .unwrap_or_else(|| Err("Carpeta scrcpy no encontrada".into()));
        match ffmpeg_res {
            Ok(_) => {
                summary.push("FFmpeg: OK".into());
                checks.push(serde_json::json!({
                    "id": "ffmpeg",
                    "label": "Decodificador de vídeo (FFmpeg)",
                    "status": "ok",
                    "detail": "Librerías verificadas",
                }));
            }
            Err(e) => {
                summary.push(format!("FFmpeg: ERROR ({e})"));
                checks.push(serde_json::json!({
                    "id": "ffmpeg",
                    "label": "Decodificador de vídeo (FFmpeg)",
                    "status": "error",
                    "detail": e,
                    "hint": "Reinstala scrcpy GUI para restaurar las DLL de FFmpeg.",
                }));
            }
        }

        // 4b. Renderizador de vista previa GPU (Direct3D 11 / WARP / GDI)
        let preview_backend = tokio::task::spawn_blocking(crate::vcam::preview_d3d11::probe_backend)
            .await
            .unwrap_or("GDI (respaldo CPU)");
        summary.push(format!("Vista previa: {preview_backend}"));
        checks.push(serde_json::json!({
            "id": "preview_gpu",
            "label": "Vista previa acelerada (GPU)",
            "status": "ok",
            "detail": preview_backend,
        }));
    }
    #[cfg(not(target_os = "windows"))]
    {
        let (pw_socket, pw_runtime, ff_res, v4l2_dev) = tokio::task::spawn_blocking({
            let dir = scrcpy_path
                .as_ref()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()))
                .unwrap_or_else(|| std::path::PathBuf::from("/usr/bin"));
            move || {
                (
                    crate::vcam::linux_pw::has_live_socket(),
                    crate::vcam::linux_pw::has_runtime(),
                    crate::decoder::available(&dir),
                    crate::vcam::linux::find_v4l2_loopback_device(),
                )
            }
        })
        .await
        .unwrap_or((false, false, Err("No comprobado".into()), None));

        let pw_ready = pw_socket && pw_runtime && ff_res.is_ok();
        let active_tag = if vcam_st.running { " · activa" } else { "" };
        let (status, detail, hint) = if pw_ready {
            let extra = v4l2_dev
                .as_ref()
                .map(|(p, _)| format!(" + respaldo {p}"))
                .unwrap_or_default();
            (
                "ok",
                format!("PipeWire nativo · sin root (scrcpy Camera){extra}{active_tag}"),
                None,
            )
        } else if let Some((path, label)) = v4l2_dev {
            let reason = if !pw_socket {
                "PipeWire inactivo"
            } else if !pw_runtime {
                "sin libpipewire-0.3"
            } else {
                "sin libavcodec"
            };
            (
                "ok",
                format!("{label} ({path}) · respaldo v4l2loopback ({reason}){active_tag}"),
                None,
            )
        } else if pw_socket && pw_runtime {
            (
                "warn",
                "PipeWire activo, pero falta libavcodec del sistema".to_string(),
                Some("Instala FFmpeg (p. ej. sudo apt install libavcodec-extra o scrcpy) para activar la cámara PipeWire sin root, o usa v4l2loopback."),
            )
        } else {
            (
                "warn",
                "Sin PipeWire activo ni v4l2loopback".to_string(),
                Some("En escritorios modernos activa PipeWire, o instala v4l2loopback-dkms y pulsa «Activar v4l2loopback» en Ajustes."),
            )
        };
        summary.push(format!("Webcam: {status} ({detail})"));
        checks.push(serde_json::json!({
            "id": "vcam",
            "label": "Cámara virtual (PipeWire / v4l2loopback)",
            "status": status,
            "detail": detail,
            "hint": hint,
        }));

        let session_type = std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "desconocido".into());
        summary.push(format!("Sesión gráfica: {session_type}"));
        checks.push(serde_json::json!({
            "id": "display",
            "label": "Sesión gráfica Linux",
            "status": "ok",
            "detail": format!("{session_type} (respaldo automático a X11 si Wayland falla)"),
        }));
    }

    // 5. Dispositivos conectados
    let devs = adb::get_devices(HashSet::new()).await;
    let list = devs.devices.unwrap_or_default();
    let online = list.iter().filter(|d| d.state.is_empty() || d.state == "device").count();
    let unauth = list.iter().filter(|d| d.state == "unauthorized").count();
    let (dev_status, dev_detail, dev_hint) = if online > 0 {
        ("ok", format!("{online} teléfono(s) listo(s)"), None)
    } else if unauth > 0 {
        (
            "warn",
            format!("{unauth} teléfono(s) esperando permiso USB"),
            Some("Desbloquea el móvil y toca «Permitir» en el aviso de depuración USB."),
        )
    } else {
        (
            "warn",
            "Ningún teléfono conectado ahora".into(),
            Some("Usa un cable USB de datos (no solo carga) o escanea el QR en Depuración inalámbrica."),
        )
    };
    summary.push(format!("Dispositivos: {dev_detail}"));
    checks.push(serde_json::json!({
        "id": "devices",
        "label": "Teléfonos Android",
        "status": dev_status,
        "detail": dev_detail,
        "hint": dev_hint,
    }));

    Ok(serde_json::json!({
        "ok": true,
        "platform": std::env::consts::OS,
        "appVersion": env!("CARGO_PKG_VERSION"),
        "checks": checks,
        "summaryText": summary.join("\n"),
    }))
}

#[tauri::command]
pub async fn get_app_info() -> AppInfo {
    tools::get_app_info()
}

#[tauri::command]
pub async fn check_updates() -> UpdateCheckResult {
    tools::check_updates().await
}

#[tauri::command]
pub async fn open_external(url: String) -> serde_json::Value {
    if url.starts_with("http://") || url.starts_with("https://") {
        let ok = open::that(&url).is_ok();
        serde_json::json!({ "ok": ok })
    } else {
        serde_json::json!({ "ok": false, "error": "URL no permitida" })
    }
}

#[tauri::command]
pub async fn adb_get_devices(scrcpy: State<'_, ScrcpyManager>) -> Result<DevicesResult, String> {
    let active_sessions = scrcpy.get_sessions().await;
    let set: HashSet<String> = active_sessions.into_iter().collect();
    Ok(adb::get_devices(set).await)
}

#[tauri::command]
pub async fn adb_pair(host: String, port: String, code: String) -> Result<SimpleResult, String> {
    Ok(adb::pair_wifi(&host, &port, &code).await)
}

#[tauri::command]
pub async fn adb_connect(ip: String, port: String) -> Result<SimpleResult, String> {
    Ok(adb::connect_wifi(&ip, &port).await)
}

#[tauri::command]
pub async fn adb_disconnect(serial: String) -> Result<SimpleResult, String> {
    Ok(adb::disconnect(&serial).await)
}

#[tauri::command]
pub async fn adb_enable_tcpip(serial: String) -> Result<SimpleResult, String> {
    Ok(adb::enable_tcpip(&serial).await)
}

#[tauri::command]
pub async fn wifi_qr_start(
    app: AppHandle,
    qr: State<'_, QrPairingManager>,
) -> Result<QrStartResult, String> {
    Ok(qr.start(app).await)
}

#[tauri::command]
pub async fn wifi_qr_cancel(qr: State<'_, QrPairingManager>) -> Result<serde_json::Value, String> {
    qr.cancel().await;
    Ok(serde_json::json!({ "ok": true }))
}

#[tauri::command]
pub async fn get_autostart() -> Result<serde_json::Value, String> {
    let enabled = tokio::task::spawn_blocking(tools::get_autostart)
        .await
        .unwrap_or(false);
    Ok(serde_json::json!({ "ok": true, "enabled": enabled }))
}

#[tauri::command]
pub async fn set_autostart(enabled: bool) -> Result<serde_json::Value, String> {
    let res = tokio::task::spawn_blocking(move || tools::set_autostart(enabled))
        .await
        .map_err(|e| e.to_string())?;
    match res {
        Ok(state) => Ok(serde_json::json!({ "ok": true, "enabled": state })),
        Err(e) => Ok(serde_json::json!({ "ok": false, "error": e })),
    }
}

#[tauri::command]
pub async fn scrcpy_launch(
    app: AppHandle,
    scrcpy: State<'_, ScrcpyManager>,
    monitor: State<'_, HealthMonitor>,
    serial: String,
    options: Option<ScrcpyOptions>,
) -> Result<LaunchResult, String> {
    let mut opts = options.unwrap_or_default();
    // Si el teléfono ya está caliente, arrancar directamente con menos calidad
    // (o no arrancar si está en estado crítico). Con la protección
    // desactivada, sólo se niega en emergencia.
    let health = HealthMonitor::check(&serial).await;
    let (level, refuse) = monitor.start_level(health.as_ref());
    let is_camera = opts.camera_only.unwrap_or(false);
    if is_camera && refuse {
        return Ok(LaunchResult {
            ok: false,
            error: Some(format!(
                "El teléfono está demasiado caliente para usar la cámara ({}). Deja que se enfríe unos minutos.",
                health.as_ref().map(health::reason).unwrap_or_default()
            )),
            ..Default::default()
        });
    }
    if is_camera && level > 0 {
        opts.throttle = Some(level);
    }
    let res = scrcpy.launch(app.clone(), serial.clone(), opts).await;
    if res.ok {
        crate::refresh_tray(&app);
        monitor.ensure(serial, if is_camera { level } else { 0 }, app).await;
    }
    Ok(res)
}

#[tauri::command]
pub async fn scrcpy_stop(
    scrcpy: State<'_, ScrcpyManager>,
    app: AppHandle,
    serial: String,
) -> Result<serde_json::Value, String> {
    scrcpy.stop(&serial).await;
    crate::refresh_tray(&app);
    Ok(serde_json::json!({ "ok": true }))
}

#[tauri::command]
pub async fn take_screenshot(serial: String) -> MediaFileResult {
    media::take_android_screenshot(&serial).await
}

#[tauri::command]
pub async fn scrcpy_start_recording(
    app: AppHandle,
    scrcpy: State<'_, ScrcpyManager>,
    monitor: State<'_, HealthMonitor>,
    serial: String,
    options: Option<ScrcpyOptions>,
) -> Result<serde_json::Value, String> {
    if !crate::adb::is_valid_serial(&serial) {
        return Ok(serde_json::json!({ "ok": false, "error": "Serial no válido" }));
    }
    let (path, folder, filename) = match media::next_recording_path() {
        Ok(v) => v,
        Err(e) => return Ok(serde_json::json!({ "ok": false, "error": e })),
    };
    let path_str = path.to_string_lossy().to_string();
    let mut opts = if let Some(cur) = scrcpy.session_options(&serial).await {
        cur
    } else {
        options.unwrap_or_default()
    };
    opts.camera_only = Some(false);
    opts.record_path = Some(path_str.clone());
    let res = scrcpy.relaunch_with(app.clone(), serial.clone(), opts).await;
    if res.ok {
        crate::refresh_tray(&app);
        monitor.ensure(serial, 0, app).await;
        Ok(serde_json::json!({
            "ok": true,
            "pid": res.pid,
            "path": path_str,
            "folder": folder.to_string_lossy(),
            "filename": filename,
            "screenProfile": res.screen_profile,
        }))
    } else {
        Ok(serde_json::json!({ "ok": false, "error": res.error.unwrap_or_else(|| "No se pudo iniciar la grabación".into()) }))
    }
}

#[tauri::command]
pub async fn scrcpy_stop_recording(
    app: AppHandle,
    scrcpy: State<'_, ScrcpyManager>,
    serial: String,
) -> Result<serde_json::Value, String> {
    let Some(old) = scrcpy.session_options(&serial).await else {
        return Ok(serde_json::json!({ "ok": false, "error": "No hay grabación activa" }));
    };
    let Some(saved_path) = old.record_path.clone() else {
        return Ok(serde_json::json!({ "ok": false, "error": "Esta sesión no está grabando" }));
    };
    let folder = std::path::Path::new(&saved_path)
        .parent()
        .map(|p| p.to_string_lossy().to_string());
    let filename = std::path::Path::new(&saved_path)
        .file_name()
        .map(|p| p.to_string_lossy().to_string());

    let mut clean_opts = old;
    clean_opts.record_path = None;
    let res = scrcpy.relaunch_with(app.clone(), serial, clean_opts).await;
    crate::refresh_tray(&app);
    Ok(serde_json::json!({
        "ok": true,
        "path": saved_path,
        "folder": folder,
        "filename": filename,
        "restarted": res.ok,
        "pid": res.pid,
    }))
}

#[tauri::command]
pub async fn pick_file_for_device() -> Result<serde_json::Value, String> {
    match media::pick_file_dialog().await {
        Ok(Some(path)) => Ok(serde_json::json!({ "ok": true, "path": path })),
        Ok(None) => Ok(serde_json::json!({ "ok": true, "cancelled": true })),
        Err(e) => Ok(serde_json::json!({ "ok": false, "error": e })),
    }
}

#[tauri::command]
pub async fn adb_send_file(serial: String, path: String) -> SendFileResult {
    media::send_file_to_device(&serial, &path).await
}

#[tauri::command]
pub async fn open_path(path: String) -> Result<serde_json::Value, String> {
    match media::open_local_path(&path) {
        Ok(_) => Ok(serde_json::json!({ "ok": true })),
        Err(e) => Ok(serde_json::json!({ "ok": false, "error": e })),
    }
}

#[tauri::command]
pub async fn scrcpy_get_sessions(
    scrcpy: State<'_, ScrcpyManager>,
) -> Result<Vec<String>, String> {
    Ok(scrcpy.get_sessions().await)
}

#[tauri::command]
pub async fn vcam_get_status(vcam: State<'_, VcamManager>) -> Result<VcamStatus, String> {
    Ok(vcam.get_status().await)
}

#[tauri::command]
pub async fn vcam_start(
    vcam: State<'_, VcamManager>,
    monitor: State<'_, HealthMonitor>,
    app: AppHandle,
    serial: String,
    options: Option<ProfileRequest>,
) -> Result<serde_json::Value, String> {
    if !crate::adb::is_valid_serial(&serial) {
        return Ok(serde_json::json!({ "ok": false, "error": "Serial no válido" }));
    }
    let mut req = options.unwrap_or_default();
    let health = HealthMonitor::check(&serial).await;
    let (level, refuse) = monitor.start_level(health.as_ref());
    if refuse {
        return Ok(serde_json::json!({
            "ok": false,
            "error": format!(
                "El teléfono está demasiado caliente para usar la cámara ({}). Deja que se enfríe unos minutos.",
                health.as_ref().map(health::reason).unwrap_or_default()
            ),
        }));
    }
    if level > 0 {
        req.throttle = Some(level);
    }
    let show_window = req.show_window;
    match vcam.start(serial.clone(), req, app.clone()).await {
        Ok(profile) => {
            let started_at = vcam.active_started_at().await;
            let screen_off = vcam.is_screen_off().await;
            monitor.ensure(serial, level, app).await;
            Ok(serde_json::json!({
                "ok": true,
                "profile": profile,
                "startedAt": started_at,
                "showWindow": show_window,
                "screenOff": screen_off
            }))
        }
        Err(e) => Ok(serde_json::json!({ "ok": false, "error": e })),
    }
}

/// Qué configuración de cámara se aplicaría en este teléfono con estos ajustes
/// (y qué codecs hardware tiene). La primera llamada por dispositivo tarda ~1-2 s.
#[tauri::command]
pub async fn device_profile(
    serial: String,
    options: Option<ScrcpyOptions>,
    target: Option<String>,
) -> Result<serde_json::Value, String> {
    if !crate::adb::is_valid_serial(&serial) {
        return Ok(serde_json::json!({ "ok": false, "error": "Serial no válido" }));
    }
    let target = if target.as_deref() == Some("vcam") { Target::Vcam } else { Target::Window };
    let caps = profile::device_caps(&serial).await;
    let opts = options.unwrap_or_default();
    let wifi = profile::is_wifi_serial(&serial);
    let mut req = opts.profile_request();
    req.wifi = wifi;
    let mut sreq = opts.screen_request();
    sreq.wifi = wifi;
    let caps_ok = caps.as_ref().ok();
    // Lo que significaría "Máxima calidad" en este teléfono (para el perfil).
    let mut max_req = req.clone();
    max_req.quality = Some("max".into());
    let mut max_sreq = sreq.clone();
    max_sreq.quality = Some("max".into());
    Ok(serde_json::json!({
        "ok": true,
        "profile": profile::resolve_for_device(Some(&serial), caps_ok, &req, target),
        "screenProfile": profile::resolve_screen(caps_ok, &sreq),
        "maxProfile": profile::resolve_for_device(Some(&serial), caps_ok, &max_req, target),
        "maxScreenProfile": profile::resolve_screen(caps_ok, &max_sreq),
        "hwCodecs": caps_ok.map(|c| c.hw_codecs()).unwrap_or_default(),
        "cameras": caps_ok.map(|c| c.cameras.clone()).unwrap_or_default(),
        "cameraOptions": caps_ok.map(|c| profile::camera_options_for(Some(&serial), c)).unwrap_or_default(),
        "screenOptions": caps_ok.and_then(|c| c.display.as_ref()).map(profile::screen_options),
        "display": caps_ok.and_then(|c| c.display.clone()),
        "capsError": caps.as_ref().err(),
    }))
}

#[tauri::command]
pub async fn vcam_stop(vcam: State<'_, VcamManager>, app: AppHandle) -> Result<serde_json::Value, String> {
    vcam.stop_and_wait(std::time::Duration::from_secs(4)).await;
    crate::refresh_tray(&app);
    Ok(serde_json::json!({ "ok": true }))
}

#[tauri::command]
pub async fn vcam_set_paused(
    vcam: State<'_, VcamManager>,
    app: AppHandle,
    paused: bool,
) -> Result<serde_json::Value, String> {
    match vcam.set_paused(paused, &app).await {
        Ok(p) => Ok(serde_json::json!({ "ok": true, "paused": p })),
        Err(e) => Ok(serde_json::json!({ "ok": false, "error": e })),
    }
}

#[tauri::command]
pub async fn vcam_set_window_visible(
    vcam: State<'_, VcamManager>,
    app: AppHandle,
    visible: bool,
) -> Result<serde_json::Value, String> {
    match vcam.set_window_visible(visible, &app).await {
        Ok(v) => Ok(serde_json::json!({ "ok": true, "showWindow": v })),
        Err(e) => Ok(serde_json::json!({ "ok": false, "error": e })),
    }
}

#[tauri::command]
pub async fn vcam_set_always_on_top(
    vcam: State<'_, VcamManager>,
    app: AppHandle,
    always_on_top: bool,
) -> Result<serde_json::Value, String> {
    match vcam.set_always_on_top(always_on_top, &app).await {
        Ok(v) => Ok(serde_json::json!({ "ok": true, "alwaysOnTop": v })),
        Err(e) => Ok(serde_json::json!({ "ok": false, "error": e })),
    }
}

#[tauri::command]
pub async fn vcam_set_mirror(
    vcam: State<'_, VcamManager>,
    app: AppHandle,
    mirror: bool,
) -> Result<serde_json::Value, String> {
    match vcam.set_mirror(mirror, &app).await {
        Ok(v) => Ok(serde_json::json!({ "ok": true, "mirror": v })),
        Err(e) => Ok(serde_json::json!({ "ok": false, "error": e })),
    }
}

#[tauri::command]
pub async fn vcam_set_screen_off(
    vcam: State<'_, VcamManager>,
    app: AppHandle,
    screen_off: bool,
) -> Result<serde_json::Value, String> {
    match vcam.set_screen_off(screen_off, &app).await {
        Ok(v) => Ok(serde_json::json!({ "ok": true, "screenOff": v })),
        Err(e) => Ok(serde_json::json!({ "ok": false, "error": e })),
    }
}

#[tauri::command]
pub async fn vcam_install_driver() -> Result<serde_json::Value, String> {
    match VcamManager::trigger_driver_install() {
        Ok(_) => Ok(serde_json::json!({ "ok": true })),
        Err(e) => Ok(serde_json::json!({ "ok": false, "error": e })),
    }
}


/// Ajustes de la pestaña Ajustes aplicados en vivo a las sesiones abiertas.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct LiveSettings {
    #[serde(flatten)]
    pub options: ScrcpyOptions,
    #[serde(rename = "deviceProtection")]
    pub device_protection: Option<bool>,
    #[serde(rename = "autoReconnectWifi", default)]
    pub auto_reconnect_wifi: Option<bool>,
}

/// Aplica los ajustes a las sesiones abiertas. Sólo relanza las que cambian
/// de verdad (p. ej. pedir 60 fps a una cámara que ya va a su máximo de 30 no
/// reinicia nada). Las ventanas conservan posición y tamaño.
#[tauri::command]
pub async fn apply_settings(
    app: AppHandle,
    scrcpy: State<'_, ScrcpyManager>,
    vcam: State<'_, VcamManager>,
    monitor: State<'_, HealthMonitor>,
    settings: LiveSettings,
) -> Result<serde_json::Value, String> {
    // Una aplicación cada vez: evita relanzamientos cruzados.
    static APPLY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = APPLY.lock().await;

    if let Some(p) = settings.device_protection {
        monitor.set_protection(p);
    }
    if let Some(auto_wifi) = settings.auto_reconnect_wifi {
        crate::mdns::set_auto_reconnect_enabled(auto_wifi);
    }
    let new = &settings.options;
    let mut window = Vec::new();

    for (serial, old) in scrcpy.all_sessions().await {
        let mut merged = old.with_settings_from(new);
        let is_camera = old.camera_only.unwrap_or(false);
        let level = monitor.level(&serial);
        merged.throttle = if is_camera && level > 0 { Some(level) } else { None };

        let (changed, profile, screen) = if is_camera {
            let before = profile::resolve_for(&serial, &old.profile_request(), Target::Window).await;
            let after = profile::resolve_for(&serial, &merged.profile_request(), Target::Window).await;
            (before.differs(&after), Some(after), None)
        } else {
            let before = profile::resolve_screen_for(&serial, &old.screen_request()).await;
            let after = profile::resolve_screen_for(&serial, &merged.screen_request()).await;
            (before.differs(&after) || old.mirror_differs(&merged), None, Some(after))
        };

        if changed {
            let res = scrcpy.relaunch_with(app.clone(), serial.clone(), merged).await;
            window.push(serde_json::json!({
                "serial": serial,
                "restarted": res.ok,
                "error": res.error,
                "pid": res.pid,
                "profile": res.profile,
                "screenProfile": res.screen_profile,
                "camera": is_camera,
            }));
        } else {
            window.push(serde_json::json!({
                "serial": serial,
                "restarted": false,
                "profile": profile,
                "screenProfile": screen,
                "camera": is_camera,
            }));
        }
    }

    let mut vcam_res = serde_json::Value::Null;
    if let Some(serial) = vcam.active_serial().await {
        let level = monitor.level(&serial);
        let mut req = new.profile_request();
        req.throttle = if level > 0 { Some(level) } else { None };
        let current = vcam.session_profile(&serial).await;
        let target = profile::resolve_for(&serial, &req, Target::Vcam).await;
        let mut vcam_instant_changed = false;
        if let Some(want_off) = req.screen_off
            && vcam.is_screen_off().await != want_off
            && vcam.set_screen_off(want_off, &app).await.is_ok()
        {
            vcam_instant_changed = true;
        }
        let only_mirror_changed = cfg!(target_os = "windows")
            && current
                .as_ref()
                .is_some_and(|c| !c.differs_except_mirror(&target) && c.mirror != target.mirror);
        if only_mirror_changed {
            // En Windows el espejo se aplica en 0 ms en CPU sin reiniciar la webcam.
            vcam_res = match vcam.set_mirror(target.mirror, &app).await {
                Ok(_) => serde_json::json!({ "serial": serial, "restarted": true, "instant": true, "profile": target }),
                Err(e) => serde_json::json!({ "serial": serial, "restarted": false, "error": e }),
            };
        } else if current.as_ref().is_some_and(|c| c.differs(&target)) {
            vcam_res = match vcam.restart_with(&serial, req, level, app.clone()).await {
                Ok(p) => serde_json::json!({ "serial": serial, "restarted": true, "profile": p }),
                Err(e) => serde_json::json!({ "serial": serial, "restarted": false, "error": e }),
            };
        } else {
            vcam_res = serde_json::json!({ "serial": serial, "restarted": vcam_instant_changed, "instant": vcam_instant_changed, "profile": current });
        }
    }

    Ok(serde_json::json!({
        "ok": true,
        "protection": monitor.protection_enabled(),
        "window": window,
        "vcam": vcam_res,
    }))
}
