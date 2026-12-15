//! Controlador Windows 11 Media Foundation Virtual Camera (`MFCreateVirtualCamera`).
//!
//! - Carga `mfsensorgroup.dll` dinámicamente en tiempo de ejecución (late-binding)
//!   para que Windows 10 siga arrancando sin errores y use Unity Capture.
//! - Crea la cámara virtual «scrcpy Camera» visible en TODAS las apps de Windows 11
//!   (app Cámara nativa, Teams nuevo, WhatsApp Desktop, OBS, Discord, Zoom, navegadores).
//! - Transporte principal (v2.3+): **Memoria compartida ping-pong sin bloqueos en `NV12`**
//!   respaldada por archivo (`%PROGRAMDATA%\scrcpy GUI\vcam_frame.shm`, Session 1 ↔ Session 0,
//!   0 copias de pipe, 0 reconversiones de color en CPU, -62.5 % de bytes frente a RGBA).
//! - Respaldo automático (modo portable): Named Pipe `\\.\pipe\ScrcpyGuiCamMF` en protocolo v2
//!   `SCNV` (`NV12` compacto) con DACL explícito Session 0 ↔ Session 1.

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use libloading::Library;

pub const MF_VCAM_CLSID: &str = "{7D3E4A10-9B2C-4E5F-8A11-5C72C9F00101}";
pub const MF_VCAM_FRIENDLY_NAME: &str = "scrcpy Camera";
const PIPE_NAME: &str = r"\\.\pipe\ScrcpyGuiCamMF";
const FRAME_MAGIC_NV12: u32 = 0x564E_4353; // "SCNV" (protocolo v2: NV12 compacto)

pub const SHM_MAGIC: u32 = FRAME_MAGIC_NV12;
pub const SHM_VERSION: u32 = 2;
pub const SHM_FMT_NV12: u32 = 1;
pub const SHM_HEADER_BYTES: usize = 4096;
pub const SHM_SLOT_BYTES: usize = 16 * 1024 * 1024; // 16 MiB/slot (caben hasta 4K NV12 = 12.44 MB)
pub const SHM_TOTAL_BYTES: usize = SHM_HEADER_BYTES + 2 * SHM_SLOT_BYTES;

const COINIT_MULTITHREADED: u32 = 0x0;
const MF_VIRTUAL_CAMERA_TYPE_SOFTWARE: u32 = 0;
const MF_VIRTUAL_CAMERA_LIFETIME_SESSION: u32 = 0;
const MF_VIRTUAL_CAMERA_ACCESS_CURRENT_USER: u32 = 0;

const SDDL_REVISION_1: u32 = 1;
const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
const PIPE_WAIT: u32 = 0x0000_0000;
const PIPE_UNLIMITED_INSTANCES: u32 = 255;
const ERROR_PIPE_CONNECTED: u32 = 535;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const FILE_SHARE_DELETE: u32 = 0x0000_0004;
const OPEN_EXISTING: u32 = 3;
const OPEN_ALWAYS: u32 = 4;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
const PAGE_READWRITE: u32 = 0x04;
const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;
const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
struct SecurityAttributes {
    n_length: u32,
    lp_security_descriptor: *mut c_void,
    b_inherit_handle: i32,
}

#[repr(C)]
struct PipeFrameHeader {
    magic: u32,
    width: u32,
    height: u32,
    payload_bytes: u32,
}

/// Metadatos por slot del buffer ping-pong en memoria compartida (32 bytes exactos).
/// Debe coincidir bit a bit con `ShmSlotMeta` en `vcam-mf/ScrcpyVirtualCamMF.cpp`.
#[repr(C)]
struct ShmSlotMeta {
    seq: AtomicU64,
    width: u32,
    height: u32,
    format: u32,
    payload_bytes: u32,
    color_flags: u32,
    pad: u32,
}

