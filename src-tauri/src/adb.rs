use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use regex::Regex;
use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::time::timeout;

use crate::tools::{find_adb, sanitize_host_cmd};

const DEFAULT_TIMEOUT_MS: u64 = 8000;

fn re_ip_serial() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\d+\.\d+\.\d+\.\d+(:\d+)?$").unwrap())
}

fn re_tls_serial() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\._adb-tls-[\w-]+\._tcp").unwrap())
}

fn re_local_serial() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)\.local(:\d+)?$").unwrap())
}

fn re_valid_ip() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(25[0-5]|2[0-4]\d|1?\d?\d)(\.(25[0-5]|2[0-4]\d|1?\d?\d)){3}$").unwrap())
}

fn re_src_ip() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"src\s+(\d+\.\d+\.\d+\.\d+)").unwrap())
}

fn re_inet_ip() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"inet\s+(\d+\.\d+\.\d+\.\d+)").unwrap())
}

fn re_leading_ip() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(\d+\.\d+\.\d+\.\d+)").unwrap())
}

fn re_battery_level() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"level:\s*(\d+)").unwrap())
}

#[derive(Debug, Clone, Default)]
struct StaticProps {
    model: String,
    brand: String,
    android_version: String,
    hardware_serial: String,
}

fn static_props_cache() -> &'static Mutex<HashMap<String, StaticProps>> {
    static CACHE: OnceLock<Mutex<HashMap<String, StaticProps>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub serial: String,
    pub model: String,
    pub brand: String,
    #[serde(rename = "androidVersion")]
    pub android_version: String,
    #[serde(rename = "batteryLevel")]
    pub battery_level: String,
    #[serde(rename = "isWifi")]
    pub is_wifi: bool,
    pub state: String,
    #[serde(rename = "hardwareSerial")]
    pub hardware_serial: String,
    pub ip: String,
}

#[derive(Debug, Serialize)]
pub struct DevicesResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub devices: Option<Vec<DeviceInfo>>,
    #[serde(rename = "discoveredWifi", skip_serializing_if = "Option::is_none")]
    pub discovered_wifi: Option<Vec<crate::mdns::MdnsService>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SimpleResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip: Option<String>,
}

pub fn is_valid_serial(serial: &str) -> bool {
    let s = serial.trim();
    if s.is_empty() || s.len() > 128 {
        return false;
    }
    s.chars().all(|c| c.is_alphanumeric() || c == '.' || c == ':' || c == '-' || c == '_')
}

pub fn is_ip_serial(serial: &str) -> bool {
    re_ip_serial().is_match(serial)
}

pub fn is_wifi_serial(serial: &str) -> bool {
    if is_ip_serial(serial) {
        return true;
    }
    re_tls_serial().is_match(serial) || re_local_serial().is_match(serial)
}

pub fn is_valid_ip(ip: &str) -> bool {
    re_valid_ip().is_match(ip)
}

pub fn is_valid_port(port: u32) -> bool {
    port > 0 && port <= 65535
}

/// Ejecuta adb con un timeout y sin ventana de consola en Windows
pub async fn run_adb<I, S>(args: I, timeout_ms: u64) -> Result<String, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    let adb_path = find_adb().ok_or_else(|| "adb no encontrado en gui/vendor/scrcpy/ ni en PATH".to_string())?;

    let mut cmd = Command::new(&adb_path);
    sanitize_host_cmd(&mut cmd);
    if let Some(parent) = adb_path.parent()
        && parent.join("scrcpy-server").is_file()
    {
        cmd.current_dir(parent);
    }
    #[cfg(not(target_os = "windows"))]
    if std::env::var_os("ADB_MDNS_OPENSCREEN").is_none() {
        cmd.env("ADB_MDNS_OPENSCREEN", "1");
    }
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(target_os = "windows")]
    {
        // 0x08000000 = CREATE_NO_WINDOW
        cmd.creation_flags(0x08000000);
    }

    let child = cmd.spawn().map_err(|e| format!("Error al ejecutar adb: {e}"))?;

    let output_future = child.wait_with_output();
    let res = timeout(Duration::from_millis(timeout_ms), output_future)
        .await
        .map_err(|_| format!("Timeout ejecutando adb ({timeout_ms}ms)"))?
        .map_err(|e| format!("Error esperando adb: {e}"))?;

    let stdout = String::from_utf8_lossy(&res.stdout).to_string();
    let stderr = String::from_utf8_lossy(&res.stderr).to_string();
    let combined = format!("{stdout}{stderr}").trim().to_string();

    if res.status.success() {
        Ok(combined)
    } else {
        Err(if combined.is_empty() {
            format!("adb terminó con código de error {}", res.status.code().unwrap_or(-1))
        } else {
            combined
        })
    }
}

