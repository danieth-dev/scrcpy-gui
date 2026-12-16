//! Capacidades reales del dispositivo + resolución de perfil de cámara.
//!
//! Los ajustes de la UI son *deseos* (1080p, 60 fps, AV1…). Este módulo consulta
//! al teléfono qué puede hacer de verdad (cámaras, tamaños, fps, zoom,
//! codificadores hardware) y traduce los deseos a una configuración concreta
//! que el dispositivo soporta, sin forzarlo (nada de codificadores por
//! software). Lo usan tanto la cámara en ventana (scrcpy.rs) como la cámara
//! virtual (vcam.rs), para que ambas apliquen exactamente lo mismo.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::tools::{find_adb, find_scrcpy, find_scrcpy_server, sanitize_host_cmd};

#[cfg(target_os = "windows")]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;
pub const DEVICE_SERVER_PATH: &str = "/data/local/tmp/scrcpy-server.jar";

// ── Utilidades de proceso compartidas ─────────────────────────────────────

pub fn no_window(cmd: &mut Command) -> &mut Command {
    sanitize_host_cmd(cmd);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

pub async fn run_adb(adb: &Path, args: &[&str]) -> Result<String, String> {
    let out = no_window(Command::new(adb).args(args))
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| format!("Error ejecutando adb: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        Err(format!("adb {}: {}", args.join(" "), stderr.trim()))
    }
}

/// La versión del servidor debe coincidir exactamente con la que se le pasa.
pub async fn scrcpy_version(scrcpy: &Path) -> Result<String, String> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, String>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(v) = cache.lock().unwrap().get(scrcpy) {
        return Ok(v.clone());
    }
    let out = no_window(Command::new(scrcpy).arg("--version"))
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(|e| format!("Error ejecutando scrcpy --version: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    let v = text
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("scrcpy "))
        .and_then(|rest| rest.split_whitespace().next())
        .map(|v| v.to_string())
        .ok_or_else(|| "No se pudo leer la versión de scrcpy".to_string())?;
    cache.lock().unwrap().insert(scrcpy.to_path_buf(), v.clone());
    Ok(v)
}

/// Extrae `(major, minor)` de una versión tipo `"1.25"`, `"2.4"`, `"3.1.1"` o `"4.1"`.
pub fn parse_scrcpy_semver(v: &str) -> (u32, u32) {
    let mut parts = v.trim().trim_start_matches('v').split('.');
    let major = parts
        .next()
        .and_then(|s| s.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok())
        .unwrap_or(0);
    let minor = parts
        .next()
        .and_then(|s| s.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok())
        .unwrap_or(0);
    (major, minor)
}

/// Comprueba si un serial online en `adb devices` corresponde al mismo teléfono Wi-Fi
/// que `hint` (mismo prefijo TLS `adb-<HW>-` o misma IPv4 aunque el puerto haya rotado).
pub fn wifi_serial_matches_hint(online_serial: &str, hint: &str) -> bool {
    let cand = online_serial.trim();
    let orig = hint.trim();
    if cand.is_empty() || orig.is_empty() {
        return false;
    }
    if cand == orig {
        return true;
    }
    if let (Some(p1), Some(p2)) = (crate::mdns::tls_hw_prefix(cand), crate::mdns::tls_hw_prefix(orig))
        && p1 == p2
    {
        return true;
    }
    fn ip_of(s: &str) -> Option<&str> {
        if s.contains("._adb-tls-") {
            return None;
        }
        let (host, _) = s.rsplit_once(':')?;
        if host.is_empty() { None } else { Some(host) }
    }
    if let (Some(h1), Some(h2)) = (ip_of(cand), ip_of(orig))
        && h1 == h2
    {
        return true;
    }
    false
}

/// Espera a que el teléfono vuelva a estar disponible en adb (tras un corte de
/// USB, un cambio de cargador, bloqueo de pantalla o rotación de puerto Wi-Fi mDNS).
/// Devuelve el serial vivo con el que quedó conectado (`Some(live_serial)`).
pub async fn wait_for_device_resolving(adb: &Path, serial: &str, timeout: Duration) -> Option<String> {
    let wifi = is_wifi_serial(serial);
    let is_ip = serial.contains(':') && !serial.contains("._adb-tls-connect");
    let deadline = std::time::Instant::now() + timeout;
    let mut attempt_idx = 0u32;

    while std::time::Instant::now() < deadline {
        // 1. Vía rápida: el mismo serial volvió online.
        if let Ok(state) = run_adb(adb, &["-s", serial, "get-state"]).await
            && state.trim() == "device"
        {
            return Some(serial.to_string());
        }

        if wifi {
            // 2. Desatascar sesiones Wi-Fi en estado offline.
            let _ = run_adb(adb, &["reconnect", "offline"]).await;

            // 3. Comprobar si el teléfono ya apareció online bajo otro puerto/formato en `adb devices`.
            if let Ok(devs_out) = run_adb(adb, &["devices"]).await {
                for line in devs_out.lines().skip(1) {
                    let mut parts = line.split_whitespace();
                    let Some(s) = parts.next() else { continue };
                    let Some(st) = parts.next() else { continue };
                    if st == "device" && wifi_serial_matches_hint(s, serial) {
                        return Some(s.to_string());
                    }
                }
            }

            // 4. Descubrimiento activo mDNS (`adb mdns services` + consulta multicast `mdns-sd` + último endpoint conocido).
            let candidates = crate::mdns::find_wifi_candidates_for(serial).await;
            for cand in candidates {
                if std::time::Instant::now() >= deadline {
                    break;
                }
                if is_ip && cand.endpoint != serial {
                    let _ = run_adb(adb, &["disconnect", serial]).await;
                }
                let _ = run_adb(adb, &["connect", &cand.endpoint]).await;

                // Si adb lo mapeó de vuelta al serial TLS original, preferirlo; si no, usar `ip:puerto`.
                if let Ok(state) = run_adb(adb, &["-s", serial, "get-state"]).await
                    && state.trim() == "device"
                {
                    return Some(serial.to_string());
                }
                if let Ok(state) = run_adb(adb, &["-s", &cand.endpoint, "get-state"]).await
                    && state.trim() == "device"
                {
                    return Some(cand.endpoint);
                }
            }

            // Si en el primer ciclo aún no había candidatos mDNS para un serial IP directo, reintentar su IP.
            if attempt_idx == 0 && is_ip {
                let _ = run_adb(adb, &["connect", serial]).await;
                if let Ok(state) = run_adb(adb, &["-s", serial, "get-state"]).await
                    && state.trim() == "device"
                {
                    return Some(serial.to_string());
                }
            }
        }

        attempt_idx = attempt_idx.saturating_add(1);
        tokio::time::sleep(Duration::from_millis(900)).await;
    }
    None
}

/// Espera a que el teléfono vuelva a estar disponible en adb. Devuelve true si volvió.
pub async fn wait_for_device(adb: &Path, serial: &str, timeout: Duration) -> bool {
    wait_for_device_resolving(adb, serial, timeout).await.is_some()
}

/// Rutas necesarias para hablar con el servidor scrcpy.
pub struct Tools {
    pub scrcpy: PathBuf,
    pub adb: PathBuf,
    pub server: PathBuf,
}

pub fn tools() -> Result<Tools, String> {
    let scrcpy = find_scrcpy().ok_or("No se encontró scrcpy (instálalo o añádelo al PATH)")?;
    #[cfg(target_os = "windows")]
    let adb_name = "adb.exe";
    #[cfg(not(target_os = "windows"))]
    let adb_name = "adb";
    let adb = find_adb()
        .or_else(|| scrcpy.parent().map(|d| d.join(adb_name)).filter(|p| p.is_file()))
        .ok_or("No se encontró adb (instálalo o añádelo al PATH)")?;
    let server = find_scrcpy_server(&scrcpy)
        .ok_or("No se encontró el fichero scrcpy-server junto a scrcpy ni en /usr/share/scrcpy")?;
    Ok(Tools { scrcpy, adb, server })
}

// ── Capacidades del dispositivo ───────────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct CameraInfo {
    pub id: String,
    pub facing: String,
    /// Tamaños soportados (en orientación del sensor: ancho ≥ alto).
    pub sizes: Vec<(u32, u32)>,
    /// fps soportados en modo normal (rango AE fijo).
    pub fps: Vec<u32>,
    #[serde(rename = "zoomMax")]
    pub zoom_max: Option<f32>,
    /// Modo alta velocidad: (tamaño, fps disponibles).
    #[serde(rename = "highSpeed")]
    pub high_speed: Vec<((u32, u32), Vec<u32>)>,
    /// Techo real de fps por tamaño según `availableMinFrameDurations`
    /// (`dumpsys media.camera`, formato PRIVATE=34 o respaldo YUV_420_888=35).
    #[serde(rename = "sizeMaxFps", default, skip_serializing_if = "Vec::is_empty")]
    pub size_max_fps: Vec<((u32, u32), u32)>,
    /// Orientación física del sensor (`android.sensor.orientation`: 0/90/180/270),
    /// es decir, el giro horario necesario para ver la cámara derecha en vertical.
    #[serde(rename = "sensorOrientation", default, skip_serializing_if = "Option::is_none")]
    pub sensor_orientation: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EncoderInfo {
    pub codec: String,
    pub name: String,
    pub hw: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceCaps {
    pub cameras: Vec<CameraInfo>,
    pub encoders: Vec<EncoderInfo>,
    pub display: Option<DisplayInfo>,
}

/// Pantalla del teléfono (tamaño en uso y frecuencias de refresco).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DisplayInfo {
    pub width: u32,
    pub height: u32,
    pub refresh: Vec<u32>,
}

/// Interpreta `wm size` + frecuencias de refresco de `dumpsys display`
/// (`supportedRefreshRates [...]` y `supportedModes`/`DisplayModeRecord` con `fps=` / `vsyncRate=`).
/// Si hay "Override size" (resolución reducida en ajustes del teléfono), manda ese.
pub fn parse_display(out: &str) -> Option<DisplayInfo> {
    let mut physical = None;
    let mut over = None;
    let mut refresh: Vec<u32> = Vec::new();
    let mut push_hz = |f: f32| {
        let hz = f.round() as u32;
        if (24..=240).contains(&hz) && !refresh.contains(&hz) {
            refresh.push(hz);
        }
    };
    for line in out.lines() {
        let l = line.trim();
        if let Some(v) = l.strip_prefix("Physical size:") {
            physical = parse_size(v);
        } else if let Some(v) = l.strip_prefix("Override size:") {
            over = parse_size(v);
        } else if let Some(rest) = l.split("supportedRefreshRates [").nth(1) {
            let list = rest.split(']').next().unwrap_or("");
            for x in list.split(',') {
                if let Ok(f) = x.trim().parse::<f32>() {
                    push_hz(f);
                }
            }
        } else if l.contains("supportedModes") || l.contains("DisplayModeRecord") {
            for key in ["fps=", "vsyncRate="] {
                for seg in l.split(key).skip(1) {
                    let num: String = seg
                        .chars()
                        .take_while(|c| c.is_ascii_digit() || *c == '.')
                        .collect();
                    if let Ok(f) = num.parse::<f32>() {
                        push_hz(f);
                    }
                }
            }
        }
    }
    let (w, h) = over.or(physical)?;
    refresh.sort_unstable_by(|a, b| b.cmp(a));
    if refresh.is_empty() {
        refresh.push(60);
    }
    Some(DisplayInfo { width: w, height: h, refresh })
}

/// Evita codificadores hardware especializados (seguros/DRM, Wi-Fi Display o
/// modo bajo consumo) que suelen rechazar resoluciones normales en algunos chips.
fn is_specialized_encoder(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.contains(".secure")
        || low.contains("secure.")
        || low.contains(".low_power")
        || low.contains("lowpower")
        || low.contains(".wfd")
        || low.contains(".dolby")
        || low.contains(".dv.")
}

impl DeviceCaps {
    pub fn hw_encoder(&self, codec: &str) -> Option<&EncoderInfo> {
        // 1. Preferir codificador Codec2 (`c2.`) hardware estándar
        self.encoders
            .iter()
            .find(|e| e.hw && e.codec == codec && e.name.starts_with("c2.") && !is_specialized_encoder(&e.name))
            // 2. Si no hay `c2.`, cualquier hardware estándar (p. ej. `OMX.qcom...`, `OMX.MTK...`)
            .or_else(|| {
                self.encoders
                    .iter()
                    .find(|e| e.hw && e.codec == codec && !is_specialized_encoder(&e.name))
            })
            // 3. Último recurso: el primer `(hw)` disponible
            .or_else(|| self.encoders.iter().find(|e| e.hw && e.codec == codec))
    }

    pub fn hw_codecs(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for e in self.encoders.iter().filter(|e| e.hw) {
            if !v.contains(&e.codec) {
                v.push(e.codec.clone());
            }
        }
        v
    }
}

fn caps_cache() -> &'static Mutex<HashMap<String, DeviceCaps>> {
    static CACHE: OnceLock<Mutex<HashMap<String, DeviceCaps>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Combinaciones `(serial, camera_id, width, height)` en las que >30 fps falló en
/// tiempo de ejecución (p. ej. `Camera disconnected`): se limita a 30 fps para no
/// repetir el fallo en ese teléfono.
type RejectedFpsKey = (String, String, u32, u32);

fn rejected_fps_cache() -> &'static Mutex<HashMap<RejectedFpsKey, u32>> {
    static CACHE: OnceLock<Mutex<HashMap<RejectedFpsKey, u32>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Registra que esta resolución en esta cámara rechazó `prof.fps` (>30) al arrancar
/// y la limita a 30 fps para los siguientes intentos y para la UI.
pub fn mark_fps_unsupported(serial: &str, prof: &ResolvedProfile) {
    if prof.fps <= 30 {
        return;
    }
    let cam_id = prof.camera_id.clone().unwrap_or_else(|| prof.facing.clone());
    rejected_fps_cache()
        .lock()
        .unwrap()
        .insert((serial.to_string(), cam_id, prof.width, prof.height), 30);
}

fn rejected_fps_cap(serial: Option<&str>, cam: &CameraInfo, size: (u32, u32)) -> Option<u32> {
    let serial = serial?;
    let map = rejected_fps_cache().lock().unwrap();
    map.get(&(serial.to_string(), cam.id.clone(), size.0, size.1))
        .or_else(|| map.get(&(serial.to_string(), cam.facing.clone(), size.0, size.1)))
        .copied()
}

/// ¿El error de arranque sugiere que la cámara rechazó 60 fps / modo alta velocidad
/// (y no un problema de conexión/permiso de ADB)?
pub fn should_retry_lower_fps(err: &str) -> bool {
    let low = err.to_ascii_lowercase();
    !(low.contains("device not found")
        || low.contains("unauthorized")
        || low.contains("offline")
        || low.contains("no such device")
        || low.contains("inicio cancelado"))
}

// ── Metadatos por tamaño desde `dumpsys media.camera` ────────────────────

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CameraDumpExtras {
    /// Techo de fps por resolución según `availableMinFrameDurations`.
    pub size_max_fps: Vec<((u32, u32), u32)>,
    /// Configuraciones de alta velocidad por resolución con rango fijo `[fps, fps]`.
    pub high_speed: Vec<((u32, u32), Vec<u32>)>,
    /// `android.sensor.orientation` (0/90/180/270) leído de `dumpsys media.camera`.
    pub sensor_orientation: Option<u32>,
}

/// Extrae el ID de cámara de una cabecera de información estática de `dumpsys media.camera`:
/// - HAL AIDL/HIDL (Android 13–17): `== Camera HAL device device@1.1/internal/0 (v1.2) static information: ==`
/// - AOSP clásico: `== Camera device 0 static info: ==`, `Device 1 static info:`, `Camera 0 static information:`
fn extract_static_camera_id(line: &str) -> Option<String> {
    let low = line.to_ascii_lowercase();
    if low.contains("dynamic") || low.contains("provider") {
        return None;
    }
    let pos = low.find("static info").or_else(|| low.find("static information"))?;
    let before = line[..pos].trim();

    for tok in before.split_whitespace() {
        if let Some(rest) = tok.strip_prefix("device@")
            && let Some(id) = rest.rsplit('/').next()
        {
            let clean = id.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }

    let tok = before
        .split_whitespace()
        .rev()
        .find(|t| !t.starts_with('(') && !t.ends_with(')'))?
        .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
    if tok.is_empty() {
        return None;
    }
    let tok_low = tok.to_ascii_lowercase();
    if matches!(tok_low.as_str(), "camera" | "device" | "service" | "physical" | "logical" | "hal") {
        return None;
    }
    Some(tok.to_string())
}

fn parse_i64_tokens(line: &str) -> Vec<i64> {
    line.split(|c: char| !c.is_ascii_digit() && c != '-')
        .filter_map(|s| if s.is_empty() || s == "-" { None } else { s.parse::<i64>().ok() })
        .collect()
}

/// Interpreta `adb shell dumpsys media.camera` para obtener:
/// 1) `android.scaler.availableMinFrameDurations` → fps máximos reales por resolución
///    (formato `34` = `PRIVATE` usado por `MediaCodec`, con respaldo `35` = `YUV_420_888`).
/// 2) `android.control.availableHighSpeedVideoConfigurations` → pares exactos
///    `(tamaño, fps)` en modo alta velocidad (corrige el listado global de `scrcpy`).
pub fn parse_camera_dumpsys(out: &str) -> HashMap<String, CameraDumpExtras> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Sec {
        None,
        MinDurations,
        HighSpeed(usize),
        SensorOrientation,
    }

    struct Acc {
        fmt34: HashMap<(u32, u32), u32>,
        fmt35: HashMap<(u32, u32), u32>,
        hs: HashMap<(u32, u32), Vec<u32>>,
        sensor_orientation: Option<u32>,
        buf: Vec<i64>,
    }

    let mut per_cam: HashMap<String, Acc> = HashMap::new();
    let mut current_cam: Option<String> = None;
    let mut sec = Sec::None;

    let flush = |cam_id: &Option<String>, sec: Sec, per_cam: &mut HashMap<String, Acc>| {
        let Some(id) = cam_id.as_deref() else { return };
        let Some(acc) = per_cam.get_mut(id) else { return };
        match sec {
            Sec::MinDurations => {
                for &[fmt, w, h, dur_ns] in acc.buf.as_chunks::<4>().0 {
                    if (fmt != 34 && fmt != 35) || w <= 0 || h <= 0 || dur_ns <= 0 {
                        continue;
                    }
                    let fps = ((1_000_000_000.0 / dur_ns as f64).round() as u32).clamp(1, 240);
                    let key = (w as u32, h as u32);
                    let map = if fmt == 34 { &mut acc.fmt34 } else { &mut acc.fmt35 };
                    map.entry(key).and_modify(|e| *e = (*e).max(fps)).or_insert(fps);
                }
            }
            Sec::HighSpeed(stride_hint) => {
                let stride = if stride_hint > 0 {
                    stride_hint
                } else if acc.buf.len() % 5 == 0 {
                    5
                } else if acc.buf.len() % 4 == 0 {
                    4
                } else {
                    5
                };
                for chunk in acc.buf.chunks_exact(stride) {
                    let (w, h, fmin, fmax) = (chunk[0], chunk[1], chunk[2], chunk[3]);
                    if w <= 0 || h <= 0 || fmin <= 0 || fmax < fmin || fmax > 480 {
                        continue;
                    }
                    // scrcpy fija `CONTROL_AE_TARGET_FPS_RANGE = [fps, fps]`: sólo un rango
                    // fijo (`fmin == fmax`) es usable de forma fiable en alta velocidad.
                    if fmin == fmax {
                        let list = acc.hs.entry((w as u32, h as u32)).or_default();
                        let fps = fmax as u32;
                        if !list.contains(&fps) {
                            list.push(fps);
                        }
                    }
                }
            }
            Sec::SensorOrientation => {
                if let Some(&deg) = acc.buf.first()
                    && matches!(deg, 0 | 90 | 180 | 270)
                {
                    acc.sensor_orientation = Some(deg as u32);
                }
            }
            Sec::None => {}
        }
        acc.buf.clear();
    };

    for raw in out.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(id) = extract_static_camera_id(line) {
            flush(&current_cam, sec, &mut per_cam);
            sec = Sec::None;
            per_cam.entry(id.clone()).or_insert_with(|| Acc {
                fmt34: HashMap::new(),
                fmt35: HashMap::new(),
                hs: HashMap::new(),
                sensor_orientation: None,
                buf: Vec::new(),
            });
            current_cam = Some(id);
            continue;
        }
        if line.starts_with("==") || line.to_ascii_lowercase().contains("dynamic info") {
            flush(&current_cam, sec, &mut per_cam);
            sec = Sec::None;
            current_cam = None;
            continue;
        }

        if current_cam.is_none() {
            continue;
        }

        if line.contains("android.scaler.availableMinFrameDurations") {
            flush(&current_cam, sec, &mut per_cam);
            sec = Sec::MinDurations;
            continue;
        }
        if line.contains("android.control.availableHighSpeedVideoConfigurations") {
            flush(&current_cam, sec, &mut per_cam);
            let hint = if line.contains("[4 x") || line.contains("[4x") {
                4
            } else if line.contains("[5 x") || line.contains("[5x") {
                5
            } else {
                0
            };
            sec = Sec::HighSpeed(hint);
            continue;
        }
        if line.contains("android.sensor.orientation") {
            flush(&current_cam, sec, &mut per_cam);
            sec = Sec::SensorOrientation;
            continue;
        }

        if sec != Sec::None {
            if line.starts_with('[') {
                if let Some(id) = current_cam.as_deref()
                    && let Some(acc) = per_cam.get_mut(id)
                {
                    acc.buf.extend(parse_i64_tokens(line));
                }
            } else {
                // Comienza otra etiqueta de metadatos u otra sección.
                flush(&current_cam, sec, &mut per_cam);
                sec = Sec::None;
            }
        }
    }
    flush(&current_cam, sec, &mut per_cam);

    let mut result = HashMap::new();
    for (id, acc) in per_cam {
        let mut merged_fps: HashMap<(u32, u32), u32> = acc.fmt35;
        for (sz, fps) in acc.fmt34 {
            merged_fps.insert(sz, fps);
        }
        let mut size_max_fps: Vec<((u32, u32), u32)> = merged_fps.into_iter().collect();
        size_max_fps.sort_by_key(|&((w, h), _)| std::cmp::Reverse(w as u64 * h as u64));

        let mut high_speed: Vec<((u32, u32), Vec<u32>)> = acc
            .hs
            .into_iter()
            .map(|(sz, mut fps)| {
                fps.sort_unstable();
                (sz, fps)
            })
            .collect();
        high_speed.sort_by_key(|&((w, h), _)| std::cmp::Reverse(w as u64 * h as u64));

        if !size_max_fps.is_empty() || !high_speed.is_empty() || acc.sensor_orientation.is_some() {
            result.insert(
                id,
                CameraDumpExtras { size_max_fps, high_speed, sensor_orientation: acc.sensor_orientation },
            );
        }
    }
    result
}