/// Cabecera de memoria compartida file-backed (128 bytes exactos, alineada a 64 B).
/// Debe coincidir bit a bit con `ShmHeader` en `vcam-mf/ScrcpyVirtualCamMF.cpp`.
#[repr(C, align(64))]
struct ShmHeader {
    magic: u32,
    version: u32,
    slot_bytes: u32,
    flags: AtomicU32,
    active_slot: AtomicU64,
    producer_heartbeat: AtomicU64,
    consumer_heartbeat: AtomicU64,
    reserved: u64,
    pad0: [u64; 2],
    slots: [ShmSlotMeta; 2],
}

/// Vtable parcial de `IMFVirtualCamera` verificada contra `mfvirtualcamera.h` (SDK 10.0.26100.0):
/// - IUnknown: slots 0..=2 (QueryInterface, AddRef, Release)
/// - IMFAttributes: slots 3..=32 (30 métodos)
/// - IMFVirtualCamera: slots 33..=43 (Start [36], Stop [37], Remove [38], Shutdown [43])
#[repr(C)]
struct ImfVirtualCameraVtbl {
    query_interface: *const c_void,
    add_ref: *const c_void,
    release: unsafe extern "system" fn(*mut ImfVirtualCamera) -> u32,
    _mf_attributes: [*const c_void; 30],
    _add_device_source_info: *const c_void,
    _add_property: *const c_void,
    _add_registry_entry: *const c_void,
    start: unsafe extern "system" fn(*mut ImfVirtualCamera, *mut c_void) -> i32,
    stop: unsafe extern "system" fn(*mut ImfVirtualCamera) -> i32,
    remove: unsafe extern "system" fn(*mut ImfVirtualCamera) -> i32,
    _get_media_source: *const c_void,
    _send_camera_property: *const c_void,
    _create_sync_event: *const c_void,
    _create_sync_semaphore: *const c_void,
    shutdown: unsafe extern "system" fn(*mut ImfVirtualCamera) -> i32,
}

#[repr(C)]
struct ImfVirtualCamera {
    lp_vtbl: *const ImfVirtualCameraVtbl,
}

type FnMFCreateVirtualCamera = unsafe extern "system" fn(
    vtype: u32,
    lifetime: u32,
    access: u32,
    friendly_name: *const u16,
    source_id: *const u16,
    categories: *const Guid,
    category_count: u32,
    virtual_camera: *mut *mut ImfVirtualCamera,
) -> i32;

type FnMFIsVirtualCameraTypeSupported =
    unsafe extern "system" fn(vtype: u32, supported: *mut i32) -> i32;

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(pv_reserved: *mut c_void, dw_coinit: u32) -> i32;
    fn CoUninitialize();
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        string_sd: *const u16,
        string_sd_revision: u32,
        sd: *mut *mut c_void,
        sd_size: *mut u32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LocalFree(hmem: *mut c_void) -> *mut c_void;
    fn GetLastError() -> u32;
    fn GetTickCount64() -> u64;
    fn CreateNamedPipeW(
        lp_name: *const u16,
        dw_open_mode: u32,
        dw_pipe_mode: u32,
        n_max_instances: u32,
        n_out_buffer_size: u32,
        n_in_buffer_size: u32,
        n_default_time_out: u32,
        lp_security_attributes: *mut SecurityAttributes,
    ) -> *mut c_void;
    fn ConnectNamedPipe(h_named_pipe: *mut c_void, lp_overlapped: *mut c_void) -> i32;
    fn DisconnectNamedPipe(h_named_pipe: *mut c_void) -> i32;
    fn CreateFileW(
        lp_file_name: *const u16,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *mut c_void,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: *mut c_void,
    ) -> *mut c_void;
    fn CreateFileMappingW(
        h_file: *mut c_void,
        lp_file_mapping_attributes: *mut c_void,
        fl_protect: u32,
        dw_maximum_size_high: u32,
        dw_maximum_size_low: u32,
        lp_name: *const u16,
    ) -> *mut c_void;
    fn MapViewOfFile(
        h_file_mapping_object: *mut c_void,
        dw_desired_access: u32,
        dw_file_offset_high: u32,
        dw_file_offset_low: u32,
        dw_number_of_bytes_to_map: usize,
    ) -> *mut c_void;
    fn UnmapViewOfFile(lp_base_address: *const c_void) -> i32;
    fn ReadFile(
        h_file: *mut c_void,
        lp_buffer: *mut c_void,
        n_number_of_bytes_to_read: u32,
        lp_number_of_bytes_read: *mut u32,
        lp_overlapped: *mut c_void,
    ) -> i32;
    fn WriteFile(
        h_file: *mut c_void,
        lp_buffer: *const c_void,
        n_number_of_bytes_to_write: u32,
        lp_number_of_bytes_written: *mut u32,
        lp_overlapped: *mut c_void,
    ) -> i32;
    fn CloseHandle(h_object: *mut c_void) -> i32;
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Ruta común de memoria compartida accesible por Session 1 y Session 0 (`LOCAL SERVICE`).
pub fn shm_dir_path() -> PathBuf {
    let base = std::env::var("PROGRAMDATA").unwrap_or_else(|_| r"C:\ProgramData".to_string());
    PathBuf::from(base).join("scrcpy GUI")
}

