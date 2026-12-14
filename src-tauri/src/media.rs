//! Capturas de pantalla, rutas de grabación, selector nativo de archivos y envío
//! de archivos / instalación de APKs hacia dispositivos Android vía ADB.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::process::Command;
use tokio::time::timeout;

use crate::adb::is_valid_serial;
use crate::tools::{find_adb, sanitize_host_cmd};

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

#[derive(Debug, Clone, Serialize)]
pub struct MediaFileResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SendFileResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(rename = "remotePath", skip_serializing_if = "Option::is_none")]
    pub remote_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn no_window(cmd: &mut Command) -> &mut Command {
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

/// Convierte días desde época Unix (1970-01-01) a `(año, mes, día)` (algoritmo civil de Hinnant).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

/// Sello compacto `YYYYMMDD_HHMMSS` en UTC para nombres únicos de capturas/vídeos.
pub fn timestamp_stamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_unix_stamp(secs)
}

fn format_unix_stamp(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    format!("{y:04}{m:02}{d:02}_{hh:02}{mm:02}{ss:02}")
}

fn user_home() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

pub fn pictures_dir() -> PathBuf {
    #[cfg(not(target_os = "windows"))]
    if let Some(p) = std::env::var_os("XDG_PICTURES_DIR") {
        let pb = PathBuf::from(p);
        if pb.is_absolute() {
            return pb.join("scrcpy GUI");
        }
    }
    user_home().join("Pictures").join("scrcpy GUI")
}

pub fn videos_dir() -> PathBuf {
    #[cfg(not(target_os = "windows"))]
    if let Some(p) = std::env::var_os("XDG_VIDEOS_DIR") {
        let pb = PathBuf::from(p);
        if pb.is_absolute() {
            return pb.join("scrcpy GUI");
        }
    }
    user_home().join("Videos").join("scrcpy GUI")
}