/// Incorpora las duraciones por tamaño, configuraciones de alta velocidad y
/// orientación del sensor de `dumpsys media.camera` en `DeviceCaps`.
pub fn merge_camera_dumpsys(caps: &mut DeviceCaps, extras: &HashMap<String, CameraDumpExtras>) {
    for cam in &mut caps.cameras {
        if let Some(ex) = extras.get(&cam.id) {
            if !ex.size_max_fps.is_empty() {
                cam.size_max_fps = ex.size_max_fps.clone();
            }
            if !ex.high_speed.is_empty() {
                cam.high_speed = ex.high_speed.clone();
            }
            if ex.sensor_orientation.is_some() {
                cam.sensor_orientation = ex.sensor_orientation;
            }
        }
    }
}

fn parse_size(s: &str) -> Option<(u32, u32)> {
    let (w, h) = s.trim().split_once('x')?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

fn parse_num_list(s: &str) -> Vec<u32> {
    s.split(',').filter_map(|x| x.trim().parse().ok()).collect()
}

/// Interpreta la salida de `list_encoders=true list_camera_sizes=true`.
pub fn parse_caps(out: &str) -> DeviceCaps {
    let mut cameras: Vec<CameraInfo> = Vec::new();
    let mut encoders = Vec::new();
    let mut in_high_speed = false;

    for raw in out.lines() {
        let line = raw.trim();

        // --video-codec=h264 --video-encoder=c2.vendor.h264.encoder   (hw) [vendor]
        if let Some(rest) = line.strip_prefix("--video-codec=") {
            let codec = rest.split_whitespace().next().unwrap_or("").to_string();
            let name = line
                .split("--video-encoder=")
                .nth(1)
                .and_then(|r| r.split_whitespace().next())
                .unwrap_or("")
                .to_string();
            // Los alias apuntan a otro codificador ya listado.
            if !codec.is_empty() && !name.is_empty() && !line.contains("(alias for") {
                encoders.push(EncoderInfo { codec, name, hw: line.contains("(hw)") });
            }
            continue;
        }

        // --camera-id=0    (back, 4080x3060, fps={15, 20, 24, 30}, zoom-range=[1, 8])
        if let Some(rest) = line.strip_prefix("--camera-id=") {
            in_high_speed = false;
            let id = rest.split_whitespace().next().unwrap_or("").to_string();
            let inside = rest.split_once('(').map(|(_, r)| r.trim_end_matches(')')).unwrap_or("");
            let facing = inside.split(',').next().unwrap_or("").trim().to_string();
            let fps = inside
                .split_once("fps={")
                .and_then(|(_, r)| r.split_once('}'))
                .map(|(l, _)| parse_num_list(l))
                .unwrap_or_default();
            let zoom_max = inside
                .split_once("zoom-range=[")
                .and_then(|(_, r)| r.split_once(']'))
                .and_then(|(l, _)| l.split(',').nth(1))
                .and_then(|m| m.trim().parse::<f32>().ok());
            cameras.push(CameraInfo {
                id,
                facing,
                sizes: vec![],
                fps,
                zoom_max,
                high_speed: vec![],
                size_max_fps: vec![],
                sensor_orientation: None,
            });
            continue;
        }

        if line.starts_with("High speed capture") {
            in_high_speed = true;
            continue;
        }

        // - 1920x1080            |   - 1280x720 (fps={120, 240})
        if let Some(rest) = line.strip_prefix("- ") {
            let Some(cam) = cameras.last_mut() else { continue };
            let size_txt = rest.split_whitespace().next().unwrap_or("");
            let Some(size) = parse_size(size_txt) else { continue };
            if in_high_speed {
                let fps = rest
                    .split_once("fps={")
                    .and_then(|(_, r)| r.split_once('}'))
                    .map(|(l, _)| parse_num_list(l))
                    .unwrap_or_default();
                cam.high_speed.push((size, fps));
            } else {
                cam.sizes.push(size);
            }
        }
    }

    DeviceCaps { cameras, encoders, display: None }
}

/// Consulta (y cachea) las capacidades del dispositivo. ~1-2 s la primera vez.
pub async fn device_caps(serial: &str) -> Result<DeviceCaps, String> {
    if let Some(c) = caps_cache().lock().unwrap().get(serial) {
        return Ok(c.clone());
    }
    let t = tools()?;
    let version = scrcpy_version(&t.scrcpy).await?;
    let ver = parse_scrcpy_semver(&version);
    let mut caps = if ver >= (2, 0) {
        let server = t.server.to_string_lossy().to_string();
        run_adb(&t.adb, &["-s", serial, "push", &server, DEVICE_SERVER_PATH]).await?;
        let cam_flag = if ver >= (2, 2) { " list_camera_sizes=true" } else { "" };
        let cmd = format!(
            "CLASSPATH={DEVICE_SERVER_PATH} app_process / com.genymobile.scrcpy.Server {version} \
             log_level=info list_encoders=true{cam_flag}"
        );
        let fut = no_window(Command::new(&t.adb).args(["-s", serial, "shell", &cmd]))
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output();
        let out = tokio::time::timeout(Duration::from_secs(12), fut)
            .await
            .map_err(|_| "Tiempo agotado consultando las capacidades del dispositivo".to_string())?
            .map_err(|e| format!("Error consultando capacidades: {e}"))?;
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        parse_caps(&text)
    } else {
        DeviceCaps { cameras: vec![], encoders: vec![], display: None }
    };
    // Pantalla: tamaño en uso y refresco (compatible desde Android 5 hasta 16).
    let disp_cmd = "wm size; dumpsys display 2>/dev/null | grep 'supported' 2>/dev/null; true";
    if let Ok(Ok(out)) = tokio::time::timeout(
        Duration::from_secs(5),
        run_adb(&t.adb, &["-s", serial, "shell", disp_cmd]),
    )
    .await
    {
        caps.display = parse_display(&out);
    }
    // Matriz real resolución → fps (availableMinFrameDurations + high-speed por tamaño).
    // Si un Android antiguo o fabricante bloquea `dumpsys media.camera`, sigue funcionando
    // con el listado de `scrcpy --list-camera-sizes`.
    if !caps.cameras.is_empty()
        && let Ok(Ok(dump)) = tokio::time::timeout(
            Duration::from_secs(5),
            run_adb(&t.adb, &["-s", serial, "shell", "dumpsys media.camera"]),
        )
        .await
    {
        let extras = parse_camera_dumpsys(&dump);
        merge_camera_dumpsys(&mut caps, &extras);
    }
    if caps.cameras.is_empty() && caps.encoders.is_empty() && caps.display.is_none() {
        return Err("El dispositivo no informó cámaras ni codificadores".into());
    }
    caps_cache().lock().unwrap().insert(serial.to_string(), caps.clone());
    Ok(caps)
}

pub fn forget_device(serial: &str) {
    caps_cache().lock().unwrap().remove(serial);
    rejected_fps_cache().lock().unwrap().retain(|k, _| k.0 != serial);
}

// ── Resolución de perfil ──────────────────────────────────────────────────

/// Lo que pide la UI (todos opcionales; se normalizan).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProfileRequest {
    #[serde(rename = "cameraFacing")]
    pub facing: Option<String>,
    /// Altura máxima deseada (720/1080/1440). 0 = la mayor disponible.
    #[serde(rename = "maxSize")]
    pub max_size: Option<u32>,
    #[serde(rename = "maxFps")]
    pub fps: Option<u32>,
    pub codec: Option<String>,
    /// Mbps.
    pub bitrate: Option<u32>,
    #[serde(rename = "cameraZoom")]
    pub zoom: Option<f64>,
    #[serde(rename = "cameraTorch")]
    pub torch: Option<bool>,
    pub orientation: Option<String>,
    /// Efecto espejo horizontal (izq ↔ der) para la cámara.
    #[serde(rename = "cameraMirror")]
    pub mirror: Option<bool>,
    /// Nivel de protección térmica/batería (0-2) que fija el backend; la UI
    /// no lo envía.
    #[serde(default, skip_deserializing)]
    pub throttle: Option<u8>,
    /// "max" = lo mejor que dé este teléfono (ignora resolución, fps, códec
    /// y bitrate); "custom" o vacío = lo que pida el usuario.
    #[serde(default)]
    pub quality: Option<String>,
    /// Conexión por Wi-Fi (la fija el backend según el serial).
    #[serde(default, skip_deserializing)]
    pub wifi: bool,
    /// Abre además la ventana `scrcpy Cámara` mientras alimenta la cámara virtual.
    #[serde(rename = "showWindow", default)]
    pub show_window: bool,
    /// Mantener la ventana `scrcpy Cámara` siempre encima de otras ventanas.
    #[serde(rename = "alwaysOnTop", default)]
    pub always_on_top: Option<bool>,
    /// Evitar que el teléfono se bloquee/duerma mientras la cámara está activa (default: true).
    #[serde(rename = "stayAwake", default)]
    pub stay_awake: Option<bool>,
    /// Apagar el panel físico del teléfono por software mientras la webcam sigue activa.
    #[serde(rename = "screenOff", default)]
    pub screen_off: Option<bool>,
}

