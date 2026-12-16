import { t } from './i18n';
import type {
  ActiveLang,
  CameraOption,
  DeviceInfo,
  LaunchOptions,
  LiveSettingsPayload,
  OrientationMode,
  ResolvedProfile,
  ScreenProfile,
  UserSettings,
} from './types';

export const SETTINGS_STORAGE_KEY = 'scrcpy_gui_settings';
export const RECENTS_STORAGE_KEY = 'scrcpy_gui_recents';
export const CURRENT_SETTINGS_VERSION = 3;

export const GENERIC_CAM: CameraOption = {
  facing: 'front',
  sizes: [
    [3840, 2160],
    [2560, 1440],
    [1920, 1080],
    [1280, 720],
  ],
  sizeOptions: [
    { width: 3840, height: 2160, fps: [15, 24, 30] },
    { width: 2560, height: 1440, fps: [15, 24, 30] },
    { width: 1920, height: 1080, fps: [15, 24, 30, 60] },
    { width: 1280, height: 720, fps: [15, 24, 30, 60] },
  ],
  fps: [15, 24, 30, 60],
  torch: true,
};

export function defaultSettings(): UserSettings {
  return {
    settingsVersion: CURRENT_SETTINGS_VERSION,
    quality: 'max',
    preset: 'max',
    maxSize: 0,
    maxFps: 30,
    screenRes: 0,
    screenFps: 0,
    bitrate: 20,
    codec: 'h264',
    audioEnabled: true,
    noAudio: false,
    alwaysOnTop: false,
    stayAwake: true,
    screenOff: false,
    cameraFacing: 'front',
    orientation: '0',
    cameraMirror: false,
    cameraZoom: 1,
    cameraTorch: false,
    deviceProtection: true,
    autoConnectAction: 'none',
    autoWifiOnUsb: false,
    autoReconnectWifi: true,
    lang: 'auto',
  };
}

/**
 * Migra ajustes guardados de versiones anteriores (v2.1 → v2.2 → v2.5.1 → v2.6).
 * Devuelve `{ settings, migrated }`.
 */
export function migrateSettings(raw: unknown): { settings: UserSettings; migrated: boolean } {
  const base = defaultSettings();
  if (!raw || typeof raw !== 'object') {
    return { settings: base, migrated: false };
  }
  const parsed = raw as Record<string, unknown>;
  const merged: UserSettings = { ...base, ...(parsed as Partial<UserSettings>) };
  let migrated = false;

  if (!('quality' in parsed)) {
    merged.quality = 'custom';
    if (!('preset' in parsed)) {
      merged.preset = null;
    }
    migrated = true;
  }

  // Pantalla: siempre resolución nativa y Hz máximos automáticos del dispositivo.
  if (merged.screenRes !== 0 || merged.screenFps !== 0) {
    merged.screenRes = 0;
    merged.screenFps = 0;
    migrated = true;
  }

  if (!('audioEnabled' in parsed)) {
    merged.audioEnabled = true;
    merged.noAudio = false;
    migrated = true;
  } else {
    merged.audioEnabled = Boolean(parsed.audioEnabled);
    merged.noAudio = !merged.audioEnabled;
  }

  if (merged.orientation !== '0' && merged.orientation !== 'vertical') {
    merged.orientation = '0';
    migrated = true;
  }

  const presetStr = String(merged.preset ?? '');
  if (presetStr === 'normal' || presetStr === 'stream') {
    merged.preset = 'balanced';
    migrated = true;
  } else if (presetStr === 'calls' || presetStr === 'games') {
    merged.preset = 'light';
    migrated = true;
  }

  const ver = Number(parsed.settingsVersion) || 0;
  if (ver < 2) {
    merged.screenOff = false;
    merged.settingsVersion = 2;
    migrated = true;
  }
  if (ver < 3) {
    merged.autoReconnectWifi = true;
    merged.settingsVersion = 3;
    migrated = true;
  }

  return { settings: merged, migrated };
}

