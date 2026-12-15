/**
 * tauri-bridge.js
 * Adaptador de compatibilidad transparente para scrcpy GUI.
 * Emula la API de window.api expuesta originalmente por preload.js en Electron,
 * mapeando cada llamada a comandos y eventos nativos de Tauri v2.
 */

(function () {
  // Si window.api ya existe (ej. ejecutándose dentro de Electron), no hacemos nada
  if (window.api) return;

  const getTauri = () => window.__TAURI__;

  // Invocar comando Tauri de manera segura
  async function invoke(cmd, args = {}) {
    const t = getTauri();
    if (!t || !t.core || !t.core.invoke) {
      console.error(`[tauri-bridge] Tauri core no disponible para invocar: ${cmd}`);
      return { ok: false, error: 'Tauri core no inicializado' };
    }
    try {
      return await t.core.invoke(cmd, args);
    } catch (err) {
      console.error(`[tauri-bridge] Error en invoke(${cmd}):`, err);
      return { ok: false, error: typeof err === 'string' ? err : err.message || String(err) };
    }
  }

  // Suscribirse a eventos de Tauri
  function listenEvent(eventName, callback) {
    const t = getTauri();
    if (!t || !t.event || !t.event.listen) {
      console.warn(`[tauri-bridge] Tauri event listener no disponible para: ${eventName}`);
      return () => {};
    }

    let unlistenFn = null;
    let cancelled = false;

    t.event.listen(eventName, (event) => {
      if (!cancelled && typeof callback === 'function') {
        callback(event.payload);
      }
    }).then((unlisten) => {
      if (cancelled) {
        unlisten();
      } else {
        unlistenFn = unlisten;
      }
    }).catch((err) => {
      console.error(`[tauri-bridge] Error registrando listener para ${eventName}:`, err);
    });

    return () => {
      cancelled = true;
      if (unlistenFn) unlistenFn();
    };
  }

  window.api = {
    // ── Ventana (emulando el comportamiento de Electron) ───────────
    minimize: () => invoke('win_minimize'),
    maximize: () => invoke('win_maximize'),
    close:    () => invoke('win_close'),

    // ── Herramientas e Información de la App ───────────────────────
    getToolsStatus: () => invoke('get_tools_status'),
    runDiagnostics: () => invoke('run_diagnostics'),
    getAppInfo:     () => invoke('get_app_info'),
    checkUpdates:   () => invoke('check_updates'),
    openExternal:   (url) => invoke('open_external', { url }),
    getAutostart:   () => invoke('get_autostart'),
    setAutostart:   (enabled) => invoke('set_autostart', { enabled }),

    // ── ADB & Conectividad ─────────────────────────────────────────
    getDevices:     () => invoke('adb_get_devices'),
    pairWifi:       (host, port, code) => invoke('adb_pair', { host, port, code }),
    connectWifi:    (ip, port) => invoke('adb_connect', { ip, port: String(port) }),
    disconnect:     (serial)   => invoke('adb_disconnect', { serial }),
    enableTcpip:    (serial)   => invoke('adb_enable_tcpip', { serial }),
    wifiQrStart:    ()         => invoke('wifi_qr_start'),
    wifiQrCancel:   ()         => invoke('wifi_qr_cancel'),
    onWifiQrStatus: (cb)       => listenEvent('wifi:qr-status', cb),

    // ── scrcpy Core ────────────────────────────────────────────────
    launchScrcpy:   (serial, options) => invoke('scrcpy_launch', { serial, options }),
    stopScrcpy:     (serial)          => invoke('scrcpy_stop', { serial }),
    startRecording: (serial, options) => invoke('scrcpy_start_recording', { serial, options }),
    stopRecording:  (serial)          => invoke('scrcpy_stop_recording', { serial }),
    takeScreenshot: (serial)          => invoke('take_screenshot', { serial }),
    pickFile:       ()                => invoke('pick_file_for_device'),
    sendFile:       (serial, path)    => invoke('adb_send_file', { serial, path }),
    openPath:       (path)            => invoke('open_path', { path }),
    getSessions:    ()                => invoke('scrcpy_get_sessions'),

    onScrcpyStopped: (cb) => listenEvent('scrcpy:stopped', cb),
    onScrcpyTexture: (cb) => listenEvent('scrcpy:texture', cb),

    // ── DirectShow Virtual Camera (Windows / OBS / Discord / Zoom) ──
    vcamGetStatus:        ()                => invoke('vcam_get_status'),
    vcamStart:            (serial, options) => invoke('vcam_start', { serial, options }),
    vcamStop:             ()                => invoke('vcam_stop'),
    vcamSetPaused:        (paused)          => invoke('vcam_set_paused', { paused }),
    vcamSetWindowVisible: (visible)         => invoke('vcam_set_window_visible', { visible }),
    vcamSetAlwaysOnTop:   (alwaysOnTop)     => invoke('vcam_set_always_on_top', { alwaysOnTop }),
    vcamSetMirror:        (mirror)          => invoke('vcam_set_mirror', { mirror }),
    vcamSetScreenOff:     (screenOff)       => invoke('vcam_set_screen_off', { screenOff }),
    vcamInstallDriver:    ()                => invoke('vcam_install_driver'),
    deviceProfile:        (serial, options, target) => invoke('device_profile', { serial, options, target }),
    applySettings:        (settings)        => invoke('apply_settings', { settings }),
    onVcamStats:          (cb)              => listenEvent('vcam:stats', cb),
    onVcamState:          (cb)              => listenEvent('vcam:state', cb),
    onVcamAction:         (cb)              => listenEvent('vcam:action', cb),
    onVcamStopped:        (cb)              => listenEvent('vcam:stopped', cb),
    onHiddenToTray:       (cb)              => listenEvent('app:hidden-to-tray', cb),
    onDeviceHealth:    (cb)              => listenEvent('device:health', cb),
    onReconnecting:    (cb)              => {
      const u1 = listenEvent('scrcpy:reconnecting', (d) => cb({ ...d, kind: 'window' }));
      const u2 = listenEvent('vcam:reconnecting', (d) => cb({ ...d, kind: 'vcam' }));
      return () => { u1(); u2(); };
    },
    onReconnected:     (cb)              => {
      const u1 = listenEvent('scrcpy:reconnected', (d) => cb({ ...d, kind: 'window' }));
      const u2 = listenEvent('vcam:reconnected', (d) => cb({ ...d, kind: 'vcam' }));
      return () => { u1(); u2(); };
    },
    onDeviceThrottle:  (cb)              => listenEvent('device:throttle', cb),
    onDeviceAlert:     (cb)              => listenEvent('device:alert', cb),
  };


  console.log('[tauri-bridge] API de compatibilidad inicializada correctamente.');
})();