/// ¿Serial de una conexión inalámbrica? (IP:puerto o adb-tls por mDNS)
pub fn is_wifi_serial(serial: &str) -> bool {
    serial.contains(':') || serial.contains("_adb-tls-connect")
}

/// Bitrate automático de "Máxima calidad": el recomendado para esa imagen,
/// sin pasarse en Wi-Fi (que no suele sostener más de ~16 Mbps estables).
fn auto_bitrate(w: u32, h: u32, fps: u32, codec: &str, wifi: bool) -> u32 {
    let b = recommended_mbps(w, h, fps, codec).clamp(8, 40);
    if wifi { b.min(16) } else { b }
}

/// Mejor códec por hardware disponible para el destino.
fn best_hw_codec(caps: &DeviceCaps, target: Target) -> &'static str {
    if caps.hw_encoder("h265").is_some() {
        "h265"
    } else if target == Target::Window && caps.hw_encoder("av1").is_some() {
        "av1"
    } else {
        "h264"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Ventana de scrcpy: el cliente decodifica H.264/H.265/AV1.
    Window,
    /// Cámara virtual: decodificador en proceso + Unity Capture (máx. 4K, H.264/H.265).
    Vcam,
}

/// Configuración concreta que se aplicará.
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedProfile {
    #[serde(rename = "cameraId")]
    pub camera_id: Option<String>,
    pub facing: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    #[serde(rename = "highSpeed")]
    pub high_speed: bool,
    pub codec: String,
    pub encoder: Option<String>,
    #[serde(rename = "bitrateMbps")]
    pub bitrate_mbps: u32,
    pub zoom: f32,
    pub torch: bool,
    /// 0/90/180/270 (rotación de la captura).
    pub orientation: u32,
    /// Modo vertical automático (9:16 según la orientación del sensor).
    pub vertical: bool,
    /// Efecto espejo horizontal (izq ↔ der) en la cámara.
    pub mirror: bool,
    /// Ajustes que no se pudieron aplicar tal cual, en lenguaje de usuario.
    pub notes: Vec<String>,
    /// false si no se pudieron leer las capacidades (perfil "a ciegas").
    pub verified: bool,
    /// Nivel de protección térmica aplicado (0 = calidad completa).
    pub throttle: u8,
}

