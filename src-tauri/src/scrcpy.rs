use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use regex::Regex;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;

use crate::adb::{adb_quiet, is_ip_serial, is_valid_serial};
use crate::profile::{self, ProfileRequest, ResolvedProfile, ScreenProfile, ScreenRequest, Target};
use crate::tools::{find_adb, find_scrcpy, sanitize_host_cmd};

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ScrcpyOptions {
    #[serde(rename = "windowTitle")]
    pub window_title: Option<String>,
    #[serde(rename = "cameraOnly")]
    pub camera_only: Option<bool>,
    #[serde(rename = "cameraFacing")]
    pub camera_facing: Option<String>,
    #[serde(rename = "maxFps")]
    pub max_fps: Option<u32>,
    #[serde(rename = "maxSize")]
    pub max_size: Option<u32>,
    #[serde(rename = "cameraZoom")]
    pub camera_zoom: Option<f64>,
    #[serde(rename = "cameraTorch")]
    pub camera_torch: Option<bool>,
    #[serde(rename = "noAudio")]
    pub no_audio: Option<bool>,
    #[serde(rename = "stayAwake")]
    pub stay_awake: Option<bool>,
    #[serde(rename = "screenOff")]
    pub screen_off: Option<bool>,
    pub bitrate: Option<u32>,
    pub codec: Option<String>,
    pub orientation: Option<String>,
    /// Efecto espejo horizontal (izq ↔ der) para la cámara.
    #[serde(rename = "cameraMirror")]
    pub camera_mirror: Option<bool>,
    /// "Ver pantalla": lado corto deseado (720, 1080…); 0 = nativa.
    #[serde(rename = "screenRes")]
    pub screen_res: Option<u32>,
    /// "Ver pantalla": fps deseados (≤ refresco de la pantalla).
    #[serde(rename = "screenFps")]
    pub screen_fps: Option<u32>,
    /// "max" = lo mejor que dé el teléfono; "custom" = lo elegido.
    pub quality: Option<String>,
    /// Mantener la ventana siempre encima de otras ventanas (`--always-on-top`).
    #[serde(rename = "alwaysOnTop", default)]
    pub always_on_top: Option<bool>,
    /// Ruta de grabación MP4 (`--record=<ruta>`).
    #[serde(rename = "recordPath", default)]
    pub record_path: Option<String>,
    /// Nivel de protección térmica (lo fija el backend, no la UI).
    #[serde(default, skip_deserializing)]
    pub throttle: Option<u8>,
    /// Posición y tamaño (x, y, ancho, alto) de la ventana al relanzar, para
    /// que no salte de sitio (lo fija el backend).
    #[serde(default, skip_deserializing)]
    pub window_geometry: Option<(i32, i32, u32, u32)>,
    /// Modo compatible: omite `--video-codec-options` y `--video-encoder` en
    /// teléfonos que rechazan opciones de baja latencia o codificadores forzados.
    #[serde(default, skip_deserializing)]
    pub compatible_mode: bool,
    /// En Linux, fuerza `SDL_VIDEODRIVER=x11` si Wayland falla al abrir la ventana.
    #[serde(default, skip_deserializing)]
    pub force_x11: bool,
    /// Respaldo automático si `--turn-screen-off` bloquea la entrega de vídeo en el teléfono.
    #[serde(default, skip_deserializing)]
    pub force_screen_on: bool,
}

impl ScrcpyOptions {
    /// Petición de perfil de cámara equivalente a estos ajustes.
    pub fn profile_request(&self) -> ProfileRequest {
        ProfileRequest {
            facing: self.camera_facing.clone(),
            max_size: self.max_size,
            fps: self.max_fps,
            codec: self.codec.clone(),
            bitrate: self.bitrate,
            zoom: self.camera_zoom,
            torch: self.camera_torch,
            orientation: self.orientation.clone(),
            mirror: self.camera_mirror,
            throttle: self.throttle,
            quality: self.quality.clone(),
            wifi: false,
            show_window: false,
            always_on_top: self.always_on_top,
            stay_awake: self.stay_awake,
            screen_off: self.screen_off,
        }
    }

    /// Petición de "Ver pantalla" equivalente a estos ajustes.
    pub fn screen_request(&self) -> ScreenRequest {
        ScreenRequest {
            res: self.screen_res,
            fps: self.screen_fps,
            codec: self.codec.clone(),
            bitrate: self.bitrate,
            quality: self.quality.clone(),
            wifi: false,
        }
    }

    /// Copia los ajustes de la pestaña Ajustes, conservando el modo de la
    /// sesión (título, cámara/pantalla) y su geometría.
    pub fn with_settings_from(&self, new: &ScrcpyOptions) -> ScrcpyOptions {
        let mut o = self.clone();
        o.camera_facing = new.camera_facing.clone();
        o.max_fps = new.max_fps;
        o.max_size = new.max_size;
        o.camera_zoom = new.camera_zoom;
        o.camera_torch = new.camera_torch;
        o.no_audio = new.no_audio;
        o.stay_awake = new.stay_awake;
        o.screen_off = new.screen_off;
        o.bitrate = new.bitrate;
        o.codec = new.codec.clone();
        o.orientation = new.orientation.clone();
        o.camera_mirror = new.camera_mirror;
        o.screen_res = new.screen_res;
        o.screen_fps = new.screen_fps;
        o.quality = new.quality.clone();
        o.always_on_top = new.always_on_top;
        o
    }

