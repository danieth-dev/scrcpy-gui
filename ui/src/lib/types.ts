export type LangPref = 'auto' | 'es' | 'en';
export type ActiveLang = 'es' | 'en';
export type Platform = 'windows' | 'linux';
export type PresetId = 'max' | 'balanced' | 'light' | null;
export type QualityMode = 'max' | 'custom';
export type CameraFacing = 'front' | 'back';
export type VideoCodec = 'h264' | 'h265' | 'av1';
export type OrientationMode = '0' | 'vertical';
export type AutoConnectAction = 'none' | 'mirror' | 'vcam';

export interface DeviceInfo {
  serial: string;
  model: string;
  brand: string;
  androidVersion: string;
  batteryLevel: string;
  isWifi: boolean;
  state?: string;
  hardwareSerial?: string;
  ip?: string;
}

export interface MdnsService {
  name: string;
  serviceType: string;
  endpoint: string;
  host: string;
  port: string;
}

export interface DevicesResult {
  ok: boolean;
  devices?: DeviceInfo[];
  discoveredWifi?: MdnsService[];
  error?: string;
}

export interface SimpleResult {
  ok: boolean;
  message?: string;
  error?: string;
  serial?: string;
  ip?: string;
}

export interface ResolvedProfile {
  cameraId?: string | null;
  facing: string;
  width: number;
  height: number;
  fps: number;
  highSpeed: boolean;
  codec: string;
  encoder?: string | null;
  bitrateMbps: number;
  zoom: number;
  torch: boolean;
  orientation: number;
  vertical: boolean;
  mirror: boolean;
  notes: string[];
  verified: boolean;
  throttle: number;
}

export interface ScreenProfile {
  maxSize: number;
  width: number;
  height: number;
  fps: number;
  codec: string;
  encoder?: string | null;
  bitrateMbps: number;
  notes: string[];
}

export interface CameraSizeOption {
  width: number;
  height: number;
  fps: number[];
  highSpeedFps?: number[];
}

export interface CameraOption {
  facing: string;
  sizes: [number, number][];
  sizeOptions?: CameraSizeOption[];
  fps: number[];
  torch?: boolean;
  zoomMax?: number | null;
}

export interface DeviceProfileResult {
  ok: boolean;
  profile?: ResolvedProfile;
  screenProfile?: ScreenProfile;
  maxProfile?: ResolvedProfile;
  maxScreenProfile?: ScreenProfile;
  hwCodecs?: string[];
  cameraOptions?: CameraOption[];
  capsError?: string | null;
  error?: string;
}

export interface LaunchOptions {
  windowTitle?: string;
  cameraOnly?: boolean;
  cameraFacing: CameraFacing;
  maxFps: number;
  maxSize: number;
  cameraZoom: number;
  cameraTorch: boolean;
  noAudio: boolean;
  alwaysOnTop: boolean;
  stayAwake: boolean;
  screenOff: boolean;
  bitrate: number;
  codec: VideoCodec;
  orientation: OrientationMode;
  cameraMirror: boolean;
  screenRes: number;
  screenFps: number;
  quality: QualityMode;
  showWindow?: boolean;
}

export interface LiveSettingsPayload extends LaunchOptions {
  deviceProtection: boolean;
  autoReconnectWifi: boolean;
}

export interface LaunchResult {
  ok: boolean;
  pid?: number;
  profile?: ResolvedProfile;
  screenProfile?: ScreenProfile;
  error?: string;
}

export interface VcamStatus {
  running: boolean;
  showWindow: boolean;
  paused: boolean;
  screenOff: boolean;
  alwaysOnTop: boolean;
  consumerActive: boolean;
  supportsLiveControls: boolean;
  isDriverInstalled: boolean;
  isDriver32Installed: boolean;
  deviceName?: string | null;
  serial?: string | null;
  resolution?: string | null;
  fps?: number | null;
  startedAt?: number | null;
  profile?: ResolvedProfile | null;
  error?: string | null;
}

export interface VcamStartResult {
  ok: boolean;
  profile?: ResolvedProfile;
  startedAt?: number;
  showWindow?: boolean;
  screenOff?: boolean;
  error?: string;
}

export interface VcamStatsEvent {
  serial: string;
  fps: number;
  decodedFps?: number;
  dropped?: number;
  width?: number;
  height?: number;
  consumerActive?: boolean;
}

export interface VcamStateEvent {
  serial?: string;
  showWindow?: boolean;
  paused?: boolean;
  screenOff?: boolean;
  mirror?: boolean;
  alwaysOnTop?: boolean;
  consumerActive?: boolean;
  reason?: string | null;
}

export interface VcamActionEvent {
  action: 'mirror' | 'switch_facing' | 'toggle_orientation' | 'toggle_torch';
  value?: boolean;
}