export function buildLaunchOptions(s: UserSettings, mode: 'mirror' | 'camera' = 'mirror'): LaunchOptions {
  const isCamera = mode === 'camera';
  return {
    windowTitle: isCamera ? 'scrcpy Cámara' : 'scrcpy',
    cameraOnly: isCamera,
    cameraFacing: s.cameraFacing || 'front',
    maxFps: s.maxFps || 30,
    maxSize: s.maxSize ?? 0,
    cameraZoom: s.cameraZoom || 1,
    cameraTorch: Boolean(s.cameraTorch),
    noAudio: isCamera ? true : s.audioEnabled === false,
    alwaysOnTop: Boolean(s.alwaysOnTop),
    stayAwake: Boolean(s.stayAwake),
    screenOff: Boolean(s.screenOff),
    bitrate: s.bitrate || 8,
    codec: s.codec || 'h264',
    orientation: s.orientation || '0',
    cameraMirror: Boolean(s.cameraMirror),
    screenRes: 0,
    screenFps: 0,
    quality: s.quality || 'custom',
  };
}

export function buildLiveSettingsPayload(s: UserSettings): LiveSettingsPayload {
  return {
    ...buildLaunchOptions(s, 'mirror'),
    deviceProtection: s.deviceProtection !== false,
    autoReconnectWifi: s.autoReconnectWifi !== false,
  };
}

export function formatDuration(startedAtMs: number | null | undefined, nowMs = Date.now()): string {
  if (!startedAtMs) return '00:00';
  const secs = Math.max(0, Math.floor((nowMs - startedAtMs) / 1000));
  const h = Math.floor(secs / 3600);
  const m = Math.floor((secs % 3600) / 60);
  const s = secs % 60;
  const pad = (n: number) => String(n).padStart(2, '0');
  return h > 0 ? `${h}:${pad(m)}:${pad(s)}` : `${pad(m)}:${pad(s)}`;
}

export function tierName(shortSide: number): string {
  if (shortSide >= 2160) return '4K';
  if (shortSide >= 1600) return '3K';
  if (shortSide >= 1440) return '1440p';
  if (shortSide >= 1080) return '1080p';
  if (shortSide >= 720) return '720p';
  return `${shortSide}p`;
}

export function formatSizeForOrientation(
  w: number,
  h: number,
  orientation: OrientationMode
): string {
  return orientation === 'vertical' ? `${h}×${w}` : `${w}×${h}`;
}

export function profileRes(p: ResolvedProfile | null | undefined): string | null {
  if (!p) return null;
  const rot = p.orientation === 90 || p.orientation === 270;
  return rot ? `${p.height}x${p.width}` : `${p.width}x${p.height}`;
}

const CODEC_LABELS: Record<string, string> = {
  h264: 'H.264',
  h265: 'H.265',
  av1: 'AV1',
};

export function describeProfile(p: ResolvedProfile, lang: ActiveLang): string {
  const rot = p.orientation === 90 || p.orientation === 270;
  const w = rot ? p.height : p.width;
  const h = rot ? p.width : p.height;
  const facingLabel =
    lang === 'en'
      ? p.facing === 'back'
        ? 'back camera'
        : p.facing === 'external'
          ? 'external camera'
          : 'front camera'
      : p.facing === 'back'
        ? 'cámara trasera'
        : p.facing === 'external'
          ? 'cámara externa'
          : 'cámara frontal';
  const hwSuffix = p.encoder ? (lang === 'en' ? ' (HW)' : ' por hardware') : '';
  const hsSuffix = p.highSpeed ? (lang === 'en' ? ' (high speed)' : ' (alta velocidad)') : '';
  const parts = [
    `${w}×${h}`,
    `${p.fps} fps${hsSuffix}`,
    `${CODEC_LABELS[p.codec] ?? p.codec}${hwSuffix}`,
    `${p.bitrateMbps} Mbps`,
    facingLabel,
  ];
  if (p.vertical) parts.push(lang === 'en' ? 'vertical' : 'vertical');
  if (p.mirror) parts.push(lang === 'en' ? 'mirror' : 'espejo');
  if (p.zoom > 1) parts.push(`zoom ${Number(p.zoom).toFixed(1)}×`);
  if (p.torch) parts.push(lang === 'en' ? 'flashlight' : 'linterna');
  return parts.join(' · ');
}

export function describeScreen(sp: ScreenProfile, lang: ActiveLang): string {
  const res = sp.width && sp.height ? `${sp.width}×${sp.height}` : t(lang, 'nativeRes');
  return `${res} · ${sp.fps} fps · ${CODEC_LABELS[sp.codec] ?? sp.codec} · ${sp.bitrateMbps} Mbps`;
}

