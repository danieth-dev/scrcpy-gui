//! Descubrimiento Wi-Fi automático (mDNS) y emparejamiento por código QR (Android 11+).
//!
//! Combina múltiples fuentes de descubrimiento para funcionar sin configuración
//! tanto en Windows como en cualquier distribución de Linux:
//! 1. **mDNS nativo en Rust (`mdns-sd`)**: escucha y consulta directamente
//!    `_adb-tls-pairing._tcp.local.` y `_adb-tls-connect._tcp.local.` sin
//!    depender de `libdns_sd.so` ni del mDNS interno de `adb` (que suele venir
//!    desactivado o roto en paquetes de Linux).
//! 2. **`adb mdns services`**: respaldo nativo de Android Platform-Tools.
//! 3. **`avahi-browse` (Linux)**: respaldo vía D-Bus al demonio Avahi del sistema
//!    cuando un cortafuegos restringe el puerto UDP 5353.
//!
//! Flujo QR: genera `WIFI:T:ADB;S:<servicio>;P:<clave>;;`, vigila
//! `_adb-tls-pairing._tcp`, ejecuta `adb pair` automáticamente y conecta el
//! servicio `_adb-tls-connect._tcp` (siempre priorizando IPv4).

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine as _;
use mdns_sd::{ResolvedService, ServiceDaemon, ServiceEvent};
use qrcode::render::svg;
use qrcode::QrCode;
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex as AsyncMutex;

use crate::adb::{adb_quiet, run_adb};
use crate::tools::find_adb;
#[cfg(not(target_os = "windows"))]
use crate::tools::sanitize_host_cmd;

const QR_TIMEOUT: Duration = Duration::from_secs(180);
const QR_HINT_AFTER: Duration = Duration::from_secs(20);
const QR_POLL_INTERVAL: Duration = Duration::from_millis(200);
const AUTO_CONNECT_SCAN_GAP: Duration = Duration::from_secs(8);
const AUTO_CONNECT_RETRY_COOLDOWN: Duration = Duration::from_secs(60);