    /// ¿Cambia algo de "Ver pantalla" que no sea la imagen? (la imagen se
    /// compara con `ScreenProfile::differs`)
    pub fn mirror_differs(&self, other: &ScrcpyOptions) -> bool {
        screen_orientation_arg(self.orientation.as_deref())
            != screen_orientation_arg(other.orientation.as_deref())
            || self.no_audio != other.no_audio
            || self.stay_awake != other.stay_awake
            || self.screen_off != other.screen_off
            || self.always_on_top.unwrap_or(false) != other.always_on_top.unwrap_or(false)
    }
}

/// Orientación aplicable a `--orientation` en "Ver pantalla".
/// `"vertical"` es exclusivo de la cámara (la pantalla ya se orienta sola en vertical).
fn screen_orientation_arg(o: Option<&str>) -> Option<&str> {
    match o {
        Some("90") => Some("90"),
        Some("180") => Some("180"),
        Some("270") => Some("270"),
        _ => None,
    }
}

#[derive(Debug, Default, Serialize)]
pub struct LaunchResult {
    /// Configuración de cámara realmente aplicada (sólo modo cámara).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<ResolvedProfile>,
    /// Configuración de pantalla realmente aplicada (sólo "Ver pantalla").
    #[serde(rename = "screenProfile", skip_serializing_if = "Option::is_none")]
    pub screen_profile: Option<ScreenProfile>,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TextureEvent {
    pub serial: String,
    pub width: u32,
    pub height: u32,
    pub resolution: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct StoppedEvent {
    pub serial: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
    #[serde(rename = "earlyFail")]
    pub early_fail: bool,
    #[serde(rename = "recordedPath", skip_serializing_if = "Option::is_none")]
    pub recorded_path: Option<String>,
}

/// Mantiene el log en ≤16 KB sin cortar un carácter UTF-8 por la mitad
/// (los mensajes llevan acentos: cortar a ciegas provoca un panic).
fn cap_log(b: &mut String) {
    const CAP: usize = 16 * 1024;
    if b.len() > CAP {
        let mut cut = b.len() - CAP;
        while !b.is_char_boundary(cut) {
            cut += 1;
        }
        b.drain(..cut);
    }
}

struct SessionControl {
    child: Child,
    generation: u64,
    /// Ajustes con los que se lanzó (para relanzar con protección térmica).
    options: ScrcpyOptions,
}

fn re_texture() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)INFO:\s*Texture:\s*(\d+)x(\d+)").unwrap())
}

#[derive(Clone, Default)]
pub struct ScrcpyManager {
    sessions: Arc<Mutex<HashMap<String, SessionControl>>>,
    generation_counter: Arc<Mutex<u64>>,
    /// Teléfonos con reconexión automática en curso (stop() la cancela).
    reconnecting: Arc<Mutex<HashSet<String>>>,
    /// Indicador libre de bloqueos: hay sesiones activas o reconectando.
    active: Arc<AtomicBool>,
}

/// ¿El fallo inmediato de scrcpy sugiere incompatibilidad de códec/opciones
/// (frecuente en Android < 11 o algunos codificadores MediaTek/Qualcomm)?
fn should_retry_compatible(log: &str) -> bool {
    let low = log.to_ascii_lowercase();
    if low.contains("device not found")
        || low.contains("unauthorized")
        || low.contains("offline")
        || low.contains("camera disconnected")
        || low.contains("no such device")
    {
        return false;
    }
    low.contains("codec")
        || low.contains("encoder")
        || low.contains("configure")
        || low.contains("illegalstate")
        || low.contains("illegalargument")
        || low.contains("unsupported")
        || low.contains("low-latency")
        || low.contains("bframes")
        || low.contains("mediacodec")
        || low.contains("unrecognized option")
        || low.contains("unknown option")
        || low.contains("invalid option")
}

/// ¿El fallo inmediato en Linux sugiere un problema de SDL con Wayland?
#[cfg(not(target_os = "windows"))]
fn should_retry_x11(log: &str) -> bool {
    let low = log.to_ascii_lowercase();
    low.contains("sdl")
        || low.contains("wayland")
        || low.contains("no available video device")
        || low.contains("could not initialize")
        || low.contains("could not create window")
        || low.contains("could not create renderer")
}

impl ScrcpyManager {
    pub fn new() -> Self {
        Self::default()
    }

    async fn sync_active(&self) {
        let has_sessions = !self.sessions.lock().await.is_empty();
        let has_reconnecting = !self.reconnecting.lock().await.is_empty();
        self.active.store(has_sessions || has_reconnecting, Ordering::SeqCst);
    }