impl ResolvedProfile {
    /// ¿Cambia algo que obligue a relanzar la sesión? (las notas no cuentan)
    pub fn differs(&self, other: &ResolvedProfile) -> bool {
        self.differs_except_mirror(other) || self.mirror != other.mirror
    }

    /// Igual que `differs`, pero ignorando `mirror` (en la cámara virtual de Windows
    /// el espejo se aplica en vivo sobre el buffer RGBA en 0 ms sin reiniciar).
    pub fn differs_except_mirror(&self, other: &ResolvedProfile) -> bool {
        self.camera_id != other.camera_id
            || self.facing != other.facing
            || self.width != other.width
            || self.height != other.height
            || self.fps != other.fps
            || self.high_speed != other.high_speed
            || self.codec != other.codec
            || self.encoder != other.encoder
            || self.bitrate_mbps != other.bitrate_mbps
            || (self.zoom - other.zoom).abs() > 0.01
            || self.torch != other.torch
            || self.orientation != other.orientation
    }

    /// Solo rotación (sin flip) para cuando el espejo se aplica en vivo en CPU.
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub fn rotation_only_arg(&self) -> Option<&'static str> {
        match self.orientation {
            90 => Some("90"),
            180 => Some("180"),
            270 => Some("270"),
            _ => None,
        }
    }

    /// Token de `--capture-orientation` / `capture_orientation` para scrcpy.
    /// Aplica primero la rotación (`Normal` / `Izquierda` / `Derecha`) y luego
    /// el espejo horizontal sobre la imagen ya orientada. En scrcpy `flip<R>`
    /// hace primero `hflip` y después rota `R` grados en sentido horario, por lo
    /// que para 90°/270° se compensa con +180° (igual que `sc_orientation_apply`):
    /// - 0°   + espejo → "flip0"
    /// - 90°  + espejo → "flip270"  (Derecha + espejo)
    /// - 270° + espejo → "flip90"   (Izquierda + espejo)
    pub fn capture_orientation_arg(&self) -> Option<&'static str> {
        match (self.orientation, self.mirror) {
            (0, false) => None,
            (90, false) => Some("90"),
            (180, false) => Some("180"),
            (270, false) => Some("270"),
            (0, true) => Some("flip0"),
            (90, true) => Some("flip270"),
            (180, true) => Some("flip180"),
            (270, true) => Some("flip90"),
            _ => None,
        }
    }

    /// Dimensiones del vídeo que sale del teléfono (tras rotar).
    pub fn output_size(&self) -> (u32, u32) {
        if self.orientation == 90 || self.orientation == 270 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        }
    }
}

fn is_16_9(w: u32, h: u32) -> bool {
    // tolerancia del 2 %
    let a = (w as i64) * 9;
    let b = (h as i64) * 16;
    (a - b).abs() * 50 <= a
}

/// Bitrate orientativo para buena calidad H.264 (≈0,12 bits por píxel).
fn recommended_mbps(w: u32, h: u32, fps: u32, codec: &str) -> u32 {
    let bpp = if codec == "h264" { 0.12 } else { 0.08 };
    ((w as f64 * h as f64 * fps as f64 * bpp) / 1e6).ceil().max(2.0) as u32
}

fn codec_label(c: &str) -> &'static str {
    match c {
        "h265" => "H.265",
        "av1" => "AV1",
        _ => "H.264",
    }
}

fn label(h: u32) -> String {
    match h {
        2160 => "4K".into(),
        1440 => "1440p".into(),
        1080 => "1080p".into(),
        720 => "720p".into(),
        _ => format!("{h}p"),
    }
}

/// Opciones de fps válidas para un tamaño concreto de cámara:
/// `(normal_fps, high_speed_fps)`.
///
/// - `normal_fps`: fps de `cam.fps` (≤ 60) compatibles con `size_max_fps` y sin rechazos previos.
/// - `high_speed_fps`: incluye `60` sólo si el modo normal no llega a 60 fps y esta
///   resolución concreta soporta 60 fps en `high_speed` (nunca 120/240 automático).
fn fps_choices_for_size(
    serial: Option<&str>,
    cam: &CameraInfo,
    size: (u32, u32),
) -> (Vec<u32>, Vec<u32>) {
    let mut base: Vec<u32> = cam.fps.iter().copied().filter(|&f| f <= 60).collect();
    if base.is_empty() {
        base = cam.fps.clone();
    }
    base.sort_unstable();
    base.dedup();

    let dump_cap = cam
        .size_max_fps
        .iter()
        .find(|&&(s, _)| s == size || (s.0 == size.1 && s.1 == size.0))
        .map(|&(_, f)| f);
    let rej_cap = rejected_fps_cap(serial, cam, size);
    let cap = match (dump_cap, rej_cap) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };

    let mut normal: Vec<u32> = base
        .iter()
        .copied()
        .filter(|&f| cap.is_none_or(|c| f <= c))
        .collect();
    if normal.is_empty() && !base.is_empty() {
        normal.push(base[0]);
    }

    let mut hs = Vec::new();
    if !normal.contains(&60) && rej_cap.is_none_or(|c| c >= 60) {
        let has_hs_60 = cam
            .high_speed
            .iter()
            .any(|(s, list)| *s == size && list.contains(&60));
        if has_hs_60 {
            hs.push(60);
        }
    }

    (normal, hs)
}

/// Mayor resolución 16:9 (altura) en la que esta cámara sí soporta 60 fps.
fn best_60_height_for_cam(serial: Option<&str>, cam: &CameraInfo) -> Option<u32> {
    cam.sizes
        .iter()
        .copied()
        .filter(|&(w, h)| is_16_9(w, h) && w <= 3840 && (360..=2160).contains(&h))
        .filter(|&sz| {
            let (normal, hs) = fps_choices_for_size(serial, cam, sz);
            normal.contains(&60) || hs.contains(&60)
        })
        .map(|(_, h)| h)
        .max()
}

pub fn resolve(caps: Option<&DeviceCaps>, req: &ProfileRequest, target: Target) -> ResolvedProfile {
    resolve_for_device(None, caps, req, target)
}