/// Captura la pantalla actual del teléfono en PNG sin pérdida (`adb exec-out screencap -p`).
pub async fn take_android_screenshot(serial: &str) -> MediaFileResult {
    if !is_valid_serial(serial) {
        return MediaFileResult {
            ok: false,
            path: None,
            folder: None,
            filename: None,
            error: Some("Serial no válido".into()),
        };
    }
    let Some(adb) = find_adb() else {
        return MediaFileResult {
            ok: false,
            path: None,
            folder: None,
            filename: None,
            error: Some("ADB no encontrado".into()),
        };
    };

    let mut cmd = Command::new(&adb);
    sanitize_host_cmd(&mut cmd);
    no_window(&mut cmd);
    cmd.args(["-s", serial, "exec-out", "screencap", "-p"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let out = match timeout(Duration::from_secs(12), cmd.output()).await {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => {
            return MediaFileResult {
                ok: false,
                path: None,
                folder: None,
                filename: None,
                error: Some(format!("No se pudo ejecutar adb screencap: {e}")),
            };
        }
        Err(_) => {
            return MediaFileResult {
                ok: false,
                path: None,
                folder: None,
                filename: None,
                error: Some("Tiempo de espera agotado al capturar la pantalla".into()),
            };
        }
    };

    if !out.status.success() || out.stdout.len() < 8 || &out.stdout[..8] != PNG_MAGIC {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return MediaFileResult {
            ok: false,
            path: None,
            folder: None,
            filename: None,
            error: Some(if err.is_empty() {
                "El teléfono no devolvió una imagen PNG válida (puede estar bloqueado en una pantalla protegida)".into()
            } else {
                err
            }),
        };
    }

    let folder = pictures_dir();
    if let Err(e) = std::fs::create_dir_all(&folder) {
        return MediaFileResult {
            ok: false,
            path: None,
            folder: None,
            filename: None,
            error: Some(format!("No se pudo crear la carpeta de capturas: {e}")),
        };
    }
    let filename = format!("captura_{}.png", timestamp_stamp());
    let path = folder.join(&filename);
    if let Err(e) = std::fs::write(&path, &out.stdout) {
        return MediaFileResult {
            ok: false,
            path: None,
            folder: None,
            filename: None,
            error: Some(format!("No se pudo guardar la captura: {e}")),
        };
    }

    MediaFileResult {
        ok: true,
        path: Some(path.to_string_lossy().to_string()),
        folder: Some(folder.to_string_lossy().to_string()),
        filename: Some(filename),
        error: None,
    }
}

/// Prepara la carpeta de Vídeos y devuelve la ruta `.mp4` para una nueva grabación.
pub fn next_recording_path() -> Result<(PathBuf, PathBuf, String), String> {
    let folder = videos_dir();
    std::fs::create_dir_all(&folder)
        .map_err(|e| format!("No se pudo crear la carpeta de grabaciones: {e}"))?;
    let filename = format!("grabacion_{}.mp4", timestamp_stamp());
    let path = folder.join(&filename);
    Ok((path, folder, filename))
}

/// Envía un archivo a `/sdcard/Download/` o instala un `.apk` con `adb install -r`.
pub async fn send_file_to_device(serial: &str, local_path: &str) -> SendFileResult {
    if !is_valid_serial(serial) {
        return SendFileResult {
            ok: false,
            kind: None,
            filename: None,
            remote_path: None,
            error: Some("Serial no válido".into()),
        };
    }
    let path = Path::new(local_path);
    if !path.is_file() {
        return SendFileResult {
            ok: false,
            kind: None,
            filename: None,
            remote_path: None,
            error: Some("El archivo seleccionado no existe".into()),
        };
    }
    let Some(adb) = find_adb() else {
        return SendFileResult {
            ok: false,
            kind: None,
            filename: None,
            remote_path: None,
            error: Some("ADB no encontrado".into()),
        };
    };

    let filename = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "archivo".into());
    let is_apk = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("apk"));

    if is_apk {
        let mut cmd = Command::new(&adb);
        sanitize_host_cmd(&mut cmd);
        no_window(&mut cmd);
        cmd.args(["-s", serial, "install", "-r", local_path])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        match timeout(Duration::from_secs(90), cmd.output()).await {
            Ok(Ok(out)) if out.status.success() => SendFileResult {
                ok: true,
                kind: Some("apk".into()),
                filename: Some(filename),
                remote_path: None,
                error: None,
            },
            Ok(Ok(out)) => {
                let err = format!(
                    "{} {}",
                    String::from_utf8_lossy(&out.stderr).trim(),
                    String::from_utf8_lossy(&out.stdout).trim()
                )
                .trim()
                .to_string();
                SendFileResult {
                    ok: false,
                    kind: Some("apk".into()),
                    filename: Some(filename),
                    remote_path: None,
                    error: Some(if err.is_empty() {
                        "No se pudo instalar el APK".into()
                    } else {
                        err
                    }),
                }
            }
            Ok(Err(e)) => SendFileResult {
                ok: false,
                kind: Some("apk".into()),
                filename: Some(filename),
                remote_path: None,
                error: Some(format!("Error ejecutando adb install: {e}")),
            },
            Err(_) => SendFileResult {
                ok: false,
                kind: Some("apk".into()),
                filename: Some(filename),
                remote_path: None,
                error: Some("Tiempo de espera agotado instalando el APK".into()),
            },
        }
    } else {
        let remote = format!("/sdcard/Download/{filename}");
        let mut cmd = Command::new(&adb);
        sanitize_host_cmd(&mut cmd);
        no_window(&mut cmd);
        cmd.args(["-s", serial, "push", local_path, &remote])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        match timeout(Duration::from_secs(120), cmd.output()).await {
            Ok(Ok(out)) if out.status.success() => {
                // Avisar a MediaScanner para que fotos/vídeos aparezcan al instante en Galería.
                let uri = format!("file://{remote}");
                let mut scan = Command::new(&adb);
                sanitize_host_cmd(&mut scan);
                no_window(&mut scan);
                scan.args([
                    "-s",
                    serial,
                    "shell",
                    "am",
                    "broadcast",
                    "-a",
                    "android.intent.action.MEDIA_SCANNER_SCAN_FILE",
                    "-d",
                    &uri,
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
                let _ = timeout(Duration::from_secs(3), scan.output()).await;

                SendFileResult {
                    ok: true,
                    kind: Some("file".into()),
                    filename: Some(filename),
                    remote_path: Some(remote),
                    error: None,
                }
            }
            Ok(Ok(out)) => {
                let err = format!(
                    "{} {}",
                    String::from_utf8_lossy(&out.stderr).trim(),
                    String::from_utf8_lossy(&out.stdout).trim()
                )
                .trim()
                .to_string();
                SendFileResult {
                    ok: false,
                    kind: Some("file".into()),
                    filename: Some(filename),
                    remote_path: None,
                    error: Some(if err.is_empty() {
                        "No se pudo enviar el archivo".into()
                    } else {
                        err
                    }),
                }
            }
            Ok(Err(e)) => SendFileResult {
                ok: false,
                kind: Some("file".into()),
                filename: Some(filename),
                remote_path: None,
                error: Some(format!("Error ejecutando adb push: {e}")),
            },
            Err(_) => SendFileResult {
                ok: false,
                kind: Some("file".into()),
                filename: Some(filename),
                remote_path: None,
                error: Some("Tiempo de espera agotado enviando el archivo".into()),
            },
        }
    }
}

/// Abre una carpeta o archivo local con el explorador predeterminado del sistema.
pub fn open_local_path(path: &str) -> Result<(), String> {
    let p = Path::new(path);
    if !p.exists() {
        return Err("La ruta no existe".into());
    }
    open::that_detached(p).map_err(|e| format!("No se pudo abrir la ruta: {e}"))
}

// ── Selector nativo de archivos (sin dependencias extra) ──────────────────

#[cfg(target_os = "windows")]
mod win_picker {
    use std::ffi::c_void;

    const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;

    #[repr(C)]
    pub(super) struct OpenFileNameW {
        pub l_struct_size: u32,
        pub hwnd_owner: *mut c_void,
        pub h_instance: *mut c_void,
        pub lpstr_filter: *const u16,
        pub lpstr_custom_filter: *mut u16,
        pub n_max_cust_filter: u32,
        pub n_filter_index: u32,
        pub lpstr_file: *mut u16,
        pub n_max_file: u32,
        pub lpstr_file_title: *mut u16,
        pub n_max_file_title: u32,
        pub lpstr_initial_dir: *const u16,
        pub lpstr_title: *const u16,
        pub flags: u32,
        pub n_file_offset: u16,
        pub n_file_extension: u16,
        pub lpstr_def_ext: *const u16,
        pub l_cust_data: isize,
        pub lpfn_hook: *const c_void,
        pub lp_template_name: *const u16,
        pub pv_reserved: *mut c_void,
        pub dw_reserved: u32,
        pub flags_ex: u32,
    }

    #[link(name = "comdlg32")]
    unsafe extern "system" {
        fn GetOpenFileNameW(lpofn: *mut OpenFileNameW) -> i32;
    }

    pub fn pick_file() -> Result<Option<String>, String> {
        let mut buf = vec![0u16; 32_768];
        let filter: Vec<u16> = "Todos los archivos y APKs (*.*)\0*.*\0Aplicaciones Android (*.apk)\0*.apk\0Imágenes y vídeos\0*.png;*.jpg;*.jpeg;*.webp;*.mp4;*.mkv\0\0"
            .encode_utf16()
            .collect();
        let title: Vec<u16> = "Enviar archivo o instalar APK en Android\0"
            .encode_utf16()
            .collect();

        let mut ofn = OpenFileNameW {
            l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
            hwnd_owner: std::ptr::null_mut(),
            h_instance: std::ptr::null_mut(),
            lpstr_filter: filter.as_ptr(),
            lpstr_custom_filter: std::ptr::null_mut(),
            n_max_cust_filter: 0,
            n_filter_index: 1,
            lpstr_file: buf.as_mut_ptr(),
            n_max_file: buf.len() as u32,
            lpstr_file_title: std::ptr::null_mut(),
            n_max_file_title: 0,
            lpstr_initial_dir: std::ptr::null(),
            lpstr_title: title.as_ptr(),
            flags: OFN_PATHMUSTEXIST | OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR,
            n_file_offset: 0,
            n_file_extension: 0,
            lpstr_def_ext: std::ptr::null(),
            l_cust_data: 0,
            lpfn_hook: std::ptr::null(),
            lp_template_name: std::ptr::null(),
            pv_reserved: std::ptr::null_mut(),
            dw_reserved: 0,
            flags_ex: 0,
        };

        let ok = unsafe { GetOpenFileNameW(&mut ofn) };
        if ok == 0 {
            return Ok(None);
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Ok(Some(String::from_utf16_lossy(&buf[..end])))
    }
}

pub async fn pick_file_dialog() -> Result<Option<String>, String> {
    #[cfg(target_os = "windows")]
    {
        tokio::task::spawn_blocking(win_picker::pick_file)
            .await
            .map_err(|e| format!("Error abriendo el selector de archivos: {e}"))?
    }
    #[cfg(not(target_os = "windows"))]
    {
        for (bin, args) in [
            ("zenity", vec!["--file-selection", "--title=Enviar archivo o instalar APK"]),
            ("kdialog", vec!["--getopenfilename", ".", "Todos los archivos (*)"]),
        ] {
            let mut cmd = Command::new(bin);
            sanitize_host_cmd(&mut cmd);
            cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
            if let Ok(out) = cmd.output().await {
                if out.status.success() {
                    let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    return Ok(if p.is_empty() { None } else { Some(p) });
                }
                // Código 1 = cancelado por el usuario (no es un error).
                return Ok(None);
            }
        }
        Err("Instala zenity o kdialog para elegir archivos, o arrástralos directamente a la ventana de pantalla.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_unix_timestamps_accurately() {
        // 2026-12-14 16:30:05 UTC
        assert_eq!(format_unix_stamp(0), "19700101_000000");
        assert_eq!(format_unix_stamp(1_700_000_000), "20231114_221320");
    }

    #[cfg(all(target_os = "windows", target_pointer_width = "64"))]
    #[test]
    fn openfilename_struct_size_matches_win64_abi() {
        assert_eq!(std::mem::size_of::<win_picker::OpenFileNameW>(), 152);
    }
}
