//! Cámara virtual multiplataforma.
//! - Windows: Unity Capture (DirectShow + memoria compartida + FFmpeg en proceso).
//! - Linux: `v4l2loopback` nativo mediante `scrcpy --v4l2-sink=/dev/videoN`.

use serde::Serialize;

use crate::profile::ResolvedProfile;

/// Estado ligero (sin bloqueos) de la cámara virtual para refrescar la bandeja del sistema.
#[derive(Debug, Clone, Copy, Default)]
pub struct VcamTraySnapshot {
    pub running: bool,
    pub show_window: bool,
    pub paused: bool,
    pub consumer_active: bool,
    pub supports_live_controls: bool,
    pub mf_active: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct VcamStatus {
    pub running: bool,
    /// true si la sesión activa muestra también la ventana `scrcpy Cámara`.
    #[serde(rename = "showWindow")]
    pub show_window: bool,
    /// true si la webcam está en pausa (enviando imagen de privacidad sin desconectar).
    pub paused: bool,
    /// true si la ventana `scrcpy Cámara` está fijada siempre encima.
    #[serde(rename = "alwaysOnTop")]
    pub always_on_top: bool,
    /// true si una app externa (OBS, Discord, Zoom…) está leyendo frames activamente.
    #[serde(rename = "consumerActive")]
    pub consumer_active: bool,
    /// true si el backend permite pausa/espejo/ocultar-ventana en 0 ms sin reiniciar.
    #[serde(rename = "supportsLiveControls")]
    pub supports_live_controls: bool,
    #[serde(rename = "isDriverInstalled")]
    pub is_driver_installed: bool,
    /// Filtro de 32 bits en Windows (en Linux siempre true).
    #[serde(rename = "isDriver32Installed")]
    pub is_driver32_installed: bool,
    /// Dispositivo virtual detectado en Linux (ej. `/dev/video10 · scrcpy Virtual Camera`).
    #[serde(rename = "deviceName", skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    pub serial: Option<String>,
    pub resolution: Option<String>,
    pub fps: Option<u32>,
    #[serde(rename = "startedAt")]
    pub started_at: Option<u64>,
    pub profile: Option<ResolvedProfile>,
    pub error: Option<String>,
}

/// Elige el dispositivo `v4l2loopback` preferido entre `(ruta, etiqueta)`.
/// Prioriza cualquier dispositivo cuya etiqueta contenga "scrcpy" o "virtual".
#[cfg_attr(target_os = "windows", allow(dead_code))]
pub(crate) fn pick_preferred_loopback(candidates: &[(String, String)]) -> Option<(String, String)> {
    candidates
        .iter()
        .find(|(_, label)| label.to_ascii_lowercase().contains("scrcpy"))
        .or_else(|| {
            candidates
                .iter()
                .find(|(_, label)| label.to_ascii_lowercase().contains("virtual"))
        })
        .or_else(|| candidates.first())
        .cloned()
}

/// Construye los argumentos de `scrcpy` para alimentar un dispositivo `v4l2loopback` en Linux.
#[cfg_attr(target_os = "windows", allow(dead_code))]
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_v4l2_scrcpy_args(
    serial: &str,
    v4l2_sink: &str,
    prof: &ResolvedProfile,
    scrcpy_ver: (u32, u32),
    compatible: bool,
    show_window: bool,
    always_on_top: bool,
    stay_awake: bool,
) -> Vec<String> {
    let mut args = vec![
        "-s".to_string(),
        serial.to_string(),
        "--video-source=camera".to_string(),
        "--no-audio".to_string(),
        format!("--v4l2-sink={v4l2_sink}"),
    ];
    if stay_awake && scrcpy_ver >= (2, 0) {
        // Mantiene el teléfono despierto tanto en USB como en Wi-Fi (scrcpy restaura el valor al salir).
        args.push("--screen-off-timeout=3600".to_string());
    }
    if show_window {
        args.push("--window-title".to_string());
        args.push("scrcpy Cámara".to_string());
        if always_on_top {
            args.push("--always-on-top".to_string());
        }
    } else {
        args.push("--no-window".to_string());
    }
    if let Some(ref id) = prof.camera_id {
        args.push(format!("--camera-id={id}"));
    } else {
        args.push(format!("--camera-facing={}", prof.facing));
    }
    if prof.verified {
        args.push(format!("--camera-size={}x{}", prof.width, prof.height));
    } else {
        args.push(format!("--max-size={}", prof.width.max(prof.height)));
        args.push(format!("--camera-ar={}:{}", prof.width, prof.height));
    }
    args.push(format!("--camera-fps={}", prof.fps));
    if prof.high_speed {
        args.push("--camera-high-speed".to_string());
    }
    if !compatible && prof.zoom > 1.0 && scrcpy_ver >= (3, 3) {
        args.push(format!("--camera-zoom={}", prof.zoom));
    }
    if !compatible && prof.torch && scrcpy_ver >= (3, 3) {
        args.push("--camera-torch".to_string());
    }
    if scrcpy_ver >= (2, 6)
        && let Some(orient) = prof.capture_orientation_arg()
    {
        args.push(format!("--capture-orientation={orient}"));
    }
    let codec = if compatible { "h264" } else { prof.codec.as_str() };
    args.push(format!("--video-codec={codec}"));
    if !compatible
        && let Some(ref enc) = prof.encoder
    {
        args.push(format!("--video-encoder={enc}"));
    }
    args.push(format!("--video-bit-rate={}M", prof.bitrate_mbps));
    if !compatible {
        args.push("--video-codec-options=low-latency=1,max-bframes=0".to_string());
    }
    args
}

#[cfg(target_os = "windows")]
pub(crate) mod preview_d3d11;
#[cfg(target_os = "windows")]
mod preview_win;
#[cfg(target_os = "windows")]
pub(crate) mod win_mf;
#[cfg(target_os = "windows")]
pub(crate) mod win;
#[cfg(target_os = "windows")]
pub use win::VcamManager;

#[cfg(not(target_os = "windows"))]
mod linux;
#[cfg(not(target_os = "windows"))]
pub use linux::VcamManager;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_scrcpy_loopback_device_first() {
        let list = vec![
            ("/dev/video10".into(), "Dummy video device (0x0000)".into()),
            ("/dev/video11".into(), "scrcpy Virtual Camera".into()),
            ("/dev/video12".into(), "OBS Virtual Camera".into()),
        ];
        assert_eq!(
            pick_preferred_loopback(&list),
            Some(("/dev/video11".into(), "scrcpy Virtual Camera".into()))
        );
        let fallback = vec![
            ("/dev/video10".into(), "Dummy video device".into()),
            ("/dev/video12".into(), "OBS Virtual Camera".into()),
        ];
        assert_eq!(
            pick_preferred_loopback(&fallback),
            Some(("/dev/video12".into(), "OBS Virtual Camera".into()))
        );
        assert_eq!(pick_preferred_loopback(&[]), None);
    }