pub fn resolve_for_device(
    serial: Option<&str>,
    caps: Option<&DeviceCaps>,
    req: &ProfileRequest,
    target: Target,
) -> ResolvedProfile {
    let mut notes = Vec::new();

    let want_facing = match req.facing.as_deref() {
        Some("back") => "back",
        Some("external") => "external",
        _ => "front",
    };
    let is_max = req.quality.as_deref() == Some("max");
    let mut want_h = match req.max_size.unwrap_or(1080) {
        _ if is_max => u32::MAX,
        0 => u32::MAX,
        h => h,
    };
    let mut want_fps = req.fps.unwrap_or(30).clamp(1, 240);
    let want_codec = match req.codec.as_deref() {
        Some("h265") | Some("hevc") => "h265",
        Some("av1") => "av1",
        _ => "h264",
    };
    let mut bitrate_mbps = req.bitrate.unwrap_or(8).clamp(1, 100);

    // Protección del dispositivo: menos píxeles, fps y bitrate = menos calor
    // en el codificador y la cámara.
    let throttle = req.throttle.unwrap_or(0).min(2);
    match throttle {
        1 => {
            want_h = match want_h {
                h if h > 1440 => 1440,
                h if h > 1080 => 1080,
                _ => 720,
            };
            bitrate_mbps = (bitrate_mbps * 7 / 10).max(2);
            notes.push("Protección térmica: calidad reducida un nivel para enfriar el teléfono".into());
        }
        2 => {
            want_h = want_h.min(720);
            want_fps = want_fps.min(24);
            bitrate_mbps = (bitrate_mbps / 2).clamp(2, 6);
            notes.push("Protección térmica: calidad mínima (720p) para enfriar o ahorrar batería".into());
        }
        _ => {}
    }
    let want_zoom = req.zoom.unwrap_or(1.0).clamp(1.0, 100.0) as f32;
    let vertical = matches!(req.orientation.as_deref(), Some("vertical"));
    let vertical_orientation_for = |cam: Option<&CameraInfo>, facing: &str| -> u32 {
        if let Some(deg) = cam.and_then(|c| c.sensor_orientation) {
            return deg;
        }
        if facing == "front" { 270 } else { 90 }
    };
    let explicit_orientation = match req.orientation.as_deref() {
        Some("90") => 90,
        Some("180") => 180,
        Some("270") => 270,
        _ => 0,
    };
    let mirror = req.mirror.unwrap_or(false);
    let codec_ok_for_target = |c: &str| target == Target::Window || c == "h264" || c == "h265";

    // Sin capacidades: perfil conservador que funciona en casi cualquier móvil.
    let Some(caps) = caps.filter(|c| !c.cameras.is_empty()) else {
        let h = if want_h == u32::MAX { 1080 } else { want_h.min(2160) };
        let w = h * 16 / 9;
        let codec = if codec_ok_for_target(want_codec) { want_codec } else { "h264" };
        let orientation = if vertical { vertical_orientation_for(None, want_facing) } else { explicit_orientation };
        notes.push("No se pudieron leer las capacidades del teléfono; se usa un perfil estándar".into());
        return ResolvedProfile {
            camera_id: None,
            facing: want_facing.into(),
            width: w & !1,
            height: h,
            fps: want_fps.min(30),
            high_speed: false,
            codec: codec.into(),
            encoder: None,
            bitrate_mbps,
            zoom: want_zoom,
            torch: req.torch.unwrap_or(false) && want_facing == "back",
            orientation,
            vertical,
            mirror,
            notes,
            verified: false,
            throttle,
        };
    };

    // 1. Cámara
    let cam = caps
        .cameras
        .iter()
        .find(|c| c.facing == want_facing)
        .unwrap_or_else(|| {
            notes.push(format!("No hay cámara '{want_facing}'; se usa la {}", caps.cameras[0].facing));
            &caps.cameras[0]
        });
    let orientation = if vertical {
        vertical_orientation_for(Some(cam), &cam.facing)
    } else {
        explicit_orientation
    };

    // 2. Tamaño (se elige primero para saber qué fps reales admite esta resolución)
    let size = {
        // Tope 4K UHD en ambos modos: por encima (p. ej. 4080x2296) muchos
        // codificadores hardware fallan al arrancar; y la cámara virtual no
        // admite más.
        let fits = |&&(w, h): &&(u32, u32)| h <= want_h && w <= 3840 && h <= 2160;
        let area = |s: &&(u32, u32)| s.0 as u64 * s.1 as u64;
        let pick = cam
            .sizes
            .iter()
            .filter(fits)
            .filter(|s| is_16_9(s.0, s.1))
            .max_by_key(area)
            .or_else(|| cam.sizes.iter().filter(fits).max_by_key(area))
            .or_else(|| cam.sizes.iter().min_by_key(area))
            .copied()
            .unwrap_or((1920, 1080));
        if want_h != u32::MAX && pick.1 != want_h {
            notes.push(format!(
                "La cámara no tiene {} en 16:9; se usa {}x{}",
                label(want_h),
                pick.0,
                pick.1
            ));
        }
        pick
    };

    // 3. fps reales para ESTA resolución (normal + opcionalmente 60 fps en alta velocidad
    //    sólo si el usuario lo pide explícitamente; 120/240 nunca se usan automáticamente).
    let (normal_fps, hs_fps) = fps_choices_for_size(serial, cam, size);
    let normal_max = normal_fps.iter().copied().max().unwrap_or(30);
    if is_max {
        // Opción A: "Máxima calidad" prioriza máxima resolución y el tope fiable
        // de fps normales que soporte esa resolución (con protección nivel 2, ≤24).
        want_fps = if throttle >= 2 { normal_max.min(24) } else { normal_max };
    }

    let (fps, high_speed) = if !is_max && throttle == 0 && want_fps >= 60 && !normal_fps.contains(&60) && hs_fps.contains(&60) {
        if want_fps > 60 {
            notes.push("Para mayor estabilidad se limita la cámara a 60 fps (los modos de 120/240 fps en alta velocidad suelen fallar fuera de la app del fabricante)".into());
        }
        (60, true)
    } else {
        let picked = normal_fps
            .iter()
            .copied()
            .filter(|&f| f <= want_fps)
            .max()
            .unwrap_or_else(|| normal_fps.first().copied().unwrap_or(want_fps.min(30)));
        if picked < want_fps && throttle == 0 && !is_max {
            if want_fps > 60 && !cam.high_speed.is_empty() {
                notes.push(format!(
                    "La cámara anuncia más de {normal_max} fps sólo en modo alta velocidad, que no es fiable fuera de la app del fabricante"
                ));
            } else if rejected_fps_cap(serial, cam, size).is_some() {
                notes.push(format!(
                    "Este teléfono rechazó más de {picked} fps a {}×{}; se usa {picked} fps para mayor estabilidad",
                    size.0, size.1
                ));
            } else if want_fps >= 60
                && let Some(h60) = best_60_height_for_cam(serial, cam)
                && h60 < size.1
            {
                notes.push(format!(
                    "A {} esta cámara admite hasta {picked} fps (60 fps disponibles en {})",
                    label(size.1),
                    label(h60)
                ));
            } else {
                notes.push(format!("La cámara admite como máximo {picked} fps a esta resolución"));
            }
        }
        (picked, false)
    };

    // 5. Codec: sólo codificadores hardware (los de software calientan y van lentos)
    let want_codec = if is_max { best_hw_codec(caps, target) } else { want_codec };
    let mut codec = want_codec;
    if !codec_ok_for_target(codec) {
        notes.push(format!("{} no es compatible con la cámara virtual", codec_label(codec)));
        codec = "h265";
    }
    let mut encoder = caps.hw_encoder(codec).map(|e| e.name.clone());
    if encoder.is_none() {
        let fallback = ["h265", "h264"]
            .into_iter()
            .find(|c| codec_ok_for_target(c) && caps.hw_encoder(c).is_some());
        if let Some(fb) = fallback {
            if fb != want_codec {
                notes.push(format!(
                    "Sin codificador por hardware para {}; se usa {}",
                    codec_label(want_codec),
                    codec_label(fb)
                ));
            }
            codec = fb;
            encoder = caps.hw_encoder(fb).map(|e| e.name.clone());
        } else {
            codec = "h264"; // último recurso: lo que elija el sistema
        }
    }

    // 6. Zoom / linterna
    let mut zoom = want_zoom;
    if let Some(max) = cam.zoom_max
        && zoom > max
    {
        notes.push(format!("Zoom máximo de esta cámara: {max}×"));
        zoom = max;
    }
    let mut torch = req.torch.unwrap_or(false);
    if torch && cam.facing != "back" {
        notes.push("La linterna sólo está disponible con la cámara trasera".into());
        torch = false;
    }

    // 7. Bitrate: automático en "max"; si no, se respeta y se avisa si limita
    if is_max {
        bitrate_mbps = auto_bitrate(size.0, size.1, fps, codec, req.wifi);
        if throttle >= 2 {
            bitrate_mbps = bitrate_mbps.min(6);
        }
    }
    let rec = recommended_mbps(size.0, size.1, fps, codec);
    if throttle == 0 && !is_max && bitrate_mbps * 10 < rec * 7 {
        notes.push(format!(
            "{bitrate_mbps} Mbps puede verse comprimido a {}x{}@{fps}; recomendado ≈{rec} Mbps",
            size.0, size.1
        ));
    }

    ResolvedProfile {
        camera_id: Some(cam.id.clone()),
        facing: cam.facing.clone(),
        width: size.0,
        height: size.1,
        fps,
        high_speed,
        codec: codec.into(),
        encoder,
        bitrate_mbps,
        zoom,
        torch,
        orientation,
        vertical,
        mirror,
        notes,
        verified: true,
        throttle,
    }
}

/// Consulta capacidades (si se puede) y resuelve. Nunca falla: si no hay
/// capacidades devuelve un perfil conservador.
pub async fn resolve_for(serial: &str, req: &ProfileRequest, target: Target) -> ResolvedProfile {
    let caps = device_caps(serial).await.ok();
    let mut req = req.clone();
    req.wifi = is_wifi_serial(serial);
    resolve_for_device(Some(serial), caps.as_ref(), &req, target)
}

// ── Opciones válidas para la UI ───────────────────────────────────────────

/// Opciones de fluidez disponibles para una resolución concreta de la cámara.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CameraSizeOption {
    pub width: u32,
    pub height: u32,
    pub fps: Vec<u32>,
    #[serde(rename = "highSpeedFps", skip_serializing_if = "Vec::is_empty")]
    pub high_speed_fps: Vec<u32>,
}

/// Lo que puede elegir el usuario en una cámara de este teléfono.
#[derive(Debug, Clone, Serialize)]
pub struct CameraOption {
    pub id: String,
    pub facing: String,
    /// Tamaños 16:9 utilizables (≤ 4K), de mayor a menor, uno por altura.
    pub sizes: Vec<(u32, u32)>,
    /// Fluidez disponible por cada tamaño de `sizes`.
    #[serde(rename = "sizeOptions")]
    pub size_options: Vec<CameraSizeOption>,
    /// Unión de todos los fps disponibles en alguna resolución de esta cámara.
    pub fps: Vec<u32>,
    #[serde(rename = "zoomMax")]
    pub zoom_max: Option<f32>,
    pub torch: bool,
}

/// Primera cámara de cada orientación (la principal), como usa `resolve`.
pub fn camera_options(caps: &DeviceCaps) -> Vec<CameraOption> {
    camera_options_for(None, caps)
}