    pub fn has_active_sessions(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    pub async fn get_sessions(&self) -> Vec<String> {
        let lock = self.sessions.lock().await;
        lock.keys().cloned().collect()
    }

    /// Relanza la sesión de ese teléfono con otros ajustes, manteniendo la
    /// ventana donde estaba y con el mismo tamaño.
    pub async fn relaunch_with(&self, app: AppHandle, serial: String, mut options: ScrcpyOptions) -> LaunchResult {
        let pid = {
            let lock = self.sessions.lock().await;
            lock.get(&serial).and_then(|s| s.child.id())
        };
        options.window_geometry = match pid {
            Some(pid) => tokio::task::spawn_blocking(move || window_rect(pid)).await.ok().flatten(),
            None => None,
        };
        self.launch(app, serial, options).await
    }

    /// Todas las sesiones activas con sus ajustes.
    pub async fn all_sessions(&self) -> Vec<(String, ScrcpyOptions)> {
        let lock = self.sessions.lock().await;
        lock.iter().map(|(k, v)| (k.clone(), v.options.clone())).collect()
    }

    /// Ajustes de la sesión activa en ese teléfono, si la hay.
    pub async fn session_options(&self, serial: &str) -> Option<ScrcpyOptions> {
        self.sessions.lock().await.get(serial).map(|s| s.options.clone())
    }

    /// Ruta de grabación activa para este teléfono, si está grabando.
    pub async fn recording_path(&self, serial: &str) -> Option<String> {
        self.sessions
            .lock()
            .await
            .get(serial)
            .and_then(|s| s.options.record_path.clone())
    }

    async fn terminate_session(mut session: SessionControl) {
        if session.options.record_path.is_some()
            && let Some(pid) = session.child.id()
        {
            // Al grabar MP4, cerrar limpiamente para que scrcpy escriba el átomo moov.
            let signaled = graceful_signal_scrcpy(pid).await;
            if signaled {
                let waited = tokio::time::timeout(Duration::from_secs(3), session.child.wait()).await;
                if waited.is_ok() {
                    return;
                }
            }
        }
        let _ = session.child.kill().await;
    }

    pub async fn stop(&self, serial: &str) {
        self.reconnecting.lock().await.remove(serial);
        let removed = {
            let mut lock = self.sessions.lock().await;
            lock.remove(serial)
        };
        if let Some(session) = removed {
            Self::terminate_session(session).await;
        }
        self.sync_active().await;
    }

    pub async fn stop_all(&self) {
        self.reconnecting.lock().await.clear();
        let drained: Vec<SessionControl> = {
            let mut lock = self.sessions.lock().await;
            lock.drain().map(|(_, s)| s).collect()
        };
        for session in drained {
            Self::terminate_session(session).await;
        }
        self.active.store(false, Ordering::SeqCst);
    }

    pub async fn launch(
        &self,
        app: AppHandle,
        serial: String,
        options: ScrcpyOptions,
    ) -> LaunchResult {
        if !is_valid_serial(&serial) {
            return LaunchResult { profile: None, screen_profile: None, ok: false, pid: None, error: Some("Serial no válido".into()) };
        }

        // Detener sesión previa para el mismo serial
        self.stop(&serial).await;
        self.launch_inner(app, serial, options).await
    }

    async fn launch_inner(
        &self,
        app: AppHandle,
        serial: String,
        options: ScrcpyOptions,
    ) -> LaunchResult {
        let mut res = self.launch_attempt(app.clone(), serial.clone(), options.clone()).await;
        if res.ok {
            return res;
        }
        // Si falló una sesión de cámara a >30 fps (normal o alta velocidad), bajar a
        // 30 fps automáticamente y recordarlo para este tamaño/teléfono.
        if options.camera_only.unwrap_or(false)
            && let Some(ref p) = res.profile
            && p.fps > 30
            && res.error.as_deref().is_some_and(profile::should_retry_lower_fps)
        {
            profile::mark_fps_unsupported(&serial, p);
            res = self.launch_attempt(app.clone(), serial.clone(), options.clone()).await;
            if res.ok {
                return res;
            }
        }
        // Si `--turn-screen-off` impidió recibir vídeo en el teléfono, reintentar con pantalla activa.
        if !options.camera_only.unwrap_or(false)
            && options.screen_off.unwrap_or(false)
            && !options.force_screen_on
            && res.error.as_deref() == Some("screen_off_no_video")
        {
            let _ = app.emit(
                "device:alert",
                serde_json::json!({
                    "serial": serial,
                    "message": "El teléfono cortó el vídeo al apagar su pantalla; reabriendo con pantalla activa para mantener la conexión."
                }),
            );
            let mut safe_opts = options.clone();
            safe_opts.force_screen_on = true;
            res = self.launch_attempt(app.clone(), serial.clone(), safe_opts).await;
            if res.ok {
                return res;
            }
        }
        #[cfg(not(target_os = "windows"))]
        if !options.force_x11 && res.error.as_deref().is_some_and(should_retry_x11) {
            let mut x11_opts = options.clone();
            x11_opts.force_x11 = true;
            let x11_res = self.launch_attempt(app.clone(), serial.clone(), x11_opts).await;
            if x11_res.ok {
                return x11_res;
            }
            res = x11_res;
        }
        if !options.compatible_mode && res.error.as_deref().is_some_and(should_retry_compatible) {
            let mut fallback = options;
            fallback.compatible_mode = true;
            return self.launch_attempt(app, serial, fallback).await;
        }
        res
    }

    async fn launch_attempt(
        &self,
        app: AppHandle,
        serial: String,
        options: ScrcpyOptions,
    ) -> LaunchResult {
        if !is_valid_serial(&serial) {
            return LaunchResult { profile: None, screen_profile: None, ok: false, pid: None, error: Some("Serial no válido".into()) };
        }

        let scrcpy_path = match find_scrcpy() {
            Some(p) => p,
            None => return LaunchResult {
                profile: None,
                screen_profile: None,
                ok: false,
                pid: None,
                error: Some("scrcpy no encontrado en vendor/scrcpy/ ni en PATH".into()),
            },
        };

        // Si es Wi-Fi por IP:puerto y quedó offline, reconectar
        if is_ip_serial(&serial) {
            let state = adb_quiet(["-s", &serial, "get-state"], 2500).await;
            if state != "device" {
                adb_quiet(["disconnect", &serial], 2500).await;
                adb_quiet(["connect", &serial], 5000).await;
            }
        }

        let scrcpy_ver_str = profile::scrcpy_version(&scrcpy_path)
            .await
            .unwrap_or_else(|_| "3.0".to_string());
        let scrcpy_ver = profile::parse_scrcpy_semver(&scrcpy_ver_str);

        let compatible = options.compatible_mode;
        let options_for_session = options.clone();
        let mut args: Vec<String> = vec![
            "-s".to_string(),
            serial.clone(),
            "--window-title".to_string(),
            options.window_title.clone().unwrap_or_else(|| "scrcpy".to_string()),
        ];
        if let Some((x, y, w, h)) = options.window_geometry {
            args.push(format!("--window-x={x}"));
            args.push(format!("--window-y={y}"));
            args.push(format!("--window-width={w}"));
            args.push(format!("--window-height={h}"));
        }

        let mut applied_profile: Option<ResolvedProfile> = None;
        let mut applied_screen: Option<ScreenProfile> = None;
        let mut used_turn_screen_off = false;
        let camera_only = options.camera_only.unwrap_or(false);
        if camera_only {
            if scrcpy_ver < (2, 2) {
                return LaunchResult {
                    profile: None,
                    screen_profile: None,
                    ok: false,
                    pid: None,
                    error: Some(format!(
                        "Tu scrcpy instalado es v{scrcpy_ver_str} y no incluye modo cámara (requiere scrcpy 2.2+). Actualiza scrcpy o usa «Ver pantalla»."
                    )),
                };
            }
            // Mismo resolvedor que la cámara virtual: ajustes de la UI ->
            // configuración que el teléfono soporta de verdad.
            let req = options.profile_request();
            let mut p = profile::resolve_for(&serial, &req, Target::Window).await;
            if compatible {
                p.codec = "h264".into();
                p.encoder = None;
            }
            args.push("--video-source=camera".to_string());
            args.push("--no-audio".to_string());
            if options.stay_awake.unwrap_or(true) && scrcpy_ver >= (2, 0) {
                args.push("--screen-off-timeout=3600".to_string());
            }
            match &p.camera_id {
                Some(id) => args.push(format!("--camera-id={id}")),
                None => args.push(format!("--camera-facing={}", p.facing)),
            }
            args.push(format!("--camera-size={}x{}", p.width, p.height));
            args.push(format!("--camera-fps={}", p.fps));
            if p.high_speed {
                args.push("--camera-high-speed".to_string());
            }
            if !compatible && p.zoom > 1.0 && scrcpy_ver >= (3, 3) {
                args.push(format!("--camera-zoom={}", p.zoom));
            }
            if !compatible && p.torch && scrcpy_ver >= (3, 3) {
                args.push("--camera-torch".to_string());
            }
            if scrcpy_ver >= (2, 6)
                && let Some(orient) = p.capture_orientation_arg()
            {
                args.push(format!("--capture-orientation={orient}"));
            }
            if !compatible {
                args.push(format!("--video-codec={}", p.codec));
                if let Some(enc) = &p.encoder {
                    args.push(format!("--video-encoder={enc}"));
                }
                args.push("--video-codec-options=low-latency=1,max-bframes=0".to_string());
            }
            args.push(format!("--video-bit-rate={}M", p.bitrate_mbps));
            applied_profile = Some(p);
        } else {
            // Imagen adaptada a la pantalla de este teléfono (resolución por
            // lado corto, fps ≤ refresco, códec por hardware).
            let mut sp = profile::resolve_screen_for(&serial, &options.screen_request()).await;
            if compatible || scrcpy_ver < (2, 0) {
                sp.codec = "h264".into();
                sp.encoder = None;
            }
            let want_screen_off = options.screen_off.unwrap_or(false) && !options.force_screen_on;
            let allow_screen_off = if want_screen_off {
                let android_major = crate::adb::android_major_version(&serial).await;
                if android_major.is_some_and(|v| v >= 15) {
                    let _ = app.emit(
                        "device:alert",
                        serde_json::json!({
                            "serial": serial,
                            "message": "En Android 15+ apagar la pantalla física corta el vídeo; manteniendo pantalla activa para no interrumpir la señal."
                        }),
                    );
                    false
                } else {
                    true
                }
            } else {
                false
            };
            used_turn_screen_off = allow_screen_off;
            append_screen_args(&mut args, &options, &sp, scrcpy_ver, compatible, allow_screen_off);
            applied_screen = Some(sp);
        }

        let generation = {
            let mut g = self.generation_counter.lock().await;
            *g += 1;
            *g
        };

        let mut cmd = Command::new(&scrcpy_path);
        sanitize_host_cmd(&mut cmd);
        if let Some(parent) = scrcpy_path.parent()
            && parent.join("scrcpy-server").is_file()
        {
            cmd.current_dir(parent);
            cmd.env("SCRCPY_SERVER_PATH", parent.join("scrcpy-server"));
        }
        if let Some(adb_path) = find_adb() {
            cmd.env("ADB", adb_path);
        }
        #[cfg(not(target_os = "windows"))]
        if options.force_x11 {
            cmd.env("SDL_VIDEODRIVER", "x11");
        }
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(target_os = "windows")]
        {
            cmd.creation_flags(0x08000000);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => return LaunchResult {
                profile: None,
                screen_profile: None,
                ok: false,
                pid: None,
                error: Some(format!("Error al iniciar scrcpy: {e}")),
            },
        };

        let pid = child.id().unwrap_or(0);
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let started_at = Instant::now();
        let log_buffer = Arc::new(Mutex::new(String::new()));
        let got_texture = Arc::new(AtomicBool::new(false));

        // Stream de stdout
        if let Some(out) = stdout {
            let serial_c = serial.clone();
            let app_c = app.clone();
            let buf_c = log_buffer.clone();
            let got_tex_c = got_texture.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(out).lines();
                let re_tex = re_texture();
                while let Ok(Some(line)) = reader.next_line().await {
                    {
                        let mut b = buf_c.lock().await;
                        b.push_str(&line);
                        b.push('\n');
                        cap_log(&mut b);
                    }
                    if let Some(caps) = re_tex.captures(&line) {
                        got_tex_c.store(true, Ordering::Relaxed);
                        let w: u32 = caps[1].parse().unwrap_or(0);
                        let h: u32 = caps[2].parse().unwrap_or(0);
                        let _ = app_c.emit("scrcpy:texture", TextureEvent {
                            serial: serial_c.clone(),
                            width: w,
                            height: h,
                            resolution: format!("{w}×{h}"),
                        });
                    }
                }
            });
        }

        // Stream de stderr
        if let Some(err) = stderr {
            let buf_c = log_buffer.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(err).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    let mut b = buf_c.lock().await;
                    b.push_str(&line);
                    b.push('\n');
                    cap_log(&mut b);
                }
            });
        }

        // Comprobar arranque inmediato antes de registrar la sesión, evitando eventos
        // `scrcpy:stopped` falsos si hace falta reintento a 30 fps, sin screen-off o modo compatible.
        // En cámara >30 fps o con `--turn-screen-off` esperamos hasta recibir `INFO: Texture:`.
        let checks = if used_turn_screen_off {
            16
        } else if applied_profile.as_ref().is_some_and(|p| p.fps > 30) {
            12
        } else {
            6
        };
        for _ in 0..checks {
            if got_texture.load(Ordering::Relaxed) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
            if let Ok(Some(status)) = child.try_wait() {
                // Dar un breve respiro para terminar de drenar stderr.
                tokio::time::sleep(Duration::from_millis(80)).await;
                let code = status.code().unwrap_or(-1);
                let log = log_buffer.lock().await.clone();
                return LaunchResult {
                    profile: applied_profile,
                    screen_profile: applied_screen,
                    ok: false,
                    pid: None,
                    error: Some(if log.trim().is_empty() {
                        format!("scrcpy salió de inmediato (código {code})")
                    } else {
                        log.trim().to_string()
                    }),
                };
            }
        }
        if used_turn_screen_off && !got_texture.load(Ordering::Relaxed) {
            // El teléfono aceptó la conexión pero no entregó vídeo tras apagar la pantalla física.
            let _ = child.kill().await;
            return LaunchResult {
                profile: applied_profile,
                screen_profile: applied_screen,
                ok: false,
                pid: None,
                error: Some("screen_off_no_video".into()),
            };
        }

        // Registrar sesión activa
        {
            let mut sessions = self.sessions.lock().await;
            sessions.insert(serial.clone(), SessionControl {
                child,
                generation,
                options: options_for_session,
            });
        }
        self.active.store(true, Ordering::SeqCst);

        // Tarea de monitoreo de salida del proceso
        let mgr_for_monitor = self.clone();
        let serial_for_monitor = serial.clone();
        let app_for_monitor = app.clone();
        let log_for_monitor = log_buffer.clone();

        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let mut lock = mgr_for_monitor.sessions.lock().await;
                if let Some(session) = lock.get_mut(&serial_for_monitor) {
                    if session.generation != generation {
                        return; // Reemplazado por otra sesión
                    }
                    match session.child.try_wait() {
                        Ok(Some(status)) => {
                            let code = status.code();
                            let removed = lock.remove(&serial_for_monitor);
                            drop(lock);

                            let log = log_for_monitor.lock().await.clone();
                            let run_time = started_at.elapsed();

                            // Corte de conexión (cable, cargador, Wi-Fi) tras
                            // funcionar un rato: reconectar en vez de cerrar.
                            // "Camera disconnected" = fallo de la cámara, no del
                            // enlace: reintentar no lo arregla.
                            let lower = log.to_lowercase();
                            if run_time > Duration::from_secs(5)
                                && lower.contains("device disconnected")
                                && !lower.contains("camera disconnected")
                                && let Some(sess) = removed
                            {
                                mgr_for_monitor.reconnecting.lock().await.insert(serial_for_monitor.clone());
                                mgr_for_monitor.sync_active().await;
                                schedule_reconnect(app_for_monitor, serial_for_monitor, sess.options, log);
                                return;
                            }
                            let recorded_path = removed.as_ref().and_then(|s| s.options.record_path.clone());
                            mgr_for_monitor.sync_active().await;
                            crate::refresh_tray(&app_for_monitor);
                            let early_fail = run_time < Duration::from_millis(2500);

                            let looks_err = lower.contains("error")
                                || lower.contains("failed")
                                || lower.contains("exception")
                                || lower.contains("unable")
                                || lower.contains("denied");

                            let error = if early_fail && (code != Some(0) || looks_err || !log.trim().is_empty()) {
                                Some(if log.trim().is_empty() {
                                    format!("scrcpy terminó (código {:?})", code)
                                } else {
                                    log.trim().to_string()
                                })
                            } else if code.unwrap_or(0) != 0 && looks_err {
                                Some(log.trim().to_string())
                            } else {
                                None
                            };

                            let _ = app_for_monitor.emit("scrcpy:stopped", StoppedEvent {
                                serial: serial_for_monitor,
                                error,
                                code,
                                early_fail,
                                recorded_path,
                            });
                            return;
                        }
                        Ok(None) => {}
                        Err(_) => {
                            lock.remove(&serial_for_monitor);
                            drop(lock);
                            mgr_for_monitor.sync_active().await;
                            return;
                        }
                    }
                } else {
                    return;
                }
            }
        });

        LaunchResult {
            profile: applied_profile,
            screen_profile: applied_screen,
            ok: true,
            pid: Some(pid),
            error: None,
        }
    }
}

