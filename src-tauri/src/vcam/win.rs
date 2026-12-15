//! Cámara virtual DirectShow (Unity Capture).
//!
//! Pipeline:
//!   scrcpy-server (Android, raw_stream) --adb forward--> TCP 127.0.0.1:<port>
//!     --> decodificador en proceso (DLL de FFmpeg de scrcpy, H.264/H.265 -> RGBA)
//!     --> memoria compartida "UnityCapture_*"
//!     --> filtro DirectShow "Unity Video Capture" (OBS, Zoom, Teams, Discord…)
//!
//! No se usa el cliente `scrcpy.exe` para transportar el vídeo: su `--record`
//! sólo escribe a ficheros (antepone `file:`) y además imprime logs por stdout,
//! así que no puede alimentar un pipe. Hablamos directamente con el servidor.

use std::ffi::c_void;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};

use crate::health::HealthMonitor;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};
use tokio::sync::{watch, Mutex, Notify};

use crate::profile::{
    self, no_window, run_adb, scrcpy_version, ProfileRequest, ResolvedProfile, Target, CREATE_NO_WINDOW,
    DEVICE_SERVER_PATH,
};
use crate::decoder;
use super::display_power::{self, DisplayPowerController};
use super::preview_win::{PreviewAction, PreviewMenuState, PreviewWindow};
use super::win_mf::{self, MfVirtualCamSession};
use super::{make_privacy_frame, VcamStatus, VcamTraySnapshot};

const LOG_CAP: usize = 16 * 1024;

// ── FFI Win32 mínimo para la memoria compartida de Unity Capture ─────────

#[allow(clippy::upper_case_acronyms)]
type HANDLE = *mut c_void;
#[allow(clippy::upper_case_acronyms)]
type BOOL = i32;
#[allow(clippy::upper_case_acronyms)]
type DWORD = u32;

const PAGE_READWRITE: DWORD = 0x04;
const FILE_MAP_WRITE: DWORD = 0x0002;
const WAIT_OBJECT_0: DWORD = 0;
const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;
const SYNCHRONIZE: DWORD = 0x0010_0000;
const EVENT_MODIFY_STATE: DWORD = 0x0002;

unsafe extern "system" {
    fn CreateFileMappingA(
        hFile: HANDLE,
        lpFileMappingAttributes: *mut c_void,
        flProtect: DWORD,
        dwMaximumSizeHigh: DWORD,
        dwMaximumSizeLow: DWORD,
        lpName: *const u8,
    ) -> HANDLE;
    fn OpenFileMappingA(dwDesiredAccess: DWORD, bInheritHandle: BOOL, lpName: *const u8) -> HANDLE;
    fn MapViewOfFile(
        hFileMappingObject: HANDLE,
        dwDesiredAccess: DWORD,
        dwFileOffsetHigh: DWORD,
        dwFileOffsetLow: DWORD,
        dwNumberOfBytesToMap: usize,
    ) -> *mut c_void;
    fn UnmapViewOfFile(lpBaseAddress: *const c_void) -> BOOL;
    fn CreateMutexA(lpMutexAttributes: *mut c_void, bInitialOwner: BOOL, lpName: *const u8) -> HANDLE;
    fn OpenMutexA(dwDesiredAccess: DWORD, bInheritHandle: BOOL, lpName: *const u8) -> HANDLE;
    fn ReleaseMutex(hMutex: HANDLE) -> BOOL;
    fn CreateEventA(
        lpEventAttributes: *mut c_void,
        bManualReset: BOOL,
        bInitialState: BOOL,
        lpName: *const u8,
    ) -> HANDLE;
    fn OpenEventA(dwDesiredAccess: DWORD, bInheritHandle: BOOL, lpName: *const u8) -> HANDLE;
    fn SetEvent(hEvent: HANDLE) -> BOOL;
    fn WaitForSingleObject(hHandle: HANDLE, dwMilliseconds: DWORD) -> DWORD;
    fn CloseHandle(hObject: HANDLE) -> BOOL;
}

/// Debe coincidir con `SharedMemHeader` de UnityCapture/Source/shared.inl.
#[repr(C)]
struct SharedMemHeader {
    max_size: u32,
    width: i32,
    height: i32,
    /// En PÍXELES (el plugin de Unity pasa `RowPitch / 4` para RGBA8).
    stride: i32,
    format: i32,
    resizemode: i32,
    mirrormode: i32,
    timeout: i32,
}

pub struct UnityCaptureSender {
    h_mutex: HANDLE,
    h_want_event: HANDLE,
    h_sent_event: HANDLE,
    h_shared_file: HANDLE,
    p_header: *mut SharedMemHeader,
    p_data: *mut u8,
    max_payload_size: usize,
    last_consumer_want: Option<Instant>,
}

// Los punteros sólo se usan desde la tarea que posee el sender.
unsafe impl Send for UnityCaptureSender {}

impl UnityCaptureSender {
    pub fn new() -> Result<Self, String> {
        // MAX_SHARED_IMAGE_SIZE de Unity Capture: 4K RGBA de 16 bits por canal.
        let max_img_size: usize = 3840 * 2160 * 4 * 2;
        let total_size = std::mem::size_of::<SharedMemHeader>() + max_img_size;

        // Capture número 0 → nombres sin sufijo (compatibilidad con el filtro).
        let name_mutx = b"UnityCapture_Mutx\0";
        let name_want = b"UnityCapture_Want\0";
        let name_sent = b"UnityCapture_Sent\0";
        let name_data = b"UnityCapture_Data\0";

        unsafe {
            let mut h_mutex = CreateMutexA(std::ptr::null_mut(), 0, name_mutx.as_ptr());
            if h_mutex.is_null() {
                h_mutex = OpenMutexA(SYNCHRONIZE, 0, name_mutx.as_ptr());
            }
            if h_mutex.is_null() {
                return Err("No se pudo crear/abrir el Mutex UnityCapture_Mutx".into());
            }

            let mut h_want = CreateEventA(std::ptr::null_mut(), 0, 0, name_want.as_ptr());
            if h_want.is_null() {
                h_want = OpenEventA(SYNCHRONIZE | EVENT_MODIFY_STATE, 0, name_want.as_ptr());
            }

            let mut h_sent = CreateEventA(std::ptr::null_mut(), 0, 0, name_sent.as_ptr());
            if h_sent.is_null() {
                h_sent = OpenEventA(SYNCHRONIZE | EVENT_MODIFY_STATE, 0, name_sent.as_ptr());
            }

            let mut h_shared_file = CreateFileMappingA(
                INVALID_HANDLE_VALUE,
                std::ptr::null_mut(),
                PAGE_READWRITE,
                0,
                total_size as DWORD,
                name_data.as_ptr(),
            );
            if h_shared_file.is_null() {
                h_shared_file = OpenFileMappingA(FILE_MAP_WRITE, 0, name_data.as_ptr());
            }
            let close_events = || {
                if !h_want.is_null() {
                    CloseHandle(h_want);
                }
                if !h_sent.is_null() {
                    CloseHandle(h_sent);
                }
            };
            if h_shared_file.is_null() {
                CloseHandle(h_mutex);
                close_events();
                return Err("No se pudo crear/abrir la memoria compartida UnityCapture_Data".into());
            }

            let p_view = MapViewOfFile(h_shared_file, FILE_MAP_WRITE, 0, 0, 0);
            if p_view.is_null() {
                CloseHandle(h_mutex);
                close_events();
                CloseHandle(h_shared_file);
                return Err("No se pudo mapear la memoria compartida".into());
            }

            let p_header = p_view as *mut SharedMemHeader;
            (*p_header).max_size = max_img_size as u32;
            let p_data = (p_view as *mut u8).add(std::mem::size_of::<SharedMemHeader>());

            Ok(Self {
                h_mutex,
                h_want_event: h_want,
                h_sent_event: h_sent,
                h_shared_file,
                p_header,
                p_data,
                max_payload_size: max_img_size,
                last_consumer_want: None,
            })
        }
    }