pub fn shm_file_path() -> PathBuf {
    shm_dir_path().join("vcam_frame.shm")
}

/// Escritor de memoria compartida ping-pong sin bloqueos para `scrcpy Camera` (NV12).
struct ShmFrameWriter {
    h_file: *mut c_void,
    h_map: *mut c_void,
    base: *mut u8,
}

unsafe impl Send for ShmFrameWriter {}
unsafe impl Sync for ShmFrameWriter {}

impl ShmFrameWriter {
    fn open_at(path: &std::path::Path) -> Option<Self> {
        let parent = path.parent()?;
        if !parent.is_dir() && std::fs::create_dir_all(parent).is_err() {
            return None;
        }
        let path_w = to_wide(&path.to_string_lossy());
        unsafe {
            let h_file = CreateFileW(
                path_w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null_mut(),
                OPEN_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            if h_file == INVALID_HANDLE_VALUE || h_file.is_null() {
                return None;
            }
            let h_map = CreateFileMappingW(
                h_file,
                std::ptr::null_mut(),
                PAGE_READWRITE,
                0,
                SHM_TOTAL_BYTES as u32,
                std::ptr::null(),
            );
            if h_map.is_null() {
                CloseHandle(h_file);
                return None;
            }
            let view = MapViewOfFile(h_map, FILE_MAP_ALL_ACCESS, 0, 0, SHM_TOTAL_BYTES);
            if view.is_null() {
                CloseHandle(h_map);
                CloseHandle(h_file);
                return None;
            }
            let base = view as *mut u8;
            let hdr = &mut *(base as *mut ShmHeader);
            // Inicializar cabecera limpia sin tocar consumer_heartbeat si FrameServer ya está unido.
            hdr.magic = SHM_MAGIC;
            hdr.version = SHM_VERSION;
            hdr.slot_bytes = SHM_SLOT_BYTES as u32;
            hdr.active_slot.store(0, Ordering::Relaxed);
            hdr.slots[0].seq.store(0, Ordering::Relaxed);
            hdr.slots[1].seq.store(0, Ordering::Relaxed);
            hdr.producer_heartbeat.store(GetTickCount64(), Ordering::Release);
            hdr.flags.store(1, Ordering::Release);
            Some(Self { h_file, h_map, base })
        }
    }

    fn open_default() -> Option<Self> {
        Self::open_at(&shm_file_path())
    }

    #[inline]
    fn header(&self) -> &ShmHeader {
        unsafe { &*(self.base as *const ShmHeader) }
    }

    /// Publica un frame NV12 en el slot inactivo usando seq-lock (cero bloqueos, cero tearing).
    fn write_nv12(&self, w: u32, h: u32, nv12: &[u8], color_flags: u32) -> bool {
        if nv12.is_empty() || nv12.len() > SHM_SLOT_BYTES {
            return false;
        }
        unsafe {
            let hdr = &mut *(self.base as *mut ShmHeader);
            let cur = (hdr.active_slot.load(Ordering::Relaxed) & 1) as usize;
            let next = 1 - cur;
            let slot = &mut hdr.slots[next];

            // Secuencia impar = escritura en curso (los lectores reintentan o usan el otro slot).
            let seq0 = slot.seq.load(Ordering::Relaxed);
            let odd = (seq0 & !1u64).wrapping_add(1);
            slot.seq.store(odd, Ordering::Release);
            std::sync::atomic::fence(Ordering::SeqCst);

            let dst = self.base.add(SHM_HEADER_BYTES + next * SHM_SLOT_BYTES);
            std::ptr::copy_nonoverlapping(nv12.as_ptr(), dst, nv12.len());
            slot.width = w;
            slot.height = h;
            slot.format = SHM_FMT_NV12;
            slot.payload_bytes = nv12.len() as u32;
            slot.color_flags = color_flags;

            // Secuencia par = frame completo y consistente.
            slot.seq.store(odd.wrapping_add(1), Ordering::Release);
            hdr.active_slot.store(next as u64, Ordering::Release);
            hdr.producer_heartbeat.store(GetTickCount64(), Ordering::Release);
            hdr.flags.store(1, Ordering::Release);
        }
        true
    }

    /// true si Windows Camera / Teams / Discord / OBS leyó de memoria compartida en los últimos 3 s.
    fn is_consumer_active(&self) -> bool {
        let hb = self.header().consumer_heartbeat.load(Ordering::Relaxed);
        if hb == 0 {
            return false;
        }
        let now = unsafe { GetTickCount64() };
        now.saturating_sub(hb) < 3000
    }
}

impl Drop for ShmFrameWriter {
    fn drop(&mut self) {
        unsafe {
            if !self.base.is_null() {
                let hdr = &*(self.base as *const ShmHeader);
                hdr.flags.store(0, Ordering::Release);
                UnmapViewOfFile(self.base as *const c_void);
            }
            if !self.h_map.is_null() {
                CloseHandle(self.h_map);
            }
            if !self.h_file.is_null() && self.h_file != INVALID_HANDLE_VALUE {
                CloseHandle(self.h_file);
            }
        }
    }
}

/// ¿El sistema operativo soporta la API nativa de cámara virtual (Windows 11 22000+)?
pub fn is_os_supported() -> bool {
    unsafe {
        let Ok(lib) = Library::new("mfsensorgroup.dll") else {
            return false;
        };
        let Ok(sym) = lib.get::<FnMFIsVirtualCameraTypeSupported>(b"MFIsVirtualCameraTypeSupported\0") else {
            return false;
        };
        let mut supported: i32 = 0;
        let hr = sym(MF_VIRTUAL_CAMERA_TYPE_SOFTWARE, &mut supported);
        hr >= 0 && supported != 0
    }
}

/// ¿Está registrada en HKLM nuestra DLL COM `ScrcpyVirtualCamMF64.dll` y existe en disco?
pub fn is_com_registered() -> bool {
    let key = format!(r"HKLM\SOFTWARE\Classes\CLSID\{MF_VCAM_CLSID}\InprocServer32");
    let mut cmd = std::process::Command::new("reg.exe");
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(crate::profile::CREATE_NO_WINDOW);
    }
    let Ok(out) = cmd.args(["query", &key, "/ve", "/reg:64"]).output() else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        if let Some((_, val)) = line.split_once("REG_SZ") {
            let path = val.trim().trim_matches('"');
            if !path.is_empty() && std::path::Path::new(path).is_file() {
                return true;
            }
        }
    }
    false
}

