//! Descubrimiento Wi-Fi automático (mDNS) y emparejamiento por código QR (Android 11+).
//!
//! Usa el descubrimiento mDNS integrado en `adb.exe` (`adb mdns services`),
//! sin instalar Bonjour ni depender de servicios externos:
//! - QR: genera `WIFI:T:ADB;S:<servicio>;P:<clave>;;`, vigila `_adb-tls-pairing._tcp`,
//!   ejecuta `adb pair` automáticamente y conecta el servicio `_adb-tls-connect._tcp`.
//! - Autoconexión diaria: detecta teléfonos ya vinculados que anuncian
//!   `_adb-tls-connect._tcp` (incluso si Android cambió de puerto) y ejecuta `adb connect`.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use qrcode::render::svg;
use qrcode::QrCode;
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex as AsyncMutex;

use crate::adb::{adb_quiet, run_adb};

const QR_TIMEOUT: Duration = Duration::from_secs(180);
const QR_POLL_INTERVAL: Duration = Duration::from_secs(1);
const AUTO_CONNECT_SCAN_GAP: Duration = Duration::from_secs(8);
const AUTO_CONNECT_RETRY_COOLDOWN: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MdnsService {
    pub name: String,
    #[serde(rename = "serviceType")]
    pub service_type: String,
    pub endpoint: String,
    pub host: String,
    pub port: String,
}

impl MdnsService {
    pub fn is_pairing(&self) -> bool {
        self.service_type.starts_with("_adb-tls-pairing._tcp")
    }

    pub fn is_connect(&self) -> bool {
        self.service_type.starts_with("_adb-tls-connect._tcp")
    }
}

/// Divide un endpoint `192.168.1.5:37123` o `[fe80::1]:37123` en `(host, port)`.
fn split_endpoint(ep: &str) -> Option<(String, String)> {
    let ep = ep.trim();
    if let Some(rest) = ep.strip_prefix('[') {
        let (host, port) = rest.split_once("]:")?;
        if host.is_empty() || port.is_empty() {
            return None;
        }
        Some((host.to_string(), port.to_string()))
    } else {
        let (host, port) = ep.rsplit_once(':')?;
        if host.is_empty() || port.is_empty() {
            return None;
        }
        Some((host.to_string(), port.to_string()))
    }
}

/// Interpreta la salida de `adb mdns services`.
pub fn parse_mdns_services(out: &str) -> Vec<MdnsService> {
    let mut services = Vec::new();
    for raw in out.lines() {
        let line = raw.trim();
        if line.is_empty()
            || line.starts_with('*')
            || line.to_lowercase().starts_with("list of discovered")
        {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        let name = parts[0].trim().to_string();
        let service_type = parts[1].trim().trim_end_matches('.').to_string();
        let endpoint = parts[2].trim().to_string();
        if let Some((host, port)) = split_endpoint(&endpoint) {
            services.push(MdnsService {
                name,
                service_type,
                endpoint,
                host,
                port,
            });
        }
    }
    services
}

pub async fn check_mdns() -> bool {
    match run_adb(["mdns", "check"], 3000).await {
        Ok(out) => !out.to_lowercase().contains("error"),
        Err(_) => false,
    }
}

pub async fn list_services() -> Vec<MdnsService> {
    let out = adb_quiet(["mdns", "services"], 2500).await;
    parse_mdns_services(&out)
}

// ── Generación segura de credenciales y QR ───────────────────────────────

#[cfg(target_os = "windows")]
fn fill_random(buf: &mut [u8]) {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(
            h_algorithm: *mut std::ffi::c_void,
            pb_buffer: *mut u8,
            cb_buffer: u32,
            dw_flags: u32,
        ) -> i32;
    }
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        fallback_random(buf);
    }
}

#[cfg(not(target_os = "windows"))]
fn fill_random(buf: &mut [u8]) {
    fallback_random(buf);
}

fn fallback_random(buf: &mut [u8]) {
    let mut seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9e37_79b9_7f4a_7c15)
        ^ ((std::process::id() as u64).rotate_left(17));
    for b in buf.iter_mut() {
        seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        *b = (z ^ (z >> 31)) as u8;
    }
}

