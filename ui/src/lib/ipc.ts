import type {
  AppInfo,
  ApplySettingsResult,
  DeviceAlertEvent,
  DeviceProfileResult,
  DevicesResult,
  DiagnosticsResult,
  HealthEvent,
  LaunchOptions,
  LaunchResult,
  LiveSettingsPayload,
  MediaActionResult,
  ReconnectEvent,
  ScrcpyStoppedEvent,
  ScrcpyTextureEvent,
  SimpleResult,
  ThrottleEvent,
  ToolsStatus,
  UpdateCheckResult,
  VcamActionEvent,
  VcamStartResult,
  VcamStateEvent,
  VcamStatsEvent,
  VcamStatus,
  VcamStoppedEvent,
  WifiQrStartResult,
  WifiQrStatusEvent,
} from './types';

interface TauriGlobal {
  core?: {
    invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  };
  event?: {
    listen: <T>(
      event: string,
      handler: (ev: { payload: T }) => void
    ) => Promise<() => void>;
  };
}

declare global {
  interface Window {
    __TAURI__?: TauriGlobal;
  }
}

async function invoke<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  const t = window.__TAURI__;
  if (!t?.core?.invoke) {
    return { ok: false, error: 'Tauri core no inicializado' } as T;
  }
  try {
    return await t.core.invoke<T>(cmd, args);
  } catch (err) {
    const message = typeof err === 'string' ? err : err instanceof Error ? err.message : String(err);
    return { ok: false, error: message } as T;
  }
}

function listenEvent<T>(eventName: string, callback: (payload: T) => void): () => void {
  const t = window.__TAURI__;
  if (!t?.event?.listen) {
    return () => {};
  }
  let unlistenFn: (() => void) | null = null;
  let cancelled = false;

  t.event
    .listen<T>(eventName, (event) => {
      if (!cancelled) callback(event.payload);
    })
    .then((unlisten) => {
      if (cancelled) unlisten();
      else unlistenFn = unlisten;
    })
    .catch(() => {});

  return () => {
    cancelled = true;
    unlistenFn?.();
  };
}

