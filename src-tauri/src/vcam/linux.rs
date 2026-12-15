//! Cámara virtual nativa en Linux con selección automática de backend:
//!
//! 1. **Prioridad 1 — PipeWire nativo (`scrcpy Camera`, v2.5+):**
//!    `scrcpy-server` (Android, TCP) → decodificador FFmpeg `NV12` en proceso →
//!    `libpipewire-0.3.so.0` cargado dinámicamente vía `dlopen` (`Video/Source`,
//!    `media.role=Camera`).
//!    - **Cero `sudo`**, funciona con **Secure Boot activo** (Ubuntu 24.04+,
//!      Kubuntu 24.04/26.04, Fedora, Arch, Mint).
//!    - **Pausa (privacidad) y espejo horizontal en 0 ms** sin cortar la videollamada.
//!    - **Detección real de consumidor activo** (`PW_STREAM_STATE_STREAMING`).
//! 2. **Prioridad 2 — Respaldo automático `v4l2loopback`:**
//!    `scrcpy --video-source=camera --v4l2-sink=/dev/videoN` para sistemas sin
//!    PipeWire, sin `libavcodec` o cuando el usuario solicita ventana simultánea
//!    con `v4l2loopback` cargado.

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::sync::{watch, Mutex, Notify};

use crate::decoder;
use crate::health::HealthMonitor;
use crate::profile::{
    self, no_window, run_adb, scrcpy_version, wait_for_device_resolving, ProfileRequest,
    ResolvedProfile, Target, DEVICE_SERVER_PATH,
};
use crate::tools::{find_adb, find_scrcpy, sanitize_host_cmd, sanitize_host_std_cmd};

use super::display_power::{self, DisplayPowerController};
use super::linux_pw::{self, PipeWireCamSession};
use super::{
    build_v4l2_scrcpy_args, make_privacy_frame, pick_preferred_loopback, VcamStatus,
    VcamTraySnapshot,
};

const LOG_CAP: usize = 16 * 1024;
type SharedLog = Arc<std::sync::Mutex<String>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinuxVcamBackend {
    PipeWire,
    V4l2Loopback,
}

/// Elige el backend óptimo en Linux:
/// - Prioridad 1: PipeWire nativo (sin `sudo`, Secure Boot OK, pausa/espejo en 0 ms).
/// - Si se pide ventana simultánea (`want_window`) y `v4l2loopback` está activo, usa `v4l2loopback`.
/// - Prioridad 2: respaldo automático a `v4l2loopback`.
pub(crate) fn choose_linux_backend(
    pipewire_ready: bool,
    ffmpeg_ready: bool,
    has_v4l2: bool,
    want_window: bool,
) -> Option<LinuxVcamBackend> {
    if want_window && has_v4l2 {
        return Some(LinuxVcamBackend::V4l2Loopback);
    }
    if pipewire_ready && ffmpeg_ready {
        return Some(LinuxVcamBackend::PipeWire);
    }
    if has_v4l2 {
        return Some(LinuxVcamBackend::V4l2Loopback);
    }
    None
}

/// Construye el comando remoto de `scrcpy-server` para el pipeline PipeWire en proceso.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_pw_server_cmd(
    version: &str,
    scid: &str,
    prof: &ResolvedProfile,
    scrcpy_ver: (u32, u32),
    compatible: bool,
    stay_awake: bool,
) -> String {
    let mut cam_opts = match &prof.camera_id {
        Some(id) => format!("camera_id={id}"),
        None => format!("camera_facing={}", prof.facing),
    };
    if prof.verified {
        cam_opts.push_str(&format!(" camera_size={}x{}", prof.width, prof.height));
    } else {
        cam_opts.push_str(&format!(
            " max_size={} camera_ar={}:{}",
            prof.width.max(prof.height),
            prof.width,
            prof.height
        ));
    }
    cam_opts.push_str(&format!(" camera_fps={}", prof.fps));
    if prof.high_speed {
        cam_opts.push_str(" camera_high_speed=true");
    }
    if !compatible && prof.zoom > 1.0 && scrcpy_ver >= (3, 3) {
        cam_opts.push_str(&format!(" camera_zoom={}", prof.zoom));
    }
    if !compatible && prof.torch && scrcpy_ver >= (3, 3) {
        cam_opts.push_str(" camera_torch=true");
    }
    // El espejo horizontal se aplica en vivo en 0 ms sobre NV12; aquí sólo enviamos la rotación pura.
    if scrcpy_ver >= (2, 6)
        && let Some(orient) = prof.rotation_only_arg()
    {
        cam_opts.push_str(&format!(" capture_orientation={orient}"));
    }

    let codec = if compatible { "h264" } else { prof.codec.as_str() };
    let mut codec_opts = format!(
        "video_codec={codec} video_bit_rate={}",
        prof.bitrate_mbps as u64 * 1_000_000
    );
    if !compatible
        && let Some(enc) = &prof.encoder
    {
        codec_opts.push_str(&format!(" video_encoder={enc}"));
    }
    let extra_opts = if compatible {
        ""
    } else {
        " video_codec_options=low-latency=1,max-bframes=0"
    };
    let awake_opts = if stay_awake {
        " stay_awake=true screen_off_timeout=3600000"
    } else {
        ""
    };
    let meta_opt = if scrcpy_ver >= (3, 0) {
        "send_stream_meta=false"
    } else {
        "send_codec_meta=false"
    };

    format!(
        "CLASSPATH={DEVICE_SERVER_PATH} app_process / com.genymobile.scrcpy.Server {version} \
         scid={scid} log_level=info tunnel_forward=true audio=false control=false cleanup=true{awake_opts} \
         send_device_meta=false send_frame_meta=true {meta_opt} send_dummy_byte=true video_source=camera {cam_opts} {codec_opts}{extra_opts}"
    )
}

struct ActiveVcamSession {
    generation: u64,
    serial: String,
    backend: LinuxVcamBackend,
    profile: ResolvedProfile,
    request: ProfileRequest,
    started_at: u64,
    stop: Arc<Notify>,
    quiet: Arc<AtomicBool>,
    done: watch::Receiver<bool>,
    display_ctl: Option<Arc<DisplayPowerController>>,
    live_paused: Arc<AtomicBool>,
    live_screen_off: Arc<AtomicBool>,
    live_mirror: Arc<AtomicBool>,
    consumer_active: Arc<AtomicBool>,
}

#[derive(Default)]
struct VcamState {
    session: Option<ActiveVcamSession>,
    next_generation: u64,
    last_error: Option<String>,
    starting: Option<Arc<AtomicBool>>,
    reconnecting: Option<Arc<AtomicBool>>,
}

const TRAY_RUNNING: u8 = 1 << 0;
const TRAY_WINDOW: u8 = 1 << 1;
const TRAY_PAUSED: u8 = 1 << 2;
const TRAY_CONSUMER: u8 = 1 << 3;
const TRAY_PIPEWIRE: u8 = 1 << 4;
const TRAY_SCREEN_OFF: u8 = 1 << 5;

#[derive(Clone, Default)]
pub struct VcamManager {
    state: Arc<Mutex<VcamState>>,
    active: Arc<AtomicBool>,
    tray_flags: Arc<AtomicU8>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn free_local_port() -> Result<u16, String> {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0))
        .map_err(|e| format!("Sin puertos libres: {e}"))?;
    l.local_addr().map(|a| a.port()).map_err(|e| e.to_string())
}

fn random_scid() -> u32 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mixed = nanos ^ (std::process::id() as u64).rotate_left(32);
    (mixed as u32 ^ (mixed >> 32) as u32) & 0x7FFF_FFFF
}

fn drain_into<R: AsyncRead + Unpin + Send + 'static>(mut reader: R, log: SharedLog) {
    tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut l = log.lock().unwrap();
                    l.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if l.len() > LOG_CAP {
                        let cut = l.len() - LOG_CAP;
                        let cut = (cut..l.len()).find(|&i| l.is_char_boundary(i)).unwrap_or(0);
                        l.drain(..cut);
                    }
                }
            }
        }
    });
}

