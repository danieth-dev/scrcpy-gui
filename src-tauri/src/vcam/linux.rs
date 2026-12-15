//! Cámara virtual nativa en Linux mediante `v4l2loopback` y `scrcpy --v4l2-sink`.
//!
//! Pipeline:
//!   Android camera -> `scrcpy --video-source=camera --no-window --v4l2-sink=/dev/videoN`
//!     -> dispositivo V4L2 virtual (`v4l2loopback`) visible en OBS, Zoom, Meet, Discord…

use std::fs::OpenOptions;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::sync::{watch, Mutex, Notify};

use crate::health::HealthMonitor;
use crate::profile::{self, wait_for_device, ProfileRequest, ResolvedProfile, Target};
use crate::tools::{find_adb, find_scrcpy, sanitize_host_cmd, sanitize_host_std_cmd};

use super::{build_v4l2_scrcpy_args, pick_preferred_loopback, VcamStatus, VcamTraySnapshot};

const LOG_CAP: usize = 16 * 1024;
type SharedLog = Arc<std::sync::Mutex<String>>;

struct ActiveVcamSession {
    generation: u64,
    serial: String,
    profile: ResolvedProfile,
    request: ProfileRequest,
    started_at: u64,
    stop: Arc<Notify>,
    quiet: Arc<AtomicBool>,
    done: watch::Receiver<bool>,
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

/// Busca dispositivos virtuales `v4l2loopback` en `/sys/devices/virtual/video4linux/`.
/// Devuelve `(ruta_dev, etiqueta)` del dispositivo preferido (prioriza "scrcpy").
fn find_v4l2_loopback_device() -> Option<(String, String)> {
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

fn should_retry_vcam_compatible(err: &str) -> bool {
    let low = err.to_ascii_lowercase();
    if low.contains("camera disconnected")
        || low.contains("device not found")
        || low.contains("unauthorized")
        || low.contains("inicio cancelado")
        || low.contains("v4l2")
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
) {
    tokio::spawn(reconnect_loop(mgr, serial, request, app, initial_err, cancel));
}

async fn reconnect_loop(
    mgr: VcamManager,
    serial: String,
    request: ProfileRequest,
    app: AppHandle,
    initial_err: String,
    cancel: Arc<AtomicBool>,
) {
    const MAX_ATTEMPTS: u32 = 15;
    let Some(adb) = find_adb() else {
        let _ = app.emit("vcam:stopped", serde_json::json!({ "serial": serial, "error": initial_err }));
        return;
    };

    let cancelled = |app: &AppHandle| {
        let _ = app.emit("vcam:stopped", serde_json::json!({ "serial": serial, "error": serde_json::Value::Null }));
    };

    let mut last = initial_err;
    for attempt in 1..=MAX_ATTEMPTS {
        if cancel.load(Ordering::SeqCst) {
            cancelled(&app);
            return;
        }
        let _ = app.emit(
            "device:reconnecting",
            serde_json::json!({ "serial": serial, "kind": "vcam", "attempt": attempt, "of": MAX_ATTEMPTS }),
        );
        if wait_for_device(&adb, &serial, Duration::from_secs(6)).await {
            if cancel.load(Ordering::SeqCst) {
                cancelled(&app);
                return;
            }
            tokio::time::sleep(Duration::from_millis(800)).await;
            if cancel.load(Ordering::SeqCst) {
                cancelled(&app);
                return;
            }
            let level = app.state::<HealthMonitor>().level(&serial);
            let mut req = request.clone();
            req.throttle = if level > 0 { Some(level) } else { None };
            match mgr.start_inner(serial.clone(), req, app.clone(), None).await {
                Ok(p) => {
                    let mut st = mgr.state.lock().await;
                    if st.reconnecting.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel)) {
                        st.reconnecting = None;
                    }
                    mgr.sync_active(&st);
                    drop(st);
                    let _ = app.emit("vcam:reconnected", serde_json::json!({ "serial": serial, "profile": p }));
                    let _ = app.emit("device:reconnected", serde_json::json!({ "serial": serial, "kind": "vcam" }));
                    app.state::<HealthMonitor>().ensure(serial.clone(), level, app.clone()).await;
                    return;
                }
                Err(e) => last = e,
            }
        } else {
            last = "El teléfono no volvió a conectarse".into();
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        if cancel.load(Ordering::SeqCst) {
            cancelled(&app);
            return;
        }
    }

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

fn schedule_fps_fallback(
    mgr: VcamManager,
    serial: String,
    request: ProfileRequest,
    app: AppHandle,
    started_at_ms: u64,
) {
    tokio::spawn(async move {
        match Box::pin(mgr.start_inner(serial.clone(), request, app.clone(), Some(started_at_ms))).await {
            Ok(p) => {
                let _ = app.emit("vcam:reconnected", serde_json::json!({ "serial": serial, "profile": p }));
            }
            Err(e) => {
                let _ = app.emit("vcam:stopped", serde_json::json!({ "serial": serial, "error": e }));
            }
        }
    });
}

struct StartBundle {
    prof: ResolvedProfile,
    child: Child,
    log: SharedLog,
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
            Some(ref s) => TRAY_RUNNING | if s.request.show_window { TRAY_WINDOW } else { 0 },
            None => 0,
        };
        self.tray_flags.store(flags, Ordering::SeqCst);
    }