fn random_alnum(len: usize) -> String {
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut bytes = vec![0u8; len];
    fill_random(&mut bytes);
    bytes
        .into_iter()
        .map(|b| CHARS[(b as usize) % CHARS.len()] as char)
        .collect()
}

pub struct QrPayload {
    pub service_name: String,
    pub password: String,
    pub qr_text: String,
    pub qr_data_url: String,
}

/// Genera un código QR estándar de Depuración inalámbrica de Android (`WIFI:T:ADB;...`).
pub fn generate_qr_payload() -> Result<QrPayload, String> {
    let service_name = format!("studio-{}", random_alnum(10));
    let password = random_alnum(12);
    let qr_text = format!("WIFI:T:ADB;S:{service_name};P:{password};;");

    let code = QrCode::new(qr_text.as_bytes()).map_err(|e| format!("Error generando QR: {e}"))?;
    let svg_xml = code
        .render::<svg::Color>()
        .min_dimensions(200, 200)
        .quiet_zone(true)
        .dark_color(svg::Color("#0b1512"))
        .light_color(svg::Color("#ffffff"))
        .build();
    let encoded = base64::engine::general_purpose::STANDARD.encode(svg_xml.as_bytes());
    let qr_data_url = format!("data:image/svg+xml;base64,{encoded}");

    Ok(QrPayload {
        service_name,
        password,
        qr_text,
        qr_data_url,
    })
}

// ── Control de autoconexión mDNS ─────────────────────────────────────────

#[derive(Default)]
struct AutoConnectState {
    last_scan: Option<Instant>,
    /// Endpoints intentados recientemente (para no martillar teléfonos ajenos).
    attempts: HashMap<String, Instant>,
    /// Hosts o nombres desconectados manualmente por el usuario.
    suppressed: HashSet<String>,
    /// Últimos servicios `_adb-tls-connect._tcp` detectados en la red.
    discovered: Vec<MdnsService>,
}

fn auto_state() -> &'static Mutex<AutoConnectState> {
    static STATE: OnceLock<Mutex<AutoConnectState>> = OnceLock::new();
    STATE.get_or_init(Default::default)
}

fn key_from_serial(serial_or_host: &str) -> String {
    let s = serial_or_host.trim();
    if let Some((h, _)) = split_endpoint(s) {
        h
    } else if let Some(prefix) = s.split("._adb-tls-").next() {
        prefix.to_string()
    } else {
        s.to_string()
    }
}

/// Evita reconectar automáticamente un teléfono que el usuario acaba de desconectar.
pub fn mark_manually_disconnected(serial_or_host: &str) {
    let key = key_from_serial(serial_or_host);
    if !key.is_empty() {
        auto_state().lock().unwrap().suppressed.insert(key);
    }
}

/// Vuelve a permitir la autoconexión tras una conexión manual o vinculación QR.
pub fn clear_manually_disconnected(serial_or_host: &str) {
    let key = key_from_serial(serial_or_host);
    if !key.is_empty() {
        auto_state().lock().unwrap().suppressed.remove(&key);
    }
}

pub fn cached_discovered_connect_services() -> Vec<MdnsService> {
    auto_state().lock().unwrap().discovered.clone()
}

/// Busca servicios `_adb-tls-connect._tcp` por mDNS y conecta automáticamente los
/// que pertenezcan a teléfonos ya vinculados y no estén aún conectados.
/// Devuelve `true` si alguna conexión nueva tuvo éxito.
pub async fn auto_connect_discovered(
    online_serials: &[String],
    online_ips: &HashSet<String>,
) -> bool {
    let should_scan = {
        let mut st = auto_state().lock().unwrap();
        let due = st
            .last_scan
            .is_none_or(|t| t.elapsed() >= AUTO_CONNECT_SCAN_GAP);
        if due {
            st.last_scan = Some(Instant::now());
        }
        due
    };
    if !should_scan {
        return false;
    }

    let services: Vec<MdnsService> = list_services()
        .await
        .into_iter()
        .filter(MdnsService::is_connect)
        .collect();

    let to_try: Vec<MdnsService> = {
        let mut st = auto_state().lock().unwrap();
        st.discovered = services.clone();
        // Limpiar enfriamientos antiguos.
        st.attempts
            .retain(|_, t| t.elapsed() < AUTO_CONNECT_RETRY_COOLDOWN);

        services
            .into_iter()
            .filter(|svc| {
                // Evitar conectar si ya está online (por IP o por mDNS serial).
                if online_ips.contains(&svc.host) {
                    return false;
                }
                if online_serials.iter().any(|s| {
                    s == &svc.endpoint || s.starts_with(&svc.name) || s.starts_with(&format!("{}:", svc.host))
                }) {
                    return false;
                }
                if st.suppressed.contains(&svc.host) || st.suppressed.contains(&svc.name) {
                    return false;
                }
                if st.attempts.contains_key(&svc.endpoint) {
                    return false;
                }
                st.attempts.insert(svc.endpoint.clone(), Instant::now());
                true
            })
            .collect()
    };

    let mut connected_any = false;
    for svc in to_try {
        if let Ok(out) = run_adb(["connect", &svc.endpoint], 3500).await {
            let low = out.to_lowercase();
            if low.contains("connected to") || low.contains("already connected") {
                connected_any = true;
            }
        }
    }
    connected_any
}