pub async fn adb_quiet<I, S>(args: I, timeout_ms: u64) -> String
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    run_adb(args, timeout_ms).await.unwrap_or_default()
}

fn parse_ip_from_text(text: &str) -> String {
    if let Some(caps) = re_src_ip().captures(text)
        && let Some(m) = caps.get(1)
    {
        let ip = m.as_str();
        if ip != "127.0.0.1" {
            return ip.to_string();
        }
    }
    if let Some(caps) = re_inet_ip().captures(text)
        && let Some(m) = caps.get(1)
    {
        let ip = m.as_str();
        if ip != "127.0.0.1" {
            return ip.to_string();
        }
    }
    String::new()
}

pub async fn detect_device_ip(serial: &str) -> String {
    let out = adb_quiet(
        ["-s", serial, "shell", "ip route 2>/dev/null; ip -f inet addr show wlan0 2>/dev/null; true"],
        2500,
    )
    .await;
    parse_ip_from_text(&out)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ProbeData {
    model: String,
    brand: String,
    android_version: String,
    hardware_serial: String,
    battery_level: String,
    ip: String,
}

fn parse_probe_output(out: &str) -> ProbeData {
    let mut data = ProbeData::default();
    let (head, ip_section) = match out.split_once("__IP__") {
        Some((h, i)) => (h, i),
        None => (out, ""),
    };
    for line in head.lines() {
        let trimmed = line.trim();
        if let Some(v) = trimmed.strip_prefix("__M__=") {
            data.model = v.trim().to_string();
        } else if let Some(v) = trimmed.strip_prefix("__B__=") {
            data.brand = v.trim().to_string();
        } else if let Some(v) = trimmed.strip_prefix("__V__=") {
            data.android_version = v.trim().to_string();
        } else if let Some(v) = trimmed.strip_prefix("__S__=") {
            data.hardware_serial = v.trim().to_string();
        } else if data.battery_level.is_empty()
            && let Some(caps) = re_battery_level().captures(trimmed)
        {
            data.battery_level = caps.get(1).map(|m| m.as_str().to_string()).unwrap_or_default();
        }
    }
    if !ip_section.is_empty() {
        data.ip = parse_ip_from_text(ip_section);
    }
    data
}

fn cached_static_props(serial: &str) -> Option<StaticProps> {
    static_props_cache().lock().unwrap().get(serial).cloned()
}

/// Extrae el número mayor de versión de Android (p. ej. `"15"` → `15`, `"16.1"` → `16`, `"8.1.0"` → `8`).
pub fn parse_android_major(version: &str) -> Option<u32> {
    let digits: String = version
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

/// Devuelve la versión mayor de Android (caché inmediata o `getprop ro.build.version.release`).
pub async fn android_major_version(serial: &str) -> Option<u32> {
    if let Some(cached) = static_props_cache().lock().unwrap().get(serial)
        && let Some(v) = parse_android_major(&cached.android_version)
    {
        return Some(v);
    }
    let raw = adb_quiet(["-s", serial, "shell", "getprop", "ro.build.version.release"], 1500).await;
    parse_android_major(&raw)
}

pub async fn describe_device(serial: &str, state: &str) -> DeviceInfo {
    let is_wifi = is_wifi_serial(serial);

    let ip_match = re_leading_ip()
        .captures(serial)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().to_string());

    let cached = cached_static_props(serial);

    // Un único `adb shell` por dispositivo (compatible desde Android 5.0 con `echo`);
    // las propiedades fijas (modelo, marca, Android, serialno) se cachean.
    let shell_cmd = match (&cached, ip_match.is_some()) {
        (Some(_), true) => "dumpsys battery; true",
        (Some(_), false) => "dumpsys battery; echo __IP__; ip route 2>/dev/null; ip -f inet addr show wlan0 2>/dev/null; true",
        (None, true) => "echo \"__M__=$(getprop ro.product.model)\"; echo \"__B__=$(getprop ro.product.brand)\"; echo \"__V__=$(getprop ro.build.version.release)\"; echo \"__S__=$(getprop ro.serialno)\"; dumpsys battery; true",
        (None, false) => "echo \"__M__=$(getprop ro.product.model)\"; echo \"__B__=$(getprop ro.product.brand)\"; echo \"__V__=$(getprop ro.build.version.release)\"; echo \"__S__=$(getprop ro.serialno)\"; dumpsys battery; echo __IP__; ip route 2>/dev/null; ip -f inet addr show wlan0 2>/dev/null; true",
    };

    let raw = adb_quiet(["-s", serial, "shell", shell_cmd], 3000).await;
    let probe = parse_probe_output(&raw);

    let props = match cached {
        Some(p) => p,
        None => {
            let p = StaticProps {
                model: probe.model,
                brand: probe.brand,
                android_version: probe.android_version,
                hardware_serial: probe.hardware_serial,
            };
            if !p.model.is_empty() || !p.brand.is_empty() || !p.android_version.is_empty() || !p.hardware_serial.is_empty() {
                static_props_cache().lock().unwrap().insert(serial.to_string(), p.clone());
            }
            p
        }
    };

    let detected_ip = ip_match.unwrap_or(probe.ip);

    DeviceInfo {
        serial: serial.to_string(),
        model: if props.model.is_empty() { serial.to_string() } else { props.model },
        brand: props.brand,
        android_version: props.android_version,
        battery_level: probe.battery_level,
        is_wifi,
        state: state.to_string(),
        hardware_serial: props.hardware_serial,
        ip: detected_ip,
    }
}

pub async fn get_devices(active_scrcpy_serials: HashSet<String>) -> DevicesResult {
    let mut output = match run_adb(["devices"], DEFAULT_TIMEOUT_MS).await {
        Ok(out) => out,
        Err(e) => {
            return DevicesResult {
                ok: false,
                devices: None,
                discovered_wifi: None,
                error: Some(e),
            };
        }
    };

    let parse_lines = |raw: &str| -> (Vec<String>, Vec<String>, Vec<String>) {
        let mut online = Vec::new();
        let mut offline_wifi = Vec::new();
        let mut unauthorized = Vec::new();
        for line in raw.lines().skip(1) {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('*') {
                continue;
            }
            let parts: Vec<&str> = trimmed.split_whitespace().collect();
            if parts.is_empty() {
                continue;
            }
            let s = parts[0];
            if !is_valid_serial(s) {
                continue;
            }
            let st = parts.get(1).copied().unwrap_or("");
            if st == "device" {
                online.push(s.to_string());
            } else if st == "unauthorized" {
                unauthorized.push(s.to_string());
            } else if st == "offline" && is_wifi_serial(s) {
                offline_wifi.push(s.to_string());
            }
        }
        (online, offline_wifi, unauthorized)
    };

    let (mut serials, mut offline_wifi, mut unauthorized) = parse_lines(&output);

    // Si hay dispositivos WiFi offline (incluso con otros dispositivos presentes), intentar reconectarlos
    if !offline_wifi.is_empty() {
        adb_quiet(["reconnect", "offline"], 3500).await;
        if let Ok(new_out) = run_adb(["devices"], DEFAULT_TIMEOUT_MS).await {
            output = new_out;
            let (new_serials, new_offline, new_unauth) = parse_lines(&output);
            serials = new_serials;
            offline_wifi = new_offline;
            unauthorized = new_unauth;
        }
    }

    // Limpiar entradas WiFi IP offline obsoletas ANTES de descubrir/reconectar nuevos puertos
    let stale_ip_disconnects: Vec<_> = offline_wifi
        .iter()
        .filter(|off| is_ip_serial(off))
        .map(|off| {
            let off_clone = off.clone();
            async move {
                adb_quiet(["disconnect", &off_clone], 1500).await;
            }
        })
        .collect();
    if !stale_ip_disconnects.is_empty() {
        futures::future::join_all(stale_ip_disconnects).await;
    }

    // Autoconexión Wi-Fi por mDNS (cada ~3 s): detecta teléfonos ya vinculados
    // aunque Android haya dormido o cambiado de puerto y los conecta automáticamente.
    let initial_ips: HashSet<String> = serials
        .iter()
        .filter_map(|s| re_leading_ip().captures(s).and_then(|c| c.get(1)).map(|m| m.as_str().to_string()))
        .collect();
    if crate::mdns::auto_connect_discovered(&serials, &initial_ips).await
        && let Ok(new_out) = run_adb(["devices"], DEFAULT_TIMEOUT_MS).await
    {
        let (new_serials, _, new_unauth) = parse_lines(&new_out);
        serials = new_serials;
        unauthorized = new_unauth;
    }

    // Limpiar entradas de caché de dispositivos que ya no están conectados
    {
        let online_set: HashSet<&str> = serials.iter().map(String::as_str).collect();
        static_props_cache()
            .lock()
            .unwrap()
            .retain(|k, _| online_set.contains(k.as_str()));
    }

    // Obtener detalles de todos los dispositivos en paralelo
    let mut futures = Vec::new();
    for s in &serials {
        futures.push(describe_device(s, "device"));
    }
    let raw_devices = futures::future::join_all(futures).await;

    // Recordar los endpoints Wi-Fi online para reconectar en segundos si el teléfono se suspende.
    for d in &raw_devices {
        if d.is_wifi && d.state == "device" {
            crate::mdns::remember_online_wifi(&d.serial, &d.ip);
        }
    }

    // Deduplicar cuando el mismo teléfono aparece dos veces por WiFi (IP + mDNS)
    let mut wifi_by_hw: HashMap<String, DeviceInfo> = HashMap::new();
    for d in &raw_devices {
        if !d.is_wifi {
            continue;
        }
        let key = if !d.hardware_serial.is_empty() {
            d.hardware_serial.clone()
        } else if !d.ip.is_empty() {
            format!("ip:{}", d.ip)
        } else {
            String::new()
        };
        if key.is_empty() {
            continue;
        }

        match wifi_by_hw.get(&key) {
            None => {
                wifi_by_hw.insert(key, d.clone());
            }
            Some(prev) => {
                let prev_active = active_scrcpy_serials.contains(&prev.serial);
                let curr_active = active_scrcpy_serials.contains(&d.serial);
                let prefer_current = !prev_active
                    && (curr_active || (is_ip_serial(&d.serial) && !is_ip_serial(&prev.serial)));
                if prefer_current {
                    wifi_by_hw.insert(key, d.clone());
                }
            }
        }
    }

    let mut devices: Vec<DeviceInfo> = raw_devices
        .into_iter()
        .filter(|d| {
            if !d.is_wifi {
                return true;
            }
            let key = if !d.hardware_serial.is_empty() {
                d.hardware_serial.clone()
            } else if !d.ip.is_empty() {
                format!("ip:{}", d.ip)
            } else {
                String::new()
            };
            if key.is_empty() {
                return true;
            }
            wifi_by_hw.get(&key).map(|best| best.serial == d.serial).unwrap_or(true)
        })
        .collect();

    // Teléfonos conectados por USB/Wi-Fi pero pendientes de aceptar «Permitir depuración USB»
    for u in unauthorized {
        devices.push(DeviceInfo {
            serial: u.clone(),
            model: "Teléfono Android".to_string(),
            brand: String::new(),
            android_version: String::new(),
            battery_level: String::new(),
            is_wifi: is_wifi_serial(&u),
            state: "unauthorized".to_string(),
            hardware_serial: String::new(),
            ip: String::new(),
        });
    }

    // Servicios Wi-Fi mDNS detectados que aún no están conectados (p. ej. tras desconectar manualmente)
    let online_ips: HashSet<&str> = devices
        .iter()
        .filter(|d| d.state == "device" && !d.ip.is_empty())
        .map(|d| d.ip.as_str())
        .collect();
    let discovered_wifi: Vec<crate::mdns::MdnsService> = crate::mdns::cached_discovered_connect_services()
        .into_iter()
        .filter(|svc| {
            !online_ips.contains(svc.host.as_str())
                && !devices
                    .iter()
                    .any(|d| d.serial == svc.endpoint || d.serial.starts_with(&svc.name))
        })
        .collect();

    DevicesResult {
        ok: true,
        devices: Some(devices),
        discovered_wifi: Some(discovered_wifi),
        error: None,
    }
}

pub async fn pair_wifi(host: &str, port: &str, code: &str) -> SimpleResult {
    let h = host.trim();
    let p = port.trim();
    let c = code.trim().replace(' ', "");

    if h.is_empty() || p.is_empty() || c.is_empty() {
        return SimpleResult { ok: false, message: None, error: Some("Faltan IP, puerto o código".into()), serial: None, ip: None };
    }
    if !is_valid_ip(h) {
        return SimpleResult { ok: false, message: None, error: Some("IP no válida".into()), serial: None, ip: None };
    }
    let p_num = match p.parse::<u32>() {
        Ok(n) if is_valid_port(n) => n,
        _ => return SimpleResult { ok: false, message: None, error: Some("Puerto no válido".into()), serial: None, ip: None },
    };
    if c.len() != 6 || !c.chars().all(|ch| ch.is_ascii_digit()) {
        return SimpleResult { ok: false, message: None, error: Some("El código debe tener 6 dígitos".into()), serial: None, ip: None };
    }

    let target = format!("{h}:{p_num}");
    crate::mdns::clear_manually_disconnected(h);
    let out = run_adb(["pair", &target, &c], 30000).await;
    let text = match out {
        Ok(t) => t,
        Err(e) => e,
    };

    let ok = text.to_lowercase().contains("successfully paired");
    SimpleResult {
        ok,
        message: Some(if ok { "Vinculado".into() } else { text.clone() }),
        error: if ok { None } else { Some(text) },
        serial: None,
        ip: None,
    }
}

pub async fn connect_wifi(ip: &str, port: &str) -> SimpleResult {
    let i = ip.trim();
    let p = if port.trim().is_empty() { "5555" } else { port.trim() };

    if !is_valid_ip(i) {
        return SimpleResult { ok: false, message: None, error: Some("IP no válida".into()), serial: None, ip: None };
    }
    let p_num = match p.parse::<u32>() {
        Ok(n) if is_valid_port(n) => n,
        _ => return SimpleResult { ok: false, message: None, error: Some("Puerto no válido".into()), serial: None, ip: None },
    };

    // Limpiar entradas offline previas de la misma IP
    let dev_out = adb_quiet(["devices"], 4000).await;
    for line in dev_out.lines().skip(1) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2 && parts[1] == "offline" && parts[0].starts_with(&format!("{i}:")) {
            let stale = parts[0].to_string();
            adb_quiet(["disconnect", &stale], 3000).await;
        }
    }

    let target = format!("{i}:{p_num}");
    crate::mdns::clear_manually_disconnected(i);
    let out = run_adb(["connect", &target], 15000).await;
    let text = match out {
        Ok(t) => t,
        Err(e) => e,
    };

    let ok = text.contains("connected to") || text.contains("already connected");
    SimpleResult {
        ok,
        message: Some(text.clone()),
        error: if ok { None } else { Some(text) },
        serial: Some(target),
        ip: None,
    }
}