    pub fn tray_snapshot(&self) -> VcamTraySnapshot {
        let f = self.tray_flags.load(Ordering::Relaxed);
        VcamTraySnapshot {
            running: f & TRAY_RUNNING != 0,
            show_window: f & TRAY_WINDOW != 0,
            paused: false,
            consumer_active: false,
            supports_live_controls: false,
            mf_active: false,
        }
    }

    pub async fn set_paused(&self, _paused: bool, _app: &AppHandle) -> Result<bool, String> {
        Err("La pausa instantánea sin corte está disponible en Windows; en Linux usa Detener.".into())
    }

    pub async fn toggle_paused(&self, app: &AppHandle) -> Result<bool, String> {
        self.set_paused(true, app).await
    }

    pub async fn set_mirror(&self, mirror: bool, app: &AppHandle) -> Result<bool, String> {
        let info = {
            let st = self.state.lock().await;
            st.session.as_ref().map(|s| (s.serial.clone(), s.request.clone(), s.profile.throttle))
        };
        let Some((serial, mut req, throttle)) = info else {
            return Err("No hay cámara virtual activa".into());
        };
        req.mirror = Some(mirror);
        self.restart_inner(&serial, Some(req), throttle, app.clone()).await?;
        let _ = app.emit("vcam:state", serde_json::json!({ "serial": serial, "mirror": mirror }));
        Ok(mirror)
    }

    pub async fn set_always_on_top(&self, on_top: bool, app: &AppHandle) -> Result<bool, String> {
        let info = {
            let st = self.state.lock().await;
            st.session.as_ref().map(|s| (s.serial.clone(), s.request.clone(), s.profile.throttle))
        };
        let Some((serial, mut req, throttle)) = info else {
            return Err("No hay cámara virtual activa".into());
        };
        req.always_on_top = Some(on_top);
        if req.show_window {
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
            st.session.as_ref().map(|s| (s.serial.clone(), s.request.clone(), s.profile.throttle))
        };
        let Some((serial, mut req, throttle)) = info else {
            return Err("No hay cámara virtual activa".into());
        };
        if req.show_window == visible {
            return Ok(visible);
        }
        req.show_window = visible;
        // En Linux relanzamos scrcpy --v4l2-sink con o sin --no-window conservando started_at.
        let (mut done, started_at) = {
            let mut st = self.state.lock().await;
            let Some(sess) = st.session.take_if(|s| s.serial == serial) else {
                return Err("No hay cámara virtual activa".into());
            };
            sess.quiet.store(true, Ordering::SeqCst);
            sess.stop.notify_one();
            (sess.done, sess.started_at)
        };
        let _ = tokio::time::timeout(Duration::from_secs(6), done.wait_for(|d| *d)).await;
        req.throttle = Some(throttle);
        self.start_inner(serial.clone(), req, app.clone(), Some(started_at)).await?;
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
        find_v4l2_loopback_device().is_some()
    }

