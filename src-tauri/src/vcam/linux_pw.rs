//! Cliente PipeWire 0.3 dinámico (cero `sudo`, compatible con Secure Boot) para cámara virtual Linux.
//!
//! Carga `libpipewire-0.3.so.0` mediante `dlopen` en tiempo de ejecución a través
//! de `linux_pw_shim.c` (sin dependencia dura en `ldd`, seguro para `.AppImage` y `.deb`).
//! Publica el nodo `scrcpy Camera` (`media.class=Video/Source`, `media.role=Camera`)
//! negociando `NV12` nativo (y `BGRx` de respaldo) y detectando consumidores activos en tiempo real.

use std::ffi::CString;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

pub const PW_CAM_NODE_NAME: &str = "scrcpy-camera";
pub const PW_CAM_FRIENDLY_NAME: &str = "scrcpy Camera";

#[cfg(has_pipewire_headers)]
#[repr(C)]
struct ScrcpyPwStream {
    _opaque: [u8; 0],
}

#[cfg(has_pipewire_headers)]
unsafe extern "C" {
    fn scrcpy_pw_has_runtime() -> std::ffi::c_int;
    fn scrcpy_pw_create(
        node_name: *const std::ffi::c_char,
        description: *const std::ffi::c_char,
        width: u32,
        height: u32,
        fps: u32,
    ) -> *mut ScrcpyPwStream;
    fn scrcpy_pw_push_nv12(
        s: *mut ScrcpyPwStream,
        nv12: *const u8,
        len: usize,
        width: u32,
        height: u32,
        color_flags: u32,
    ) -> std::ffi::c_int;
    fn scrcpy_pw_is_streaming(s: *const ScrcpyPwStream) -> std::ffi::c_int;
    fn scrcpy_pw_is_failed(s: *const ScrcpyPwStream) -> std::ffi::c_int;
    fn scrcpy_pw_destroy(s: *mut ScrcpyPwStream);
}

/// Calcula las rutas candidatas del socket Unix del daemon PipeWire en orden de prioridad.
pub(crate) fn candidate_socket_paths(
    remote: Option<&str>,
    pw_runtime_dir: Option<&str>,
    xdg_runtime_dir: Option<&str>,
    uid: Option<u32>,
) -> Vec<PathBuf> {
    let sock_name = remote
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("pipewire-0");

    if sock_name.starts_with('/') {
        return vec![PathBuf::from(sock_name)];
    }

    let mut out = Vec::new();
    let mut push_unique = |dir: &str| {
        if !dir.is_empty() {
            let p = Path::new(dir).join(sock_name);
            if !out.contains(&p) {
                out.push(p);
            }
        }
    };
    if let Some(d) = pw_runtime_dir {
        push_unique(d);
    }
    if let Some(d) = xdg_runtime_dir {
        push_unique(d);
    }
    if let Some(u) = uid {
        push_unique(&format!("/run/user/{u}"));
    }
    out
}

fn current_uid() -> Option<u32> {
    // Lee Uid efectivo desde /proc/self/status (sin FFI libc extra).
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            return rest.split_whitespace().nth(1).and_then(|s| s.parse::<u32>().ok());
        }
    }
    None
}

/// Comprueba si existe un daemon PipeWire vivo escuchando en su socket de usuario.
pub fn has_live_socket() -> bool {
    let remote = std::env::var("PIPEWIRE_REMOTE").ok();
    let pw_dir = std::env::var("PIPEWIRE_RUNTIME_DIR").ok();
    let xdg_dir = std::env::var("XDG_RUNTIME_DIR").ok();
    let uid = current_uid();
    let paths = candidate_socket_paths(
        remote.as_deref(),
        pw_dir.as_deref(),
        xdg_dir.as_deref(),
        uid,
    );
    paths.into_iter().any(|p| p.exists() && UnixStream::connect(&p).is_ok())
}

/// Comprueba si `libpipewire-0.3.so.0` se carga dinámicamente con todos sus símbolos.
pub fn has_runtime() -> bool {
    #[cfg(has_pipewire_headers)]
    {
        unsafe { scrcpy_pw_has_runtime() != 0 }
    }
    #[cfg(not(has_pipewire_headers))]
    {
        false
    }
}