/// ¿Podemos activar la cámara virtual nativa de Windows 11 («scrcpy Camera»)?
pub fn is_available() -> bool {
    is_os_supported() && is_com_registered()
}

/// ¿Está lista la carpeta de memoria compartida NV12 (`%PROGRAMDATA%\scrcpy GUI`)?
pub fn is_shm_ready() -> bool {
    shm_dir_path().is_dir()
}

#[derive(Default)]
struct SharedPipeFrame {
    width: u32,
    height: u32,
    nv12: Vec<u8>,
}

/// Sesión activa de cámara virtual Media Foundation (`scrcpy Camera`).
/// Publica frames NV12 en memoria compartida sin bloqueos y mantiene el servidor Named Pipe NV12 como respaldo.
pub struct MfVirtualCamSession {
    shm: Option<ShmFrameWriter>,
    pipe_frame: Arc<Mutex<SharedPipeFrame>>,
    pipe_clients: Arc<AtomicU32>,
    stop_flag: Arc<AtomicBool>,
    last_pipe_pull_ms: Arc<AtomicU64>,
    epoch: Instant,
    vcam_stop_tx: Option<mpsc::SyncSender<()>>,
    pipe_thread: Option<std::thread::JoinHandle<()>>,
    vcam_thread: Option<std::thread::JoinHandle<()>>,
}