    /// Comprueba (0 ns) si alguna app DirectShow señaló `UnityCapture_Want`, sin necesitar RGBA todavía.
    pub fn poll_want_event(&mut self) -> bool {
        unsafe {
            if !self.h_want_event.is_null() && WaitForSingleObject(self.h_want_event, 0) == WAIT_OBJECT_0 {
                self.last_consumer_want = Some(Instant::now());
                return true;
            }
        }
        false
    }

    /// Envía un frame RGBA8 compacto (stride = width). Devuelve false si se descartó.
    pub fn send_frame(&mut self, width: i32, height: i32, frame_bytes: &[u8]) -> bool {
        if frame_bytes.len() > self.max_payload_size {
            return false;
        }

        unsafe {
            if !self.h_want_event.is_null() && WaitForSingleObject(self.h_want_event, 0) == WAIT_OBJECT_0 {
                self.last_consumer_want = Some(Instant::now());
            }
            if WaitForSingleObject(self.h_mutex, 30) != WAIT_OBJECT_0 {
                return false;
            }

            (*self.p_header).width = width;
            (*self.p_header).height = height;
            (*self.p_header).stride = width; // píxeles, no bytes
            (*self.p_header).format = 0; // FORMAT_UINT8 (RGBA 8 bits)
            (*self.p_header).resizemode = 1; // RESIZEMODE_LINEAR
            (*self.p_header).mirrormode = 0; // MIRRORMODE_DISABLED
            (*self.p_header).timeout = 1000;

            std::ptr::copy_nonoverlapping(frame_bytes.as_ptr(), self.p_data, frame_bytes.len());

            ReleaseMutex(self.h_mutex);

            if !self.h_sent_event.is_null() {
                SetEvent(self.h_sent_event);
            }
        }

        true
    }

    /// true si alguna app externa (OBS, Discord, Zoom, Chrome…) pidió un frame recientemente.
    pub fn is_consumer_active(&self) -> bool {
        self.last_consumer_want.is_some_and(|t| t.elapsed() < Duration::from_secs(3))
    }
}

/// Invierte horizontalmente un frame RGBA8 compacto (fila por fila) sin realocar.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn flip_rgba_horizontal_into(width: usize, height: usize, src: &[u8], dst: &mut Vec<u8>) {
    let row_bytes = width * 4;
    if row_bytes == 0 || src.len() < row_bytes * height {
        dst.clear();
        dst.extend_from_slice(src);
        return;
    }
    if dst.len() != src.len() {
        dst.resize(src.len(), 0);
    }
    for y in 0..height {
        let off = y * row_bytes;
        let (src_px, _) = src[off..off + row_bytes].as_chunks::<4>();
        let (dst_px, _) = dst[off..off + row_bytes].as_chunks_mut::<4>();
        for (d, s) in dst_px.iter_mut().zip(src_px.iter().rev()) {
            *d = *s;
        }
    }
}

impl Drop for UnityCaptureSender {
    fn drop(&mut self) {
        unsafe {
            if !self.p_header.is_null() {
                UnmapViewOfFile(self.p_header as *const c_void);
            }
            for h in [self.h_shared_file, self.h_sent_event, self.h_want_event, self.h_mutex] {
                if !h.is_null() {
                    CloseHandle(h);
                }
            }
        }
    }
}

// ── Estado interno ────────────────────────────────────────────────────────

type PreviewSlot = Arc<std::sync::Mutex<Option<Arc<PreviewWindow>>>>;
type PreviewCloseCb = Arc<dyn Fn() + Send + Sync>;
type PreviewActionCb = Arc<dyn Fn(PreviewAction) + Send + Sync>;

const TRAY_RUNNING: u8 = 1 << 0;
const TRAY_WINDOW: u8 = 1 << 1;
const TRAY_PAUSED: u8 = 1 << 2;
const TRAY_CONSUMER: u8 = 1 << 3;
const TRAY_MF: u8 = 1 << 4;
const TRAY_SCREEN_OFF: u8 = 1 << 5;

struct ActiveVcamSession {
    generation: u64,
    serial: String,
    profile: ResolvedProfile,
    /// Petición original (para relanzar con otro nivel de protección).
    request: ProfileRequest,
    /// Marca temporal Unix (ms) de inicio de la sesión.
    started_at: u64,
    stop: Arc<Notify>,
    /// true = parada interna por reinicio: no avisar a la UI de "detenida".
    quiet: Arc<AtomicBool>,
    /// Pasa a true cuando el supervisor ha liberado cámara, túnel y memoria.
    done: watch::Receiver<bool>,
    /// Ventana nativa `scrcpy Cámara` (puede abrirse/ocultarse en 0 ms sin cortar la webcam).
    preview: PreviewSlot,
    /// Cámara virtual Windows 11 Media Foundation («scrcpy Camera»), conservada en reinicios.
    mf_vcam: Option<Arc<MfVirtualCamSession>>,
    /// Control compañero de energía de pantalla (apagar/encender panel físico sin cortar la cámara).
    display_ctl: Option<Arc<DisplayPowerController>>,
    /// Controles instantáneos sobre el pipeline RGBA (0 ms, sin reiniciar scrcpy-server).
    live_mirror: Arc<AtomicBool>,
    live_paused: Arc<AtomicBool>,
    live_screen_off: Arc<AtomicBool>,
    live_topmost: Arc<AtomicBool>,
    consumer_active: Arc<AtomicBool>,
    last_dims: Arc<std::sync::Mutex<(u32, u32)>>,
}

#[derive(Default)]
struct VcamState {
    session: Option<ActiveVcamSession>,
    next_generation: u64,
    last_error: Option<String>,
    /// Arranque en curso (true = cancelado por el usuario antes de conectar).
    starting: Option<Arc<AtomicBool>>,
    /// Reconexión automática en curso (true = cancelada por el usuario).
    reconnecting: Option<Arc<AtomicBool>>,
}