export const api = {
  // Ventana
  minimize: () => invoke<void>('win_minimize'),
  maximize: () => invoke<void>('win_maximize'),
  close: () => invoke<void>('win_close'),

  // Herramientas e info
  getToolsStatus: () => invoke<ToolsStatus>('get_tools_status'),
  runDiagnostics: () => invoke<DiagnosticsResult>('run_diagnostics'),
  getAppInfo: () => invoke<AppInfo>('get_app_info'),
  checkUpdates: () => invoke<UpdateCheckResult>('check_updates'),
  openExternal: (url: string) => invoke<SimpleResult>('open_external', { url }),
  getAutostart: () => invoke<{ ok: boolean; enabled?: boolean; error?: string }>('get_autostart'),
  setAutostart: (enabled: boolean) =>
    invoke<{ ok: boolean; enabled?: boolean; error?: string }>('set_autostart', { enabled }),

  // ADB y Wi-Fi
  getDevices: () => invoke<DevicesResult>('adb_get_devices'),
  pairWifi: (host: string, port: string, code: string) =>
    invoke<SimpleResult>('adb_pair', { host, port, code }),
  connectWifi: (ip: string, port: string | number) =>
    invoke<SimpleResult>('adb_connect', { ip, port: String(port) }),
  disconnect: (serial: string) => invoke<SimpleResult>('adb_disconnect', { serial }),
  enableTcpip: (serial: string) => invoke<SimpleResult>('adb_enable_tcpip', { serial }),
  wifiQrStart: () => invoke<WifiQrStartResult>('wifi_qr_start'),
  wifiQrCancel: () => invoke<SimpleResult>('wifi_qr_cancel'),
  onWifiQrStatus: (cb: (ev: WifiQrStatusEvent) => void) => listenEvent('wifi:qr-status', cb),

  // scrcpy Core
  launchScrcpy: (serial: string, options: LaunchOptions) =>
    invoke<LaunchResult>('scrcpy_launch', { serial, options }),
  stopScrcpy: (serial: string) => invoke<SimpleResult>('scrcpy_stop', { serial }),
  startRecording: (serial: string, options: LaunchOptions) =>
    invoke<MediaActionResult>('scrcpy_start_recording', { serial, options }),
  stopRecording: (serial: string) =>
    invoke<MediaActionResult>('scrcpy_stop_recording', { serial }),
  takeScreenshot: (serial: string) =>
    invoke<MediaActionResult>('take_screenshot', { serial }),
  pickFile: () => invoke<MediaActionResult>('pick_file_for_device'),
  sendFile: (serial: string, path: string) =>
    invoke<MediaActionResult>('adb_send_file', { serial, path }),
  openPath: (path: string) => invoke<SimpleResult>('open_path', { path }),
  getSessions: () => invoke<string[]>('scrcpy_get_sessions'),

  onScrcpyStopped: (cb: (ev: ScrcpyStoppedEvent) => void) => listenEvent('scrcpy:stopped', cb),
  onScrcpyTexture: (cb: (ev: ScrcpyTextureEvent) => void) => listenEvent('scrcpy:texture', cb),

  // Cámara virtual
  vcamGetStatus: () => invoke<VcamStatus>('vcam_get_status'),
  vcamStart: (serial: string, options: LaunchOptions) =>
    invoke<VcamStartResult>('vcam_start', { serial, options }),
  vcamStop: () => invoke<SimpleResult>('vcam_stop'),
  vcamSetPaused: (paused: boolean) =>
    invoke<{ ok: boolean; paused?: boolean; error?: string }>('vcam_set_paused', { paused }),
  vcamSetWindowVisible: (visible: boolean) =>
    invoke<{ ok: boolean; showWindow?: boolean; error?: string }>('vcam_set_window_visible', {
      visible,
    }),
  vcamSetAlwaysOnTop: (alwaysOnTop: boolean) =>
    invoke<{ ok: boolean; alwaysOnTop?: boolean; error?: string }>('vcam_set_always_on_top', {
      alwaysOnTop,
    }),
  vcamSetMirror: (mirror: boolean) =>
    invoke<{ ok: boolean; mirror?: boolean; error?: string }>('vcam_set_mirror', { mirror }),
  vcamSetScreenOff: (screenOff: boolean) =>
    invoke<{ ok: boolean; screenOff?: boolean; error?: string }>('vcam_set_screen_off', {
      screenOff,
    }),
  vcamInstallDriver: () => invoke<SimpleResult>('vcam_install_driver'),

  deviceProfile: (serial: string, options: LaunchOptions, target: 'window' | 'vcam') =>
    invoke<DeviceProfileResult>('device_profile', { serial, options, target }),
  applySettings: (settings: LiveSettingsPayload) =>
    invoke<ApplySettingsResult>('apply_settings', { settings }),

  onVcamStats: (cb: (ev: VcamStatsEvent) => void) => listenEvent('vcam:stats', cb),
  onVcamState: (cb: (ev: VcamStateEvent) => void) => listenEvent('vcam:state', cb),
  onVcamAction: (cb: (ev: VcamActionEvent) => void) => listenEvent('vcam:action', cb),
  onVcamStopped: (cb: (ev: VcamStoppedEvent) => void) => listenEvent('vcam:stopped', cb),
  onHiddenToTray: (cb: () => void) => listenEvent<Record<string, never>>('app:hidden-to-tray', () => cb()),
  onDeviceHealth: (cb: (ev: HealthEvent) => void) => listenEvent('device:health', cb),
  onReconnecting: (cb: (ev: ReconnectEvent) => void) => {
    const u1 = listenEvent<Omit<ReconnectEvent, 'kind'>>('scrcpy:reconnecting', (d) =>
      cb({ ...d, kind: 'window' })
    );
    const u2 = listenEvent<Omit<ReconnectEvent, 'kind'>>('vcam:reconnecting', (d) =>
      cb({ ...d, kind: 'vcam' })
    );
    return () => {
      u1();
      u2();
    };
  },
  onReconnected: (cb: (ev: ReconnectEvent) => void) => {
    const u1 = listenEvent<Omit<ReconnectEvent, 'kind'>>('scrcpy:reconnected', (d) =>
      cb({ ...d, kind: 'window' })
    );
    const u2 = listenEvent<Omit<ReconnectEvent, 'kind'>>('vcam:reconnected', (d) =>
      cb({ ...d, kind: 'vcam' })
    );
    return () => {
      u1();
      u2();
    };
  },
  onDeviceThrottle: (cb: (ev: ThrottleEvent) => void) => listenEvent('device:throttle', cb),
  onDeviceAlert: (cb: (ev: DeviceAlertEvent) => void) => listenEvent('device:alert', cb),
};