impl MfVirtualCamSession {
    pub fn start(friendly_name: &str) -> Result<Self, String> {
        let shm = ShmFrameWriter::open_default();
        let pipe_frame = Arc::new(Mutex::new(SharedPipeFrame::default()));
        let pipe_clients = Arc::new(AtomicU32::new(0));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let last_pipe_pull_ms = Arc::new(AtomicU64::new(0));
        let epoch = Instant::now();

        // 1. Arrancar servidor Named Pipe NV12 (respaldo automático en modo portable).
        let frame_p = pipe_frame.clone();
        let clients_p = pipe_clients.clone();
        let stop_p = stop_flag.clone();
        let pull_p = last_pipe_pull_ms.clone();
        let pipe_thread = std::thread::Builder::new()
            .name("vcam-mf-pipe".into())
            .spawn(move || run_pipe_server(frame_p, clients_p, stop_p, pull_p, epoch))
            .map_err(|e| format!("No se pudo iniciar el servidor de pipe MF: {e}"))?;

        // 2. Crear y arrancar `IMFVirtualCamera` en hilo MTA dedicado (nunca en el hilo UI).
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);
        let (stop_tx, stop_rx) = mpsc::sync_channel::<()>(1);
        let name_owned = friendly_name.to_string();

        let vcam_thread = std::thread::Builder::new()
            .name("vcam-mf-host".into())
            .spawn(move || run_vcam_host(&name_owned, ready_tx, stop_rx))
            .map_err(|e| format!("No se pudo iniciar el hilo de cámara virtual Win11: {e}"))?;

        match ready_rx.recv_timeout(Duration::from_secs(8)) {
            Ok(Ok(())) => Ok(Self {
                shm,
                pipe_frame,
                pipe_clients,
                stop_flag,
                last_pipe_pull_ms,
                epoch,
                vcam_stop_tx: Some(stop_tx),
                pipe_thread: Some(pipe_thread),
                vcam_thread: Some(vcam_thread),
            }),
            Ok(Err(e)) => {
                stop_flag.store(true, Ordering::SeqCst);
                wake_pipe_server();
                let _ = stop_tx.try_send(());
                let _ = pipe_thread.join();
                let _ = vcam_thread.join();
                Err(e)
            }
            Err(_) => {
                stop_flag.store(true, Ordering::SeqCst);
                wake_pipe_server();
                let _ = stop_tx.try_send(());
                Err("Tiempo de espera agotado al iniciar la cámara virtual de Windows 11".into())
            }
        }
    }

    /// Publica un frame NV12 compacto en memoria compartida (cero bloqueos, ~80 μs a 1080p)
    /// y solo rellena el buffer del pipe si algún cliente portable se conectó al pipe.
    pub fn push_nv12(&self, w: u32, h: u32, nv12: &[u8], color_flags: u32) {
        let shm_ok = self.shm.as_ref().is_some_and(|s| s.write_nv12(w, h, nv12, color_flags));
        if (!shm_ok || self.pipe_clients.load(Ordering::Relaxed) > 0)
            && let Ok(mut f) = self.pipe_frame.try_lock()
        {
            if f.nv12.len() != nv12.len() {
                f.nv12.resize(nv12.len(), 128);
            }
            f.nv12.copy_from_slice(nv12);
            f.width = w;
            f.height = h;
        }
    }

    /// Transporte activo actual (para diagnóstico y telemetría).
    pub fn transport_mode(&self) -> &'static str {
        if self.shm.is_some() { "SHM NV12" } else { "Pipe NV12" }
    }

    /// true si Windows Camera / Teams / Discord / OBS leyó un frame en los últimos 3 s.
    pub fn is_consumer_active(&self) -> bool {
        if self.shm.as_ref().is_some_and(ShmFrameWriter::is_consumer_active) {
            return true;
        }
        let last = self.last_pipe_pull_ms.load(Ordering::Relaxed);
        if last == 0 {
            return false;
        }
        let now = self.epoch.elapsed().as_millis() as u64;
        now.saturating_sub(last) < 3000
    }
}

