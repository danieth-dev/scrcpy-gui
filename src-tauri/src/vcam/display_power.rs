//! Control ligero de energía de pantalla para sesiones de Webcam (Windows y Linux).
//!
//! `scrcpy-server` con `video_source=camera` desactiva los comandos de pantalla en su
//! `Controller` principal. Para apagar el panel físico OLED/LCD del teléfono por software
//! (`SurfaceControl.setDisplayPowerMode(POWER_MODE_OFF)`) sin bloquear Android ni cortar
//! `Camera2` ni suspender la depuración Wi-Fi, este módulo abre una sesión compañera solo
//! de control (`video=false audio=false control=true cleanup=true`) usando una copia
//! aislada del servidor (`/data/local/tmp/scrcpy-ctl.jar`) y envía:
//! - `[10, 0]` (`TYPE_SET_DISPLAY_POWER = OFF`): apaga el panel físico (0 W de pantalla),
//!   manteniendo Android despierto y desbloqueado (`keep_active=true` en scrcpy 4.0+).
//! - `[10, 1]` (`TYPE_SET_DISPLAY_POWER = ON`): restaura el panel al instante (0 ms).
//! - Al cerrar o caer la conexión, `CleanUp` del propio servidor en Android garantiza la
//!   restauración automática de la pantalla.

use std::io::{Read, Write};
use std::net::TcpStream as StdTcpStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};

use crate::profile::{no_window, run_adb, DEVICE_SERVER_PATH};

/// Ruta temporal aislada en Android para no colisionar con `CleanUp.unlinkSelf()`
/// del servidor principal de cámara (`/data/local/tmp/scrcpy-server.jar`).
pub const DEVICE_CTL_SERVER_PATH: &str = "/data/local/tmp/scrcpy-ctl.jar";

/// `ControlMessage.TYPE_SET_DISPLAY_POWER` (estable desde scrcpy 2.0 hasta 4.x).
pub const TYPE_SET_DISPLAY_POWER: u8 = 10;

/// Genera los 2 bytes de protocolo scrcpy para encender o apagar el panel físico.
#[inline]
pub const fn display_power_packet(screen_off: bool) -> [u8; 2] {
    [TYPE_SET_DISPLAY_POWER, if screen_off { 0 } else { 1 }]
}

/// Construye el comando remoto de `scrcpy-server` solo de control.
///
/// No incluye `stay_awake` ni `screen_off_timeout` porque el servidor principal de
/// cámara ya guarda y restaura esos ajustes en su propio `CleanUp`.
pub(crate) fn build_ctl_server_cmd(
    version: &str,
    scid: &str,
    scrcpy_ver: (u32, u32),
    keep_active: bool,
) -> String {
    let keep_opt = if keep_active && scrcpy_ver >= (4, 0) {
        " keep_active=true"
    } else {
        ""
    };
    format!(
        "CLASSPATH={DEVICE_CTL_SERVER_PATH} app_process / com.genymobile.scrcpy.Server {version} \
         scid={scid} log_level=info tunnel_forward=true video=false audio=false control=true \
         cleanup=true power_on=false clipboard_autosync=false{keep_opt} \
         send_device_meta=false send_dummy_byte=true"
    )
}

fn free_local_port() -> Result<u16, String> {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0))
        .map_err(|e| format!("Sin puertos libres para control de pantalla: {e}"))?;
    l.local_addr().map(|a| a.port()).map_err(|e| e.to_string())
}

fn random_scid() -> u32 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mixed = nanos ^ (std::process::id() as u64).rotate_left(29) ^ 0x5A3C_9E17;
    (mixed as u32 ^ (mixed >> 32) as u32) & 0x7FFF_FFFF
}

fn drain_discard<R: AsyncRead + Unpin + Send + 'static>(mut reader: R) {
    tokio::spawn(async move {
        let mut buf = [0u8; 1024];
        while matches!(reader.read(&mut buf).await, Ok(n) if n > 0) {}
    });
}