pub fn camera_options_for(serial: Option<&str>, caps: &DeviceCaps) -> Vec<CameraOption> {
    let mut out: Vec<CameraOption> = Vec::new();
    for cam in &caps.cameras {
        if out.iter().any(|o| o.facing == cam.facing) {
            continue;
        }
        let mut sizes: Vec<(u32, u32)> = cam
            .sizes
            .iter()
            .copied()
            .filter(|&(w, h)| is_16_9(w, h) && w <= 3840 && (360..=2160).contains(&h))
            .collect();
        // Respaldo para tablets o cámaras frontales que sólo ofrecen 4:3 u otras relaciones.
        if sizes.is_empty() {
            sizes = cam
                .sizes
                .iter()
                .copied()
                .filter(|&(w, h)| w <= 3840 && (240..=2160).contains(&h))
                .collect();
        }
        sizes.sort_by_key(|&(w, h)| std::cmp::Reverse(w as u64 * h as u64));
        sizes.dedup_by_key(|s| s.1);

        let mut size_options = Vec::with_capacity(sizes.len());
        let mut all_fps: Vec<u32> = Vec::new();
        for &(w, h) in &sizes {
            let (normal, hs) = fps_choices_for_size(serial, cam, (w, h));
            let mut fps = normal;
            for &f in &hs {
                if !fps.contains(&f) {
                    fps.push(f);
                }
            }
            fps.sort_unstable();
            fps.dedup();
            for &f in &fps {
                if !all_fps.contains(&f) {
                    all_fps.push(f);
                }
            }
            size_options.push(CameraSizeOption {
                width: w,
                height: h,
                fps,
                high_speed_fps: hs,
            });
        }
        if all_fps.is_empty() {
            all_fps = cam.fps.iter().copied().filter(|&f| f <= 60).collect();
        }
        all_fps.sort_unstable();
        all_fps.dedup();

        out.push(CameraOption {
            id: cam.id.clone(),
            facing: cam.facing.clone(),
            sizes,
            size_options,
            fps: all_fps,
            zoom_max: cam.zoom_max,
            torch: cam.facing == "back",
        });
    }
    out
}

/// Opciones de "Ver pantalla" de este teléfono.
#[derive(Debug, Clone, Serialize)]
pub struct ScreenOptions {
    /// (lado corto, ancho, alto); lado corto 0 = nativa.
    pub sizes: Vec<(u32, u32, u32)>,
    pub fps: Vec<u32>,
}

fn screen_size_for(d: &DisplayInfo, short: u32) -> (u32, u32) {
    let (dw, dh) = (d.width, d.height);
    let native_short = dw.min(dh);
    if short == 0 || short >= native_short {
        return (dw, dh);
    }
    let scale = short as f64 / native_short as f64;
    let w = ((dw as f64 * scale).round() as u32) & !1;
    let h = ((dh as f64 * scale).round() as u32) & !1;
    (w, h)
}

pub fn screen_options(d: &DisplayInfo) -> ScreenOptions {
    let native_short = d.width.min(d.height);
    let mut sizes = vec![(0, d.width, d.height)];
    for short in [1440u32, 1080, 720, 480] {
        if short < native_short {
            let (w, h) = screen_size_for(d, short);
            sizes.push((short, w, h));
        }
    }
    let max_refresh = d.refresh.first().copied().unwrap_or(60);
    let mut fps: Vec<u32> = [30u32, 60, 90, 120, 144]
        .into_iter()
        .filter(|f| *f <= max_refresh && (*f <= 60 || d.refresh.contains(f)))
        .collect();
    if fps.is_empty() {
        fps.push(max_refresh);
    }
    ScreenOptions { sizes, fps }
}

// ── "Ver pantalla" ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct ScreenRequest {
    /// Lado corto deseado (720, 1080…); 0 = nativa.
    pub res: Option<u32>,
    pub fps: Option<u32>,
    pub codec: Option<String>,
    pub bitrate: Option<u32>,
    pub quality: Option<String>,
    pub wifi: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ScreenProfile {
    /// Valor para `--max-size` (lado largo); 0 = sin límite (nativa).
    #[serde(rename = "maxSize")]
    pub max_size: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub codec: String,
    pub encoder: Option<String>,
    #[serde(rename = "bitrateMbps")]
    pub bitrate_mbps: u32,
    pub notes: Vec<String>,
}

impl ScreenProfile {
    pub fn differs(&self, o: &ScreenProfile) -> bool {
        self.max_size != o.max_size
            || self.fps != o.fps
            || self.codec != o.codec
            || self.encoder != o.encoder
            || self.bitrate_mbps != o.bitrate_mbps
    }
}

/// Traduce los ajustes de pantalla a lo que da este teléfono. "1080p" se
/// interpreta por el lado CORTO (en un 1080×2340 es la nativa): `--max-size`
/// de scrcpy limita el lado largo y, a pelo, reducía la imagen a ~498×1080.
pub fn resolve_screen(caps: Option<&DeviceCaps>, req: &ScreenRequest) -> ScreenProfile {
    let mut notes = Vec::new();
    let is_max = req.quality.as_deref() == Some("max");
    let display = caps.and_then(|c| c.display.clone());

    let (max_size, width, height, max_refresh) = match &display {
        Some(d) => {
            let short = if is_max { 0 } else { req.res.unwrap_or(0) };
            let (w, h) = screen_size_for(d, short);
            let native = (w, h) == (d.width, d.height);
            let max_size = if native { 0 } else { w.max(h) };
            (max_size, w, h, d.refresh.first().copied().unwrap_or(60))
        }
        None => {
            // Sin datos de pantalla: no limitar (scrcpy usa la nativa).
            let short = if is_max { 0 } else { req.res.unwrap_or(0) };
            let ms = if short == 0 { 0 } else { (short as f64 * 2.2) as u32 };
            (ms, 0, 0, 60)
        }
    };

    let want_fps = match req.fps {
        _ if is_max => max_refresh,
        None | Some(0) => max_refresh,
        Some(v) => v.clamp(1, 240),
    };
    let fps = want_fps.min(max_refresh);
    if fps < want_fps && display.is_some() {
        notes.push(format!("La pantalla refresca como máximo a {max_refresh} Hz"));
    }

    let want_codec = match (is_max, caps) {
        (true, Some(c)) => best_hw_codec(c, Target::Window),
        _ => match req.codec.as_deref() {
            Some("h265") | Some("hevc") => "h265",
            Some("av1") => "av1",
            _ => "h264",
        },
    };
    let (codec, encoder) = match caps {
        Some(c) => match c.hw_encoder(want_codec) {
            Some(e) => (want_codec, Some(e.name.clone())),
            None => {
                let fb = if c.hw_encoder("h265").is_some() { "h265" } else { "h264" };
                if fb != want_codec {
                    notes.push(format!(
                        "Sin codificador por hardware para {}; se usa {}",
                        codec_label(want_codec),
                        codec_label(fb)
                    ));
                }
                (fb, c.hw_encoder(fb).map(|e| e.name.clone()))
            }
        },
        None => (want_codec, None),
    };

    let bitrate_mbps = if is_max && width > 0 {
        // La pantalla cambia menos que una cámara: con 60 fps de referencia
        // sobra aunque refresque a 120.
        auto_bitrate(width, height, fps.min(60), codec, req.wifi)
    } else {
        req.bitrate.unwrap_or(8).clamp(1, 100)
    };

    ScreenProfile {
        max_size,
        width,
        height,
        fps,
        codec: codec.into(),
        encoder,
        bitrate_mbps,
        notes,
    }
}