export function summarizeScrcpyError(raw: string | null | undefined, lang: ActiveLang): string {
  const text = String(raw || '').trim();
  const low = text.toLowerCase();
  if (
    low.includes('higher-priority client') ||
    low.includes('camera_in_use') ||
    low.includes('max_cameras_in_use')
  ) {
    return t(lang, 'errCameraInUse');
  }
  if (low.includes('camera disconnected')) return t(lang, 'errCameraDisconnected');
  if (low.includes('unauthorized')) return t(lang, 'errUnauthorized');
  if (low.includes('device disconnected') || low.includes('device not found') || low.includes('offline')) {
    return t(lang, 'errDisconnected');
  }
  if (
    low.includes('too hot') ||
    low.includes('demasiado caliente') ||
    low.includes('no incluye modo cámara') ||
    low.includes('no soporta cámara') ||
    low.includes('no encontrado')
  ) {
    return text;
  }
  if (
    low.includes('unrecognized option') ||
    low.includes('unknown option') ||
    low.includes('invalid option')
  ) {
    return t(lang, 'errOldScrcpy');
  }
  if (
    low.includes('symbol lookup error') ||
    low.includes('cannot open shared object') ||
    low.includes('glibc_')
  ) {
    return t(lang, 'errLinuxLibs');
  }
  if (low.includes('could not find scrcpy-server') || low.includes('scrcpy-server')) {
    return t(lang, 'errServerMissing');
  }
  if (low.includes('sdl') || low.includes('wayland') || low.includes('no available video device')) {
    return t(lang, 'errSdl');
  }
  if (low.includes('encoder') || low.includes('codec') || low.includes('configure')) {
    return t(lang, 'errEncoder');
  }
  const errLine = text
    .split(/\r?\n/)
    .map((l) => l.trim())
    .find((l) => /^error:/i.test(l) || /^scrcpy:/i.test(l));
  if (errLine) {
    const clean = errLine.replace(/^error:\s*/i, '').trim();
    return clean.length > 110 ? `${clean.slice(0, 107)}…` : clean;
  }
  return t(lang, 'errUnexpected');
}

export function deviceStableKey(dev: Pick<DeviceInfo, 'hardwareSerial' | 'ip' | 'serial'>): string {
  return dev.hardwareSerial || dev.ip || dev.serial;
}

export function parseHostPort(
  raw: string,
  defaultPort?: string
): { host: string; port: string } | null {
  const s = raw.trim();
  if (!s) return null;
  if (s.includes(':')) {
    const idx = s.lastIndexOf(':');
    const host = s.slice(0, idx).trim();
    const port = s.slice(idx + 1).trim();
    if (!host || !port || !/^\d+$/.test(port)) return null;
    return { host, port };
  }
  if (defaultPort) {
    return { host: s, port: defaultPort };
  }
  return null;
}

export interface CamFpsInfo {
  fps: number[];
  highSpeedFps: number[];
  selectedHeight: number;
  best60Height: number;
}

export function fpsInfoForCamSize(cam: CameraOption | null | undefined, sizeVal: number): CamFpsInfo {
  const opts = cam?.sizeOptions && cam.sizeOptions.length > 0 ? cam.sizeOptions : null;
  if (!opts) {
    const baseFps = cam?.fps && cam.fps.length > 0 ? cam.fps : [15, 24, 30];
    return { fps: baseFps, highSpeedFps: [], selectedHeight: sizeVal || 0, best60Height: 0 };
  }
  const targetH = sizeVal > 0 ? sizeVal : opts[0].height;
  const match =
    opts.find((o) => o.height === targetH) ??
    opts.find((o) => o.height <= targetH) ??
    opts[opts.length - 1];
  const best60 = opts
    .filter((o) => Array.isArray(o.fps) && o.fps.includes(60))
    .reduce((max, o) => Math.max(max, o.height), 0);
  return {
    fps: match.fps && match.fps.length > 0 ? match.fps : cam?.fps || [30],
    highSpeedFps: Array.isArray(match.highSpeedFps) ? match.highSpeedFps : [],
    selectedHeight: match.height,
    best60Height: best60,
  };
}

export function pickNearestNumber(values: number[], wanted: number): number {
  if (!values.length) return wanted;
  if (values.includes(wanted)) return wanted;
  const lower = values.filter((v) => v <= wanted).sort((a, b) => b - a)[0];
  return lower ?? Math.min(...values);
}

export function batterySegments(levelStr: string): number {
  const level = parseInt(levelStr, 10) || 0;
  return Math.min(Math.max(Math.round(level / 20), 0), 5);
}