async fn connect_ctl_tunnel(
    port: u16,
    child: &mut Child,
    cancel: &AtomicBool,
) -> Result<TcpStream, String> {
    let start = Instant::now();
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("Control de pantalla cancelado".into());
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "El canal de control de pantalla terminó antes de conectar ({status})"
            ));
        }
        if start.elapsed() > Duration::from_secs(6) {
            return Err("Tiempo de espera agotado abriendo el control de pantalla".into());
        }
        if let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)).await {
            let mut b = [0u8; 1];
            if let Ok(Ok(_)) =
                tokio::time::timeout(Duration::from_secs(2), s.read_exact(&mut b)).await
            {
                let _ = s.set_nodelay(true);
                return Ok(s);
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Copia en flash (`/data/local/tmp/scrcpy-server.jar` → `/data/local/tmp/scrcpy-ctl.jar`)
/// justo antes de lanzar el servidor de cámara para evitar subir dos veces el `.jar` por Wi-Fi.
pub async fn stage_ctl_jar_from_server(adb_path: &Path, serial: &str) -> bool {
    let cmd = format!("cp {DEVICE_SERVER_PATH} {DEVICE_CTL_SERVER_PATH}");
    run_adb(adb_path, &["-s", serial, "shell", &cmd]).await.is_ok()
}

pub struct DisplayPowerController {
    adb_path: PathBuf,
    serial: String,
    fwd_local: String,
    stream: Mutex<Option<StdTcpStream>>,
    child: Mutex<Option<Child>>,
    screen_off: AtomicBool,
    closed: AtomicBool,
}

impl DisplayPowerController {
    /// Abre el canal compañero de control de pantalla para una sesión de webcam.
    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        adb_path: PathBuf,
        server_local: PathBuf,
        version: String,
        scrcpy_ver: (u32, u32),
        serial: String,
        stay_awake: bool,
        initial_screen_off: bool,
        jar_already_staged: bool,
        cancel: &AtomicBool,
    ) -> Result<Arc<Self>, String> {
        if scrcpy_ver < (2, 0) {
            return Err("El apagado de pantalla en webcam requiere scrcpy 2.0 o superior".into());
        }
        if cancel.load(Ordering::SeqCst) {
            return Err("Cancelado".into());
        }

        if !jar_already_staged {
            let server_str = server_local.to_string_lossy().to_string();
            run_adb(&adb_path, &["-s", &serial, "push", &server_str, DEVICE_CTL_SERVER_PATH])
                .await
                .map_err(|e| format!("No se pudo preparar el control de pantalla: {e}"))?;
        }

        let scid = format!("{:08x}", random_scid());
        let port = free_local_port()?;
        let fwd_local = format!("tcp:{port}");
        let fwd_remote = format!("localabstract:scrcpy_{scid}");

        run_adb(&adb_path, &["-s", &serial, "forward", &fwd_local, &fwd_remote])
            .await
            .map_err(|e| format!("No se pudo abrir el túnel de control de pantalla: {e}"))?;

        let cleanup_fwd = || {
            let adb = adb_path.clone();
            let ser = serial.clone();
            let fwd = fwd_local.clone();
            async move {
                let _ = run_adb(&adb, &["-s", &ser, "forward", "--remove", &fwd]).await;
            }
        };

        let server_cmd = build_ctl_server_cmd(&version, &scid, scrcpy_ver, stay_awake);
        let mut child = match no_window(Command::new(&adb_path).args(["-s", &serial, "shell", &server_cmd]))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                cleanup_fwd().await;
                return Err(format!("No se pudo iniciar el control de pantalla: {e}"));
            }
        };
        if let Some(out) = child.stdout.take() {
            drain_discard(out);
        }
        if let Some(err) = child.stderr.take() {
            drain_discard(err);
        }

        let sock = match connect_ctl_tunnel(port, &mut child, cancel).await {
            Ok(s) => s,
            Err(e) => {
                let _ = child.kill().await;
                cleanup_fwd().await;
                return Err(e);
            }
        };

        let std_sock = match sock
            .into_std()
            .and_then(|s| s.set_nonblocking(false).map(|_| s))
            .and_then(|s| s.set_write_timeout(Some(Duration::from_secs(2))).map(|_| s))
        {
            Ok(s) => s,
            Err(e) => {
                let _ = child.kill().await;
                cleanup_fwd().await;
                return Err(format!("Error configurando socket de control: {e}"));
            }
        };

        // Drenar mensajes entrantes del servidor para que el buffer TCP nunca se llene.
        if let Ok(mut rx_clone) = std_sock.try_clone() {
            let _ = std::thread::Builder::new()
                .name("vcam-ctl-rx".into())
                .spawn(move || {
                    let mut buf = [0u8; 512];
                    while matches!(rx_clone.read(&mut buf), Ok(n) if n > 0) {}
                });
        }

        let ctl = Arc::new(Self {
            adb_path,
            serial,
            fwd_local,
            stream: Mutex::new(Some(std_sock)),
            child: Mutex::new(Some(child)),
            screen_off: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        });

        if initial_screen_off {
            let _ = ctl.set_screen_off(true);
        }

        Ok(ctl)
    }

    /// Apaga (`true`) o enciende (`false`) el panel físico del teléfono en 0 ms.
    pub fn set_screen_off(&self, off: bool) -> Result<bool, String> {
        if self.closed.load(Ordering::SeqCst) {
            return Err("El canal de control de pantalla ya está cerrado".into());
        }
        let mut guard = self.stream.lock().unwrap();
        let Some(ref mut s) = *guard else {
            return Err("Sin conexión con el control de pantalla del teléfono".into());
        };
        let pkt = display_power_packet(off);
        s.write_all(&pkt)
            .and_then(|_| s.flush())
            .map_err(|e| format!("No se pudo cambiar el estado de la pantalla del teléfono: {e}"))?;
        self.screen_off.store(off, Ordering::SeqCst);
        Ok(off)
    }

    pub fn is_screen_off(&self) -> bool {
        self.screen_off.load(Ordering::Relaxed)
    }

    pub fn serial(&self) -> &str {
        &self.serial
    }

    /// Restaura la pantalla (si estaba apagada) y cierra el socket/proceso síncronamente.
    pub fn close_sync(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(mut guard) = self.stream.lock()
            && let Some(mut s) = guard.take()
        {
            if self.screen_off.swap(false, Ordering::SeqCst) {
                let _ = s.write_all(&display_power_packet(false));
                let _ = s.flush();
            }
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        if let Ok(mut cguard) = self.child.lock()
            && let Some(mut c) = cguard.take()
        {
            let _ = c.start_kill();
        }
    }

    /// Cierre completo asíncrono: restaura la pantalla, cierra el servidor y limpia `adb forward`.
    pub async fn shutdown(&self) {
        self.close_sync();
        tokio::time::sleep(Duration::from_millis(80)).await;
        let _ = run_adb(
            &self.adb_path,
            &["-s", &self.serial, "forward", "--remove", &self.fwd_local],
        )
        .await;
    }
}