pub async fn resolve_screen_for(serial: &str, req: &ScreenRequest) -> ScreenProfile {
    let caps = device_caps(serial).await.ok();
    let mut req = req.clone();
    req.wifi = is_wifi_serial(serial);
    resolve_screen(caps.as_ref(), &req)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
[server] INFO: List of video encoders:
    --video-codec=h264 --video-encoder=c2.vendor.h264.low_power.encoder (hw) [vendor]
    --video-codec=h264 --video-encoder=c2.vendor.h264.encoder           (hw) [vendor]
    --video-codec=h264 --video-encoder=c2.android.avc.encoder           (sw)
    --video-codec=h264 --video-encoder=c2.vendor.h264.wfd.encoder       (hw) [vendor] (alias for c2.vendor.h264.encoder)
    --video-codec=h265 --video-encoder=c2.vendor.hevc.secure.encoder    (hw) [vendor]
    --video-codec=h265 --video-encoder=c2.vendor.hevc.encoder           (hw) [vendor]
    --video-codec=av1 --video-encoder=c2.android.av1.encoder            (sw)
[server] INFO: List of cameras:
    --camera-id=0    (back, 4080x3060, fps={15, 20, 24, 30}, zoom-range=[1, 8])
        - 4080x3060
        - 3840x2160
        - 2560x1440
        - 1920x1440
        - 1920x1080
        - 1280x720
        - 640x480
      High speed capture (--camera-high-speed):
        - 1280x720 (fps={120, 240})
    --camera-id=1    (front, 3264x2448, fps={15, 20, 24, 30}, zoom-range=[1, 4])
        - 3264x2448
        - 2560x1440
        - 1920x1080
        - 1280x720
";

    fn req(f: &str, h: u32, fps: u32, codec: &str) -> ProfileRequest {
        ProfileRequest {
            facing: Some(f.into()),
            max_size: Some(h),
            fps: Some(fps),
            codec: Some(codec.into()),
            bitrate: Some(20),
            ..Default::default()
        }
    }

    #[test]
    fn parses_device() {
        let c = parse_caps(SAMPLE);
        assert_eq!(c.cameras.len(), 2);
        assert_eq!(c.cameras[0].fps, vec![15, 20, 24, 30]);
        assert_eq!(c.cameras[0].zoom_max, Some(8.0));
        assert_eq!(c.cameras[0].high_speed, vec![((1280, 720), vec![120, 240])]);
        assert_eq!(c.cameras[1].facing, "front");
        assert_eq!(c.hw_codecs(), vec!["h264", "h265"]);
        assert_eq!(c.encoders.len(), 6); // alias descartado
    }

    #[test]
    fn exact_sizes() {
        let c = parse_caps(SAMPLE);
        let p = resolve(Some(&c), &req("front", 1440, 30, "h264"), Target::Vcam);
        assert_eq!((p.width, p.height, p.fps), (2560, 1440, 30));
        assert_eq!(p.camera_id.as_deref(), Some("1"));
        assert_eq!(p.encoder.as_deref(), Some("c2.vendor.h264.encoder"));
        assert!(p.notes.is_empty(), "{:?}", p.notes);
    }

    #[test]
    fn original_is_largest_16_9_capped_for_vcam() {
        let c = parse_caps(SAMPLE);
        let p = resolve(Some(&c), &req("back", 0, 30, "h264"), Target::Vcam);
        assert_eq!((p.width, p.height), (3840, 2160));
    }

    #[test]
    fn sixty_fps_falls_back_to_30() {
        let c = parse_caps(SAMPLE);
        let p = resolve(Some(&c), &req("front", 1080, 60, "h264"), Target::Window);
        assert_eq!(p.fps, 30);
        assert!(!p.high_speed);
        assert!(!p.notes.is_empty());
    }

    #[test]
    fn high_speed_is_never_auto_selected() {
        let c = parse_caps(SAMPLE);
        let p = resolve(Some(&c), &req("back", 1080, 120, "h264"), Target::Window);
        assert!(!p.high_speed);
        assert_eq!((p.width, p.height, p.fps), (1920, 1080, 30));
        assert!(p.notes.iter().any(|n| n.contains("alta velocidad")));
    }

    #[test]
    fn av1_software_only_falls_back_to_hw() {
        let c = parse_caps(SAMPLE);
        let p = resolve(Some(&c), &req("back", 1080, 30, "av1"), Target::Window);
        assert_eq!(p.codec, "h265");
        assert_eq!(p.encoder.as_deref(), Some("c2.vendor.hevc.encoder"));
    }

    #[test]
    fn torch_only_back_and_zoom_clamped() {
        let c = parse_caps(SAMPLE);
        let mut r = req("front", 1080, 30, "h264");
        r.torch = Some(true);
        r.zoom = Some(5.0);
        let p = resolve(Some(&c), &r, Target::Window);
        assert!(!p.torch);
        assert_eq!(p.zoom, 4.0);
    }

    #[test]
    fn throttle_levels() {
        let c = parse_caps(SAMPLE);
        let mut r = req("back", 0, 30, "h265");
        r.throttle = Some(1);
        let p = resolve(Some(&c), &r, Target::Vcam);
        assert_eq!((p.width, p.height, p.bitrate_mbps), (2560, 1440, 14));
        r.throttle = Some(2);
        let p = resolve(Some(&c), &r, Target::Vcam);
        assert_eq!((p.width, p.height, p.fps, p.bitrate_mbps), (1280, 720, 24, 6));
        assert_eq!(p.throttle, 2);
    }

    #[test]
    fn differs_ignores_notes_and_unreachable_fps() {
        let c = parse_caps(SAMPLE);
        let a = resolve(Some(&c), &req("front", 1080, 30, "h264"), Target::Vcam);
        // 60 fps no existe en esta cámara: el perfil resultante es el mismo
        let b = resolve(Some(&c), &req("front", 1080, 60, "h264"), Target::Vcam);
        assert!(!a.differs(&b));
        assert_ne!(a.notes, b.notes);
        let c720 = resolve(Some(&c), &req("front", 720, 30, "h264"), Target::Vcam);
        assert!(a.differs(&c720));
    }

    const SAMPLE_DISPLAY: &str = "Physical size: 1080x2340
supportedRefreshRates [120.00001, 60.0]
";

    fn sample_phone() -> DeviceCaps {
        let mut c = parse_caps(SAMPLE);
        c.display = parse_display(SAMPLE_DISPLAY);
        c
    }

    #[test]
    fn parses_display() {
        let d = parse_display(SAMPLE_DISPLAY).unwrap();
        assert_eq!((d.width, d.height, d.refresh.clone()), (1080, 2340, vec![120, 60]));
        let o = parse_display("Physical size: 1440x3120\nOverride size: 1080x2340\n").unwrap();
        assert_eq!((o.width, o.height), (1080, 2340));
        let modes = parse_display(
            "Physical size: 1080x2400\nsupportedModes=[DisplayModeRecord{mMode={id=1, width=1080, height=2400, fps=90.00001}}, DisplayModeRecord{mMode={id=2, width=1080, height=2400, vsyncRate=60.0}}]\n",
        )
        .unwrap();
        assert_eq!(modes.refresh, vec![90, 60]);
    }

    #[test]
    fn camera_options_falls_back_when_no_16_9() {
        let raw = "\
[server] INFO: List of cameras:
    --camera-id=1    (front, 1600x1200, fps={30})
        - 1600x1200
        - 1280x960
        - 640x480
";
        let o = camera_options(&parse_caps(raw));
        assert_eq!(o.len(), 1);
        assert_eq!(o[0].sizes, vec![(1600, 1200), (1280, 960), (640, 480)]);
    }

    #[test]
    fn max_quality_camera() {
        let c = sample_phone();
        let mut r = req("back", 720, 15, "h264");
        r.quality = Some("max".into());
        let p = resolve(Some(&c), &r, Target::Vcam);
        assert_eq!((p.width, p.height, p.fps, p.codec.as_str()), (3840, 2160, 30, "h265"));
        assert_eq!(p.bitrate_mbps, 20);
        assert!(p.notes.is_empty(), "{:?}", p.notes);
        r.facing = Some("front".into());
        let p = resolve(Some(&c), &r, Target::Vcam);
        assert_eq!((p.width, p.height), (2560, 1440)); // mayor 16:9 de SAMPLE
        r.wifi = true;
        r.facing = Some("back".into());
        assert!(resolve(Some(&c), &r, Target::Vcam).bitrate_mbps <= 16);
        r.wifi = false;
        r.throttle = Some(1);
        let p = resolve(Some(&c), &r, Target::Vcam);
        assert_eq!((p.width, p.height), (2560, 1440));
    }

    #[test]
    fn camera_options_lists_real_choices() {
        let o = camera_options(&sample_phone());
        let back = o.iter().find(|c| c.facing == "back").unwrap();
        assert_eq!(back.sizes, vec![(3840, 2160), (2560, 1440), (1920, 1080), (1280, 720)]);
        assert_eq!(back.fps, vec![15, 20, 24, 30]);
        assert!(back.torch);
        assert!(!o.iter().find(|c| c.facing == "front").unwrap().torch);
    }

    #[test]
    fn screen_resolution_uses_short_side() {
        let c = sample_phone();
        let base = ScreenRequest { res: Some(1080), fps: Some(60), codec: Some("h264".into()), bitrate: Some(8), ..Default::default() };
        let p = resolve_screen(Some(&c), &base);
        assert_eq!((p.max_size, p.width, p.height), (0, 1080, 2340)); // nativa
        let p = resolve_screen(Some(&c), &ScreenRequest { res: Some(720), ..base.clone() });
        assert_eq!((p.max_size, p.width, p.height), (1560, 720, 1560));
        let p = resolve_screen(Some(&c), &ScreenRequest { fps: Some(144), ..base.clone() });
        assert_eq!(p.fps, 120);
        let p = resolve_screen(Some(&c), &ScreenRequest { quality: Some("max".into()), ..base.clone() });
        assert_eq!((p.max_size, p.fps, p.codec.as_str()), (0, 120, "h265"));
        let o = screen_options(c.display.as_ref().unwrap());
        assert_eq!(o.fps, vec![30, 60, 120]);
        assert_eq!(o.sizes[0], (0, 1080, 2340));
        assert_eq!(o.sizes[1], (720, 720, 1560));
    }

    #[test]
    fn rotated_output_size() {
        let c = parse_caps(SAMPLE);
        let mut r = req("front", 1080, 30, "h264");
        r.orientation = Some("90".into());
        let p = resolve(Some(&c), &r, Target::Vcam);
        assert_eq!(p.output_size(), (1080, 1920));
        assert_eq!(p.capture_orientation_arg(), Some("90"));
    }

    #[test]
    fn orientation_and_mirror_tokens_compose_in_screen_space() {
        let c = parse_caps(SAMPLE);
        let cases = [
            ("0", false, None, (1920, 1080)),
            ("270", false, Some("270"), (1080, 1920)),
            ("90", false, Some("90"), (1080, 1920)),
            ("0", true, Some("flip0"), (1920, 1080)),
            // Izquierda (270° CW) + espejo horizontal -> flip90 (Rot_CW(90) ∘ hflip)
            ("270", true, Some("flip90"), (1080, 1920)),
            // Derecha (90° CW) + espejo horizontal -> flip270 (Rot_CW(270) ∘ hflip)
            ("90", true, Some("flip270"), (1080, 1920)),
        ];
        for (orient, mirror, expected_arg, expected_size) in cases {
            let mut r = req("front", 1080, 30, "h264");
            r.orientation = Some(orient.into());
            r.mirror = Some(mirror);
            let p = resolve(Some(&c), &r, Target::Vcam);
            assert_eq!(p.capture_orientation_arg(), expected_arg, "orient={orient}, mirror={mirror}");
            assert_eq!(p.output_size(), expected_size, "orient={orient}, mirror={mirror}");
        }

        let mut a = req("front", 1080, 30, "h264");
        a.mirror = Some(false);
        let mut b = a.clone();
        b.mirror = Some(true);
        assert!(resolve(Some(&c), &a, Target::Window).differs(&resolve(Some(&c), &b, Target::Window)));
    }

    #[test]
    fn vertical_mode_uses_sensor_orientation_and_facing_defaults() {
        let mut c = parse_caps(SAMPLE);
        // Sin dumpsys: frontal -> 270°, trasera -> 90°.
        let mut r_front = req("front", 1080, 30, "h264");
        r_front.orientation = Some("vertical".into());
        let pf = resolve(Some(&c), &r_front, Target::Vcam);
        assert!(pf.vertical);
        assert_eq!(pf.orientation, 270);
        assert_eq!(pf.output_size(), (1080, 1920));
        assert_eq!(pf.capture_orientation_arg(), Some("270"));

        r_front.mirror = Some(true);
        let pfm = resolve(Some(&c), &r_front, Target::Vcam);
        assert_eq!(pfm.capture_orientation_arg(), Some("flip90"));

        let mut r_back = req("back", 1080, 30, "h264");
        r_back.orientation = Some("vertical".into());
        let pb = resolve(Some(&c), &r_back, Target::Vcam);
        assert!(pb.vertical);
        assert_eq!(pb.orientation, 90);
        assert_eq!(pb.output_size(), (1080, 1920));
        assert_eq!(pb.capture_orientation_arg(), Some("90"));

        r_back.mirror = Some(true);
        let pbm = resolve(Some(&c), &r_back, Target::Vcam);
        assert_eq!(pbm.capture_orientation_arg(), Some("flip270"));

        // Con android.sensor.orientation leído de dumpsys (ej. cámara trasera invertida a 270°):
        let dump = "\
== Camera HAL device device@1.1/internal/0 (v1.2) static information: ==
      android.sensor.orientation (e000e): int32[1]
          [270 ]
== Camera HAL device device@1.1/internal/1 (v1.2) static information: ==
      android.sensor.orientation (e000e): int32[1]
          [90 ]
";
        let extras = parse_camera_dumpsys(dump);
        assert_eq!(extras.get("0").and_then(|e| e.sensor_orientation), Some(270));
        assert_eq!(extras.get("1").and_then(|e| e.sensor_orientation), Some(90));
        merge_camera_dumpsys(&mut c, &extras);

        r_back.mirror = Some(false);
        let pb_custom = resolve(Some(&c), &r_back, Target::Vcam);
        assert_eq!(pb_custom.orientation, 270);
        assert_eq!(pb_custom.capture_orientation_arg(), Some("270"));
    }

    #[test]
    fn parses_scrcpy_semver_variants() {
        assert_eq!(parse_scrcpy_semver("1.25"), (1, 25));
        assert_eq!(parse_scrcpy_semver("2.4"), (2, 4));
        assert_eq!(parse_scrcpy_semver("3.1.1"), (3, 1));
        assert_eq!(parse_scrcpy_semver("v4.1-beta"), (4, 1));
    }

    const SAMPLE_DUMPSYS: &str = "\
== Camera device 0 static info: ==
  Device static metadata:
    android.scaler.availableMinFrameDurations (c0007): int64[4 x 6]
      [34 3840 2160 33333333 ]
      [34 2560 1440 33333333 ]
      [34 1920 1080 16666666 ]
      [34 1280 720 16666666 ]
      [256 3840 2160 16666666 ]
      [35 640 480 33333333 ]
    android.control.availableHighSpeedVideoConfigurations (10023): int32[5 x 4]
      [1920 1080 30 60 2 ]
      [1920 1080 60 60 2 ]
      [1280 720 30 120 4 ]
      [1280 720 120 120 4 ]
    android.lens.facing (50005): byte[1]
      [1 ]
== Camera device 0 dynamic info: ==
    android.scaler.availableMinFrameDurations (c0007): int64[4 x 1]
      [34 3840 2160 1000000 ]
Device 1 static info:
    android.scaler.availableMinFrameDurations (c0007): int64[4 x 2]
      [34 2560 1440 33333333 ]
      [34 1920 1080 33333333 ]
";

    #[test]
    fn parses_camera_dumpsys_min_durations_and_high_speed() {
        let extras = parse_camera_dumpsys(SAMPLE_DUMPSYS);
        let cam0 = extras.get("0").expect("camera 0");
        // JPEG (256) ignorado; 4K PRIVATE (34) queda en 30 fps y 1080p en 60 fps.
        assert!(cam0.size_max_fps.contains(&((3840, 2160), 30)));
        assert!(cam0.size_max_fps.contains(&((1920, 1080), 60)));
        assert!(cam0.size_max_fps.contains(&((640, 480), 30)));
        // High-speed sólo incluye rangos fijos [fps, fps].
        assert!(cam0.high_speed.contains(&((1920, 1080), vec![60])));
        assert!(cam0.high_speed.contains(&((1280, 720), vec![120])));
        let cam1 = extras.get("1").expect("camera 1");
        assert!(cam1.size_max_fps.contains(&((1920, 1080), 30)));
    }

    #[test]
    fn parses_modern_aidl_hal_dumpsys_format() {
        let aidl = "\
== Camera Provider HAL android.hardware.camera.provider.ICameraProvider/internal/0-0 (v2.0, remote) static info: 2 devices: ==
== Camera HAL device device@1.1/internal/0 (v1.2) static information: ==
      android.control.availableHighSpeedVideoConfigurations (10023): int32[15]
        [1920 1080 30 60 ]
        [2 1920 1080 60 ]
        [60 2 1280 720 ]
        [120 120 4 ]
      android.scaler.availableMinFrameDurations (d000b): int64[8]
        [34 3840 ]
        [2160 33331760 ]
        [34 1920 ]
        [1080 16665880 ]
== Camera HAL device device@1.1/internal/0 (v1.2) dumpState: ==
== Camera HAL device device@1.1/internal/1 (v1.2) static information: ==
      android.scaler.availableMinFrameDurations (d000b): int64[4]
        [34 1920 ]
        [1080 33331760 ]
";
        let extras = parse_camera_dumpsys(aidl);
        assert_eq!(extras.len(), 2);
        let cam0 = extras.get("0").expect("camera 0");
        assert!(cam0.size_max_fps.contains(&((3840, 2160), 30)));
        assert!(cam0.size_max_fps.contains(&((1920, 1080), 60)));
        assert!(cam0.high_speed.contains(&((1920, 1080), vec![60])));
        assert!(cam0.high_speed.contains(&((1280, 720), vec![120])));
        let cam1 = extras.get("1").expect("camera 1");
        assert!(cam1.size_max_fps.contains(&((1920, 1080), 30)));
    }

    #[test]
    fn per_resolution_fps_caps_4k_to_30_and_enables_1080p_60() {
        let raw = "\
[server] INFO: List of video encoders:
    --video-codec=h264 --video-encoder=c2.vendor.h264.encoder (hw) [vendor]
    --video-codec=h265 --video-encoder=c2.vendor.hevc.encoder (hw) [vendor]
[server] INFO: List of cameras:
    --camera-id=0    (back, 4080x3060, fps={15, 24, 30, 60}, zoom-range=[1, 8])
        - 3840x2160
        - 2560x1440
        - 1920x1080
        - 1280x720
";
        let mut caps = parse_caps(raw);
        merge_camera_dumpsys(&mut caps, &parse_camera_dumpsys(SAMPLE_DUMPSYS));

        // Opción A: Máxima calidad elige 4K @ 30 fps (no intenta 4K @ 60).
        let mut r_max = req("back", 1080, 60, "h264");
        r_max.quality = Some("max".into());
        let p_max = resolve(Some(&caps), &r_max, Target::Vcam);
        assert_eq!((p_max.width, p_max.height, p_max.fps, p_max.high_speed), (3840, 2160, 30, false));

        // Manual 4K @ 60 baja a 30 fps y avisa de que 60 fps sí está en 1080p.
        let p_4k60 = resolve(Some(&caps), &req("back", 2160, 60, "h264"), Target::Vcam);
        assert_eq!((p_4k60.width, p_4k60.height, p_4k60.fps), (3840, 2160, 30));
        assert!(p_4k60.notes.iter().any(|n| n.contains("1080p")), "{:?}", p_4k60.notes);

        // Manual 1080p @ 60 funciona en modo normal (high_speed=false).
        let p_1080_60 = resolve(Some(&caps), &req("back", 1080, 60, "h264"), Target::Vcam);
        assert_eq!((p_1080_60.width, p_1080_60.height, p_1080_60.fps, p_1080_60.high_speed), (1920, 1080, 60, false));
        assert!(p_1080_60.notes.is_empty(), "{:?}", p_1080_60.notes);

        // Opciones para la UI: 4K llega a 30 fps, 1080p llega a 60 fps.
        let opts = camera_options(&caps);
        let back = &opts[0];
        let s4k = back.size_options.iter().find(|s| s.height == 2160).unwrap();
        let s1080 = back.size_options.iter().find(|s| s.height == 1080).unwrap();
        assert_eq!(s4k.fps, vec![15, 24, 30]);
        assert_eq!(s1080.fps, vec![15, 24, 30, 60]);
    }

    #[test]
    fn high_speed_60_only_when_explicitly_requested_and_fallback_works() {
        let mut caps = parse_caps(SAMPLE);
        merge_camera_dumpsys(&mut caps, &parse_camera_dumpsys(SAMPLE_DUMPSYS));

        // En SAMPLE, cam 0 normal sólo llega a 30 fps, pero dumpsys tiene high-speed 1080p@60.
        // Máxima calidad sigue en 4K@30 sin alta velocidad.
        let mut r_max = req("back", 0, 30, "h264");
        r_max.quality = Some("max".into());
        let p_max = resolve(Some(&caps), &r_max, Target::Vcam);
        assert_eq!((p_max.width, p_max.height, p_max.fps, p_max.high_speed), (3840, 2160, 30, false));

        // Pedir explícitamente 1080p @ 60 activa high_speed=true.
        let serial = "TEST-FALLBACK-60";
        forget_device(serial);
        let p_hs = resolve_for_device(Some(serial), Some(&caps), &req("back", 1080, 60, "h264"), Target::Vcam);
        assert_eq!((p_hs.width, p_hs.height, p_hs.fps, p_hs.high_speed), (1920, 1080, 60, true));

        // Si en tiempo de ejecución falla, mark_fps_unsupported baja ese tamaño a 30 fps.
        mark_fps_unsupported(serial, &p_hs);
        let p_after = resolve_for_device(Some(serial), Some(&caps), &req("back", 1080, 60, "h264"), Target::Vcam);
        assert_eq!((p_after.width, p_after.height, p_after.fps, p_after.high_speed), (1920, 1080, 30, false));
        let opts = camera_options_for(Some(serial), &caps);
        let s1080 = opts[0].size_options.iter().find(|s| s.height == 1080).unwrap();
        assert_eq!(s1080.fps, vec![15, 20, 24, 30]);
        assert!(s1080.high_speed_fps.is_empty());
        forget_device(serial);
    }

    #[test]
    fn matches_wifi_serials_across_port_or_tag_rotations() {
        assert!(wifi_serial_matches_hint(
            "adb-TESTHW01-NEWTAG._adb-tls-connect._tcp",
            "adb-TESTHW01-OLDTAG._adb-tls-connect._tcp"
        ));
        assert!(wifi_serial_matches_hint("192.168.1.42:43210", "192.168.1.42:37000"));
        assert!(!wifi_serial_matches_hint("192.168.1.99:43210", "192.168.1.42:37000"));
        assert!(!wifi_serial_matches_hint(
            "adb-OTHERHW9-NEWTAG._adb-tls-connect._tcp",
            "adb-TESTHW01-OLDTAG._adb-tls-connect._tcp"
        ));
    }
}