// ── Reconexión automática ─────────────────────────────────────────────────

const RECONNECT_ATTEMPTS: u32 = 6;
const RECONNECT_WAIT_DEVICE: Duration = Duration::from_secs(15);

/// Función normal (no async) para cortar el ciclo de tipos
/// launch -> monitor -> reconexión -> launch.
fn schedule_reconnect(app: AppHandle, serial: String, options: ScrcpyOptions, log: String) {
    tokio::spawn(reconnect_task(app, serial, options, log));
}

async fn reconnect_task(app: AppHandle, serial: String, options: ScrcpyOptions, log: String) {
    use tauri::Manager;
    let mgr = app.state::<ScrcpyManager>().inner().clone();
    mgr.reconnecting.lock().await.insert(serial.clone());
    mgr.sync_active().await;
    let still_wanted = |mgr: ScrcpyManager, serial: String| async move {
        mgr.reconnecting.lock().await.contains(&serial)
    };
    let tools = profile::tools();
    let mut last = log
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("Se perdió la conexión")
        .trim()
        .to_string();

    for attempt in 1..=RECONNECT_ATTEMPTS {
        let _ = app.emit(
            "scrcpy:reconnecting",
            serde_json::json!({ "serial": serial, "attempt": attempt, "of": RECONNECT_ATTEMPTS, "reason": last }),
        );
        let live_serial = match &tools {
            Ok(t) => profile::wait_for_device_resolving(&t.adb, &serial, RECONNECT_WAIT_DEVICE).await,
            Err(_) => None,
        };
        if !still_wanted(mgr.clone(), serial.clone()).await {
            return; // el usuario la detuvo; la UI ya lo sabe
        }
        if let Some(active_serial) = live_serial {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if !still_wanted(mgr.clone(), serial.clone()).await {
                return;
            }
            let res = mgr
                .launch_inner(app.clone(), active_serial.clone(), options.clone())
                .await;
            if res.ok {
                mgr.reconnecting.lock().await.remove(&serial);
                mgr.sync_active().await;
                let _ = app.emit(
                    "scrcpy:reconnected",
                    serde_json::json!({
                        "serial": active_serial,
                        "oldSerial": serial,
                        "pid": res.pid,
                        "profile": res.profile,
                    }),
                );
                let level = options.throttle.unwrap_or(0);
                app.state::<crate::health::HealthMonitor>()
                    .ensure(active_serial, level, app.clone())
                    .await;
                return;
            }
            last = res.error.unwrap_or_else(|| "scrcpy no arrancó".into());
        } else {
            last = "El teléfono no volvió a conectarse".into();
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }

    mgr.reconnecting.lock().await.remove(&serial);
    mgr.sync_active().await;
    let _ = app.emit(
        "scrcpy:stopped",
        StoppedEvent {
            serial,
            error: Some(format!("Se perdió la conexión y no se pudo recuperar: {last}")),
            code: None,
            early_fail: false,
            recorded_path: options.record_path,
        },
    );
}

// ── Geometría de la ventana de scrcpy (Win32) ─────────────────────────────

#[cfg(target_os = "windows")]
mod win_rect {
    #[repr(C)]
    #[derive(Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct Point {
        x: i32,
        y: i32,
    }

    type Hwnd = *mut std::ffi::c_void;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(cb: unsafe extern "system" fn(Hwnd, isize) -> i32, lparam: isize) -> i32;
        fn GetWindowThreadProcessId(hwnd: Hwnd, pid: *mut u32) -> u32;
        fn IsWindowVisible(hwnd: Hwnd) -> i32;
        fn IsIconic(hwnd: Hwnd) -> i32;
        fn GetClientRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
        fn ClientToScreen(hwnd: Hwnd, point: *mut Point) -> i32;
        fn PostMessageW(hwnd: Hwnd, msg: u32, w_param: usize, l_param: isize) -> i32;
    }

    const WM_CLOSE: u32 = 0x0010;

    struct FindWindow {
        pid: u32,
        found: Hwnd,
    }

    unsafe extern "system" fn enum_cb(hwnd: Hwnd, lparam: isize) -> i32 {
        unsafe {
            let ctx = &mut *(lparam as *mut FindWindow);
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == ctx.pid && IsWindowVisible(hwnd) != 0 {
                ctx.found = hwnd;
                return 0; // parar
            }
            1
        }
    }

    /// Área de la ventana visible del proceso (x, y, ancho, alto) en pantalla.
    pub fn window_rect(pid: u32) -> Option<(i32, i32, u32, u32)> {
        unsafe {
            let mut ctx = FindWindow { pid, found: std::ptr::null_mut() };
            EnumWindows(enum_cb, &mut ctx as *mut FindWindow as isize);
            let hwnd = ctx.found;
            if hwnd.is_null() || IsIconic(hwnd) != 0 {
                return None; // minimizada: que scrcpy decida
            }
            let mut r = Rect::default();
            if GetClientRect(hwnd, &mut r) == 0 {
                return None;
            }
            let mut p = Point::default();
            if ClientToScreen(hwnd, &mut p) == 0 {
                return None;
            }
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            if w < 100 || h < 100 {
                return None;
            }
            Some((p.x, p.y, w as u32, h as u32))
        }
    }

    /// Envía `WM_CLOSE` a la ventana SDL de `scrcpy` para que finalice grabaciones MP4 limpiamente.
    pub fn close_window(pid: u32) -> bool {
        unsafe {
            let mut ctx = FindWindow { pid, found: std::ptr::null_mut() };
            EnumWindows(enum_cb, &mut ctx as *mut FindWindow as isize);
            if ctx.found.is_null() {
                return false;
            }
            PostMessageW(ctx.found, WM_CLOSE, 0, 0) != 0
        }
    }
}