// ── Gestor de emparejamiento por QR ──────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
pub struct QrStartResult {
    pub ok: bool,
    #[serde(rename = "qrDataUrl", skip_serializing_if = "Option::is_none")]
    pub qr_data_url: Option<String>,
    #[serde(rename = "serviceName", skip_serializing_if = "Option::is_none")]
    pub service_name: Option<String>,
    #[serde(rename = "mdnsAvailable")]
    pub mdns_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Default)]
pub struct QrPairingManager {
    active_cancel: Arc<AsyncMutex<Option<Arc<AtomicBool>>>>,
}

impl QrPairingManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn cancel(&self) {
        let mut guard = self.active_cancel.lock().await;
        if let Some(flag) = guard.take() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    pub async fn start(&self, app: AppHandle) -> QrStartResult {
        self.cancel().await;

        let mdns_available = check_mdns().await;
        let payload = match generate_qr_payload() {
            Ok(p) => p,
            Err(e) => {
                return QrStartResult {
                    ok: false,
                    qr_data_url: None,
                    service_name: None,
                    mdns_available,
                    error: Some(e),
                };
            }
        };

        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut guard = self.active_cancel.lock().await;
            *guard = Some(cancel.clone());
        }

        let service_name = payload.service_name.clone();
        let password = payload.password.clone();
        let active_ref = self.active_cancel.clone();

        tokio::spawn(async move {
            run_qr_watcher(app, service_name, password, cancel.clone()).await;
            let mut guard = active_ref.lock().await;
            if guard.as_ref().is_some_and(|c| Arc::ptr_eq(c, &cancel)) {
                *guard = None;
            }
        });

        QrStartResult {
            ok: true,
            qr_data_url: Some(payload.qr_data_url),
            service_name: Some(payload.service_name),
            mdns_available,
            error: None,
        }
    }
}