impl Drop for DisplayPowerController {
    fn drop(&mut self) {
        self.close_sync();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_display_power_control_packets() {
        assert_eq!(display_power_packet(true), [10, 0]);
        assert_eq!(display_power_packet(false), [10, 1]);
    }

    #[test]
    fn builds_ctl_server_cmd_per_version_without_touching_timeout() {
        let cmd4 = build_ctl_server_cmd("4.1", "01020304", (4, 1), true);
        assert!(cmd4.contains("CLASSPATH=/data/local/tmp/scrcpy-ctl.jar"));
        assert!(cmd4.contains("video=false audio=false control=true"));
        assert!(cmd4.contains("cleanup=true"));
        assert!(cmd4.contains("power_on=false"));
        assert!(cmd4.contains("clipboard_autosync=false"));
        assert!(cmd4.contains("keep_active=true"));
        assert!(!cmd4.contains("stay_awake="));
        assert!(!cmd4.contains("screen_off_timeout="));

        // En scrcpy < 4.0 no existe `keep_active`.
        let cmd3 = build_ctl_server_cmd("3.1", "01020304", (3, 1), true);
        assert!(!cmd3.contains("keep_active="));

        // Con stay_awake=false no pide keep_active.
        let cmd_no_keep = build_ctl_server_cmd("4.1", "01020304", (4, 1), false);
        assert!(!cmd_no_keep.contains("keep_active="));
    }
}