fn log_tail(log: &SharedLog) -> String {
    let l = log.lock().unwrap();
    let lines: Vec<&str> = l.lines().filter(|s| !s.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(6);
    lines[start..].join("\n")
}

fn process_error(log: &SharedLog) -> String {
    let found = {
        let l = log.lock().unwrap();
        l.lines()
            .find(|s| s.contains("ERROR") || s.contains("Exception"))
            .map(|s| s.trim().to_string())
    };
    found.unwrap_or_else(|| log_tail(log))
}

async fn connect_tunnel(
    port: u16,
    server: &mut Child,
    log: &SharedLog,
    cancel: &AtomicBool,
) -> Result<TcpStream, String> {
    let start = Instant::now();
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("Inicio cancelado".into());
        }
        if let Ok(Some(status)) = server.try_wait() {
            return Err(format!(
                "El servidor scrcpy terminó ({status}) antes de conectar: {}",
                process_error(log)
            ));
        }
        if start.elapsed() > Duration::from_secs(12) {
            return Err(format!(
                "Tiempo de espera agotado conectando con el teléfono. {}",
                log_tail(log)
            ));
        }
        if let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)).await {
            let mut b = [0u8; 1];
            if let Ok(Ok(_)) = tokio::time::timeout(Duration::from_secs(3), s.read_exact(&mut b)).await {
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

/// Busca dispositivos virtuales `v4l2loopback` en `/sys/devices/virtual/video4linux/`.
/// Devuelve `(ruta_dev, etiqueta)` del dispositivo preferido (prioriza "scrcpy").
pub(crate) fn find_v4l2_loopback_device() -> Option<(String, String)> {
    let virtual_dir = Path::new("/sys/devices/virtual/video4linux");
    let entries = std::fs::read_dir(virtual_dir).ok()?;
    let mut candidates: Vec<(String, String)> = Vec::new();

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("video") {
            continue;
        }
        let dev_path = format!("/dev/{name}");
        if !Path::new(&dev_path).exists() {
            continue;
        }
        // Verificar que el usuario actual tiene permiso de escritura (grupo `video`).
        if OpenOptions::new().write(true).open(&dev_path).is_err() {
            continue;
        }
        let label_path = Path::new("/sys/class/video4linux").join(&name).join("name");
        let label = std::fs::read_to_string(label_path)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| name.clone());
        candidates.push((dev_path, label));
    }

    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    pick_preferred_loopback(&candidates)
}

fn is_ffmpeg_available_linux() -> bool {
    let dir = find_scrcpy()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("/usr/bin"));
    decoder::available(&dir).is_ok()
}

pub(crate) fn probe_pipewire_ready() -> bool {
    linux_pw::is_available() && is_ffmpeg_available_linux() && profile::tools().is_ok()
}

fn should_retry_vcam_compatible(err: &str) -> bool {
    let low = err.to_ascii_lowercase();
    if low.contains("camera disconnected")
        || low.contains("device not found")
        || low.contains("unauthorized")
        || low.contains("inicio cancelado")
        || low.contains("v4l2")
        || low.contains("pipewire")
    {
        return false;
    }
    low.contains("codec")
        || low.contains("encoder")
        || low.contains("configure")
        || low.contains("mediacodec")
        || low.contains("unrecognized option")
        || low.contains("unknown option")
        || low.contains("invalid option")
}

fn schedule_reconnect(
    mgr: VcamManager,
    serial: String,
    request: ProfileRequest,
    app: AppHandle,
    initial_err: String,
    cancel: Arc<AtomicBool>,
    keep_pw: Option<Arc<PipeWireCamSession>>,
) {
    tokio::spawn(reconnect_loop(mgr, serial, request, app, initial_err, cancel, keep_pw));
}

async fn reconnect_loop(
    mgr: VcamManager,
    serial: String,
    request: ProfileRequest,
    app: AppHandle,
    initial_err: String,
    cancel: Arc<AtomicBool>,
    mut keep_pw: Option<Arc<PipeWireCamSession>>,
) {
    const MAX_ATTEMPTS: u32 = 15;
    let Some(adb) = find_adb() else {
        let _ = keep_pw.take();
        let _ = app.emit("vcam:stopped", serde_json::json!({ "serial": serial, "error": initial_err }));
        return;
    };

    let cancelled = |app: &AppHandle, pw: &mut Option<Arc<PipeWireCamSession>>| {
        let _ = pw.take();
        let _ = app.emit("vcam:stopped", serde_json::json!({ "serial": serial, "error": serde_json::Value::Null }));
    };

    let mut last = initial_err;
    for attempt in 1..=MAX_ATTEMPTS {
        if cancel.load(Ordering::SeqCst) {
            cancelled(&app, &mut keep_pw);
            return;
        }
        let _ = app.emit(
            "vcam:reconnecting",
            serde_json::json!({ "serial": serial, "kind": "vcam", "attempt": attempt, "of": MAX_ATTEMPTS }),
        );
        if let Some(active_serial) = wait_for_device_resolving(&adb, &serial, Duration::from_secs(6)).await {
            if cancel.load(Ordering::SeqCst) {
                cancelled(&app, &mut keep_pw);
                return;
            }
            tokio::time::sleep(Duration::from_millis(800)).await;
            if cancel.load(Ordering::SeqCst) {
                cancelled(&app, &mut keep_pw);
                return;
            }
            let level = app.state::<HealthMonitor>().level(&active_serial);
            let mut req = request.clone();
            req.throttle = if level > 0 { Some(level) } else { None };
            match mgr
                .start_inner(active_serial.clone(), req, app.clone(), None, keep_pw.clone(), None)
                .await
            {
                Ok(p) => {
                    let mut st = mgr.state.lock().await;
                    if st.reconnecting.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel)) {
                        st.reconnecting = None;
                    }
                    mgr.sync_active(&st);
                    drop(st);
                    let _ = app.emit(
                        "vcam:reconnected",
                        serde_json::json!({
                            "serial": active_serial,
                            "oldSerial": serial,
                            "profile": p,
                        }),
                    );
                    let _ = app.emit(
                        "device:reconnected",
                        serde_json::json!({ "serial": active_serial, "oldSerial": serial, "kind": "vcam" }),
                    );
                    app.state::<HealthMonitor>().ensure(active_serial, level, app.clone()).await;
                    return;
                }
                Err(e) => last = e,
            }
        } else {
            last = "El teléfono no volvió a conectarse".into();
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        if cancel.load(Ordering::SeqCst) {
            cancelled(&app, &mut keep_pw);
            return;
        }
    }

    let _ = keep_pw.take();
    let msg = format!("Se perdió la conexión y no se pudo recuperar: {last}");
    {
        let mut st = mgr.state.lock().await;
        if st.reconnecting.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel)) {
            st.reconnecting = None;
        }
        st.last_error = Some(msg.clone());
        mgr.sync_active(&st);
    }
    let _ = app.emit("vcam:stopped", serde_json::json!({ "serial": serial, "error": msg }));
}

#[allow(clippy::too_many_arguments)]
fn schedule_fps_fallback(
    mgr: VcamManager,
    serial: String,
    request: ProfileRequest,
    app: AppHandle,
    started_at_ms: u64,
    keep_pw: Option<Arc<PipeWireCamSession>>,
    display_ctl: Option<Arc<DisplayPowerController>>,
) {
    tokio::spawn(async move {
        match Box::pin(mgr.start_inner(
            serial.clone(),
            request,
            app.clone(),
            Some(started_at_ms),
            keep_pw.clone(),
            display_ctl.clone(),
        ))
        .await
        {
            Ok(p) => {
                let _ = app.emit("vcam:reconnected", serde_json::json!({ "serial": serial, "profile": p }));
            }
            Err(e) => {
                if let Some(ctl) = display_ctl {
                    ctl.shutdown().await;
                }
                drop(keep_pw);
                let _ = app.emit("vcam:stopped", serde_json::json!({ "serial": serial, "error": e }));
            }
        }
    });
}

