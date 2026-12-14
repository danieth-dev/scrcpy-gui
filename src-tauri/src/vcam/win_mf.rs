//! Controlador Windows 11 Media Foundation Virtual Camera (`MFCreateVirtualCamera`).
//!
//! - Carga `mfsensorgroup.dll` dinámicamente en tiempo de ejecución (late-binding)
//!   para que Windows 10 siga arrancando sin errores y use Unity Capture.
//! - Crea la cámara virtual «scrcpy Camera» visible en TODAS las apps de Windows 11
//!   (app Cámara nativa, Teams nuevo, WhatsApp Desktop, OBS, Discord, Zoom, navegadores).
//! - Sirve los frames RGBA a `svchost.exe -k Camera` (Session 0, `LOCAL SERVICE`) a
//!   través del Named Pipe `\\.\pipe\ScrcpyGuiCamMF` con DACL explícito Session 0 ↔ Session 1.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use libloading::Library;

pub const MF_VCAM_CLSID: &str = "{7D3E4A10-9B2C-4E5F-8A11-5C72C9F00101}";
pub const MF_VCAM_FRIENDLY_NAME: &str = "scrcpy Camera";
const PIPE_NAME: &str = r"\\.\pipe\ScrcpyGuiCamMF";
const FRAME_MAGIC: u32 = 0x464D_4353; // "SCMF"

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
const OPEN_EXISTING: u32 = 3;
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

/// Vtable parcial de `IMFVirtualCamera` verificada contra `mfvirtualcamera.h` (SDK 10.0.26100.0):
/// - IUnknown: slots 0..=2 (QueryInterface, AddRef, Release)
/// - IMFAttributes: slots 3..=32 (30 métodos)
/// - IMFVirtualCamera: slots 33..=43 (AddDeviceSourceInfo, AddProperty, AddRegistryEntry,
///   Start [36], Stop [37], Remove [38], GetMediaSource, SendCameraProperty,
///   CreateSyncEvent, CreateSyncSemaphore, Shutdown [43])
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

#[derive(Default)]
struct SharedFrame {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// Sesión activa de cámara virtual Media Foundation (`scrcpy Camera`).
/// Mantiene vivo el objeto `IMFVirtualCamera` y el servidor Named Pipe.
pub struct MfVirtualCamSession {
    frame: Arc<Mutex<SharedFrame>>,
    stop_flag: Arc<AtomicBool>,
    last_pull_ms: Arc<AtomicU64>,
    epoch: Instant,
    vcam_stop_tx: Option<mpsc::SyncSender<()>>,
    pipe_thread: Option<std::thread::JoinHandle<()>>,
    vcam_thread: Option<std::thread::JoinHandle<()>>,
}

impl MfVirtualCamSession {
    pub fn start(friendly_name: &str) -> Result<Self, String> {
        let frame = Arc::new(Mutex::new(SharedFrame::default()));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let last_pull_ms = Arc::new(AtomicU64::new(0));
        let epoch = Instant::now();

        // 1. Arrancar primero el servidor Named Pipe para que FrameServer pueda
        //    conectarse en cuanto `IMFVirtualCamera::Start` publique la cámara.
        let frame_p = frame.clone();
        let stop_p = stop_flag.clone();
        let pull_p = last_pull_ms.clone();
        let pipe_thread = std::thread::Builder::new()
            .name("vcam-mf-pipe".into())
            .spawn(move || run_pipe_server(frame_p, stop_p, pull_p, epoch))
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
                frame,
                stop_flag,
                last_pull_ms,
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

    /// Entrega el último frame RGBA sin bloquear al decodificador (`try_lock`).
    pub fn push_frame(&self, w: u32, h: u32, rgba: &[u8]) {
        if let Ok(mut f) = self.frame.try_lock() {
            if f.rgba.len() != rgba.len() {
                f.rgba.resize(rgba.len(), 0);
            }
            f.rgba.copy_from_slice(rgba);
            f.width = w;
            f.height = h;
        }
    }

    /// true si Windows Camera / Teams / Discord / OBS pidió un frame en los últimos 3 s.
    pub fn is_consumer_active(&self) -> bool {
        let last = self.last_pull_ms.load(Ordering::Relaxed);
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
                // Esperar hasta que la sesión termine.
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
    frame: Arc<Mutex<SharedFrame>>,
    stop_flag: Arc<AtomicBool>,
    last_pull_ms: Arc<AtomicU64>,
    epoch: Instant,
) {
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
            if f.width > 0 && f.height > 0 && !f.rgba.is_empty() {
                if local_buf.len() != f.rgba.len() {
                    local_buf.resize(f.rgba.len(), 0);
                }
                local_buf.copy_from_slice(&f.rgba);
                (f.width, f.height)
            } else {
                local_buf.clear();
                (0, 0)
            }
        };

        let hdr = PipeFrameHeader {
            magic: FRAME_MAGIC,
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
    unsafe {
        DisconnectNamedPipe(pipe);
        CloseHandle(pipe);
    }
}

fn run_pipe_server(
    frame: Arc<Mutex<SharedFrame>>,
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
        let stop_c = stop_flag.clone();
        let pull_c = last_pull_ms.clone();
        let _ = std::thread::Builder::new()
            .name("vcam-mf-client".into())
            .spawn(move || serve_pipe_client(pipe_usize as *mut c_void, frame_c, stop_c, pull_c, epoch));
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
    fn vtable_offsets_match_mfvirtualcamera_h() {
        let ptr_size = std::mem::size_of::<*const c_void>();
        // IUnknown (3) + IMFAttributes (30) + IMFVirtualCamera (11) = 44 slots
        assert_eq!(std::mem::size_of::<ImfVirtualCameraVtbl>(), 44 * ptr_size);
        assert_eq!(std::mem::size_of::<PipeFrameHeader>(), 16);
        assert_eq!(std::mem::offset_of!(ImfVirtualCameraVtbl, release), 2 * ptr_size);
        assert_eq!(std::mem::offset_of!(ImfVirtualCameraVtbl, start), 36 * ptr_size);
        assert_eq!(std::mem::offset_of!(ImfVirtualCameraVtbl, stop), 37 * ptr_size);
        assert_eq!(std::mem::offset_of!(ImfVirtualCameraVtbl, remove), 38 * ptr_size);
        assert_eq!(std::mem::offset_of!(ImfVirtualCameraVtbl, shutdown), 43 * ptr_size);
    }
}