pub async fn disconnect(serial: &str) -> SimpleResult {
    if !is_valid_serial(serial) {
        return SimpleResult { ok: false, message: None, error: Some("Serial no válido".into()), serial: None, ip: None };
    }
    crate::mdns::mark_manually_disconnected(serial);
    match run_adb(["disconnect", serial], DEFAULT_TIMEOUT_MS).await {
        Ok(out) => SimpleResult { ok: true, message: Some(out), error: None, serial: None, ip: None },
        Err(e) => SimpleResult { ok: false, message: None, error: Some(e), serial: None, ip: None },
    }
}

pub async fn enable_tcpip(serial: &str) -> SimpleResult {
    if !is_valid_serial(serial) {
        return SimpleResult { ok: false, message: None, error: Some("Serial no válido".into()), serial: None, ip: None };
    }

    let ip = detect_device_ip(serial).await;
    if let Err(e) = run_adb(["-s", serial, "tcpip", "5555"], DEFAULT_TIMEOUT_MS).await {
        return SimpleResult { ok: false, message: None, error: Some(e), serial: None, ip: None };
    }

    tokio::time::sleep(Duration::from_millis(600)).await;

    let final_ip = if !ip.is_empty() {
        ip
    } else {
        detect_device_ip(serial).await
    };

    SimpleResult {
        ok: true,
        message: Some("Modo TCP/IP 5555 activado".into()),
        error: None,
        serial: None,
        ip: Some(final_ip),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_serials_and_ips() {
        assert!(is_valid_serial("USBDEV0001"));
        assert!(is_valid_serial("192.168.1.42:5555"));
        assert!(!is_valid_serial("bad;rm -rf /"));
        assert!(!is_valid_serial(""));

        assert!(is_valid_ip("192.168.1.1"));
        assert!(is_valid_ip("10.0.0.255"));
        assert!(!is_valid_ip("256.1.1.1"));
        assert!(!is_valid_ip("not-an-ip"));

        assert!(is_wifi_serial("192.168.1.5:5555"));
        assert!(is_wifi_serial("adb-XYZ._adb-tls-connect._tcp"));
        assert!(!is_wifi_serial("USBDEV0001"));
    }

    #[test]
    fn parses_combined_probe_output() {
        let sample = "\
__M__=Phone-1
__B__=android
__V__=15
__S__=TESTSERIAL01
Current Battery Service state:
  AC powered: false
  USB powered: true
  level: 84
  temperature: 342
__IP__
192.168.1.0/24 dev wlan0 proto kernel scope link src 192.168.1.42
";
        let parsed = parse_probe_output(sample);
        assert_eq!(parsed.model, "Phone-1");
        assert_eq!(parsed.brand, "android");
        assert_eq!(parsed.android_version, "15");
        assert_eq!(parsed.hardware_serial, "TESTSERIAL01");
        assert_eq!(parsed.battery_level, "84");
        assert_eq!(parsed.ip, "192.168.1.42");
    }

    #[test]
    fn parses_wlan0_fallback_ip() {
        let sample = "  level: 50\n__IP__\ninet 10.0.0.77/24 brd 10.0.0.255 scope global wlan0\n";
        let parsed = parse_probe_output(sample);
        assert_eq!(parsed.battery_level, "50");
        assert_eq!(parsed.ip, "10.0.0.77");
    }

    #[test]
    fn parses_android_major_version() {
        assert_eq!(parse_android_major("15"), Some(15));
        assert_eq!(parse_android_major("16.1"), Some(16));
        assert_eq!(parse_android_major("17\r\n"), Some(17));
        assert_eq!(parse_android_major("8.1.0"), Some(8));
        assert_eq!(parse_android_major(""), None);
    }
}