#[derive(Clone, Default)]
pub struct VcamManager {
    state: Arc<Mutex<VcamState>>,
    /// Indicador libre de bloqueos: hay sesión activa, arrancando o reconectando.
    active: Arc<AtomicBool>,
    /// Bits de estado para la bandeja del sistema (sin bloqueos).
    tray_flags: Arc<AtomicU8>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ── Utilidades ────────────────────────────────────────────────────────────

fn no_window_std(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

type SharedLog = Arc<std::sync::Mutex<String>>;

/// Drena un stream de un proceso hijo en un buffer acotado (evita bloqueos del pipe).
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

/// Extrae la línea de error más útil del log del servidor scrcpy.
fn server_error(log: &SharedLog) -> String {
    let found = {
        let l = log.lock().unwrap();
        l.lines()
            .find(|s| s.contains("ERROR") || s.contains("Exception"))
            .map(|s| s.trim().to_string())
    };
    found.unwrap_or_else(|| log_tail(log))
}

fn free_local_port() -> Result<u16, String> {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("Sin puertos libres: {e}"))?;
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

/// Con `adb forward`, adb acepta la conexión TCP aunque el servidor aún no
/// escuche (y la cierra al instante). Pedimos `send_dummy_byte=true` para
/// distinguir una conexión real: el servidor escribe 1 byte al aceptar.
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
                server_error(log)
            ));
        }
        if start.elapsed() > Duration::from_secs(12) {
            return Err(format!("Tiempo de espera agotado conectando con el teléfono. {}", log_tail(log)));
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

// ── Reconexión automática ─────────────────────────────────────────────────

/// Sólo se reconecta si la sesión llevaba funcionando un rato: un fallo al
/// arrancar no se arregla reintentando.
const RECONNECT_MIN_UPTIME: Duration = Duration::from_secs(2);
const RECONNECT_ATTEMPTS: u32 = 6;
const RECONNECT_WAIT_DEVICE: Duration = Duration::from_secs(15);

/// Función normal (no async) para cortar el ciclo de tipos
/// start -> supervisor -> reconexión -> start.
#[allow(clippy::too_many_arguments)]
fn schedule_reconnect(
    mgr: VcamManager,
    serial: String,
    request: ProfileRequest,
    app: AppHandle,
    first_error: String,
    cancel: Arc<AtomicBool>,
    preview: Option<Arc<PreviewWindow>>,
    mf_vcam: Option<Arc<MfVirtualCamSession>>,
) {
    tokio::spawn(reconnect_task(mgr, serial, request, app, first_error, cancel, preview, mf_vcam));
}

#[allow(clippy::too_many_arguments)]
async fn reconnect_task(
    mgr: VcamManager,
    serial: String,
    request: ProfileRequest,
    app: AppHandle,
    first_error: String,
    cancel: Arc<AtomicBool>,
    mut preview: Option<Arc<PreviewWindow>>,
    mut mf_vcam: Option<Arc<MfVirtualCamSession>>,
) {
    let tools = profile::tools();
    let mut last = first_error;

    let cancelled = |app: &AppHandle, pv: &mut Option<Arc<PreviewWindow>>, mf: &mut Option<Arc<MfVirtualCamSession>>| {
        if let Some(p) = pv.take() {
            p.close();
        }
        let _ = mf.take();
        let _ = app.emit("vcam:stopped", serde_json::json!({ "serial": serial, "error": null }));
    };

    for attempt in 1..=RECONNECT_ATTEMPTS {
        if preview.as_ref().is_some_and(|p| p.is_closed()) {
            cancelled(&app, &mut preview, &mut mf_vcam);
            return;
        }
        let _ = app.emit(
            "vcam:reconnecting",
            serde_json::json!({ "serial": serial, "attempt": attempt, "of": RECONNECT_ATTEMPTS, "reason": last }),
        );
        let live_serial = match &tools {
            Ok(t) => profile::wait_for_device_resolving(&t.adb, &serial, RECONNECT_WAIT_DEVICE).await,
            Err(_) => None,
        };
        if cancel.load(Ordering::SeqCst) || preview.as_ref().is_some_and(|p| p.is_closed()) {
            cancelled(&app, &mut preview, &mut mf_vcam);
            return;
        }
        if let Some(active_serial) = live_serial {
            // Dar un respiro a adb/cámara tras volver.
            tokio::time::sleep(Duration::from_secs(1)).await;
            if cancel.load(Ordering::SeqCst) || preview.as_ref().is_some_and(|p| p.is_closed()) {
                cancelled(&app, &mut preview, &mut mf_vcam);
                return;
            }
            match mgr
                .start_inner(
                    active_serial.clone(),
                    request.clone(),
                    app.clone(),
                    None,
                    preview.clone(),
                    mf_vcam.clone(),
                    None,
                )
                .await
            {
                Ok(p) => {
                    {
                        let mut st = mgr.state.lock().await;
                        if st.reconnecting.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel)) {
                            st.reconnecting = None;
                        }
                        mgr.sync_active(&st);
                    }
                    if cancel.load(Ordering::SeqCst) {
                        let _ = mgr.stop().await;
                        cancelled(&app, &mut preview, &mut mf_vcam);
                        return;
                    }
                    let _ = app.emit(
                        "vcam:reconnected",
                        serde_json::json!({
                            "serial": active_serial,
                            "oldSerial": serial,
                            "profile": p,
                        }),
                    );
                    let level = request.throttle.unwrap_or(0);
                    app.state::<HealthMonitor>().ensure(active_serial, level, app.clone()).await;
                    return;
                }
                Err(e) => last = e,
            }
        } else {
            last = "El teléfono no volvió a conectarse".into();
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        if cancel.load(Ordering::SeqCst) || preview.as_ref().is_some_and(|p| p.is_closed()) {
            cancelled(&app, &mut preview, &mut mf_vcam);
            return;
        }
    }

    if let Some(p) = preview.take() {
        p.close();
    }
    let _ = mf_vcam.take();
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
    preview: Option<Arc<PreviewWindow>>,
    mf_vcam: Option<Arc<MfVirtualCamSession>>,
    display_ctl: Option<Arc<DisplayPowerController>>,
) {
    tokio::spawn(async move {
        match Box::pin(mgr.start_inner(
            serial.clone(),
            request,
            app.clone(),
            Some(started_at_ms),
            preview.clone(),
            mf_vcam.clone(),
            display_ctl.clone(),
        ))
        .await
        {
            Ok(p) => {
                let _ = app.emit(
                    "vcam:reconnected",
                    serde_json::json!({ "serial": serial, "profile": p }),
                );
            }
            Err(e) => {
                if let Some(p) = preview {
                    p.close();
                }
                if let Some(ctl) = display_ctl {
                    ctl.shutdown().await;
                }
                drop(mf_vcam);
                let _ = app.emit(
                    "vcam:stopped",
                    serde_json::json!({ "serial": serial, "error": e }),
                );
            }
        }
    });
}

// ── Gestor ────────────────────────────────────────────────────────────────

struct StartBundle {
    prof: ResolvedProfile,
    adb_path: std::path::PathBuf,
    server_local: std::path::PathBuf,
    version: String,
    scrcpy_ver: (u32, u32),
    ctl_jar_staged: bool,
    fwd_local: String,
    server: Child,
    server_log: SharedLog,
    dec: decoder::Decoder,
    sock: std::net::TcpStream,
    sock_ctl: std::net::TcpStream,
    sender: Option<UnityCaptureSender>,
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
                if s.request.show_window {
                    f |= TRAY_WINDOW;
                }
                if s.live_paused.load(Ordering::Relaxed) {
                    f |= TRAY_PAUSED;
                }
                if s.consumer_active.load(Ordering::Relaxed) {
                    f |= TRAY_CONSUMER;
                }
                if s.mf_vcam.is_some() {
                    f |= TRAY_MF;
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
        VcamTraySnapshot {
            running: f & TRAY_RUNNING != 0,
            show_window: f & TRAY_WINDOW != 0,
            paused: f & TRAY_PAUSED != 0,
            screen_off: f & TRAY_SCREEN_OFF != 0,
            consumer_active: f & TRAY_CONSUMER != 0,
            supports_live_controls: true,
            mf_active: f & TRAY_MF != 0,
        }
    }