async fn run_qr_watcher(
    app: AppHandle,
    service_name: String,
    password: String,
    cancel: Arc<AtomicBool>,
) {
    let started = Instant::now();
    let emit = |state: &str, message: &str, endpoint: Option<&str>| {
        let _ = app.emit(
            "wifi:qr-status",
            serde_json::json!({
                "state": state,
                "message": message,
                "endpoint": endpoint,
            }),
        );
    };

    // 1. Esperar a que el teléfono escanee el QR y anuncie `_adb-tls-pairing._tcp`.
    let target = loop {
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        if started.elapsed() >= QR_TIMEOUT {
            emit("expired", "El código QR caducó. Pulsa «Nuevo QR» para generar otro.", None);
            return;
        }
        let services = list_services().await;
        if let Some(svc) = services
            .into_iter()
            .find(|s| s.is_pairing() && s.name == service_name)
        {
            break svc;
        }
        tokio::time::sleep(QR_POLL_INTERVAL).await;
    };

    if cancel.load(Ordering::SeqCst) {
        return;
    }

    // 2. Emparejar automáticamente.
    emit(
        "pairing",
        "Teléfono detectado. Vinculando…",
        Some(&target.endpoint),
    );
    clear_manually_disconnected(&target.host);

    let pair_out = match run_adb(["pair", &target.endpoint, &password], 30_000).await {
        Ok(t) => t,
        Err(e) => e,
    };
    if !pair_out.to_lowercase().contains("successfully paired") {
        emit(
            "error",
            &format!("No se pudo vincular el teléfono: {}", pair_out.trim()),
            Some(&target.endpoint),
        );
        return;
    }

    if cancel.load(Ordering::SeqCst) {
        return;
    }

    // 3. Conectar automáticamente al servicio `_adb-tls-connect._tcp` del mismo teléfono.
    emit(
        "connecting",
        "¡Vinculado! Conectando por Wi-Fi…",
        Some(&target.endpoint),
    );

    let connect_deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < connect_deadline {
        if cancel.load(Ordering::SeqCst) {
            return;
        }

        // Comprobar si adb ya lo autoconectó mediante ADB_MDNS_AUTO_CONNECT.
        let devs = adb_quiet(["devices"], 2500).await;
        if devs.lines().skip(1).any(|line| {
            let parts: Vec<&str> = line.split_whitespace().collect();
            parts.len() >= 2
                && parts[1] == "device"
                && (parts[0].starts_with(&format!("{}:", target.host))
                    || parts[0].contains("_adb-tls-connect"))
        }) {
            emit("connected", "Teléfono conectado por Wi-Fi.", Some(&target.host));
            return;
        }

        // Buscar el servicio de conexión anunciado por mDNS para esta IP.
        let services = list_services().await;
        if let Some(conn) = services
            .into_iter()
            .find(|s| s.is_connect() && s.host == target.host)
        {
            clear_manually_disconnected(&conn.name);
            if let Ok(out) = run_adb(["connect", &conn.endpoint], 5000).await {
                let low = out.to_lowercase();
                if low.contains("connected to") || low.contains("already connected") {
                    emit(
                        "connected",
                        "Teléfono conectado por Wi-Fi.",
                        Some(&conn.endpoint),
                    );
                    return;
                }
            }
        }

        tokio::time::sleep(Duration::from_millis(700)).await;
    }

    emit(
        "paired",
        "Teléfono vinculado. Si aún no aparece en Dispositivos, verifica que «Depuración inalámbrica» siga activada.",
        Some(&target.host),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mdns_services_lines() {
        let sample = "\
List of discovered mdns services
studio-Ab12Cd34Ef\t_adb-tls-pairing._tcp.\t192.168.1.42:37123
adb-TESTSERIAL01-xYz123\t_adb-tls-connect._tcp\t192.168.1.42:41759
adb-v6-test\t_adb-tls-connect._tcp\t[fe80::1]:42000
* daemon started successfully
";
        let list = parse_mdns_services(sample);
        assert_eq!(list.len(), 3);
        assert!(list[0].is_pairing());
        assert_eq!(list[0].name, "studio-Ab12Cd34Ef");
        assert_eq!(list[0].host, "192.168.1.42");
        assert_eq!(list[0].port, "37123");

        assert!(list[1].is_connect());
        assert_eq!(list[1].endpoint, "192.168.1.42:41759");

        assert!(list[2].is_connect());
        assert_eq!(list[2].host, "fe80::1");
        assert_eq!(list[2].port, "42000");
    }

    #[test]
    fn generates_valid_qr_payload_and_svg() {
        let a = generate_qr_payload().unwrap();
        let b = generate_qr_payload().unwrap();
        assert!(a.service_name.starts_with("studio-"));
        assert_eq!(a.password.len(), 12);
        assert_eq!(a.qr_text, format!("WIFI:T:ADB;S:{};P:{};;", a.service_name, a.password));
        assert!(a.qr_data_url.starts_with("data:image/svg+xml;base64,"));
        assert_ne!(a.service_name, b.service_name);
        assert_ne!(a.password, b.password);
    }

    #[test]
    fn manual_disconnect_key_extraction() {
        assert_eq!(key_from_serial("192.168.1.42:5555"), "192.168.1.42");
        assert_eq!(key_from_serial("adb-TESTSERIAL01._adb-tls-connect._tcp"), "adb-TESTSERIAL01");
        mark_manually_disconnected("192.168.99.99:5555");
        assert!(auto_state().lock().unwrap().suppressed.contains("192.168.99.99"));
        clear_manually_disconnected("192.168.99.99:41000");
        assert!(!auto_state().lock().unwrap().suppressed.contains("192.168.99.99"));
    }
}