enum StartBundle {
    PipeWire {
        prof: ResolvedProfile,
        adb_path: PathBuf,
        server_local: PathBuf,
        version: String,
        scrcpy_ver: (u32, u32),
        ctl_jar_staged: bool,
        fwd_local: String,
        server: Child,
        server_log: SharedLog,
        dec: decoder::Decoder,
        sock: std::net::TcpStream,
        sock_ctl: std::net::TcpStream,
    },
    V4l2 {
        prof: ResolvedProfile,
        child: Child,
        log: SharedLog,
        version: String,
        scrcpy_ver: (u32, u32),
    },
}

impl StartBundle {
    fn prof(&self) -> &ResolvedProfile {
        match self {
            StartBundle::PipeWire { prof, .. } | StartBundle::V4l2 { prof, .. } => prof,
        }
    }

    fn backend(&self) -> LinuxVcamBackend {
        match self {
            StartBundle::PipeWire { .. } => LinuxVcamBackend::PipeWire,
            StartBundle::V4l2 { .. } => LinuxVcamBackend::V4l2Loopback,
        }
    }
}

impl VcamManager {
    pub fn new() -> Self {
        Self::default()
    }

    fn sync_active(&self, st: &VcamState) {
        self.active.store(
            st.session.is_some() || st.starting.is_some() || st.reconnecting.is_some(),
            Ordering::SeqCst,
        );
        let flags = match st.session {
            Some(ref s) => {
                let mut f = TRAY_RUNNING;
                if s.request.show_window && s.backend == LinuxVcamBackend::V4l2Loopback {
                    f |= TRAY_WINDOW;
                }
                if s.live_paused.load(Ordering::Relaxed) {
                    f |= TRAY_PAUSED;
                }
                if s.consumer_active.load(Ordering::Relaxed) {
                    f |= TRAY_CONSUMER;
                }
                if s.backend == LinuxVcamBackend::PipeWire {
                    f |= TRAY_PIPEWIRE;
                }
                if s.live_screen_off.load(Ordering::Relaxed) {
                    f |= TRAY_SCREEN_OFF;
                }
                f
            }
            None => 0,
        };
        self.tray_flags.store(flags, Ordering::SeqCst);
    }

    pub fn tray_snapshot(&self) -> VcamTraySnapshot {
        let f = self.tray_flags.load(Ordering::Relaxed);
        let is_pw = f & TRAY_PIPEWIRE != 0;
        VcamTraySnapshot {
            running: f & TRAY_RUNNING != 0,
            show_window: f & TRAY_WINDOW != 0,
            paused: f & TRAY_PAUSED != 0,
            screen_off: f & TRAY_SCREEN_OFF != 0,
            consumer_active: f & TRAY_CONSUMER != 0,
            supports_live_controls: is_pw,
            mf_active: is_pw,
        }
    }

    pub async fn set_paused(&self, paused: bool, app: &AppHandle) -> Result<bool, String> {
        {
            let st = self.state.lock().await;
            let Some(sess) = st.session.as_ref() else {
                return Err("No hay cámara virtual activa".into());
            };
            if sess.backend != LinuxVcamBackend::PipeWire {
                return Err(
                    "La pausa instantánea sin corte está disponible con PipeWire nativo; en v4l2loopback usa Detener."
                        .into(),
                );
            }
            sess.live_paused.store(paused, Ordering::SeqCst);
            let _ = app.emit(
                "vcam:state",
                serde_json::json!({
                    "serial": sess.serial,
                    "paused": paused,
                    "mirror": sess.live_mirror.load(Ordering::Relaxed),
                    "consumerActive": sess.consumer_active.load(Ordering::Relaxed),
                }),
            );
            self.sync_active(&st);
        }
        crate::refresh_tray(app);
        Ok(paused)
    }

    pub async fn toggle_paused(&self, app: &AppHandle) -> Result<bool, String> {
        let next = {
            let st = self.state.lock().await;
            let Some(sess) = st.session.as_ref() else {
                return Err("No hay cámara virtual activa".into());
            };
            !sess.live_paused.load(Ordering::Relaxed)
        };
        self.set_paused(next, app).await
    }

    pub async fn set_screen_off(&self, screen_off: bool, app: &AppHandle) -> Result<bool, String> {
        let (existing_ctl, serial, stay_awake) = {
            let st = self.state.lock().await;
            let Some(sess) = st.session.as_ref() else {
                return Err("No hay cámara virtual activa".into());
            };
            (
                sess.display_ctl.clone(),
                sess.serial.clone(),
                sess.request.stay_awake.unwrap_or(true),
            )
        };

        let ctl = match existing_ctl {
            Some(c) => c,
            None => {
                let t = profile::tools()?;
                let version = scrcpy_version(&t.scrcpy).await?;
                let ver = profile::parse_scrcpy_semver(&version);
                let dummy_cancel = AtomicBool::new(false);
                let created = DisplayPowerController::start(
                    t.adb,
                    t.server,
                    version,
                    ver,
                    serial.clone(),
                    stay_awake,
                    false,
                    false,
                    &dummy_cancel,
                )
                .await?;
                let mut st = self.state.lock().await;
                if let Some(sess) = st.session.as_mut()
                    && sess.serial == serial
                {
                    sess.display_ctl = Some(created.clone());
                } else {
                    drop(st);
                    created.shutdown().await;
                    return Err("La sesión de cámara virtual terminó".into());
                }
                created
            }
        };

        let applied = ctl.set_screen_off(screen_off)?;
        {
            let mut st = self.state.lock().await;
            if let Some(sess) = st.session.as_mut() {
                sess.live_screen_off.store(applied, Ordering::SeqCst);
                sess.request.screen_off = Some(applied);
                let _ = app.emit(
                    "vcam:state",
                    serde_json::json!({
                        "serial": sess.serial,
                        "screenOff": applied,
                        "paused": sess.live_paused.load(Ordering::Relaxed),
                        "mirror": sess.live_mirror.load(Ordering::Relaxed),
                        "consumerActive": sess.consumer_active.load(Ordering::Relaxed),
                    }),
                );
                self.sync_active(&st);
            }
        }
        crate::refresh_tray(app);
        Ok(applied)
    }

    pub async fn toggle_screen_off(&self, app: &AppHandle) -> Result<bool, String> {
        let next = {
            let st = self.state.lock().await;
            let Some(sess) = st.session.as_ref() else {
                return Err("No hay cámara virtual activa".into());
            };
            !sess.live_screen_off.load(Ordering::Relaxed)
        };
        self.set_screen_off(next, app).await
    }

    pub async fn is_screen_off(&self) -> bool {
        self.state
            .lock()
            .await
            .session
            .as_ref()
            .is_some_and(|s| s.live_screen_off.load(Ordering::Relaxed))
    }

    pub async fn set_mirror(&self, mirror: bool, app: &AppHandle) -> Result<bool, String> {
        // En PipeWire nativo, el espejo se aplica en vivo en 0 ms sin reiniciar scrcpy.
        let v4l2_info = {
            let mut st = self.state.lock().await;
            let Some(sess) = st.session.as_mut() else {
                return Err("No hay cámara virtual activa".into());
            };
            if sess.backend == LinuxVcamBackend::PipeWire {
                sess.live_mirror.store(mirror, Ordering::SeqCst);
                sess.profile.mirror = mirror;
                sess.request.mirror = Some(mirror);
                let _ = app.emit(
                    "vcam:state",
                    serde_json::json!({ "serial": sess.serial, "mirror": mirror }),
                );
                return Ok(mirror);
            }
            (sess.serial.clone(), sess.request.clone(), sess.profile.throttle)
        };
        let (serial, mut req, throttle) = v4l2_info;
        req.mirror = Some(mirror);
        self.restart_inner(&serial, Some(req), throttle, app.clone()).await?;
        let _ = app.emit("vcam:state", serde_json::json!({ "serial": serial, "mirror": mirror }));
        Ok(mirror)
    }