const PAIRING_TYPE_LOCAL: &str = "_adb-tls-pairing._tcp.local.";
const CONNECT_TYPE_LOCAL: &str = "_adb-tls-connect._tcp.local.";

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

    fn is_ipv4(&self) -> bool {
        self.host.parse::<Ipv4Addr>().is_ok()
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

fn format_endpoint(ip: &str, port: &str) -> String {
    if ip.contains(':') && !ip.starts_with('[') {
        format!("[{ip}]:{port}")
    } else {
        format!("{ip}:{port}")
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

/// Interpreta la salida parseable de `avahi-browse -p -r -t <tipo>`:
/// `=;wlan0;IPv4;studio-Ab12Cd34Ef;_adb-tls-pairing._tcp;local;Android.local;192.168.1.42;37123;""`
pub fn parse_avahi_browse(out: &str) -> Vec<MdnsService> {
    let mut services = Vec::new();
    for raw in out.lines() {
        let line = raw.trim();
        if !line.starts_with("=;") {
            continue;
        }
        let fields: Vec<&str> = line.split(';').collect();
        if fields.len() < 9 {
            continue;
        }
        let name = unescape_avahi(fields[3].trim());
        let service_type = fields[4].trim().trim_end_matches('.').to_string();
        let host = fields[7].trim().to_string();
        let port = fields[8].trim().to_string();
        if name.is_empty() || service_type.is_empty() || host.is_empty() || port.is_empty() {
            continue;
        }
        let endpoint = format_endpoint(&host, &port);
        services.push(MdnsService {
            name,
            service_type,
            endpoint,
            host,
            port,
        });
    }
    services
}

/// Decodifica secuencias decimales `\032` usadas por `avahi-browse -p`.
fn unescape_avahi(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let digits = &s[i + 1..i + 4];
            if digits.bytes().all(|b| b.is_ascii_digit())
                && let Ok(val) = digits.parse::<u8>()
            {
                out.push(val);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// Combina servicios de varias fuentes deduplicando por `(name, service_type)`
/// y priorizando siempre direcciones IPv4 sobre IPv6 link-local.
fn merge_services(sources: impl IntoIterator<Item = Vec<MdnsService>>) -> Vec<MdnsService> {
    let mut by_key: HashMap<(String, String), MdnsService> = HashMap::new();
    for list in sources {
        for svc in list {
            let key = (svc.name.clone(), svc.service_type.clone());
            match by_key.get(&key) {
                Some(existing) if existing.is_ipv4() && !svc.is_ipv4() => {}
                Some(existing) if existing.is_ipv4() == svc.is_ipv4() => {}
                _ => {
                    by_key.insert(key, svc);
                }
            }
        }
    }
    by_key.into_values().collect()
}

// ── Descubrimiento mDNS nativo en Rust (`mdns-sd`) ───────────────────────

fn pick_best_ip(resolved: &ResolvedService) -> Option<IpAddr> {
    let v4 = resolved.get_addresses_v4();
    // 1. IPv4 en red LAN (no loopback ni link-local 169.254.x.x).
    if let Some(ip) = v4.iter().find(|ip| !ip.is_loopback() && !ip.is_link_local()) {
        return Some(IpAddr::V4(*ip));
    }
    // 2. Cualquier IPv4 no loopback.
    if let Some(ip) = v4.iter().find(|ip| !ip.is_loopback()) {
        return Some(IpAddr::V4(*ip));
    }
    // 3. Respaldo IPv6 no loopback.
    resolved
        .get_addresses()
        .iter()
        .map(|s| s.to_ip_addr())
        .find(|ip| !ip.is_loopback())
}

fn resolved_to_mdns_service(resolved: &ResolvedService) -> Option<MdnsService> {
    if resolved.port == 0 {
        return None;
    }
    let ip = pick_best_ip(resolved)?;
    let ty_domain = resolved.ty_domain.trim();
    let suffix = format!(".{ty_domain}");
    let raw_name = resolved
        .fullname
        .strip_suffix(&suffix)
        .unwrap_or_else(|| resolved.fullname.split('.').next().unwrap_or(&resolved.fullname));
    let name = raw_name.replace(r"\.", ".").replace(r"\\", "\\");
    if name.is_empty() {
        return None;
    }
    let service_type = ty_domain
        .trim_end_matches(".local.")
        .trim_end_matches(".local")
        .trim_end_matches('.')
        .to_string();
    let host = ip.to_string();
    let port = resolved.port.to_string();
    let endpoint = format_endpoint(&host, &port);
    Some(MdnsService {
        name,
        service_type,
        endpoint,
        host,
        port,
    })
}

struct NativeMdns {
    daemon: ServiceDaemon,
    services: Arc<Mutex<HashMap<String, MdnsService>>>,
}

impl NativeMdns {
    fn start() -> Option<Self> {
        let daemon = ServiceDaemon::new().ok()?;
        let services: Arc<Mutex<HashMap<String, MdnsService>>> = Arc::new(Mutex::new(HashMap::new()));

        if let Ok(rx) = daemon.browse(CONNECT_TYPE_LOCAL) {
            let map = services.clone();
            std::thread::spawn(move || {
                while let Ok(ev) = rx.recv() {
                    match ev {
                        ServiceEvent::ServiceResolved(info) => {
                            let key = info.fullname.clone();
                            if let Some(svc) = resolved_to_mdns_service(&info) {
                                map.lock().unwrap().insert(key, svc);
                            }
                        }
                        ServiceEvent::ServiceRemoved(_, fullname) => {
                            map.lock().unwrap().remove(&fullname);
                        }
                        _ => {}
                    }
                }
            });
        }

        Some(Self { daemon, services })
    }

    fn snapshot(&self) -> Vec<MdnsService> {
        self.services.lock().unwrap().values().cloned().collect()
    }

    /// Inicia una búsqueda activa dedicada para `_adb-tls-pairing._tcp.local.`
    /// durante una sesión QR; al soltar el guard se detiene limpiamente.
    fn browse_pairing(&self) -> Option<(mdns_sd::Receiver<ServiceEvent>, BrowseGuard<'_>)> {
        let rx = self.daemon.browse(PAIRING_TYPE_LOCAL).ok()?;
        Some((rx, BrowseGuard { daemon: &self.daemon, ty: PAIRING_TYPE_LOCAL }))
    }
}

struct BrowseGuard<'a> {
    daemon: &'a ServiceDaemon,
    ty: &'static str,
}

impl Drop for BrowseGuard<'_> {
    fn drop(&mut self) {
        let _ = self.daemon.stop_browse(self.ty);
    }
}

fn native_mdns() -> Option<&'static NativeMdns> {
    static NATIVE: OnceLock<Option<NativeMdns>> = OnceLock::new();
    NATIVE.get_or_init(NativeMdns::start).as_ref()
}

/// En Linux consulta `avahi-browse` como respaldo si está instalado en el sistema.
#[cfg(not(target_os = "windows"))]
async fn list_avahi_services(service_type: &str) -> Vec<MdnsService> {
    let mut cmd = tokio::process::Command::new("avahi-browse");
    sanitize_host_cmd(&mut cmd);
    let fut = cmd
        .args(["-p", "-r", "-t", service_type])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let Ok(Ok(out)) = tokio::time::timeout(Duration::from_millis(1800), fut).await else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_avahi_browse(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(target_os = "windows")]
async fn list_avahi_services(_service_type: &str) -> Vec<MdnsService> {
    Vec::new()
}

pub async fn check_mdns() -> bool {
    if native_mdns().is_some() {
        return true;
    }
    match run_adb(["mdns", "check"], 3000).await {
        Ok(out) => {
            let low = out.to_lowercase();
            !low.contains("error") && !low.contains("unavailable") && !low.contains("unknown")
        }
        Err(_) => false,
    }
}

pub async fn list_services() -> Vec<MdnsService> {
    let native = native_mdns().map(NativeMdns::snapshot).unwrap_or_default();
    let (adb_out, avahi_pair, avahi_conn) = tokio::join!(
        adb_quiet(["mdns", "services"], 2000),
        list_avahi_services("_adb-tls-pairing._tcp"),
        list_avahi_services("_adb-tls-connect._tcp"),
    );
    let adb_svcs = parse_mdns_services(&adb_out);
    merge_services([native, adb_svcs, avahi_pair, avahi_conn])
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
    use std::io::Read;
    if let Ok(mut f) = std::fs::File::open("/dev/urandom")
        && f.read_exact(buf).is_ok()
    {
        return;
    }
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

        // Sin `adb` instalado el QR nunca podría vincular el teléfono: avisar en el acto.
        if find_adb().is_none() {
            #[cfg(target_os = "windows")]
            let msg = "No se encontró adb.exe en la carpeta de la app.".to_string();
            #[cfg(not(target_os = "windows"))]
            let msg = "Instala adb y scrcpy en Linux para conectar por QR (ej. sudo apt install adb scrcpy).".to_string();
            return QrStartResult {
                ok: false,
                qr_data_url: None,
                service_name: None,
                mdns_available: false,
                error: Some(msg),
            };
        }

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

fn matches_service_name(found: &str, expected: &str) -> bool {
    let f = found.trim().trim_end_matches('.');
    let e = expected.trim();
    f == e || f.starts_with(&format!("{e}."))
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

    // Lanzar una consulta mDNS fresca de emparejamiento al abrir el QR para
    // detectar el anuncio de Android en <200 ms.
    let pairing_browse = native_mdns().and_then(NativeMdns::browse_pairing);
    let mut hint_sent = false;
    let mut last_fallback_poll = Instant::now() - Duration::from_secs(2);

    // 1. Esperar a que el teléfono escanee el QR y anuncie `_adb-tls-pairing._tcp`.
    let target = loop {
        if cancel.load(Ordering::SeqCst) {
            return;
        }
        if started.elapsed() >= QR_TIMEOUT {
            emit("expired", "El código QR caducó. Pulsa «Nuevo QR» para generar otro.", None);
            return;
        }
        if !hint_sent && started.elapsed() >= QR_HINT_AFTER {
            hint_sent = true;
            emit(
                "waiting_hint",
                "Esperando escaneo… Si el teléfono se queda en «Vinculando», revisa el firewall (UDP 5353) o usa el código manual abajo.",
                None,
            );
        }

        // 1a. Comprobar eventos inmediatos del navegador mDNS nativo en Rust.
        if let Some((ref rx, _)) = pairing_browse {
            let mut matched: Option<MdnsService> = None;
            while let Ok(ev) = rx.try_recv() {
                if let ServiceEvent::ServiceResolved(info) = ev
                    && let Some(svc) = resolved_to_mdns_service(&info)
                    && svc.is_pairing()
                    && matches_service_name(&svc.name, &service_name)
                    && matched.as_ref().is_none_or(|m| !m.is_ipv4() && svc.is_ipv4())
                {
                    matched = Some(svc);
                }
            }
            if let Some(svc) = matched {
                break svc;
            }
        }

        // 1b. Cada ~1.2 s consultar también `adb mdns services` y `avahi-browse`.
        if last_fallback_poll.elapsed() >= Duration::from_millis(1200) {
            last_fallback_poll = Instant::now();
            let services = list_services().await;
            if let Some(svc) = services
                .into_iter()
                .find(|s| s.is_pairing() && matches_service_name(&s.name, &service_name))
            {
                break svc;
            }
        }
        tokio::time::sleep(QR_POLL_INTERVAL).await;
    };
    drop(pairing_browse);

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
    let pair_low = pair_out.to_lowercase();
    if !pair_low.contains("successfully paired") {
        let msg = if pair_low.contains("unknown command") {
            "Tu versión de adb es demasiado antigua para vincular por QR. Actualiza platform-tools o conecta por cable USB.".to_string()
        } else {
            format!("No se pudo vincular el teléfono: {}", pair_out.trim())
        };
        emit("error", &msg, Some(&target.endpoint));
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
    fn parses_avahi_browse_output_and_prefers_ipv4() {
        let sample = "\
+;wlan0;IPv4;studio-Ab12Cd34Ef;_adb-tls-pairing._tcp;local
=;wlan0;IPv6;studio-Ab12Cd34Ef;_adb-tls-pairing._tcp;local;Android.local;fe80::1234;37123;\"\"
=;wlan0;IPv4;studio-Ab12Cd34Ef;_adb-tls-pairing._tcp;local;Android.local;192.168.1.42;37123;\"\"
=;wlan0;IPv4;adb-TEST\\032PHONE;_adb-tls-connect._tcp;local;Android.local;192.168.1.42;41759;\"\"
";
        let parsed = parse_avahi_browse(sample);
        assert_eq!(parsed.len(), 3);
        let merged = merge_services([parsed]);
        assert_eq!(merged.len(), 2);
        let pair = merged.iter().find(|s| s.is_pairing()).unwrap();
        assert_eq!(pair.host, "192.168.1.42");
        assert_eq!(pair.endpoint, "192.168.1.42:37123");
        let conn = merged.iter().find(|s| s.is_connect()).unwrap();
        assert_eq!(conn.name, "adb-TEST PHONE");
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