    /// Devuelve el transporte activo de Windows 11 Media Foundation (`"SHM NV12"` o `"Pipe NV12"`) si hay sesión MF activa.
    pub async fn active_mf_transport(&self) -> Option<&'static str> {
        self.state
            .lock()
            .await
            .session
            .as_ref()
            .and_then(|s| s.mf_vcam.as_ref())
            .map(|mf| mf.transport_mode())
    }

    fn menu_state_for(sess: &ActiveVcamSession) -> PreviewMenuState {
        PreviewMenuState {
            topmost: sess.live_topmost.load(Ordering::Relaxed),
            mirror: sess.live_mirror.load(Ordering::Relaxed),
            paused: sess.live_paused.load(Ordering::Relaxed),
            screen_off: sess.live_screen_off.load(Ordering::Relaxed),
            is_back: sess.profile.facing == "back",
            torch: sess.profile.torch,
            is_vertical: sess.profile.vertical,
        }
    }

    fn build_preview_callbacks(
        &self,
        app: AppHandle,
        stop: Arc<Notify>,
        consumer_active: Arc<AtomicBool>,
    ) -> (PreviewCloseCb, PreviewActionCb) {
        let mgr_close = self.clone();
        let app_close = app.clone();
        let close_cb: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let mgr_c = mgr_close.clone();
            let app_c = app_close.clone();
            let consumer_c = consumer_active.clone();
            let stop_c = stop.clone();
            tauri::async_runtime::spawn(async move {
                if consumer_c.load(Ordering::Relaxed) {
                    let _ = mgr_c.on_preview_hidden_by_user(&app_c).await;
                } else {
                    stop_c.notify_one();
                }
            });
        });

        let mgr_act = self.clone();
        let app_act = app;
        let action_cb: Arc<dyn Fn(PreviewAction) + Send + Sync> = Arc::new(move |action| {
            let mgr_a = mgr_act.clone();
            let app_a = app_act.clone();
            tauri::async_runtime::spawn(async move {
                match action {
                    PreviewAction::ToggleTopmost => {
                        let cur = mgr_a.is_always_on_top().await;
                        let _ = mgr_a.set_always_on_top(!cur, &app_a).await;
                    }
                    PreviewAction::ToggleMirror => {
                        let cur = mgr_a.is_mirror().await;
                        if let Ok(next) = mgr_a.set_mirror(!cur, &app_a).await {
                            let _ = app_a.emit("vcam:action", serde_json::json!({ "action": "mirror", "value": next }));
                        }
                    }
                    PreviewAction::TogglePause => {
                        let _ = mgr_a.toggle_paused(&app_a).await;
                    }
                    PreviewAction::ToggleScreenOff => {
                        let _ = mgr_a.toggle_screen_off(&app_a).await;
                    }
                    PreviewAction::HideWindow => {
                        let _ = mgr_a.set_window_visible(false, &app_a).await;
                    }
                    PreviewAction::StopSession => {
                        let _ = mgr_a.stop().await;
                        crate::refresh_tray(&app_a);
                    }
                    PreviewAction::SwitchFacing => {
                        let _ = app_a.emit("vcam:action", serde_json::json!({ "action": "switch_facing" }));
                    }
                    PreviewAction::ToggleOrientation => {
                        let _ = app_a.emit("vcam:action", serde_json::json!({ "action": "toggle_orientation" }));
                    }
                    PreviewAction::ToggleTorch => {
                        let _ = app_a.emit("vcam:action", serde_json::json!({ "action": "toggle_torch" }));
                    }
                }
            });
        });

        (close_cb, action_cb)
    }

    async fn is_always_on_top(&self) -> bool {
        self.state
            .lock()
            .await
            .session
            .as_ref()
            .is_some_and(|s| s.live_topmost.load(Ordering::Relaxed))
    }

    async fn is_mirror(&self) -> bool {
        self.state
            .lock()
            .await
            .session
            .as_ref()
            .is_some_and(|s| s.live_mirror.load(Ordering::Relaxed))
    }

    fn emit_vcam_state(app: &AppHandle, sess: &ActiveVcamSession, reason: Option<&str>) {
        let _ = app.emit(
            "vcam:state",
            serde_json::json!({
                "serial": sess.serial,
                "showWindow": sess.request.show_window,
                "paused": sess.live_paused.load(Ordering::Relaxed),
                "screenOff": sess.live_screen_off.load(Ordering::Relaxed),
                "mirror": sess.live_mirror.load(Ordering::Relaxed),
                "alwaysOnTop": sess.live_topmost.load(Ordering::Relaxed),
                "consumerActive": sess.consumer_active.load(Ordering::Relaxed),
                "reason": reason,
            }),
        );
    }

    async fn on_preview_hidden_by_user(&self, app: &AppHandle) -> Result<(), String> {
        {
            let mut st = self.state.lock().await;
            let Some(sess) = st.session.as_mut() else {
                return Ok(());
            };
            sess.request.show_window = false;
            let _ = sess.preview.lock().unwrap().take();
            Self::emit_vcam_state(app, sess, Some("hidden_consumer_active"));
            self.sync_active(&st);
        }
        crate::refresh_tray(app);
        Ok(())
    }

    pub async fn set_paused(&self, paused: bool, app: &AppHandle) -> Result<bool, String> {
        {
            let st = self.state.lock().await;
            let Some(sess) = st.session.as_ref() else {
                return Err("No hay cámara virtual activa".into());
            };
            sess.live_paused.store(paused, Ordering::SeqCst);
            if let Some(ref pv) = *sess.preview.lock().unwrap() {
                pv.set_menu_state(Self::menu_state_for(sess));
            }
            Self::emit_vcam_state(app, sess, None);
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

    /// Apaga o enciende el panel físico del teléfono por software en 0 ms sin
    /// cortar la webcam ni bloquear Android (ahorro real de pantalla OLED/LCD).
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
                // Arranque bajo demanda si el canal compañero no existía todavía.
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
                if let Some(ref pv) = *sess.preview.lock().unwrap() {
                    pv.set_menu_state(Self::menu_state_for(sess));
                }
                Self::emit_vcam_state(app, sess, None);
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
        {
            let mut st = self.state.lock().await;
            let Some(sess) = st.session.as_mut() else {
                return Err("No hay cámara virtual activa".into());
            };
            sess.live_mirror.store(mirror, Ordering::SeqCst);
            sess.profile.mirror = mirror;
            sess.request.mirror = Some(mirror);
            if let Some(ref pv) = *sess.preview.lock().unwrap() {
                pv.set_menu_state(Self::menu_state_for(sess));
            }
            Self::emit_vcam_state(app, sess, None);
        }
        Ok(mirror)
    }

    pub async fn set_always_on_top(&self, on_top: bool, app: &AppHandle) -> Result<bool, String> {
        {
            let mut st = self.state.lock().await;
            let Some(sess) = st.session.as_mut() else {
                return Err("No hay cámara virtual activa".into());
            };
            sess.live_topmost.store(on_top, Ordering::SeqCst);
            sess.request.always_on_top = Some(on_top);
            if let Some(ref pv) = *sess.preview.lock().unwrap() {
                pv.set_menu_state(Self::menu_state_for(sess));
            }
            Self::emit_vcam_state(app, sess, None);
        }
        Ok(on_top)
    }

    pub async fn set_window_visible(&self, visible: bool, app: &AppHandle) -> Result<bool, String> {
        {
            let mut st = self.state.lock().await;
            let Some(sess) = st.session.as_mut() else {
                return Err("No hay cámara virtual activa".into());
            };
            if visible {
                let already_open = sess
                    .preview
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|p| !p.is_closed());
                if !already_open {
                    let (pw, ph) = *sess.last_dims.lock().unwrap();
                    let (close_cb, action_cb) = self.build_preview_callbacks(
                        app.clone(),
                        sess.stop.clone(),
                        sess.consumer_active.clone(),
                    );
                    let menu_state = Self::menu_state_for(sess);
                    let pv = PreviewWindow::open(pw, ph, "scrcpy Cámara", menu_state, close_cb, action_cb)?;
                    *sess.preview.lock().unwrap() = Some(pv);
                }
                sess.request.show_window = true;
            } else {
                sess.request.show_window = false;
                if let Some(pv) = sess.preview.lock().unwrap().take() {
                    pv.close();
                }
            }
            Self::emit_vcam_state(app, sess, None);
            self.sync_active(&st);
        }
        crate::refresh_tray(app);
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

    /// ¿Está registrado el filtro "Unity Video Capture" Y existe realmente su DLL
    /// en disco? (en modo portable evita dar por válido un registro cuya carpeta se movió).
    pub fn driver_registered(bits: u32) -> bool {
        let view = if bits == 32 { "/reg:32" } else { "/reg:64" };
        ["scrcpy Virtual Camera", "Unity Video Capture"].iter().any(|name| {
            let Ok(out) = no_window_std(std::process::Command::new("reg.exe").args([
                "query",
                r"HKLM\SOFTWARE\Classes\CLSID\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\Instance",
                "/s",
                "/f",
                name,
                view,
            ]))
            .output() else {
                return false;
            };
            if !out.status.success() {
                return false;
            }
            let text = String::from_utf8_lossy(&out.stdout);
            let Some(clsid) = extract_instance_clsid(&text) else {
                return true;
            };
            let key = format!(r"HKLM\SOFTWARE\Classes\CLSID\{clsid}\InprocServer32");
            let Ok(srv) = no_window_std(std::process::Command::new("reg.exe").args([
                "query", &key, "/ve", view,
            ]))
            .output() else {
                return false;
            };
            if !srv.status.success() {
                return false;
            }
            let srv_text = String::from_utf8_lossy(&srv.stdout);
            match extract_reg_sz_value(&srv_text) {
                Some(path) => std::path::Path::new(&path).is_file(),
                None => false,
            }
        })
    }

    pub fn is_driver_installed() -> bool {
        win_mf::is_available() || Self::driver_registered(64)
    }

    pub async fn get_status(&self) -> VcamStatus {
        let (mf_ready, driver_installed, driver32_installed) = tokio::task::spawn_blocking(|| {
            (win_mf::is_available(), Self::driver_registered(64), Self::driver_registered(32))
        })
        .await
        .unwrap_or((false, false, false));
        let any_driver = mf_ready || driver_installed;
        let device_name = if mf_ready {
            Some(win_mf::MF_VCAM_FRIENDLY_NAME.to_string())
        } else {
            None
        };
        let st = self.state.lock().await;
        match st.session {
            Some(ref sess) => {
                let (w, h) = sess.profile.output_size();
                VcamStatus {
                    running: true,
                    show_window: sess.request.show_window,
                    paused: sess.live_paused.load(Ordering::Relaxed),
                    screen_off: sess.live_screen_off.load(Ordering::Relaxed),
                    always_on_top: sess.live_topmost.load(Ordering::Relaxed),
                    consumer_active: sess.consumer_active.load(Ordering::Relaxed),
                    supports_live_controls: true,
                    is_driver_installed: any_driver,
                    is_driver32_installed: mf_ready || driver32_installed,
                    device_name: if sess.mf_vcam.is_some() {
                        Some(win_mf::MF_VCAM_FRIENDLY_NAME.to_string())
                    } else {
                        device_name
                    },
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
                supports_live_controls: true,
                is_driver_installed: any_driver,
                is_driver32_installed: mf_ready || driver32_installed,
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
                // Si el intento a >30 fps (normal o alta velocidad) falló al abrir la cámara,
                // bajar automáticamente a 30 fps y recordarlo para este tamaño/teléfono.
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
            .ok_or_else(|| ("Ruta de scrcpy no válida".to_string(), None))?;
        // Decodificador en proceso con las DLL de FFmpeg que trae scrcpy.
        decoder::available(&scrcpy_dir).map_err(|e| (e, None))?;
        check_cancel()?;

        // Ajustes de la UI -> configuración que este teléfono soporta (mismo
        // resolvedor que la cámara en ventana). Todo lo que va al comando
        // `adb shell` sale de aquí ya validado: nada de texto libre.
        let mut prof = profile::resolve_for(serial, request, Target::Vcam).await;
        if compatible {
            prof.codec = "h264".into();
            prof.encoder = None;
        }
        check_cancel()?;
        // 1 hilo = mínima latencia hasta 1080p@30. En >1080p o >30 fps (p. ej. 1080p@60),
        // 2 hilos para decodificar holgado sin descartar frames.
        let decode_threads = if prof.width.max(prof.height) > 1920 || prof.fps > 30 { 2 } else { 1 };

        let version = scrcpy_version(&t.scrcpy).await.map_err(|e| (e, Some(Box::new(prof.clone()))))?;
        let scrcpy_ver = profile::parse_scrcpy_semver(&version);
        check_cancel()?;
        let scid = format!("{:08x}", random_scid());
        let port = free_local_port().map_err(|e| (e, Some(Box::new(prof.clone()))))?;
        let server_local = t.server.clone();
        let server_local_str = server_local.to_string_lossy().to_string();

        // 1. Subir el servidor, copiar copia aislada para el control de pantalla y abrir el túnel.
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

        // 2. Lanzar el servidor con el perfil exacto.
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
        if prof.zoom > 1.0 {
            cam_opts.push_str(&format!(" camera_zoom={}", prof.zoom));
        }
        if prof.torch {
            cam_opts.push_str(" camera_torch=true");
        }
        // En Windows el espejo horizontal se aplica en vivo sobre el buffer RGBA
        // (0 ms, sin reiniciar el servidor); aquí sólo pedimos la rotación pura.
        if let Some(orient) = prof.rotation_only_arg() {
            cam_opts.push_str(&format!(" capture_orientation={orient}"));
        }
        let mut codec_opts = format!(
            "video_codec={} video_bit_rate={}",
            prof.codec,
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
        // Evitar que Android bloquee la pantalla o suspenda la cámara en sesiones largas
        // (funciona en USB y Wi-Fi; `CleanUp` del servidor restaura los valores al salir).
        let awake_opts = if request.stay_awake.unwrap_or(true) {
            " stay_awake=true screen_off_timeout=3600000"
        } else {
            ""
        };
        let server_cmd = format!(
            "CLASSPATH={DEVICE_SERVER_PATH} app_process / com.genymobile.scrcpy.Server {version} \
             scid={scid} log_level=info tunnel_forward=true audio=false control=false cleanup=true{awake_opts} \
             send_device_meta=false send_frame_meta=true send_stream_meta=false send_dummy_byte=true video_source=camera {cam_opts} {codec_opts}{extra_opts}"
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

        // 3. Conectar al socket de vídeo.
        let socket = match connect_tunnel(port, &mut server, &server_log, cancel).await {
            Ok(s) => s,
            Err(e) => {
                let _ = server.kill().await;
                cleanup_fwd().await;
                return Err((e, Some(Box::new(prof))));
            }
        };

        // 4. Decodificador (en proceso).
        let dec = match decoder::Decoder::new(&scrcpy_dir, &prof.codec, decode_threads) {
            Ok(d) => d,
            Err(e) => {
                let _ = server.kill().await;
                cleanup_fwd().await;
                return Err((e, Some(Box::new(prof))));
            }
        };
        // Socket bloqueante con timeout de lectura (6 s) para detectar bloqueos silenciosos
        // de cámara/pantalla en Android y reconectar automáticamente; un clon permite cerrarlo.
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

        // 5. Memoria compartida DirectShow (compatibilidad Windows 10 y apps DirectShow).
        // Si Windows 11 Media Foundation está activo, Unity Capture es opcional.
        let sender = UnityCaptureSender::new().ok();

        Ok(StartBundle {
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
            sender,
        })
    }

    pub async fn start(
        &self,
        serial: String,
        request: ProfileRequest,
        app: AppHandle,
    ) -> Result<ResolvedProfile, String> {
        self.start_inner(serial, request, app, None, None, None, None).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_inner(
        &self,
        serial: String,
        request: ProfileRequest,
        app: AppHandle,
        keep_started_at: Option<u64>,
        keep_preview: Option<Arc<PreviewWindow>>,
        keep_mf: Option<Arc<MfVirtualCamSession>>,
        keep_ctl: Option<Arc<DisplayPowerController>>,
    ) -> Result<ResolvedProfile, String> {
        let cancel_start = Arc::new(AtomicBool::new(false));
        {
            let mut st = self.state.lock().await;
            if st.session.is_some() || st.starting.is_some() {
                return Err("Ya hay una sesión de Cámara Virtual en ejecución".into());
            }
            st.starting = Some(cancel_start.clone());
            st.last_error = None;
            self.sync_active(&st);
        }

        // Toda la fase lenta (ADB push/forward, túnel TCP, FFmpeg) corre sin
        // retener el Mutex: vcam_get_status y vcam_stop responden al instante.
        let mut bundle = match Self::start_setup(&serial, &request, &cancel_start).await {
            Ok(b) => b,
            Err(e) => {
                let mut st = self.state.lock().await;
                if st.starting.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel_start)) {
                    st.starting = None;
                }
                if !cancel_start.load(Ordering::SeqCst) {
                    st.last_error = Some(e.clone());
                }
                self.sync_active(&st);
                return Err(e);
            }
        };

        // Activar (o conservar en reinicio) la cámara virtual nativa de Windows 11 ("scrcpy Camera").
        let mf_vcam: Option<Arc<MfVirtualCamSession>> = match keep_mf {
            Some(existing) => Some(existing),
            None => tokio::task::spawn_blocking(|| {
                if win_mf::is_available() {
                    MfVirtualCamSession::start(win_mf::MF_VCAM_FRIENDLY_NAME)
                        .ok()
                        .map(Arc::new)
                } else {
                    None
                }
            })
            .await
            .ok()
            .flatten(),
        };

        if mf_vcam.is_none() && bundle.sender.is_none() {
            let mut st = self.state.lock().await;
            if st.starting.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel_start)) {
                st.starting = None;
            }
            self.sync_active(&st);
            drop(st);
            let _ = bundle.server.kill().await;
            let _ = run_adb(&bundle.adb_path, &["-s", &serial, "forward", "--remove", &bundle.fwd_local]).await;
            return Err("No se pudo abrir ningún canal de cámara virtual (repara el driver en Ajustes)".into());
        }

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
                DisplayPowerController::start(
                    bundle.adb_path.clone(),
                    bundle.server_local.clone(),
                    bundle.version.clone(),
                    bundle.scrcpy_ver,
                    serial.clone(),
                    request.stay_awake.unwrap_or(true),
                    want_screen_off,
                    bundle.ctl_jar_staged,
                    &cancel_start,
                )
                .await
                .ok()
            }
        };
        let initial_screen_off = display_ctl.as_ref().is_some_and(|c| c.is_screen_off());

        let stop = Arc::new(Notify::new());
        let live_mirror = Arc::new(AtomicBool::new(bundle.prof.mirror));
        let live_paused = Arc::new(AtomicBool::new(false));
        let live_screen_off = Arc::new(AtomicBool::new(initial_screen_off));
        let live_topmost = Arc::new(AtomicBool::new(request.always_on_top.unwrap_or(false)));
        let consumer_active = Arc::new(AtomicBool::new(false));
        let last_dims = Arc::new(std::sync::Mutex::new(bundle.prof.output_size()));

        let menu_state = PreviewMenuState {
            topmost: live_topmost.load(Ordering::Relaxed),
            mirror: bundle.prof.mirror,
            paused: false,
            screen_off: initial_screen_off,
            is_back: bundle.prof.facing == "back",
            torch: bundle.prof.torch,
            is_vertical: bundle.prof.vertical,
        };
        let initial_preview: Option<Arc<PreviewWindow>> = if request.show_window {
            let (close_cb, action_cb) =
                self.build_preview_callbacks(app.clone(), stop.clone(), consumer_active.clone());
            match keep_preview.filter(|p| !p.is_closed()) {
                Some(existing) => {
                    existing.set_on_close(close_cb);
                    existing.set_on_action(action_cb);
                    existing.set_menu_state(menu_state);
                    Some(existing)
                }
                None => {
                    let (pw, ph) = bundle.prof.output_size();
                    PreviewWindow::open(pw, ph, "scrcpy Cámara", menu_state, close_cb, action_cb).ok()
                }
            }
        } else {
            if let Some(old_pv) = keep_preview {
                old_pv.close();
            }
            None
        };
        let preview_slot: PreviewSlot = Arc::new(std::sync::Mutex::new(initial_preview));

        let (generation, quiet, done_tx) = {
            let mut st = self.state.lock().await;
            if st.starting.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel_start)) {
                st.starting = None;
            }
            if cancel_start.load(Ordering::SeqCst) {
                self.sync_active(&st);
                drop(st);
                if let Some(pv) = preview_slot.lock().unwrap().take() {
                    pv.close();
                }
                if let Some(ctl) = display_ctl {
                    ctl.shutdown().await;
                }
                let _ = bundle.server.kill().await;
                let _ = run_adb(&bundle.adb_path, &["-s", &serial, "forward", "--remove", &bundle.fwd_local]).await;
                return Err("Inicio cancelado".into());
            }

            st.next_generation += 1;
            let generation = st.next_generation;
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
                preview: preview_slot.clone(),
                mf_vcam: mf_vcam.clone(),
                display_ctl: display_ctl.clone(),
                live_mirror: live_mirror.clone(),
                live_paused: live_paused.clone(),
                live_screen_off: live_screen_off.clone(),
                live_topmost: live_topmost.clone(),
                consumer_active: consumer_active.clone(),
                last_dims: last_dims.clone(),
            });
            self.sync_active(&st);
            (generation, quiet, done_tx)
        };
        crate::refresh_tray(&app);

        let prof = bundle.prof;
        let adb_path = bundle.adb_path;
        let fwd_local = bundle.fwd_local;
        let mut server = bundle.server;
        let server_log = bundle.server_log;
        let mut dec = bundle.dec;
        let sock = bundle.sock;
        let sock_ctl = bundle.sock_ctl;
        let mut sender = bundle.sender;

        // 6. Supervisor: bombea datos y limpia todo cuando algo termina.
        let mgr = self.clone();
        let started = Instant::now();
        let started_at_ms = keep_started_at.unwrap_or_else(now_ms);
        let prof_for_sup = prof.clone();
        let preview_w = preview_slot.clone();
        let preview_sup = preview_slot;
        let mf_w = mf_vcam.clone();
        let mf_sup = mf_vcam;
        let display_ctl_sup = display_ctl;
        let tray_flags_w = self.tray_flags.clone();
        tokio::spawn(async move {
            // Hilo dedicado: socket -> decodificar -> NV12 nativo (+ espejo/pausa en NV12)
            // -> Memoria compartida Win11 MF (0 conversión RGBA) + RGBA perezoso solo si Unity/Preview lo piden.
            let app_t = app.clone();
            let serial_t = serial.clone();
            let got_frame = Arc::new(AtomicBool::new(false));
            let got_frame_w = got_frame.clone();
            let mut worker = tokio::task::spawn_blocking(move || {
                let mut sent = 0u64;
                let mut decoded = 0u64;
                let mut window_start = Instant::now();
                let worker_started = Instant::now();
                let mut mirror_nv12: Vec<u8> = Vec::new();
                let mut rgba_scratch: Vec<u8> = Vec::new();
                // Caché del frame de privacidad en NV12 y RGBA (0 asignaciones mientras está pausada).
                let mut privacy_cache: (u32, u32, Vec<u8>, Vec<u8>) = (0, 0, Vec::new(), Vec::new());
                let mut prev_consumer = false;
                let res = decoder::run_stream(sock, &mut dec, |w, h, nv12, color| {
                    got_frame_w.store(true, Ordering::Relaxed);
                    if let Ok(mut dims) = last_dims.try_lock() {
                        *dims = (w, h);
                    }
                    let is_paused = live_paused.load(Ordering::Relaxed);
                    let (frame_nv12, effective_color): (&[u8], decoder::Nv12Color) = if is_paused {
                        if privacy_cache.0 != w || privacy_cache.1 != h {
                            let p_rgba = make_privacy_frame(w, h);
                            let mut p_nv12 = Vec::new();
                            let _ = decoder::rgba_to_nv12_into(w, h, &p_rgba, &mut p_nv12);
                            privacy_cache = (w, h, p_nv12, p_rgba);
                        }
                        (&privacy_cache.2, decoder::Nv12Color { full_range: false, bt709: true })
                    } else if live_mirror.load(Ordering::Relaxed) {
                        decoder::flip_nv12_horizontal_into(w as usize, h as usize, nv12, &mut mirror_nv12);
                        (&mirror_nv12, color)
                    } else {
                        (nv12, color)
                    };

                    // 1. Cámara virtual nativa Windows 11 («scrcpy Camera»): directo en NV12 por SHM (0 conversión CPU).
                    let mut ok_any = false;
                    if let Some(ref mf) = mf_w {
                        mf.push_nv12(w, h, frame_nv12, effective_color.flags());
                        ok_any = true;
                    }

                    // 2. Vista previa «scrcpy Cámara» (Direct3D 11 GPU nativo en NV12, 0 conversión RGBA).
                    if let Ok(guard) = preview_w.try_lock()
                        && let Some(ref pv) = *guard
                        && pv.is_visible_active()
                    {
                        pv.submit_nv12(w, h, frame_nv12, effective_color);
                    }

                    // 3. Unity DirectShow: convertir NV12 → RGBA solo si una app DirectShow lo pide (o sin Win11 MF).
                    let need_unity = if let Some(ref mut s) = sender {
                        let wanted_now = s.poll_want_event();
                        mf_w.is_none()
                            || wanted_now
                            || s.is_consumer_active()
                            || worker_started.elapsed() < Duration::from_secs(2)
                    } else {
                        false
                    };

                    if need_unity {
                        let rgba_slice: Option<&[u8]> = if is_paused && !privacy_cache.3.is_empty() {
                            Some(&privacy_cache.3)
                        } else if decoder::nv12_to_rgba_into(w, h, frame_nv12, effective_color, &mut rgba_scratch).is_ok() {
                            Some(&rgba_scratch)
                        } else {
                            None
                        };
                        if let Some(rgba) = rgba_slice
                            && let Some(ref mut s) = sender
                            && s.send_frame(w as i32, h as i32, rgba)
                        {
                            ok_any = true;
                        }
                    }

                    if ok_any {
                        sent += 1;
                    }
                    let consumer_now = sender.as_ref().is_some_and(|s| s.is_consumer_active())
                        || mf_w.as_ref().is_some_and(|m| m.is_consumer_active());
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
                                "dropped": decoded - sent,
                                "width": w,
                                "height": h,
                                "consumerActive": consumer_now
                            }),
                        );
                        decoded = 0;
                        sent = 0;
                        window_start = Instant::now();
                    }
                });
                // Liberar la memoria compartida aquí (un reinicio la recrea).
                drop(sender);
                drop(mf_w);
                drop(dec);
                res
            });

            let (error, worker_done): (Option<String>, bool) = tokio::select! {
                _ = stop.notified() => (None, false),
                r = &mut worker => (Some(match r {
                    Ok(Ok(_)) => "El vídeo terminó".to_string(),
                    Ok(Err(e)) => format!("{e}. {}", server_error(&server_log)),
                    Err(e) => format!("Fallo interno del decodificador: {e}"),
                }), true),
                s = server.wait() => (Some(format!(
                    "El servidor scrcpy terminó ({}). {}",
                    s.map(|s| s.to_string()).unwrap_or_default(),
                    server_error(&server_log)
                )), false),
            };

            // Desbloquear el hilo y esperar a que suelte la memoria compartida.
            let _ = sock_ctl.shutdown(std::net::Shutdown::Both);
            if !worker_done {
                let _ = tokio::time::timeout(Duration::from_secs(3), &mut worker).await;
            }
            let _ = server.kill().await;
            let _ = run_adb(&adb_path, &["-s", &serial, "forward", "--remove", &fwd_local]).await;

            // Si el túnel abrió pero la cámara a >30 fps murió antes de entregar un solo
            // frame (p. ej. `Camera disconnected` en high-speed), bajar a 30 fps al vuelo.
            let will_fallback_fps = !quiet.load(Ordering::SeqCst)
                && !got_frame.load(Ordering::Relaxed)
                && prof_for_sup.fps > 30
                && error.as_deref().is_some_and(profile::should_retry_lower_fps);

            let will_reconnect = !will_fallback_fps
                && !quiet.load(Ordering::SeqCst)
                && error.is_some()
                && started.elapsed() > RECONNECT_MIN_UPTIME
                && got_frame.load(Ordering::Relaxed);

            let reconnect_cancel = {
                let mut st = mgr.state.lock().await;
                if st.session.as_ref().map(|s| s.generation) == Some(generation) {
                    st.session = None;
                }
                st.last_error = if will_fallback_fps { None } else { error.clone() };
                let rc = if will_reconnect {
                    let cancel = Arc::new(AtomicBool::new(false));
                    st.reconnecting = Some(cancel.clone());
                    Some(cancel)
                } else {
                    None
                };
                mgr.sync_active(&st);
                rc
            };
            let _ = done_tx.send(true);

            let active_preview = preview_sup.lock().unwrap().take();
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
                schedule_fps_fallback(mgr, serial, request, app, started_at_ms, active_preview, mf_sup, display_ctl_sup);
            } else if !quiet.load(Ordering::SeqCst) {
                // Cerrar control de pantalla (restaura el panel en parada manual o limpia túnel al caer).
                if let Some(ctl) = display_ctl_sup {
                    ctl.shutdown().await;
                }
                // Corte inesperado tras funcionar un rato (cable, bloqueo de pantalla,
                // Wi-Fi): reconectar manteniendo viva la cámara virtual de Windows 11.
                if let (Some(err), Some(cancel)) = (error.clone(), reconnect_cancel) {
                    schedule_reconnect(mgr, serial, request, app, err, cancel, active_preview, mf_sup);
                } else {
                    if let Some(pv) = active_preview {
                        pv.close();
                    }
                    drop(mf_sup);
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

    /// Petición de la sesión activa en ese teléfono, si la hay.
    pub async fn session_request(&self, serial: &str) -> Option<ProfileRequest> {
        let st = self.state.lock().await;
        st.session.as_ref().filter(|s| s.serial == serial).map(|s| s.request.clone())
    }

    /// Relanza la sesión de ese teléfono con otro nivel de protección, sin que
    /// la UI vea una parada. Espera a que la anterior libere la cámara.
    pub async fn restart(&self, serial: &str, throttle: u8, app: AppHandle) -> Result<ResolvedProfile, String> {
        self.restart_inner(serial, None, throttle, app).await
    }

    /// Relanza con ajustes nuevos (aplicación en vivo desde la pestaña Ajustes).
    pub async fn restart_with(
        &self,
        serial: &str,
        request: ProfileRequest,
        throttle: u8,
        app: AppHandle,
    ) -> Result<ResolvedProfile, String> {
        self.restart_inner(serial, Some(request), throttle, app).await
    }

    /// Perfil aplicado ahora mismo en ese teléfono, si hay sesión.
    pub async fn session_profile(&self, serial: &str) -> Option<ResolvedProfile> {
        let st = self.state.lock().await;
        st.session.as_ref().filter(|s| s.serial == serial).map(|s| s.profile.clone())
    }

    /// Teléfono con la cámara virtual activa, si la hay.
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
        let (mut request, mut done, started_at, preview, mf_vcam, display_ctl) = {
            let mut st = self.state.lock().await;
            let Some(sess) = st.session.take_if(|s| s.serial == serial) else {
                return Err("No hay cámara virtual activa en ese teléfono".into());
            };
            sess.quiet.store(true, Ordering::SeqCst);
            sess.stop.notify_one();
            let keep_window = sess.request.show_window;
            let keep_topmost = sess.live_topmost.load(Ordering::Relaxed);
            let keep_screen_off = sess.live_screen_off.load(Ordering::Relaxed);
            let mut req = new_request.unwrap_or(sess.request);
            req.show_window = keep_window;
            req.always_on_top = Some(keep_topmost);
            if req.screen_off.is_none() {
                req.screen_off = Some(keep_screen_off);
            }
            let pv = sess.preview.lock().unwrap().take();
            (req, sess.done, sess.started_at, pv, sess.mf_vcam, sess.display_ctl)
        };
        let _ = tokio::time::timeout(Duration::from_secs(6), done.wait_for(|d| *d)).await;
        request.throttle = Some(throttle);
        match self
            .start_inner(
                serial.to_string(),
                request,
                app.clone(),
                Some(started_at),
                preview.clone(),
                mf_vcam,
                display_ctl.clone(),
            )
            .await
        {
            Ok(p) => Ok(p),
            Err(e) => {
                if let Some(pv) = preview {
                    pv.close();
                }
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
            if let Some(pv) = sess.preview.lock().unwrap().take() {
                pv.close();
            }
            if let Some(ref ctl) = sess.display_ctl {
                ctl.close_sync();
            }
            // notify_one guarda el permiso aunque el supervisor aún no esté esperando.
            sess.stop.notify_one();
        }
        self.sync_active(&st);
        Ok(())
    }

    /// Detiene cualquier sesión o reconexión en curso y espera brevemente a que
    /// el supervisor cierre el servidor y limpie el `adb forward` antes de salir.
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
                    if let Some(pv) = sess.preview.lock().unwrap().take() {
                        pv.close();
                    }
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

    /// Registra (o repara) el driver "Unity Video Capture" de 64 y 32 bits con
    /// una sola petición de Administrador. El instalador ya lo hace; esto es
    /// para repararlo o para la versión portable.
    pub fn trigger_driver_install() -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let vendor = exe
            .parent()
            .into_iter()
            .flat_map(|d| d.ancestors().take(6))
            .flat_map(|a| [a.join("vendor"), a.join("gui").join("vendor")])
            .find(|v| v.join("UnityCaptureFilter64.dll").is_file())
            .ok_or_else(|| "No se encontró UnityCaptureFilter64.dll".to_string())?;

        let script = driver_register_script(&vendor);
        // -EncodedCommand (UTF-16LE + base64) evita problemas de comillas en
        // rutas con espacios al pasar por la elevación.
        let utf16: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        use base64::Engine as _;
        let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);

        no_window_std(std::process::Command::new("powershell.exe").args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &format!(
                "Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -Wait \
                 -ArgumentList '-NoProfile','-EncodedCommand','{encoded}'"
            ),
        ]))
        .spawn()
        .map_err(|e| format!("Error solicitando elevación de Administrador: {e}"))?;

        Ok(())
    }
}