export interface VcamStoppedEvent {
  serial?: string;
  error?: string | null;
}

export interface ScrcpyStoppedEvent {
  serial: string;
  error?: string | null;
  code?: number | null;
  earlyFail?: boolean;
  recordedPath?: string | null;
}

export interface ScrcpyTextureEvent {
  serial: string;
  width: number;
  height: number;
  resolution: string;
}

export interface ReconnectEvent {
  serial: string;
  oldSerial?: string;
  kind: 'window' | 'vcam';
  attempt?: number;
  of?: number;
  reason?: string;
  pid?: number;
  profile?: ResolvedProfile;
}

export interface HealthEvent {
  serial: string;
  active?: boolean;
  batteryTemp?: number | null;
  batteryLevel?: number | null;
  thermalStatus?: number;
  level?: number;
  protection?: boolean;
}

export interface ThrottleEvent {
  serial: string;
  level: number;
  action?: 'stopped' | 'restarted' | string;
  reason?: string;
  windowProfile?: ResolvedProfile;
  vcamProfile?: ResolvedProfile;
}

export interface DeviceAlertEvent {
  serial?: string;
  message?: string;
}

export interface WifiQrStartResult {
  ok: boolean;
  qrDataUrl?: string;
  serviceName?: string;
  mdnsAvailable?: boolean;
  error?: string;
}

export interface WifiQrStatusEvent {
  state: 'pairing' | 'connecting' | 'waiting_hint' | 'connected' | 'paired' | 'expired' | 'error';
  message?: string;
  endpoint?: string | null;
}

export interface ToolsStatus {
  adb: boolean;
  scrcpy: boolean;
}

export interface DiagCheck {
  id: string;
  label: string;
  status: 'ok' | 'warn' | 'error';
  detail?: string;
  hint?: string | null;
}

export interface DiagnosticsResult {
  ok: boolean;
  checks?: DiagCheck[];
  summary?: string;
  error?: string;
}

export interface AppInfo {
  version: string;
  platform: Platform;
}

export interface UpdateCheckResult {
  ok: boolean;
  updateAvailable?: boolean;
  latest?: string;
  htmlUrl?: string;
  error?: string;
}

export interface ApplySettingsResult {
  ok: boolean;
  protection?: boolean;
  window?: Array<{
    serial: string;
    restarted: boolean;
    error?: string;
    pid?: number;
    profile?: ResolvedProfile;
    screenProfile?: ScreenProfile;
    camera?: boolean;
  }>;
  vcam?: {
    serial: string;
    restarted: boolean;
    instant?: boolean;
    profile?: ResolvedProfile;
    error?: string;
  } | null;
  error?: string;
}

export interface MediaActionResult {
  ok: boolean;
  path?: string;
  folder?: string;
  filename?: string;
  kind?: string;
  pid?: number;
  screenProfile?: ScreenProfile;
  cancelled?: boolean;
  error?: string;
}

export interface UserSettings {
  settingsVersion: number;
  quality: QualityMode;
  preset: PresetId;
  maxSize: number;
  maxFps: number;
  screenRes: number;
  screenFps: number;
  bitrate: number;
  codec: VideoCodec;
  audioEnabled: boolean;
  noAudio: boolean;
  alwaysOnTop: boolean;
  stayAwake: boolean;
  screenOff: boolean;
  cameraFacing: CameraFacing;
  orientation: OrientationMode;
  cameraMirror: boolean;
  cameraZoom: number;
  cameraTorch: boolean;
  deviceProtection: boolean;
  autoConnectAction: AutoConnectAction;
  autoWifiOnUsb: boolean;
  autoReconnectWifi: boolean;
  lang: LangPref;
}

export interface RecentDevice {
  serial: string;
  model: string;
  brand: string;
  isWifi: boolean;
  ip?: string;
  lastSeen: number;
}

export interface ActiveSession {
  serial: string;
  mode: 'mirror' | 'camera';
  startedAt: number;
  resolution: string;
  fps: number;
  pid?: number;
  recording?: boolean;
}

export interface VcamLiveState {
  running: boolean;
  serial: string | null;
  showWindow: boolean;
  paused: boolean;
  screenOff: boolean;
  alwaysOnTop: boolean;
  consumerActive: boolean;
  supportsLiveControls: boolean;
  isDriverInstalled: boolean;
  isDriver32Installed: boolean;
  deviceName: string | null;
  fps: number;
  decodedFps?: number;
  dropped?: number;
  startedAt: number | null;
  resolution: string | null;
  profile: ResolvedProfile | null;
}

export interface ConfirmOptions {
  title: string;
  message: string;
  okLabel?: string;
}