    pub async fn set_always_on_top(&self, on_top: bool, app: &AppHandle) -> Result<bool, String> {
        let info = {
            let st = self.state.lock().await;
            st.session
                .as_ref()
                .map(|s| (s.serial.clone(), s.backend, s.request.clone(), s.profile.throttle))
        };
        let Some((serial, backend, mut req, throttle)) = info else {
            return Err("No hay cámara virtual activa".into());
        };
        req.always_on_top = Some(on_top);
        if backend == LinuxVcamBackend::V4l2Loopback && req.show_window {
            self.restart_inner(&serial, Some(req), throttle, app.clone()).await?;
        } else {
            let mut st = self.state.lock().await;
            if let Some(sess) = st.session.as_mut() {
                sess.request.always_on_top = Some(on_top);
            }
        }
        let _ = app.emit("vcam:state", serde_json::json!({ "serial": serial, "alwaysOnTop": on_top }));
        Ok(on_top)
    }

    pub async fn set_window_visible(&self, visible: bool, app: &AppHandle) -> Result<bool, String> {
        let info = {
            let st = self.state.lock().await;
            st.session
                .as_ref()
                .map(|s| (s.serial.clone(), s.backend, s.request.clone(), s.profile.throttle))
        };
        let Some((serial, backend, mut req, throttle)) = info else {
            return Err("No hay cámara virtual activa".into());
        };
        if backend == LinuxVcamBackend::PipeWire && visible {
            let has_v4l2 = tokio::task::spawn_blocking(find_v4l2_loopback_device)
                .await
                .ok()
                .flatten()
                .is_some();
            if !has_v4l2 {
                return Err(
                    "Con PipeWire nativo la cámara virtual funciona directamente en segundo plano (sin ventana extra). Para ver tu cámara ábrela desde OBS, Firefox, Chrome o activa v4l2loopback."
                        .into(),
                );
            }
        }
        if req.show_window == visible && backend == LinuxVcamBackend::V4l2Loopback {
            return Ok(visible);
        }
        req.show_window = visible;
        let (mut done, started_at, display_ctl) = {
            let mut st = self.state.lock().await;
            let Some(sess) = st.session.take_if(|s| s.serial == serial) else {
                return Err("No hay cámara virtual activa".into());
            };
            sess.quiet.store(true, Ordering::SeqCst);
            sess.stop.notify_one();
            (sess.done, sess.started_at, sess.display_ctl)
        };
        let _ = tokio::time::timeout(Duration::from_secs(6), done.wait_for(|d| *d)).await;
        req.throttle = Some(throttle);
        if let Err(e) = self
            .start_inner(serial.clone(), req, app.clone(), Some(started_at), None, display_ctl.clone())
            .await
        {
            if let Some(ctl) = display_ctl {
                ctl.shutdown().await;
            }
            return Err(e);
        }
        crate::refresh_tray(app);
        let _ = app.emit("vcam:state", serde_json::json!({ "serial": serial, "showWindow": visible }));
        Ok(visible)
    }

    pub async fn toggle_window_visible(&self, app: &AppHandle) -> Result<bool, String> {
        let next = {
            let st = self.state.lock().await;
            let Some(sess) = st.session.as_ref() else {
                return Err("No hay cámara virtual activa".into());
            };
            !sess.request.show_window
        };
        self.set_window_visible(next, app).await
    }

    pub fn has_active_session(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    pub async fn active_started_at(&self) -> Option<u64> {
        self.state.lock().await.session.as_ref().map(|s| s.started_at)
    }

    pub fn is_driver_installed() -> bool {
        probe_pipewire_ready() || find_v4l2_loopback_device().is_some()
    }

    pub async fn get_status(&self) -> VcamStatus {
        let (pw_ready, v4l2_dev) = tokio::task::spawn_blocking(|| {
            (probe_pipewire_ready(), find_v4l2_loopback_device())
        })
        .await
        .unwrap_or((false, None));

        let driver_installed = pw_ready || v4l2_dev.is_some();
        let default_device_name = if pw_ready {
            Some(format!("{} (PipeWire)", linux_pw::PW_CAM_FRIENDLY_NAME))
        } else {
            v4l2_dev.as_ref().map(|(path, label)| format!("{label} ({path})"))
        };

        let st = self.state.lock().await;
        match st.session {
            Some(ref sess) => {
                let (w, h) = sess.profile.output_size();
                let is_pw = sess.backend == LinuxVcamBackend::PipeWire;
                let device_name = if is_pw {
                    Some(format!("{} (PipeWire)", linux_pw::PW_CAM_FRIENDLY_NAME))
                } else {
                    v4l2_dev
                        .map(|(path, label)| format!("{label} ({path})"))
                        .or(default_device_name)
                };
                VcamStatus {
                    running: true,
                    show_window: sess.request.show_window && !is_pw,
                    paused: sess.live_paused.load(Ordering::Relaxed),
                    screen_off: sess.live_screen_off.load(Ordering::Relaxed),
                    always_on_top: sess.request.always_on_top.unwrap_or(false),
                    consumer_active: sess.consumer_active.load(Ordering::Relaxed),
                    supports_live_controls: is_pw,
                    is_driver_installed: driver_installed,
                    is_driver32_installed: true,
                    device_name,
                    serial: Some(sess.serial.clone()),
                    resolution: Some(format!("{w}x{h}")),
                    fps: Some(sess.profile.fps),
                    started_at: Some(sess.started_at),
                    profile: Some(sess.profile.clone()),
                    error: None,
                }
            }
            None => VcamStatus {
                running: false,
                show_window: false,
                paused: false,
                screen_off: false,
                always_on_top: false,
                consumer_active: false,
                supports_live_controls: pw_ready,
                is_driver_installed: driver_installed,
                is_driver32_installed: true,
                device_name: default_device_name,
                serial: None,
                resolution: None,
                fps: None,
                started_at: None,
                profile: None,
                error: st.last_error.clone(),
            },
        }
    }

    async fn start_setup(
        serial: &str,
        request: &ProfileRequest,
        cancel: &AtomicBool,
    ) -> Result<StartBundle, String> {
        let mut last_err = match Self::start_setup_attempt(serial, request, cancel, false).await {
            Ok(b) => return Ok(b),
            Err((e, failed_prof)) => {
                if !cancel.load(Ordering::SeqCst)
                    && let Some(p) = failed_prof.as_deref().filter(|p| p.fps > 30)
                    && profile::should_retry_lower_fps(&e)
                {
                    profile::mark_fps_unsupported(serial, p);
                    match Self::start_setup_attempt(serial, request, cancel, false).await {
                        Ok(b) => return Ok(b),
                        Err((e2, _)) => e2,
                    }
                } else {
                    e
                }
            }
        };
        if !cancel.load(Ordering::SeqCst) && should_retry_vcam_compatible(&last_err) {
            match Self::start_setup_attempt(serial, request, cancel, true).await {
                Ok(b) => return Ok(b),
                Err((e, _)) => last_err = e,
            }
        }
        Err(last_err)
    }

    async fn start_setup_attempt(
        serial: &str,
        request: &ProfileRequest,
        cancel: &AtomicBool,
        compatible: bool,
    ) -> Result<StartBundle, (String, Option<Box<ResolvedProfile>>)> {
        let (pw_avail, ff_avail, v4l2_dev) = tokio::task::spawn_blocking(|| {
            (
                linux_pw::is_available(),
                is_ffmpeg_available_linux(),
                find_v4l2_loopback_device(),
            )
        })
        .await
        .unwrap_or((false, false, None));

        let backend = choose_linux_backend(pw_avail, ff_avail, v4l2_dev.is_some(), request.show_window)
            .ok_or_else(|| {
                (
                    "No se detectó PipeWire ni ningún dispositivo v4l2loopback (/dev/video*). Inicia PipeWire o activa v4l2loopback en Ajustes › Cámara virtual.".to_string(),
                    None,
                )
            })?;

        match backend {
            LinuxVcamBackend::PipeWire => {
                Self::start_pipewire_attempt(serial, request, cancel, compatible).await
            }
            LinuxVcamBackend::V4l2Loopback => {
                let (v4l2_path, _) = v4l2_dev.ok_or_else(|| {
                    ("No se encontró dispositivo v4l2loopback".to_string(), None)
                })?;
                Self::start_v4l2_attempt(serial, request, cancel, compatible, &v4l2_path).await
            }
        }
    }

    async fn start_pipewire_attempt(
        serial: &str,
        request: &ProfileRequest,
        cancel: &AtomicBool,
        compatible: bool,
    ) -> Result<StartBundle, (String, Option<Box<ResolvedProfile>>)> {
        let check_cancel = || -> Result<(), (String, Option<Box<ResolvedProfile>>)> {
            if cancel.load(Ordering::SeqCst) {
                Err(("Inicio cancelado".into(), None))
            } else {
                Ok(())
            }
        };

        let t = profile::tools().map_err(|e| (e, None))?;
        let adb_path = t.adb.clone();
        let scrcpy_dir = t
            .scrcpy
            .parent()
            .map(|d| d.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("/usr/bin"));
        decoder::available(&scrcpy_dir).map_err(|e| (e, None))?;
        check_cancel()?;

        let version = scrcpy_version(&t.scrcpy)
            .await
            .map_err(|e| (e, None))?;
        let scrcpy_ver = profile::parse_scrcpy_semver(&version);
        if scrcpy_ver < (2, 2) {
            return Err((
                format!(
                    "Tu scrcpy instalado es v{version} y no soporta cámara virtual (requiere scrcpy 2.2+). Actualiza scrcpy."
                ),
                None,
            ));
        }
        check_cancel()?;

        let mut prof = profile::resolve_for(serial, request, Target::Vcam).await;
        if compatible {
            prof.codec = "h264".into();
            prof.encoder = None;
        }
        check_cancel()?;

        let decode_threads = if prof.width.max(prof.height) > 1920 || prof.fps > 30 { 2 } else { 1 };
        let scid = format!("{:08x}", random_scid());
        let port = free_local_port().map_err(|e| (e, Some(Box::new(prof.clone()))))?;
        let server_local = t.server.clone();
        let server_local_str = server_local.to_string_lossy().to_string();

        run_adb(&adb_path, &["-s", serial, "push", &server_local_str, DEVICE_SERVER_PATH])
            .await
            .map_err(|e| (e, Some(Box::new(prof.clone()))))?;
        check_cancel()?;
        let ctl_jar_staged = display_power::stage_ctl_jar_from_server(&adb_path, serial).await;
        check_cancel()?;
        let fwd_local = format!("tcp:{port}");
        let fwd_remote = format!("localabstract:scrcpy_{scid}");
        run_adb(&adb_path, &["-s", serial, "forward", &fwd_local, &fwd_remote])
            .await
            .map_err(|e| (e, Some(Box::new(prof.clone()))))?;

        let cleanup_fwd = || {
            let adb = adb_path.clone();
            let serial = serial.to_string();
            let fwd_local = fwd_local.clone();
            async move {
                let _ = run_adb(&adb, &["-s", &serial, "forward", "--remove", &fwd_local]).await;
            }
        };

        if let Err(e) = check_cancel() {
            cleanup_fwd().await;
            return Err(e);
        }

        let server_cmd = build_pw_server_cmd(
            &version,
            &scid,
            &prof,
            scrcpy_ver,
            compatible,
            request.stay_awake.unwrap_or(true),
        );
        let mut server = match no_window(Command::new(&adb_path).args(["-s", serial, "shell", &server_cmd]))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                cleanup_fwd().await;
                return Err((format!("Error lanzando el servidor scrcpy: {e}"), Some(Box::new(prof))));
            }
        };
        let server_log: SharedLog = Arc::default();
        if let Some(o) = server.stdout.take() {
            drain_into(o, server_log.clone());
        }
        if let Some(e) = server.stderr.take() {
            drain_into(e, server_log.clone());
        }