/// Extrae el CLSID `{...}` de la clave `...\Instance\{CLSID}` devuelta por `reg query`.
fn extract_instance_clsid(out: &str) -> Option<String> {
    for line in out.lines() {
        let l = line.trim();
        if let Some((_, rest)) = l.rsplit_once(r"\Instance\") {
            let clsid = rest.trim();
            if clsid.starts_with('{') && clsid.ends_with('}') {
                return Some(clsid.to_string());
            }
        }
    }
    None
}

/// Extrae la ruta tras `REG_SZ` en la salida de `reg query ...\InprocServer32 /ve`
/// (independiente del idioma de Windows: `(Predeterminado)`, `(Default)`, etc.).
fn extract_reg_sz_value(out: &str) -> Option<String> {
    for line in out.lines() {
        if let Some((_, val)) = line.split_once("REG_SZ") {
            let path = val.trim().trim_matches('"');
            if !path.is_empty() {
                return Some(path.to_string());
            }
        }
    }
    None
}

fn should_retry_vcam_compatible(err: &str) -> bool {
    let low = err.to_ascii_lowercase();
    if low.contains("camera disconnected")
        || low.contains("device not found")
        || low.contains("unauthorized")
        || low.contains("tiempo de espera agotado")
        || low.contains("inicio cancelado")
    {
        return false;
    }
    low.contains("el servidor scrcpy terminó")
        || low.contains("codec")
        || low.contains("encoder")
        || low.contains("configure")
        || low.contains("mediacodec")
}