    pub async fn get_status(&self) -> VcamStatus {
        let dev = tokio::task::spawn_blocking(find_v4l2_loopback_device)
            .await
            .ok()
            .flatten();
        let driver_installed = dev.is_some();
        let device_name = dev.map(|(path, label)| format!("{label} ({path})"));
        let st = self.state.lock().await;
        match st.session {
            Some(ref sess) => {
                let (w, h) = sess.profile.output_size();
                VcamStatus {
                    running: true,
                    show_window: sess.request.show_window,
                    paused: false,
                    always_on_top: sess.request.always_on_top.unwrap_or(false),
                    consumer_active: false,
                    supports_live_controls: false,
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
                always_on_top: false,
                consumer_active: false,
                supports_live_controls: false,
                is_driver_installed: driver_installed,
                is_driver32_installed: true,
                device_name,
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
        let scrcpy_path = find_scrcpy()
            .ok_or_else(|| ("scrcpy no encontrado en el sistema (instálalo o añádelo al PATH)".to_string(), None))?;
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
        let (v4l2_dev, _label) = tokio::task::spawn_blocking(find_v4l2_loopback_device)
            .await
            .ok()
            .flatten()
            .ok_or_else(|| (
                "No se encontró ningún dispositivo v4l2loopback (/dev/video*). Actívalo desde Ajustes › Cámara virtual.".to_string(),
                None,
            ))?;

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
            &v4l2_dev,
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

        // Esperar confirmación de arranque o salida temprana (máx. 3.5 s).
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

        Ok(StartBundle { prof, child, log })
    }

    pub async fn start(
        &self,
        serial: String,
        request: ProfileRequest,
        app: AppHandle,
    ) -> Result<ResolvedProfile, String> {
        self.start_inner(serial, request, app, None).await
    }

    async fn start_inner(
        &self,
        serial: String,
        request: ProfileRequest,
        app: AppHandle,
        keep_started_at: Option<u64>,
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

        let (generation, stop, quiet, done_tx) = {
            let mut st = self.state.lock().await;
            let is_mine = st.starting.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel));
            if is_mine {
                st.starting = None;
            }
            if !is_mine || cancel.load(Ordering::SeqCst) {
                self.sync_active(&st);
                drop(st);
                let mut child = bundle.child;
                let _ = child.kill().await;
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
                profile: bundle.prof.clone(),
                request: request.clone(),
                started_at: keep_started_at.unwrap_or_else(now_ms),
                stop: stop.clone(),
                quiet: quiet.clone(),
                done: done_rx,
            });
            self.sync_active(&st);
            (generation, stop, quiet, done_tx)
        };
        crate::refresh_tray(&app);

        let prof = bundle.prof;
        let mut child = bundle.child;
        let log = bundle.log;

        let mgr = self.clone();
        let started = Instant::now();
        let started_at_ms = keep_started_at.unwrap_or_else(now_ms);
        let prof_for_sup = prof.clone();
        let show_window = request.show_window;
        tokio::spawn(async move {
            let error: Option<String> = tokio::select! {
                _ = stop.notified() => None,
                status = child.wait() => {
                    if show_window && status.as_ref().is_ok_and(|s| s.success()) {
                        // El usuario cerró manualmente la ventana `scrcpy Cámara`.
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
                schedule_fps_fallback(mgr, serial, request, app, started_at_ms);
            } else if !quiet.load(Ordering::SeqCst) {
                if let (Some(err), Some(cancel)) = (error.clone(), reconnect_cancel) {
                    schedule_reconnect(mgr, serial, request, app, err, cancel);
                } else {
                    crate::refresh_tray(&app);
                    let _ = app.emit(
                        "vcam:stopped",
                        serde_json::json!({ "serial": serial, "error": error }),
                    );
                }
            }
        });

        Ok(prof)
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
        let (mut request, mut done, started_at) = {
            let mut st = self.state.lock().await;
            let Some(sess) = st.session.take_if(|s| s.serial == serial) else {
                return Err("No hay cámara virtual activa en ese teléfono".into());
            };
            sess.quiet.store(true, Ordering::SeqCst);
            sess.stop.notify_one();
            let keep_window = sess.request.show_window;
            let keep_topmost = sess.request.always_on_top;
            let mut req = new_request.unwrap_or(sess.request);
            req.show_window = keep_window;
            if req.always_on_top.is_none() {
                req.always_on_top = keep_topmost;
            }
            (req, sess.done, sess.started_at)
        };
        let _ = tokio::time::timeout(Duration::from_secs(6), done.wait_for(|d| *d)).await;
        request.throttle = Some(throttle);
        match self.start_inner(serial.to_string(), request, app.clone(), Some(started_at)).await {
            Ok(p) => Ok(p),
            Err(e) => {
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
            sess.stop.notify_one();
        }
        self.sync_active(&st);
        Ok(())
    }

    pub async fn stop_and_wait(&self, max_wait: Duration) {
        let done = {
            let mut st = self.state.lock().await;
            if let Some(cancel) = st.starting.take() {
                cancel.store(true, Ordering::SeqCst);
            }
            if let Some(cancel) = st.reconnecting.take() {
                cancel.store(true, Ordering::SeqCst);
            }
            let done = st.session.take().map(|sess| {
                sess.quiet.store(true, Ordering::SeqCst);
                sess.stop.notify_one();
                sess.done
            });
            self.sync_active(&st);
            done
        };
        if let Some(mut rx) = done {
            let _ = tokio::time::timeout(max_wait, rx.wait_for(|d| *d)).await;
        }
    }

    /// Carga el módulo del kernel `v4l2loopback` usando `pkexec` (diálogo gráfico de permisos).
    pub fn trigger_driver_install() -> Result<(), String> {
        // Comprobar primero si el módulo del kernel existe en el sistema
        // (en Debian `modinfo` puede vivir en /usr/sbin o /sbin fuera del PATH normal).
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
                "El módulo v4l2loopback no está instalado. Instálalo con: \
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