        let socket = match connect_tunnel(port, &mut server, &server_log, cancel).await {
            Ok(s) => s,
            Err(e) => {
                let _ = server.kill().await;
                cleanup_fwd().await;
                return Err((e, Some(Box::new(prof))));
            }
        };

        let dec = match decoder::Decoder::new(&scrcpy_dir, &prof.codec, decode_threads) {
            Ok(d) => d,
            Err(e) => {
                let _ = server.kill().await;
                cleanup_fwd().await;
                return Err((e, Some(Box::new(prof))));
            }
        };

        let (sock, sock_ctl) = match socket
            .into_std()
            .and_then(|s| s.set_nonblocking(false).map(|_| s))
            .and_then(|s| s.set_read_timeout(Some(Duration::from_secs(6))).map(|_| s))
            .and_then(|s| s.try_clone().map(|c| (s, c)))
        {
            Ok(v) => v,
            Err(e) => {
                let _ = server.kill().await;
                cleanup_fwd().await;
                return Err((format!("Error preparando el socket de vídeo: {e}"), Some(Box::new(prof))));
            }
        };

        Ok(StartBundle::PipeWire {
            prof,
            adb_path,
            server_local,
            version,
            scrcpy_ver,
            ctl_jar_staged,
            fwd_local,
            server,
            server_log,
            dec,
            sock,
            sock_ctl,
        })
    }

    async fn start_v4l2_attempt(
        serial: &str,
        request: &ProfileRequest,
        cancel: &AtomicBool,
        compatible: bool,
        v4l2_dev: &str,
    ) -> Result<StartBundle, (String, Option<Box<ResolvedProfile>>)> {
        let scrcpy_path = find_scrcpy().ok_or_else(|| {
            (
                "scrcpy no encontrado en el sistema (instálalo o añádelo al PATH)".to_string(),
                None,
            )
        })?;
        let scrcpy_ver_str = profile::scrcpy_version(&scrcpy_path)
            .await
            .unwrap_or_else(|_| "3.0".to_string());
        let scrcpy_ver = profile::parse_scrcpy_semver(&scrcpy_ver_str);
        if scrcpy_ver < (2, 2) {
            return Err((
                format!(
                    "Tu scrcpy instalado es v{scrcpy_ver_str} y no soporta cámara virtual (requiere scrcpy 2.2+). Actualiza scrcpy."
                ),
                None,
            ));
        }

        let mut prof = profile::resolve_for(serial, request, Target::Vcam).await;
        if compatible {
            prof.codec = "h264".into();
            prof.encoder = None;
        }
        if cancel.load(Ordering::SeqCst) {
            return Err(("Inicio cancelado".into(), None));
        }

        let args = build_v4l2_scrcpy_args(
            serial,
            v4l2_dev,
            &prof,
            scrcpy_ver,
            compatible,
            request.show_window,
            request.always_on_top.unwrap_or(false),
            request.stay_awake.unwrap_or(true),
        );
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
        let mut child = cmd
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| (format!("No se pudo lanzar scrcpy --v4l2-sink: {e}"), None))?;

        let log: SharedLog = Arc::new(std::sync::Mutex::new(String::new()));
        if let Some(out) = child.stdout.take() {
            drain_into(out, log.clone());
        }
        if let Some(err) = child.stderr.take() {
            drain_into(err, log.clone());
        }

        let deadline = Instant::now() + Duration::from_millis(3500);
        let min_healthy = Instant::now() + Duration::from_millis(1600);
        loop {
            if cancel.load(Ordering::SeqCst) {
                let _ = child.kill().await;
                return Err(("Inicio cancelado".into(), None));
            }
            if let Ok(Some(status)) = child.try_wait() {
                tokio::time::sleep(Duration::from_millis(80)).await;
                let err = process_error(&log);
                let msg = if err.is_empty() {
                    format!("scrcpy terminó al abrir la cámara virtual ({status})")
                } else {
                    err
                };
                return Err((msg, Some(Box::new(prof))));
            }
            let ready = {
                let l = log.lock().unwrap();
                l.contains("v4l2 sink") || l.contains("V4L2") || l.contains("Using camera")
            };
            if ready && Instant::now() >= min_healthy {
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(Duration::from_millis(120)).await;
        }

        Ok(StartBundle::V4l2 {
            prof,
            child,
            log,
            version: scrcpy_ver_str,
            scrcpy_ver,
        })
    }

    pub async fn start(
        &self,
        serial: String,
        request: ProfileRequest,
        app: AppHandle,
    ) -> Result<ResolvedProfile, String> {
        self.start_inner(serial, request, app, None, None, None).await
    }

    async fn start_inner(
        &self,
        serial: String,
        request: ProfileRequest,
        app: AppHandle,
        keep_started_at: Option<u64>,
        keep_pw: Option<Arc<PipeWireCamSession>>,
        keep_ctl: Option<Arc<DisplayPowerController>>,
    ) -> Result<ResolvedProfile, String> {
        let cancel = Arc::new(AtomicBool::new(false));
        let prev_done = {
            let mut st = self.state.lock().await;
            if let Some(prev) = st.starting.replace(cancel.clone()) {
                prev.store(true, Ordering::SeqCst);
            }
            if let Some(prev) = st.reconnecting.take() {
                prev.store(true, Ordering::SeqCst);
            }
            let done = st.session.take().map(|sess| {
                sess.quiet.store(true, Ordering::SeqCst);
                if let Some(ref c) = sess.display_ctl {
                    c.close_sync();
                }
                sess.stop.notify_one();
                sess.done
            });
            self.sync_active(&st);
            done
        };
        if let Some(mut rx) = prev_done {
            let _ = tokio::time::timeout(Duration::from_secs(3), rx.wait_for(|d| *d)).await;
        }

        let bundle = match Self::start_setup(&serial, &request, &cancel).await {
            Ok(b) => b,
            Err(e) => {
                let mut st = self.state.lock().await;
                if st.starting.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel)) {
                    st.starting = None;
                }
                st.last_error = Some(e.clone());
                self.sync_active(&st);
                return Err(e);
            }
        };

        let backend = bundle.backend();
        let prof_out = bundle.prof().clone();
        let pw_session: Option<Arc<PipeWireCamSession>> = if backend == LinuxVcamBackend::PipeWire {
            match keep_pw.filter(|p| !p.is_failed()) {
                Some(existing) => Some(existing),
                None => {
                    let (ow, oh) = prof_out.output_size();
                    let fps = prof_out.fps;
                    match tokio::task::spawn_blocking(move || PipeWireCamSession::start(ow, oh, fps))
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()))
                    {
                        Ok(s) => Some(Arc::new(s)),
                        Err(e) => {
                            if let StartBundle::PipeWire { mut server, adb_path, fwd_local, .. } = bundle {
                                let _ = server.kill().await;
                                let _ = run_adb(&adb_path, &["-s", &serial, "forward", "--remove", &fwd_local]).await;
                            }
                            let mut st = self.state.lock().await;
                            if st.starting.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel)) {
                                st.starting = None;
                            }
                            st.last_error = Some(e.clone());
                            self.sync_active(&st);
                            return Err(e);
                        }
                    }
                }
            }
        } else {
            drop(keep_pw);
            None
        };

        let want_screen_off = request.screen_off.unwrap_or(false);
        let display_ctl: Option<Arc<DisplayPowerController>> = match keep_ctl {
            Some(existing) if existing.serial() == serial => {
                if existing.is_screen_off() != want_screen_off {
                    let _ = existing.set_screen_off(want_screen_off);
                }
                Some(existing)
            }
            old => {
                if let Some(prev_ctl) = old {
                    prev_ctl.shutdown().await;
                }
                let ctl_meta = match &bundle {
                    StartBundle::PipeWire {
                        adb_path,
                        server_local,
                        version,
                        scrcpy_ver,
                        ctl_jar_staged,
                        ..
                    } => Some((
                        adb_path.clone(),
                        server_local.clone(),
                        version.clone(),
                        *scrcpy_ver,
                        *ctl_jar_staged,
                    )),
                    StartBundle::V4l2 { version, scrcpy_ver, .. } => {
                        if want_screen_off || *scrcpy_ver >= (4, 0) {
                            profile::tools()
                                .ok()
                                .map(|t| (t.adb, t.server, version.clone(), *scrcpy_ver, false))
                        } else {
                            None
                        }
                    }
                };
                match ctl_meta {
                    Some((adb_p, srv_p, ver_s, ver_t, staged)) => DisplayPowerController::start(
                        adb_p,
                        srv_p,
                        ver_s,
                        ver_t,
                        serial.clone(),
                        request.stay_awake.unwrap_or(true),
                        want_screen_off,
                        staged,
                        &cancel,
                    )
                    .await
                    .ok(),
                    None => None,
                }
            }
        };
        let initial_screen_off = display_ctl.as_ref().is_some_and(|c| c.is_screen_off());

        let live_paused = Arc::new(AtomicBool::new(false));
        let live_screen_off = Arc::new(AtomicBool::new(initial_screen_off));
        let live_mirror = Arc::new(AtomicBool::new(prof_out.mirror));
        let consumer_active = Arc::new(AtomicBool::new(false));

        let (generation, stop, quiet, done_tx) = {
            let mut st = self.state.lock().await;
            let is_mine = st.starting.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel));
            if is_mine {
                st.starting = None;
            }
            if !is_mine || cancel.load(Ordering::SeqCst) {
                self.sync_active(&st);
                drop(st);
                if let Some(ctl) = display_ctl {
                    ctl.shutdown().await;
                }
                match bundle {
                    StartBundle::PipeWire { mut server, adb_path, fwd_local, .. } => {
                        let _ = server.kill().await;
                        let _ = run_adb(&adb_path, &["-s", &serial, "forward", "--remove", &fwd_local]).await;
                    }
                    StartBundle::V4l2 { mut child, .. } => {
                        let _ = child.kill().await;
                    }
                }
                return Err("Inicio cancelado".into());
            }

            st.next_generation += 1;
            let generation = st.next_generation;
            let stop = Arc::new(Notify::new());
            let quiet = Arc::new(AtomicBool::new(false));
            let (done_tx, done_rx) = watch::channel(false);
            st.session = Some(ActiveVcamSession {
                generation,
                serial: serial.clone(),
                backend,
                profile: prof_out.clone(),
                request: request.clone(),
                started_at: keep_started_at.unwrap_or_else(now_ms),
                stop: stop.clone(),
                quiet: quiet.clone(),
                done: done_rx,
                display_ctl: display_ctl.clone(),
                live_paused: live_paused.clone(),
                live_screen_off: live_screen_off.clone(),
                live_mirror: live_mirror.clone(),
                consumer_active: consumer_active.clone(),
            });
            self.sync_active(&st);
            (generation, stop, quiet, done_tx)
        };
        crate::refresh_tray(&app);

        let mgr = self.clone();
        let started = Instant::now();
        let started_at_ms = keep_started_at.unwrap_or_else(now_ms);
        let prof_for_sup = prof_out.clone();
        let tray_flags_w = self.tray_flags.clone();
        let display_ctl_sup = display_ctl;

        match bundle {
            StartBundle::PipeWire {
                adb_path,
                fwd_local,
                mut server,
                server_log,
                mut dec,
                sock,
                sock_ctl,
                ..
            } => {
                let pw_w = pw_session.clone().unwrap();
                let pw_sup = pw_session;
                tokio::spawn(async move {
                    let app_t = app.clone();
                    let serial_t = serial.clone();
                    let got_frame = Arc::new(AtomicBool::new(false));
                    let got_frame_w = got_frame.clone();
                    let mut worker = tokio::task::spawn_blocking(move || {
                        let mut sent = 0u64;
                        let mut decoded = 0u64;
                        let mut window_start = Instant::now();
                        let mut mirror_nv12: Vec<u8> = Vec::new();
                        let mut privacy_cache: (u32, u32, Vec<u8>) = (0, 0, Vec::new());
                        let mut prev_consumer = false;

                        let res = decoder::run_stream(sock, &mut dec, |w, h, nv12, color| {
                            got_frame_w.store(true, Ordering::Relaxed);
                            let is_paused = live_paused.load(Ordering::Relaxed);
                            let (frame_nv12, effective_color): (&[u8], decoder::Nv12Color) = if is_paused {
                                if privacy_cache.0 != w || privacy_cache.1 != h {
                                    let p_rgba = make_privacy_frame(w, h);
                                    let mut p_nv12 = Vec::new();
                                    let _ = decoder::rgba_to_nv12_into(w, h, &p_rgba, &mut p_nv12);
                                    privacy_cache = (w, h, p_nv12);
                                }
                                (&privacy_cache.2, decoder::Nv12Color { full_range: false, bt709: true })
                            } else if live_mirror.load(Ordering::Relaxed) {
                                decoder::flip_nv12_horizontal_into(w as usize, h as usize, nv12, &mut mirror_nv12);
                                (&mirror_nv12, color)
                            } else {
                                (nv12, color)
                            };

                            if pw_w.push_nv12(w, h, frame_nv12, effective_color.flags()) {
                                sent += 1;
                            }

                            let consumer_now = pw_w.is_consumer_active();
                            consumer_active.store(consumer_now, Ordering::Relaxed);
                            if consumer_now != prev_consumer {
                                prev_consumer = consumer_now;
                                if consumer_now {
                                    tray_flags_w.fetch_or(TRAY_CONSUMER, Ordering::SeqCst);
                                } else {
                                    tray_flags_w.fetch_and(!TRAY_CONSUMER, Ordering::SeqCst);
                                }
                                crate::refresh_tray(&app_t);
                                let _ = app_t.emit(
                                    "vcam:state",
                                    serde_json::json!({
                                        "serial": serial_t,
                                        "consumerActive": consumer_now,
                                    }),
                                );
                            }

                            decoded += 1;
                            let elapsed = window_start.elapsed();
                            if elapsed >= Duration::from_secs(2) {
                                let secs = elapsed.as_secs_f64();
                                let _ = app_t.emit(
                                    "vcam:stats",
                                    serde_json::json!({
                                        "serial": serial_t,
                                        "fps": (sent as f64 / secs).round() as u64,
                                        "decodedFps": (decoded as f64 / secs).round() as u64,
                                        "dropped": decoded.saturating_sub(sent),
                                        "width": w,
                                        "height": h,
                                        "consumerActive": consumer_now,
                                    }),
                                );
                                decoded = 0;
                                sent = 0;
                                window_start = Instant::now();
                            }
                        });
                        drop(dec);
                        drop(pw_w);
                        res
                    });

                    let (error, worker_done): (Option<String>, bool) = tokio::select! {
                        _ = stop.notified() => (None, false),
                        status = server.wait() => {
                            let detail = process_error(&server_log);
                            let msg = if detail.is_empty() {
                                format!("El servidor scrcpy terminó ({})", status.map(|s| s.to_string()).unwrap_or_default())
                            } else {
                                detail
                            };
                            (Some(msg), false)
                        }
                        res = &mut worker => {
                            let err = match res {
                                Ok(Ok(_)) => Some("El flujo de vídeo terminó".into()),
                                Ok(Err(e)) => Some(e),
                                Err(e) => Some(format!("Error interno de cámara virtual: {e}")),
                            };
                            (err, true)
                        }
                    };

                    let _ = sock_ctl.shutdown(std::net::Shutdown::Both);
                    let _ = server.kill().await;
                    if !worker_done {
                        let _ = tokio::time::timeout(Duration::from_secs(2), &mut worker).await;
                    }
                    let _ = run_adb(&adb_path, &["-s", &serial, "forward", "--remove", &fwd_local]).await;

                    let will_fallback_fps = !quiet.load(Ordering::SeqCst)
                        && error.is_some()
                        && !got_frame.load(Ordering::Relaxed)
                        && prof_for_sup.fps > 30
                        && started.elapsed() < Duration::from_secs(4)
                        && error.as_deref().is_some_and(profile::should_retry_lower_fps);

                    let will_reconnect = !will_fallback_fps
                        && !quiet.load(Ordering::SeqCst)
                        && error.is_some()
                        && started.elapsed() >= Duration::from_secs(2)
                        && got_frame.load(Ordering::Relaxed);
                    let mut reconnect_cancel: Option<Arc<AtomicBool>> = None;
                    {
                        let mut st = mgr.state.lock().await;
                        if st.session.as_ref().is_some_and(|s| s.generation == generation) {
                            st.session = None;
                        }
                        if let Some(ref e) = error {
                            st.last_error = Some(e.clone());
                        }
                        if will_reconnect {
                            let c = Arc::new(AtomicBool::new(false));
                            st.reconnecting = Some(c.clone());
                            reconnect_cancel = Some(c);
                        }
                        mgr.sync_active(&st);
                    }
                    let _ = done_tx.send(true);

                    if will_fallback_fps {
                        profile::mark_fps_unsupported(&serial, &prof_for_sup);
                        let _ = app.emit(
                            "device:alert",
                            serde_json::json!({
                                "serial": serial,
                                "message": format!(
                                    "Este teléfono rechazó {} fps a {}×{}; cambiando automáticamente a 30 fps…",
                                    prof_for_sup.fps, prof_for_sup.width, prof_for_sup.height
                                )
                            }),
                        );
                        schedule_fps_fallback(mgr, serial, request, app, started_at_ms, pw_sup, display_ctl_sup);
                    } else if !quiet.load(Ordering::SeqCst) {
                        if let Some(ctl) = display_ctl_sup {
                            ctl.shutdown().await;
                        }
                        if let (Some(err), Some(cancel)) = (error.clone(), reconnect_cancel) {
                            schedule_reconnect(mgr, serial, request, app, err, cancel, pw_sup);
                        } else {
                            drop(pw_sup);
                            crate::refresh_tray(&app);
                            let _ = app.emit(
                                "vcam:stopped",
                                serde_json::json!({ "serial": serial, "error": error }),
                            );
                        }
                    } else {
                        drop(pw_sup);
                    }
                });
            }
            StartBundle::V4l2 { mut child, log, .. } => {
                let show_window = request.show_window;
                tokio::spawn(async move {
                    let error: Option<String> = tokio::select! {
                        _ = stop.notified() => None,
                        status = child.wait() => {
                            if show_window && status.as_ref().is_ok_and(|s| s.success()) {
                                None
                            } else {
                                let detail = process_error(&log);
                                Some(if detail.is_empty() {
                                    format!("La cámara virtual terminó ({})", status.map(|s| s.to_string()).unwrap_or_default())
                                } else {
                                    detail
                                })
                            }
                        }
                    };

                    let _ = child.kill().await;

                    let will_fallback_fps = !quiet.load(Ordering::SeqCst)
                        && error.is_some()
                        && prof_for_sup.fps > 30
                        && started.elapsed() < Duration::from_secs(4)
                        && error.as_deref().is_some_and(profile::should_retry_lower_fps);

                    let will_reconnect = !will_fallback_fps
                        && !quiet.load(Ordering::SeqCst)
                        && error.is_some()
                        && started.elapsed() >= Duration::from_secs(4);
                    let mut reconnect_cancel: Option<Arc<AtomicBool>> = None;
                    {
                        let mut st = mgr.state.lock().await;
                        if st.session.as_ref().is_some_and(|s| s.generation == generation) {
                            st.session = None;
                        }
                        if let Some(ref e) = error {
                            st.last_error = Some(e.clone());
                        }
                        if will_reconnect {
                            let c = Arc::new(AtomicBool::new(false));
                            st.reconnecting = Some(c.clone());
                            reconnect_cancel = Some(c);
                        }
                        mgr.sync_active(&st);
                    }
                    let _ = done_tx.send(true);

                    if will_fallback_fps {
                        profile::mark_fps_unsupported(&serial, &prof_for_sup);
                        let _ = app.emit(
                            "device:alert",
                            serde_json::json!({
                                "serial": serial,
                                "message": format!(
                                    "Este teléfono rechazó {} fps a {}×{}; cambiando automáticamente a 30 fps…",
                                    prof_for_sup.fps, prof_for_sup.width, prof_for_sup.height
                                )
                            }),
                        );
                        schedule_fps_fallback(mgr, serial, request, app, started_at_ms, None, display_ctl_sup);
                    } else if !quiet.load(Ordering::SeqCst) {
                        if let Some(ctl) = display_ctl_sup {
                            ctl.shutdown().await;
                        }
                        if let (Some(err), Some(cancel)) = (error.clone(), reconnect_cancel) {
                            schedule_reconnect(mgr, serial, request, app, err, cancel, None);
                        } else {
                            crate::refresh_tray(&app);
                            let _ = app.emit(
                                "vcam:stopped",
                                serde_json::json!({ "serial": serial, "error": error }),
                            );
                        }
                    }
                });
            }
        }

        Ok(prof_out)
    }

    pub async fn session_request(&self, serial: &str) -> Option<ProfileRequest> {
        let st = self.state.lock().await;
        st.session.as_ref().filter(|s| s.serial == serial).map(|s| s.request.clone())
    }

    pub async fn restart(&self, serial: &str, throttle: u8, app: AppHandle) -> Result<ResolvedProfile, String> {
        self.restart_inner(serial, None, throttle, app).await
    }

    pub async fn restart_with(
        &self,
        serial: &str,
        request: ProfileRequest,
        throttle: u8,
        app: AppHandle,
    ) -> Result<ResolvedProfile, String> {
        self.restart_inner(serial, Some(request), throttle, app).await
    }

    pub async fn session_profile(&self, serial: &str) -> Option<ResolvedProfile> {
        let st = self.state.lock().await;
        st.session.as_ref().filter(|s| s.serial == serial).map(|s| s.profile.clone())
    }

    pub async fn active_serial(&self) -> Option<String> {
        self.state.lock().await.session.as_ref().map(|s| s.serial.clone())
    }

    async fn restart_inner(
        &self,
        serial: &str,
        new_request: Option<ProfileRequest>,
        throttle: u8,
        app: AppHandle,
    ) -> Result<ResolvedProfile, String> {
        let (mut request, mut done, started_at, display_ctl) = {
            let mut st = self.state.lock().await;
            let Some(sess) = st.session.take_if(|s| s.serial == serial) else {
                return Err("No hay cámara virtual activa en ese teléfono".into());
            };
            sess.quiet.store(true, Ordering::SeqCst);
            sess.stop.notify_one();
            let keep_window = sess.request.show_window;
            let keep_topmost = sess.request.always_on_top;
            let keep_screen_off = sess.live_screen_off.load(Ordering::Relaxed);
            let mut req = new_request.unwrap_or(sess.request);
            req.show_window = keep_window;
            if req.always_on_top.is_none() {
                req.always_on_top = keep_topmost;
            }
            if req.screen_off.is_none() {
                req.screen_off = Some(keep_screen_off);
            }
            (req, sess.done, sess.started_at, sess.display_ctl)
        };
        let _ = tokio::time::timeout(Duration::from_secs(6), done.wait_for(|d| *d)).await;
        request.throttle = Some(throttle);
        match self
            .start_inner(
                serial.to_string(),
                request,
                app.clone(),
                Some(started_at),
                None,
                display_ctl.clone(),
            )
            .await
        {
            Ok(p) => Ok(p),
            Err(e) => {
                if let Some(ctl) = display_ctl {
                    ctl.shutdown().await;
                }
                let _ = app.emit("vcam:stopped", serde_json::json!({ "serial": serial, "error": e }));
                Err(e)
            }
        }
    }

    pub async fn stop(&self) -> Result<(), String> {
        let mut st = self.state.lock().await;
        if let Some(cancel) = st.starting.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        if let Some(cancel) = st.reconnecting.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        if let Some(sess) = st.session.take() {
            if let Some(ref ctl) = sess.display_ctl {
                ctl.close_sync();
            }
            sess.stop.notify_one();
        }
        self.sync_active(&st);
        Ok(())
    }

    pub async fn stop_and_wait(&self, max_wait: Duration) {
        let (done, ctl) = {
            let mut st = self.state.lock().await;
            if let Some(cancel) = st.starting.take() {
                cancel.store(true, Ordering::SeqCst);
            }
            if let Some(cancel) = st.reconnecting.take() {
                cancel.store(true, Ordering::SeqCst);
            }
            let (done, ctl) = match st.session.take() {
                Some(sess) => {
                    sess.quiet.store(true, Ordering::SeqCst);
                    if let Some(ref c) = sess.display_ctl {
                        c.close_sync();
                    }
                    sess.stop.notify_one();
                    (Some(sess.done), sess.display_ctl)
                }
                None => (None, None),
            };
            self.sync_active(&st);
            (done, ctl)
        };
        if let Some(c) = ctl {
            c.shutdown().await;
        }
        if let Some(mut rx) = done {
            let _ = tokio::time::timeout(max_wait, rx.wait_for(|d| *d)).await;
        }
    }

    /// Carga el módulo del kernel `v4l2loopback` usando `pkexec` (respaldo opcional para apps V4L2 legacy).
    pub fn trigger_driver_install() -> Result<(), String> {
        let has_module = ["modinfo", "/usr/sbin/modinfo", "/sbin/modinfo"]
            .iter()
            .any(|bin| {
                let mut c = std::process::Command::new(bin);
                sanitize_host_std_cmd(&mut c);
                c.arg("v4l2loopback")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
            });
        if !has_module {
            return Err(
                "El módulo v4l2loopback no está instalado. (Con PipeWire no hace falta.) Si necesitas respaldo V4L2, instálalo con: \
                 sudo apt install v4l2loopback-dkms (Debian/Ubuntu), \
                 sudo dnf install v4l2loopback (Fedora) o \
                 sudo pacman -S v4l2loopback-dkms (Arch)."
                    .into(),
            );
        }

        let mut pk = std::process::Command::new("pkexec");
        sanitize_host_std_cmd(&mut pk);
        pk.args([
            "modprobe",
            "v4l2loopback",
            "exclusive_caps=1",
            "card_label=scrcpy Virtual Camera",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| {
            "No se pudo lanzar pkexec. Ejecuta en una terminal: \
             sudo modprobe v4l2loopback exclusive_caps=1 card_label=\"scrcpy Virtual Camera\""
                .to_string()
        })?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooses_pipewire_first_and_falls_back_to_v4l2() {
        // Sin ventana: prioridad 1 PipeWire (cero sudo, Secure Boot OK).
        assert_eq!(choose_linux_backend(true, true, false, false), Some(LinuxVcamBackend::PipeWire));
        assert_eq!(choose_linux_backend(true, true, true, false), Some(LinuxVcamBackend::PipeWire));
        // Sin PipeWire o sin FFmpeg: respaldo automático a v4l2loopback.
        assert_eq!(choose_linux_backend(false, true, true, false), Some(LinuxVcamBackend::V4l2Loopback));
        assert_eq!(choose_linux_backend(true, false, true, false), Some(LinuxVcamBackend::V4l2Loopback));
        // Con ventana solicitada y v4l2loopback disponible: usa v4l2loopback (ventana SDL + /dev/videoN).
        assert_eq!(choose_linux_backend(true, true, true, true), Some(LinuxVcamBackend::V4l2Loopback));
        // Con ventana solicitada pero solo PipeWire: sigue funcionando vía PipeWire.
        assert_eq!(choose_linux_backend(true, true, false, true), Some(LinuxVcamBackend::PipeWire));
        // Sin ningún backend: None.
        assert_eq!(choose_linux_backend(false, false, false, false), None);
    }

    #[test]
    fn builds_pipewire_server_cmd_for_scrcpy_2x_and_3x() {
        let prof = ResolvedProfile {
            camera_id: Some("1".into()),
            facing: "front".into(),
            width: 1920,
            height: 1080,
            fps: 30,
            high_speed: false,
            codec: "h264".into(),
            encoder: Some("c2.android.avc.encoder".into()),
            bitrate_mbps: 12,
            zoom: 1.5,
            torch: false,
            orientation: 270,
            vertical: true,
            mirror: true,
            notes: vec![],
            verified: true,
            throttle: 0,
        };
        let cmd3 = build_pw_server_cmd("3.3.1", "0123abcd", &prof, (3, 3), false, true);
        assert!(cmd3.contains("send_stream_meta=false"));
        assert!(cmd3.contains("camera_zoom=1.5"));
        assert!(cmd3.contains("capture_orientation=270"));
        assert!(cmd3.contains("stay_awake=true screen_off_timeout=3600000"));
        assert!(!cmd3.contains("flip"));

        let cmd2 = build_pw_server_cmd("2.4", "0123abcd", &prof, (2, 4), false, false);
        assert!(cmd2.contains("send_codec_meta=false"));
        assert!(!cmd2.contains("camera_zoom="));
        assert!(!cmd2.contains("capture_orientation="));
        assert!(!cmd2.contains("stay_awake="));
    }
}