impl Drop for MfVirtualCamSession {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(tx) = self.vcam_stop_tx.take() {
            let _ = tx.try_send(());
        }
        wake_pipe_server();
        if let Some(h) = self.vcam_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.pipe_thread.take() {
            let _ = h.join();
        }
    }
}

fn run_vcam_host(
    friendly_name: &str,
    ready_tx: mpsc::SyncSender<Result<(), String>>,
    stop_rx: mpsc::Receiver<()>,
) {
    unsafe {
        let hr_co = CoInitializeEx(std::ptr::null_mut(), COINIT_MULTITHREADED);
        let co_inited = hr_co >= 0;

        let res = (|| -> Result<(*mut ImfVirtualCamera, Library), String> {
            let lib = Library::new("mfsensorgroup.dll")
                .map_err(|e| format!("mfsensorgroup.dll no disponible: {e}"))?;
            let create_fn = lib
                .get::<FnMFCreateVirtualCamera>(b"MFCreateVirtualCamera\0")
                .map_err(|e| format!("MFCreateVirtualCamera no disponible: {e}"))?;

            let name_w = to_wide(friendly_name);
            let clsid_w = to_wide(MF_VCAM_CLSID);
            let mut vcam: *mut ImfVirtualCamera = std::ptr::null_mut();
            let hr = create_fn(
                MF_VIRTUAL_CAMERA_TYPE_SOFTWARE,
                MF_VIRTUAL_CAMERA_LIFETIME_SESSION,
                MF_VIRTUAL_CAMERA_ACCESS_CURRENT_USER,
                name_w.as_ptr(),
                clsid_w.as_ptr(),
                std::ptr::null(),
                0,
                &mut vcam,
            );
            if hr < 0 || vcam.is_null() {
                return Err(format!("MFCreateVirtualCamera falló (0x{:08X})", hr as u32));
            }
            let hr_start = ((*(*vcam).lp_vtbl).start)(vcam, std::ptr::null_mut());
            if hr_start < 0 {
                let _ = ((*(*vcam).lp_vtbl).shutdown)(vcam);
                let _ = ((*(*vcam).lp_vtbl).release)(vcam);
                return Err(format!("IMFVirtualCamera::Start falló (0x{:08X})", hr_start as u32));
            }
            Ok((vcam, lib))
        })();

        match res {
            Ok((vcam, _lib)) => {
                let _ = ready_tx.send(Ok(()));
                let _ = stop_rx.recv();
                let _ = ((*(*vcam).lp_vtbl).stop)(vcam);
                let _ = ((*(*vcam).lp_vtbl).remove)(vcam);
                let _ = ((*(*vcam).lp_vtbl).shutdown)(vcam);
                let _ = ((*(*vcam).lp_vtbl).release)(vcam);
            }
            Err(e) => {
                let _ = ready_tx.send(Err(e));
            }
        }

        if co_inited {
            CoUninitialize();
        }
    }
}