    #[test]
    fn builds_v4l2_scrcpy_args_with_vertical_and_mirror() {
        let prof = ResolvedProfile {
            camera_id: Some("1".into()),
            facing: "front".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            high_speed: false,
            codec: "h265".into(),
            encoder: Some("c2.android.hevc.encoder".into()),
            bitrate_mbps: 16,
            zoom: 1.5,
            torch: false,
            orientation: 270,
            vertical: true,
            mirror: true,
            notes: vec![],
            verified: true,
            throttle: 0,
        };
        let args = build_v4l2_scrcpy_args("SER123", "/dev/video10", &prof, (4, 1), false, false, false, true);
        assert!(args.contains(&"--no-window".to_string()));
        assert!(args.contains(&"--v4l2-sink=/dev/video10".to_string()));
        assert!(args.contains(&"--screen-off-timeout=3600".to_string()));
        assert!(args.contains(&"--camera-id=1".to_string()));
        assert!(args.contains(&"--camera-size=1920x1080".to_string()));
        assert!(args.contains(&"--camera-fps=60".to_string()));
        assert!(args.contains(&"--capture-orientation=flip90".to_string()));
        assert!(args.contains(&"--video-encoder=c2.android.hevc.encoder".to_string()));

        let windowed = build_v4l2_scrcpy_args("SER123", "/dev/video10", &prof, (4, 1), false, true, true, false);
        assert!(!windowed.contains(&"--no-window".to_string()));
        assert!(!windowed.contains(&"--screen-off-timeout=3600".to_string()));
        assert!(windowed.contains(&"--window-title".to_string()));
        assert!(windowed.contains(&"--always-on-top".to_string()));
        assert!(windowed.contains(&"--v4l2-sink=/dev/video10".to_string()));

        let compat = build_v4l2_scrcpy_args("SER123", "/dev/video10", &prof, (3, 1), true, false, false, true);
        assert!(compat.contains(&"--video-codec=h264".to_string()));
        assert!(!compat.iter().any(|a| a.starts_with("--video-encoder=")));
        assert!(!compat.iter().any(|a| a.starts_with("--video-codec-options=")));
        assert!(!compat.iter().any(|a| a.starts_with("--camera-zoom=")));
    }
}