/// true si PipeWire nativo está disponible y listo para publicar «scrcpy Camera» sin root.
pub fn is_available() -> bool {
    has_live_socket() && has_runtime()
}

/// Sesión activa de cámara virtual PipeWire (`Video/Source`, `media.role=Camera`).
pub struct PipeWireCamSession {
    #[cfg(has_pipewire_headers)]
    raw: *mut ScrcpyPwStream,
}

unsafe impl Send for PipeWireCamSession {}
unsafe impl Sync for PipeWireCamSession {}

impl PipeWireCamSession {
    pub fn start(width: u32, height: u32, fps: u32) -> Result<Self, String> {
        #[cfg(has_pipewire_headers)]
        {
            if !has_live_socket() {
                return Err("El daemon PipeWire no está activo en esta sesión".into());
            }
            if !has_runtime() {
                return Err("No se encontró libpipewire-0.3.so.0 en el sistema".into());
            }
            let node = CString::new(PW_CAM_NODE_NAME).unwrap();
            let desc = CString::new(PW_CAM_FRIENDLY_NAME).unwrap();
            let raw = unsafe { scrcpy_pw_create(node.as_ptr(), desc.as_ptr(), width, height, fps) };
            if raw.is_null() {
                return Err("No se pudo crear el nodo de cámara virtual PipeWire".into());
            }
            Ok(Self { raw })
        }
        #[cfg(not(has_pipewire_headers))]
        {
            let _ = (width, height, fps, CString::new(PW_CAM_NODE_NAME));
            Err("Esta compilación no incluye cabeceras de PipeWire".into())
        }
    }

    pub fn push_nv12(&self, width: u32, height: u32, nv12: &[u8], color_flags: u32) -> bool {
        #[cfg(has_pipewire_headers)]
        {
            unsafe { scrcpy_pw_push_nv12(self.raw, nv12.as_ptr(), nv12.len(), width, height, color_flags) == 0 }
        }
        #[cfg(not(has_pipewire_headers))]
        {
            let _ = (width, height, nv12, color_flags);
            false
        }
    }

    pub fn is_consumer_active(&self) -> bool {
        #[cfg(has_pipewire_headers)]
        {
            unsafe { scrcpy_pw_is_streaming(self.raw) != 0 }
        }
        #[cfg(not(has_pipewire_headers))]
        {
            false
        }
    }

    pub fn is_failed(&self) -> bool {
        #[cfg(has_pipewire_headers)]
        {
            unsafe { scrcpy_pw_is_failed(self.raw) != 0 }
        }
        #[cfg(not(has_pipewire_headers))]
        {
            true
        }
    }
}

impl Drop for PipeWireCamSession {
    fn drop(&mut self) {
        #[cfg(has_pipewire_headers)]
        unsafe {
            if !self.raw.is_null() {
                scrcpy_pw_destroy(self.raw);
                self.raw = std::ptr::null_mut();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_pipewire_socket_candidates_in_priority_order() {
        let paths = candidate_socket_paths(
            None,
            Some("/run/pw"),
            Some("/run/user/1000"),
            Some(1000),
        );
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/run/pw/pipewire-0"),
                PathBuf::from("/run/user/1000/pipewire-0"),
            ]
        );

        let abs = candidate_socket_paths(Some("/tmp/custom-pw"), Some("/run/pw"), None, Some(1000));
        assert_eq!(abs, vec![PathBuf::from("/tmp/custom-pw")]);

        let custom = candidate_socket_paths(Some("pipewire-1"), None, Some("/run/user/1001"), Some(1001));
        assert_eq!(custom, vec![PathBuf::from("/run/user/1001/pipewire-1")]);
    }

    #[cfg(has_pipewire_headers)]
    #[test]
    fn pipewire_runtime_loads_dynamically_when_libpipewire_present() {
        // En CI Ubuntu 24.04 con libpipewire-0.3-dev instalado, dlopen debe resolver los 17 símbolos.
        assert!(has_runtime(), "libpipewire-0.3.so.0 debe cargar dinámicamente sin enlace duro");
    }
}