/// Script de PowerShell que crea la carpeta de memoria compartida NV12 con ACL
/// independiente de idioma (SIDs LOCAL SERVICE y Authenticated Users) y registra
/// el servidor COM Win11 (`ScrcpyVirtualCamMF64.dll`) y DirectShow de 64/32 bits.
fn driver_register_script(vendor: &std::path::Path) -> String {
    let quote = |p: &std::path::Path| format!("'{}'", p.to_string_lossy().replace('\'', "''"));
    let dll_mf = vendor.join("ScrcpyVirtualCamMF64.dll");
    let dll64 = vendor.join("UnityCaptureFilter64.dll");
    let dll32 = vendor.join("UnityCaptureFilter32.dll");
    let mut parts: Vec<String> = vec![
        r#"$shmDir = Join-Path $env:ProgramData 'scrcpy GUI'; New-Item -ItemType Directory -Force -Path $shmDir | Out-Null; & "$env:windir\System32\icacls.exe" $shmDir /grant '*S-1-5-19:(OI)(CI)M' /grant '*S-1-5-11:(OI)(CI)M' /T /Q | Out-Null"#.to_string(),
    ];
    if dll_mf.is_file() {
        parts.push(format!(r#"& "$env:windir\System32\regsvr32.exe" /s {}"#, quote(&dll_mf)));
    }
    parts.push(format!(r#"& "$env:windir\System32\regsvr32.exe" /s {}"#, quote(&dll64)));
    if dll32.is_file() {
        parts.push(format!(r#"& "$env:windir\SysWOW64\regsvr32.exe" /s {}"#, quote(&dll32)));
    }
    parts.join("; ")
}

#[cfg(test)]
mod driver_tests {
    #[test]
    fn register_script_quotes_paths() {
        let vendor = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("vendor");
        let s = super::driver_register_script(&vendor);
        eprintln!("{s}");
        assert!(s.contains(r"System32\regsvr32.exe"));
        assert!(s.contains(r"SysWOW64\regsvr32.exe"));
        let odd = super::driver_register_script(std::path::Path::new(r"C:\Program Files\it's"));
        assert!(odd.contains(r"'C:\Program Files\it''s\UnityCaptureFilter64.dll'"));
    }

    #[test]
    fn parses_registry_clsid_and_dll_path() {
        let inst = "\nHKEY_LOCAL_MACHINE\\SOFTWARE\\Classes\\CLSID\\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\\Instance\\{5C2CD55C-92AD-4999-8666-912BD3E70010}\n    FriendlyName    REG_SZ    Unity Video Capture\n";
        assert_eq!(
            super::extract_instance_clsid(inst).as_deref(),
            Some("{5C2CD55C-92AD-4999-8666-912BD3E70010}")
        );
        let es = "\nHKEY_LOCAL_MACHINE\\...\\InprocServer32\n    (Predeterminado)    REG_SZ    C:\\Program Files\\scrcpy GUI\\vendor\\UnityCaptureFilter64.dll\n";
        let en = "\nHKEY_LOCAL_MACHINE\\...\\InprocServer32\n    (Default)    REG_SZ    D:\\Portable\\vendor\\UnityCaptureFilter64.dll\n";
        assert_eq!(
            super::extract_reg_sz_value(es).as_deref(),
            Some(r"C:\Program Files\scrcpy GUI\vendor\UnityCaptureFilter64.dll")
        );
        assert_eq!(
            super::extract_reg_sz_value(en).as_deref(),
            Some(r"D:\Portable\vendor\UnityCaptureFilter64.dll")
        );
    }

    #[test]
    fn flips_rgba_rows_horizontally() {
        // 3x2 RGBA image: row 0 = [A, B, C], row 1 = [D, E, F]
        let src: Vec<u8> = vec![
            1, 2, 3, 255,   4, 5, 6, 255,   7, 8, 9, 255,
            10, 11, 12, 255, 13, 14, 15, 255, 16, 17, 18, 255,
        ];
        let mut dst = Vec::new();
        super::flip_rgba_horizontal_into(3, 2, &src, &mut dst);
        assert_eq!(
            dst,
            vec![
                7, 8, 9, 255,   4, 5, 6, 255,   1, 2, 3, 255,
                16, 17, 18, 255, 13, 14, 15, 255, 10, 11, 12, 255,
            ]
        );
    }

    #[test]
    fn generates_privacy_frame_with_expected_size_and_accent() {
        let buf = super::make_privacy_frame(320, 180);
        assert_eq!(buf.len(), 320 * 180 * 4);
        // Esquina superior izquierda = fondo oscuro #0b1512
        assert_eq!(&buf[0..4], &[11, 21, 18, 255]);
        // Centro contiene la barra verde #3ddc84
        let mid = (90 * 320 + 160) * 4;
        assert_eq!(&buf[mid..mid + 4], &[61, 220, 132, 255]);
    }
}