fn wake_pipe_server() {
    let pipe_w = to_wide(PIPE_NAME);
    unsafe {
        let h = CreateFileW(
            pipe_w.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if h != INVALID_HANDLE_VALUE && !h.is_null() {
            CloseHandle(h);
        }
    }
}

fn write_all(pipe: *mut c_void, data: &[u8]) -> bool {
    let mut off = 0usize;
    while off < data.len() {
        let mut written: u32 = 0;
        let chunk = (data.len() - off).min(1024 * 1024) as u32;
        let ok = unsafe {
            WriteFile(
                pipe,
                data.as_ptr().add(off) as *const c_void,
                chunk,
                &mut written,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || written == 0 {
            return false;
        }
        off += written as usize;
    }
    true
}

fn serve_pipe_client(
    pipe: *mut c_void,
    frame: Arc<Mutex<SharedPipeFrame>>,
    pipe_clients: Arc<AtomicU32>,
    stop_flag: Arc<AtomicBool>,
    last_pull_ms: Arc<AtomicU64>,
    epoch: Instant,
) {
    pipe_clients.fetch_add(1, Ordering::Relaxed);
    let mut local_buf: Vec<u8> = Vec::new();
    while !stop_flag.load(Ordering::Relaxed) {
        let mut req = [0u8; 1];
        let mut got: u32 = 0;
        let ok = unsafe {
            ReadFile(
                pipe,
                req.as_mut_ptr() as *mut c_void,
                1,
                &mut got,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || got == 0 || stop_flag.load(Ordering::Relaxed) {
            break;
        }

        let now_ms = (epoch.elapsed().as_millis() as u64).max(1);
        last_pull_ms.store(now_ms, Ordering::Relaxed);

        let (w, h) = {
            let f = frame.lock().unwrap();
            if f.width > 0 && f.height > 0 && !f.nv12.is_empty() {
                if local_buf.len() != f.nv12.len() {
                    local_buf.resize(f.nv12.len(), 128);
                }
                local_buf.copy_from_slice(&f.nv12);
                (f.width, f.height)
            } else {
                local_buf.clear();
                (0, 0)
            }
        };

        let hdr = PipeFrameHeader {
            magic: FRAME_MAGIC_NV12,
            width: w,
            height: h,
            payload_bytes: local_buf.len() as u32,
        };
        let hdr_bytes = unsafe {
            std::slice::from_raw_parts(
                &hdr as *const PipeFrameHeader as *const u8,
                std::mem::size_of::<PipeFrameHeader>(),
            )
        };
        if !write_all(pipe, hdr_bytes) {
            break;
        }
        if !local_buf.is_empty() && !write_all(pipe, &local_buf) {
            break;
        }
    }
    pipe_clients.fetch_sub(1, Ordering::Relaxed);
    unsafe {
        DisconnectNamedPipe(pipe);
        CloseHandle(pipe);
    }
}

fn run_pipe_server(
    frame: Arc<Mutex<SharedPipeFrame>>,
    pipe_clients: Arc<AtomicU32>,
    stop_flag: Arc<AtomicBool>,
    last_pull_ms: Arc<AtomicU64>,
    epoch: Instant,
) {
    let pipe_w = to_wide(PIPE_NAME);
    // Permitir acceso a LOCAL SERVICE (svchost FrameServer), SYSTEM y usuarios autenticados.
    let sddl_w = to_wide("D:(A;;GRGW;;;LS)(A;;GRGW;;;SY)(A;;GRGW;;;AU)");
    let mut sd: *mut c_void = std::ptr::null_mut();
    let has_sd = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_w.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        ) != 0
    };

    while !stop_flag.load(Ordering::Relaxed) {
        let mut sa = SecurityAttributes {
            n_length: std::mem::size_of::<SecurityAttributes>() as u32,
            lp_security_descriptor: if has_sd { sd } else { std::ptr::null_mut() },
            b_inherit_handle: 0,
        };
        let pipe = unsafe {
            CreateNamedPipeW(
                pipe_w.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                1024 * 1024,
                4096,
                0,
                if has_sd { &mut sa } else { std::ptr::null_mut() },
            )
        };
        if pipe == INVALID_HANDLE_VALUE || pipe.is_null() {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }

        let connected = unsafe {
            ConnectNamedPipe(pipe, std::ptr::null_mut()) != 0
                || GetLastError() == ERROR_PIPE_CONNECTED
        };
        if !connected || stop_flag.load(Ordering::Relaxed) {
            unsafe {
                CloseHandle(pipe);
            }
            continue;
        }

        let pipe_usize = pipe as usize;
        let frame_c = frame.clone();
        let clients_c = pipe_clients.clone();
        let stop_c = stop_flag.clone();
        let pull_c = last_pull_ms.clone();
        let _ = std::thread::Builder::new()
            .name("vcam-mf-client".into())
            .spawn(move || {
                serve_pipe_client(pipe_usize as *mut c_void, frame_c, clients_c, stop_c, pull_c, epoch)
            });
    }

    if has_sd && !sd.is_null() {
        unsafe {
            LocalFree(sd);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vtable_and_shm_offsets_match_cpp_abi() {
        let ptr_size = std::mem::size_of::<*const c_void>();
        // IUnknown (3) + IMFAttributes (30) + IMFVirtualCamera (11) = 44 slots
        assert_eq!(std::mem::size_of::<ImfVirtualCameraVtbl>(), 44 * ptr_size);
        assert_eq!(std::mem::size_of::<PipeFrameHeader>(), 16);
        assert_eq!(std::mem::offset_of!(ImfVirtualCameraVtbl, release), 2 * ptr_size);
        assert_eq!(std::mem::offset_of!(ImfVirtualCameraVtbl, start), 36 * ptr_size);
        assert_eq!(std::mem::offset_of!(ImfVirtualCameraVtbl, stop), 37 * ptr_size);
        assert_eq!(std::mem::offset_of!(ImfVirtualCameraVtbl, remove), 38 * ptr_size);
        assert_eq!(std::mem::offset_of!(ImfVirtualCameraVtbl, shutdown), 43 * ptr_size);

        // ABI exacta de memoria compartida NV12 (debe coincidir con ScrcpyVirtualCamMF.cpp)
        assert_eq!(std::mem::size_of::<ShmSlotMeta>(), 32);
        assert_eq!(std::mem::size_of::<ShmHeader>(), 128);
        assert_eq!(std::mem::offset_of!(ShmHeader, flags), 12);
        assert_eq!(std::mem::offset_of!(ShmHeader, active_slot), 16);
        assert_eq!(std::mem::offset_of!(ShmHeader, producer_heartbeat), 24);
        assert_eq!(std::mem::offset_of!(ShmHeader, consumer_heartbeat), 32);
        assert_eq!(std::mem::offset_of!(ShmHeader, slots), 64);
    }

    #[test]
    fn shm_ping_pong_writer_publishes_tear_free_nv12() {
        let tmp = std::env::temp_dir().join(format!("scrcpy_shm_test_{}.bin", std::process::id()));
        {
            let writer = ShmFrameWriter::open_at(&tmp).expect("open temp SHM");
            let payload = vec![0x5Au8; 64 * 48 * 3 / 2];
            assert!(writer.write_nv12(64, 48, &payload, 2));
            let hdr = writer.header();
            assert_eq!(hdr.magic, SHM_MAGIC);
            assert_eq!(hdr.version, SHM_VERSION);
            assert_eq!(hdr.flags.load(Ordering::Acquire), 1);
            let idx = (hdr.active_slot.load(Ordering::Acquire) & 1) as usize;
            assert_eq!(idx, 1);
            assert_eq!(hdr.slots[idx].seq.load(Ordering::Acquire) & 1, 0);
            assert_eq!(hdr.slots[idx].width, 64);
            assert_eq!(hdr.slots[idx].height, 48);
            assert_eq!(hdr.slots[idx].payload_bytes as usize, payload.len());
            // Segundo frame alterna al slot 0
            assert!(writer.write_nv12(64, 48, &payload, 3));
            assert_eq!(hdr.active_slot.load(Ordering::Acquire) & 1, 0);
        }
        let _ = std::fs::remove_file(&tmp);
    }
}