#[cfg(target_os = "windows")]
use win_rect::window_rect;

#[cfg(not(target_os = "windows"))]
fn window_rect(_pid: u32) -> Option<(i32, i32, u32, u32)> {
    None
}

async fn graceful_signal_scrcpy(pid: u32) -> bool {
    #[cfg(target_os = "windows")]
    {
        tokio::task::spawn_blocking(move || win_rect::close_window(pid))
            .await
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let mut cmd = Command::new("kill");
        sanitize_host_cmd(&mut cmd);
        cmd.args(["-INT", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await
            .is_ok_and(|s| s.success())
    }
}

/// Añade los argumentos de «Ver pantalla» compatibles con la versión real de `scrcpy`
/// (1.x de Ubuntu/Debian/Mint, 2.0–2.5, y 2.6+/3.x/4.x).
fn append_screen_args(
    args: &mut Vec<String>,
    options: &ScrcpyOptions,
    sp: &ScreenProfile,
    scrcpy_ver: (u32, u32),
    compatible: bool,
    allow_screen_off: bool,
) {
    if options.stay_awake.unwrap_or(false) {
        args.push("--stay-awake".to_string());
        if scrcpy_ver >= (2, 0) {
            // `--stay-awake` solo actúa enchufado; `--screen-off-timeout` también evita el
            // bloqueo automático por Wi-Fi con batería (y scrcpy restaura el valor al cerrar).
            args.push("--screen-off-timeout=3600".to_string());
        }
        if scrcpy_ver >= (4, 0) && !allow_screen_off {
            // Simula actividad periódica para evitar suspensión/pantalla negra en Android 15–17.
            args.push("--keep-active".to_string());
        }
    }
    if allow_screen_off {
        args.push("--turn-screen-off".to_string());
    }
    if options.always_on_top.unwrap_or(false) {
        args.push("--always-on-top".to_string());
    }
    if let Some(ref rec) = options.record_path
        && !rec.is_empty()
    {
        args.push(format!("--record={rec}"));
    }
    if sp.max_size > 0 {
        args.push(format!("--max-size={}", sp.max_size));
    }
    args.push(format!("--max-fps={}", sp.fps));

    if scrcpy_ver < (2, 0) {
        // scrcpy 1.x (p. ej. 1.21/1.25 de apt en Ubuntu/Debian/Mint):
        // no tiene audio ni `--video-codec`/`--video-bit-rate`/`--orientation`.
        args.push(format!("--bit-rate={}M", sp.bitrate_mbps));
        if let Some(o) = screen_orientation_arg(options.orientation.as_deref()) {
            let rot = match o {
                "90" => "1",
                "180" => "2",
                "270" => "3",
                _ => "0",
            };
            args.push(format!("--rotation={rot}"));
        }
        return;
    }

    if options.no_audio.unwrap_or(false) {
        args.push("--no-audio".to_string());
    }
    if !compatible {
        args.push(format!("--video-codec={}", sp.codec));
        if let Some(enc) = &sp.encoder {
            args.push(format!("--video-encoder={enc}"));
        }
        args.push("--video-codec-options=low-latency=1,max-bframes=0".to_string());
    }
    args.push(format!("--video-bit-rate={}M", sp.bitrate_mbps));

    if let Some(o) = screen_orientation_arg(options.orientation.as_deref()) {
        if scrcpy_ver >= (2, 6) {
            args.push("--orientation".to_string());
            args.push(o.to_string());
        } else {
            args.push(format!("--display-orientation={o}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_screen_args_for_scrcpy_1x_and_modern() {
        let opts = ScrcpyOptions {
            no_audio: Some(true),
            stay_awake: Some(true),
            screen_off: Some(false),
            always_on_top: Some(true),
            record_path: Some("C:/Videos/test.mp4".into()),
            orientation: Some("90".into()),
            ..Default::default()
        };
        let sp = ScreenProfile {
            max_size: 1080,
            width: 1080,
            height: 2400,
            fps: 60,
            codec: "h265".into(),
            encoder: Some("c2.android.hevc.encoder".into()),
            bitrate_mbps: 16,
            notes: vec![],
        };

        let mut args1 = Vec::new();
        append_screen_args(&mut args1, &opts, &sp, (1, 25), false, false);
        assert!(args1.contains(&"--bit-rate=16M".to_string()));
        assert!(args1.contains(&"--rotation=1".to_string()));
        assert!(args1.contains(&"--always-on-top".to_string()));
        assert!(args1.contains(&"--record=C:/Videos/test.mp4".to_string()));
        assert!(!args1.contains(&"--screen-off-timeout=3600".to_string()));
        assert!(!args1.contains(&"--no-audio".to_string()));
        assert!(!args1.iter().any(|a| a.starts_with("--video-")));

        let mut args24 = Vec::new();
        append_screen_args(&mut args24, &opts, &sp, (2, 4), false, true);
        assert!(args24.contains(&"--no-audio".to_string()));
        assert!(args24.contains(&"--display-orientation=90".to_string()));
        assert!(args24.contains(&"--video-bit-rate=16M".to_string()));
        assert!(args24.contains(&"--screen-off-timeout=3600".to_string()));
        assert!(args24.contains(&"--turn-screen-off".to_string()));
        assert!(!args24.contains(&"--keep-active".to_string()));
        assert!(!args24.iter().any(|a| a.starts_with("--video-buffer")));

        let mut args41 = Vec::new();
        append_screen_args(&mut args41, &opts, &sp, (4, 1), false, false);
        assert!(args41.contains(&"--orientation".to_string()));
        assert!(args41.contains(&"--video-codec=h265".to_string()));
        assert!(args41.contains(&"--keep-active".to_string()));
        assert!(args41.contains(&"--screen-off-timeout=3600".to_string()));
        assert!(!args41.contains(&"--turn-screen-off".to_string()));
    }
}
