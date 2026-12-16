import {
  buildLaunchOptions,
  buildLiveSettingsPayload,
  describeProfile,
  describeScreen,
  deviceStableKey,
  GENERIC_CAM,
  profileRes,
  summarizeScrcpyError,
} from '../format';
import { api } from '../ipc';
import type {
  ActiveSession,
  CameraOption,
  ConfirmOptions,
  DeviceInfo,
  DeviceProfileResult,
  DiagnosticsResult,
  HealthEvent,
  MdnsService,
  Platform,
  ReconnectEvent,
  ResolvedProfile,
  VcamLiveState,
} from '../types';
import { settingsStore } from './settings.svelte';
import { toasts } from './toasts.svelte';

export type NavView = 'devices' | 'settings';
export type QrPillState = 'ok' | 'warn' | 'error';

function initialVcam(): VcamLiveState {
  return {
    running: false,
    serial: null,
    showWindow: false,
    paused: false,
    screenOff: false,
    alwaysOnTop: false,
    consumerActive: false,
    supportsLiveControls: false,
    isDriverInstalled: false,
    isDriver32Installed: true,
    deviceName: null,
    fps: 0,
    startedAt: null,
    resolution: null,
    profile: null,
  };
}

class AppStore {
  view = $state<NavView>('devices');
  platform = $state<Platform>(
    typeof navigator !== 'undefined' && /linux/i.test(navigator.platform || navigator.userAgent || '')
      ? 'linux'
      : 'windows'
  );
  appVersion = $state('2.6.0');
  autostartEnabled = $state(false);
  autostartBusy = $state(false);

  devices = $state<DeviceInfo[]>([]);
  devicesLoaded = $state(false);
  discoveredWifi = $state<MdnsService[]>([]);
  sessions = $state<Record<string, ActiveSession>>({});
  vcam = $state<VcamLiveState>(initialVcam());
  health = $state<Record<string, HealthEvent>>({});
  reconnecting = $state<Record<string, ReconnectEvent>>({});

  // Capacidades / vista previa de perfil para el teléfono seleccionado
  lastCaps = $state<DeviceProfileResult | null>(null);
  lastCapsSerial = $state<string | null>(null);

  // Reloj 1 Hz para duraciones en vivo
  nowMs = $state(Date.now());

  // Estado Wi-Fi QR
  qrDataUrl = $state<string | null>(null);
  qrLoading = $state(false);
  qrPillState = $state<QrPillState>('ok');
  qrStatusText = $state('');
  private qrActive = false;

  // Modales
  deviceModalDev = $state<DeviceInfo | null>(null);
  wifiModalOpen = $state(false);
  shortcutsModalOpen = $state(false);
  diagModalOpen = $state(false);
  diagResult = $state<DiagnosticsResult | null>(null);
  diagLoading = $state(false);
  checkingUpdates = $state(false);

  // Diálogo de confirmación
  confirmState = $state<{
    open: boolean;
    title: string;
    message: string;
    okLabel: string;
    resolve: ((ok: boolean) => void) | null;
  }>({
    open: false,
    title: '',
    message: '',
    okLabel: '',
    resolve: null,
  });

  // Derivados
  activeSessionCount = $derived(
    Object.keys(this.sessions).length + (this.vcam.running && this.vcam.serial ? 1 : 0)
  );

  previewDevice = $derived.by(() => {
    const online = this.devices.filter((d) => !d.state || d.state === 'device');
    if (this.deviceModalDev) {
      const hit = online.find((d) => d.serial === this.deviceModalDev?.serial);
      if (hit) return hit;
    }
    return online[0] ?? null;
  });

  activeCameraOption = $derived.by<CameraOption>(() => {
    const list = this.lastCaps?.cameraOptions;
    if (!list || list.length === 0) return GENERIC_CAM;
    return list.find((c) => c.facing === settingsStore.data.cameraFacing) ?? list[0];
  });

  hasRealCameraCaps = $derived(
    Boolean(this.lastCaps?.cameraOptions && this.lastCaps.cameraOptions.length > 0)
  );

  offlineRecents = $derived.by(() => {
    const connected = this.devices;
    const connectedSerials = new Set(connected.map((d) => d.serial));
    const connectedIps = new Set(connected.map((d) => d.ip).filter(Boolean));
    const connectedModels = new Set(
      connected.map((d) => (d.model || '').trim().toLowerCase()).filter(Boolean)
    );
    const seen = new Set<string>();
    return settingsStore.recents.filter((item) => {
      if (!item?.isWifi || !item.serial || !item.serial.includes(':')) return false;
      if (item.serial.includes('_adb-tls-connect')) return false;
      if (connectedSerials.has(item.serial)) return false;
      const ip = item.ip || item.serial.split(':')[0];
      if (ip && connectedIps.has(ip)) return false;
      const modelKey = (item.model || '').trim().toLowerCase();
      if (modelKey && connectedModels.has(modelKey)) return false;
      const dedupeKey = modelKey || ip || item.serial;
      if (seen.has(dedupeKey)) return false;
      seen.add(dedupeKey);
      return true;
    });
  });

  unconnectedDiscoveredWifi = $derived.by(() => {
    const connectedSerials = new Set(this.devices.map((d) => d.serial));
    const connectedIps = new Set(this.devices.map((d) => d.ip).filter(Boolean));
    return this.discoveredWifi.filter(
      (svc) => !connectedSerials.has(svc.endpoint) && !connectedIps.has(svc.host)
    );
  });

  // Control interno
  private vcamBusy = false;
  private applyTimer: ReturnType<typeof setTimeout> | null = null;
  private previewTimer: ReturnType<typeof setTimeout> | null = null;
  private previewSeq = 0;
  private pollTimer: ReturnType<typeof setInterval> | null = null;
  private clockTimer: ReturnType<typeof setInterval> | null = null;
  private unlisteners: Array<() => void> = [];
  private seenOnlineKeys = new Set<string>();
  private autoWifiDone = new Set<string>();
  private autoActionBusy = new Set<string>();
  private autoWifiTried = new Map<string, number>();

  private tr = settingsStore.tr.bind(settingsStore);

  async init(): Promise<void> {
    if (typeof document !== 'undefined') {
      document.documentElement.lang = settingsStore.lang;
    }

    this.setupEvents();

    // Info de app + autostart + herramientas
    api.getAppInfo().then((info) => {
      if (!info) return;
      if (info.platform) this.platform = info.platform;
      if (info.version) this.appVersion = info.version;
    }).catch(() => {});

    api.getAutostart().then((res) => {
      if (res?.ok) this.autostartEnabled = Boolean(res.enabled);
    }).catch(() => {});

    api.getToolsStatus().then((st) => {
      if (!st) return;
      if (!st.adb) {
        toasts.show(
          this.platform === 'linux'
            ? 'No se encontró adb en Linux (instala adb con tu gestor de paquetes)'
            : 'No se encontró adb.exe en la carpeta de la app',
          'error'
        );
      } else if (!st.scrcpy) {
        toasts.show(
          this.platform === 'linux'
            ? 'No se encontró scrcpy en Linux (instala scrcpy con tu gestor de paquetes)'
            : 'No se encontró scrcpy.exe en la carpeta de la app',
          'warn'
        );
      }
    }).catch(() => {});

    await this.updateVcamStatus();
    await this.refreshDevices();
    this.syncWifiQrLifecycle();
    this.applyLive({ silent: true });

    // Comprobación silenciosa de actualizaciones tras 4 s
    setTimeout(() => {
      api.checkUpdates().then((res) => {
        if (res?.ok && res.updateAvailable && res.latest) {
          toasts.show(this.tr('toastNewVersion', { ver: res.latest }), 'info', {
            actionLabel: this.tr('toastDownload'),
            onAction: () => {
              if (res.htmlUrl) api.openExternal(res.htmlUrl);
            },
            duration: 9000,
          });
        }
      }).catch(() => {});
    }, 4000);

    this.pollTimer = setInterval(() => this.refreshDevices(), 4000);
    this.clockTimer = setInterval(() => {
      if (this.activeSessionCount > 0) {
        this.nowMs = Date.now();
      }
    }, 1000);
  }

  destroy(): void {
    if (this.pollTimer) clearInterval(this.pollTimer);
    if (this.clockTimer) clearInterval(this.clockTimer);
    if (this.applyTimer) clearTimeout(this.applyTimer);
    if (this.previewTimer) clearTimeout(this.previewTimer);
    for (const u of this.unlisteners) u();
    this.unlisteners = [];
  }

  private setupEvents(): void {
    this.unlisteners.push(
      api.onScrcpyStopped((data) => {
        const serial = data.serial;
        const nextRec = { ...this.reconnecting };
        delete nextRec[serial];
        this.reconnecting = nextRec;

        if (this.sessions[serial]) {
          const next = { ...this.sessions };
          delete next[serial];
          this.sessions = next;
          if (data.error) {
            toasts.show(summarizeScrcpyError(data.error, settingsStore.lang), 'warn');
          } else if (data.recordedPath) {
            const folder = data.recordedPath.replace(/[\\/][^\\/]+$/, '');
            toasts.show(this.tr('toastRecordingSaved', { file: 'MP4' }), 'success', {
              actionLabel: this.tr('toastOpenFolder'),
              onAction: () => {
                if (folder) api.openPath(folder);
              },
            });
          } else {
            toasts.show(this.tr('toastSessionStopped'), 'info');
          }
        }
      }),

      api.onScrcpyTexture((data) => {
        const s = this.sessions[data.serial];
        if (s) {
          this.sessions = {
            ...this.sessions,
            [data.serial]: {
              ...s,
              resolution: data.resolution || `${data.width}×${data.height}`,
            },
          };
        }
      }),

      api.onVcamStats((stats) => {
        this.vcam.fps = stats.fps;
        this.vcam.decodedFps = stats.decodedFps;
        this.vcam.dropped = stats.dropped;
        if (typeof stats.consumerActive === 'boolean') {
          this.vcam.consumerActive = stats.consumerActive;
        }
      }),

      api.onVcamState((st) => {
        if (!st || !this.vcam.running) return;
        if (typeof st.showWindow === 'boolean') this.vcam.showWindow = st.showWindow;
        if (typeof st.paused === 'boolean') this.vcam.paused = st.paused;
        if (typeof st.screenOff === 'boolean') {
          this.vcam.screenOff = st.screenOff;
          settingsStore.data.screenOff = st.screenOff;
          settingsStore.save();
        }
        if (typeof st.alwaysOnTop === 'boolean') this.vcam.alwaysOnTop = st.alwaysOnTop;
        if (typeof st.consumerActive === 'boolean') this.vcam.consumerActive = st.consumerActive;
        if (typeof st.mirror === 'boolean') {
          settingsStore.data.cameraMirror = st.mirror;
          if (this.vcam.profile) this.vcam.profile = { ...this.vcam.profile, mirror: st.mirror };
          settingsStore.save();
        }
        if (st.reason === 'hidden_consumer_active') {
          toasts.show(this.tr('toastPreviewHidden'), 'info');
        }
      }),

      api.onVcamAction((ev) => {
        if (!ev?.action) return;
        if (ev.action === 'mirror' && typeof ev.value === 'boolean') {
          settingsStore.data.cameraMirror = ev.value;
          if (this.vcam.profile) this.vcam.profile = { ...this.vcam.profile, mirror: ev.value };
          settingsStore.save();
        } else if (ev.action === 'switch_facing') {
          this.handleLiveVcamControl('facing');
        } else if (ev.action === 'toggle_orientation') {
          this.handleLiveVcamControl('orient');
        } else if (ev.action === 'toggle_torch') {
          this.handleLiveVcamControl('torch');
        }
      }),

      api.onVcamStopped((info) => {
        const wasRunning = this.vcam.running;
        const wasWindow = this.vcam.showWindow;
        if (info?.serial) {
          const nextRec = { ...this.reconnecting };
          delete nextRec[info.serial];
          this.reconnecting = nextRec;
        }
        this.clearVcamState();
        if (info?.error) {
          toasts.show(info.error, 'error');
        } else if (wasRunning) {
          toasts.show(this.tr(wasWindow ? 'toastCamStopped' : 'toastVcamStopped'), 'info');
        }
      }),

      api.onDeviceHealth((h) => {
        if (!h?.serial) return;
        this.health = {
          ...this.health,
          [h.serial]: { ...(this.health[h.serial] || {}), ...h },
        };
      }),

      api.onDeviceAlert((a) => {
        if (a?.message) toasts.show(a.message, 'warn');
      }),

      api.onDeviceThrottle((th) => {
        if (!th?.serial) return;
        this.health = {
          ...this.health,
          [th.serial]: { ...(this.health[th.serial] || { serial: th.serial }), level: th.level },
        };
        const why = th.reason ? ` (${th.reason})` : '';
        if (th.action === 'stopped') {
          const next = { ...this.sessions };
          delete next[th.serial];
          this.sessions = next;
          if (this.vcam.serial === th.serial) this.clearVcamState();
          toasts.show(
            settingsStore.lang === 'en'
              ? `Camera stopped to protect the phone${why}. Let it cool down.`
              : `Cámara detenida para proteger el teléfono${why}. Déjalo enfriar unos minutos.`,
            'error'
          );
        } else if (th.action === 'restarted') {
          const s = this.sessions[th.serial];
          if (s && th.windowProfile) {
            this.sessions = {
              ...this.sessions,
              [th.serial]: {
                ...s,
                resolution: (profileRes(th.windowProfile) || '').replace('x', '×'),
                fps: th.windowProfile.fps,
              },
            };
          }
          if (th.vcamProfile && this.vcam.serial === th.serial) {
            this.vcam.profile = th.vcamProfile;
            this.vcam.resolution = profileRes(th.vcamProfile);
          }
          const lbl = th.level >= 2 ? this.tr('throttleLvl2') : this.tr('throttleLvl1');
          toasts.show(
            th.level > 0
              ? `${settingsStore.lang === 'en' ? 'Thermal protection' : 'Protección térmica'}: ${lbl}${why}`
              : settingsStore.lang === 'en'
                ? 'Phone cooled down: full quality restored'
                : 'El teléfono se enfrió: calidad completa restaurada',
            th.level > 0 ? 'warn' : 'success'
          );
        }
      }),

      api.onReconnecting((r) => {
        if (!r?.serial) return;
        this.reconnecting = { ...this.reconnecting, [r.serial]: r };
        const what =
          r.kind === 'vcam'
            ? settingsStore.lang === 'en'
              ? 'Virtual Camera'
              : 'Cámara Virtual'
            : settingsStore.lang === 'en'
              ? 'Session'
              : 'Sesión';
        toasts.show(
          this.tr('toastReconnecting', {
            what,
            attempt: r.attempt ?? 1,
            of: r.of ?? 6,
          }),
          'warn'
        );
      }),

      api.onReconnected((r) => {
        if (!r?.serial) return;
        const nextRec = { ...this.reconnecting };
        delete nextRec[r.serial];
        if (r.oldSerial) delete nextRec[r.oldSerial];
        this.reconnecting = nextRec;

        if (r.kind === 'vcam') {
          this.vcam.serial = r.serial;
          if (r.profile) {
            this.vcam.profile = r.profile;
            this.vcam.resolution = profileRes(r.profile);
          }
        } else {
          const nextSess = { ...this.sessions };
          if (r.oldSerial && r.oldSerial !== r.serial && nextSess[r.oldSerial]) {
            nextSess[r.serial] = { ...nextSess[r.oldSerial], serial: r.serial };
            delete nextSess[r.oldSerial];
          }
          if (nextSess[r.serial]) {
            const s = { ...nextSess[r.serial] };
            if (r.pid) s.pid = r.pid;
            if (r.profile) {
              s.resolution = (profileRes(r.profile) || '').replace('x', '×');
              s.fps = r.profile.fps;
            }
            nextSess[r.serial] = s;
          }
          this.sessions = nextSess;
        }
        toasts.show(
          this.tr(r.kind === 'vcam' ? 'toastVcamReconnected' : 'toastSessionReconnected'),
          'success'
        );
        this.refreshDevices();
        this.scheduleProfilePreview();
      }),

      api.onWifiQrStatus((ev) => {
        if (!ev) return;
        if (ev.state === 'pairing' || ev.state === 'connecting' || ev.state === 'waiting_hint') {
          this.qrPillState = 'warn';
          this.qrStatusText = ev.message || this.tr('qrWaiting');
        } else if (ev.state === 'connected') {
          this.qrPillState = 'ok';
          this.qrStatusText = ev.message || this.tr('toastWifiConnected');
          toasts.show(this.tr('toastWifiConnected'), 'success');
          this.closeWifiModal();
          this.refreshDevices();
        } else if (ev.state === 'paired') {
          this.qrPillState = 'ok';
          this.qrStatusText = ev.message || '';
          if (ev.message) toasts.show(ev.message, 'info');
          this.refreshDevices();
        } else if (ev.state === 'expired') {
          this.qrPillState = 'warn';
          this.qrStatusText = ev.message || '';
        } else if (ev.state === 'error') {
          this.qrPillState = 'error';
          this.qrStatusText = ev.message || '';
          if (ev.message) toasts.show(ev.message, 'error');
        }
      })
    );
  }

  // ── Navegación & Modales ────────────────────────────────────────────

  setView(v: NavView): void {
    this.view = v;
    if (v === 'settings') {
      this.scheduleProfilePreview();
      this.updateVcamStatus();
    }
    this.syncWifiQrLifecycle();
  }

  openWifiModal(): void {
    this.wifiModalOpen = true;
    this.startQr(false);
  }

  closeWifiModal(): void {
    this.wifiModalOpen = false;
    this.syncWifiQrLifecycle();
  }

  openDiagnostics(): void {
    this.diagModalOpen = true;
    this.runDiagnostics();
  }

  async runDiagnostics(): Promise<void> {
    this.diagLoading = true;
    try {
      this.diagResult = await api.runDiagnostics();
    } finally {
      this.diagLoading = false;
    }
  }

  confirm(opts: ConfirmOptions): Promise<boolean> {
    return new Promise((resolve) => {
      this.confirmState = {
        open: true,
        title: opts.title,
        message: opts.message,
        okLabel: opts.okLabel ?? this.tr('continueBtn'),
        resolve,
      };
    });
  }

  resolveConfirm(ok: boolean): void {
    const fn = this.confirmState.resolve;
    this.confirmState = { open: false, title: '', message: '', okLabel: '', resolve: null };
    fn?.(ok);
  }

  // ── Wi-Fi QR Lifecycle ──────────────────────────────────────────────

  async startQr(force = false): Promise<void> {
    if (this.qrActive && !force) return;
    this.qrActive = true;
    this.qrLoading = true;
    this.qrPillState = 'ok';
    this.qrStatusText = this.tr('qrWaiting');
    const res = await api.wifiQrStart();
    this.qrLoading = false;
    if (res?.ok && res.qrDataUrl) {
      this.qrDataUrl = res.qrDataUrl;
    } else {
      this.qrActive = false;
      this.qrPillState = 'error';
      this.qrStatusText = res?.error || 'Error QR';
    }
  }

  cancelQr(): void {
    if (!this.qrActive) return;
    this.qrActive = false;
    api.wifiQrCancel().catch(() => {});
  }

  syncWifiQrLifecycle(): void {
    const needQr =
      this.wifiModalOpen || (this.view === 'devices' && this.devicesLoaded && this.devices.length === 0);
    if (needQr) {
      this.startQr(false);
    } else {
      this.cancelQr();
    }
  }

  // ── Dispositivos & Automatización ───────────────────────────────────

  async refreshDevices(): Promise<void> {
    try {
      const res = await api.getDevices();
      if (!res?.ok) return;
      this.devicesLoaded = true;
      this.devices = res.devices ?? [];
      this.discoveredWifi = res.discoveredWifi ?? [];
      this.syncWifiQrLifecycle();
      this.handleNewOnlineDevices(this.devices);
      this.tryAutoConnectDiscovered();

      const dev = this.previewDevice;
      const serial = dev ? dev.serial : null;
      if (serial !== this.lastCapsSerial) {
        this.lastCapsSerial = serial;
        this.scheduleProfilePreview();
      }
    } catch {
      // ignore transient poll error
    }
  }

  private tryAutoConnectDiscovered(): void {
    if (!settingsStore.data.autoReconnectWifi) return;
    const now = Date.now();
    for (const svc of this.unconnectedDiscoveredWifi) {
      const last = this.autoWifiTried.get(svc.endpoint) ?? 0;
      if (now - last < 10_000) continue;
      this.autoWifiTried.set(svc.endpoint, now);
      api.connectWifi(svc.host, svc.port).then((res) => {
        if (res?.ok) {
          this.autoWifiTried.delete(svc.endpoint);
          toasts.show(this.tr('toastWifiAutoConnected', { name: svc.name }), 'success');
          this.refreshDevices();
        }
      }).catch(() => {});
    }
  }

  private handleNewOnlineDevices(devices: DeviceInfo[]): void {
    const online = devices.filter((d) => !d.state || d.state === 'device');
    const currentKeys = new Set(online.map(deviceStableKey));
    const currentUsbKeys = new Set(online.filter((d) => !d.isWifi).map(deviceStableKey));

    for (const k of [...this.seenOnlineKeys]) {
      if (!currentKeys.has(k)) this.seenOnlineKeys.delete(k);
    }
    for (const k of [...this.autoWifiDone]) {
      if (!currentUsbKeys.has(k)) this.autoWifiDone.delete(k);
    }

    const action = settingsStore.data.autoConnectAction;
    const wantAutoWifi = settingsStore.data.autoWifiOnUsb;

    for (const dev of online) {
      const key = deviceStableKey(dev);
      const isNew = !this.seenOnlineKeys.has(key);
      this.seenOnlineKeys.add(key);

      if (wantAutoWifi && !dev.isWifi && !this.autoWifiDone.has(key)) {
        const alreadyWifi = online.some((o) => o.isWifi && deviceStableKey(o) === key);
        this.autoWifiDone.add(key);
        if (!alreadyWifi) {
          this.enableWifiForDevice(dev).catch(() => {});
        }
      }

      if (!isNew || action === 'none' || this.autoActionBusy.has(key)) continue;

      if (action === 'mirror' && !this.sessions[dev.serial]) {
        this.autoActionBusy.add(key);
        this.launchSession(dev.serial, 'mirror').finally(() => this.autoActionBusy.delete(key));
      } else if (action === 'vcam' && !this.vcam.running && this.vcam.isDriverInstalled) {
        this.autoActionBusy.add(key);
        this.toggleVirtualCam(dev.serial).finally(() => this.autoActionBusy.delete(key));
      }
    }
  }

  // ── Ajustes en vivo & Vista previa de perfil ────────────────────────

  commitSettings(): void {
    settingsStore.save();
    this.scheduleProfilePreview();
    this.scheduleApplyLive();
  }

  commitAutomation(): void {
    settingsStore.save();
    this.applyLive({ silent: true });
  }

  scheduleProfilePreview(): void {
    if (this.previewTimer) clearTimeout(this.previewTimer);
    this.previewTimer = setTimeout(() => this.updateProfilePreview(), 220);
  }

  async updateProfilePreview(): Promise<void> {
    const dev = this.previewDevice;
    if (!dev) {
      this.lastCaps = null;
      return;
    }
    const seq = ++this.previewSeq;
    const opts = buildLaunchOptions(settingsStore.data, 'camera');
    const res = await api.deviceProfile(dev.serial, opts, 'vcam');
    if (seq !== this.previewSeq) return;
    if (res?.ok) {
      this.lastCaps = res;
    }
  }

  scheduleApplyLive(): void {
    if (this.applyTimer) clearTimeout(this.applyTimer);
    this.applyTimer = setTimeout(() => this.applyLive(), 650);
  }

  async applyLive({ silent = false } = {}): Promise<void> {
    const hasSessions = Object.keys(this.sessions).length > 0 || this.vcam.running;
    const res = await api.applySettings(buildLiveSettingsPayload(settingsStore.data));
    if (!res?.ok || !hasSessions || silent) return;

    const applied: string[] = [];
    const failed: string[] = [];
    const nextSess = { ...this.sessions };
    for (const w of res.window ?? []) {
      const s = nextSess[w.serial];
      if (w.restarted && s) {
        const updated = { ...s };
        if (w.pid) updated.pid = w.pid;
        if (w.profile) {
          updated.resolution = (profileRes(w.profile) || '').replace('x', '×');
          updated.fps = w.profile.fps;
        }
        if (!w.camera && w.screenProfile) {
          updated.resolution = w.screenProfile.width
            ? `${w.screenProfile.width}×${w.screenProfile.height}`
            : this.tr('nativeRes');
          updated.fps = w.screenProfile.fps;
        }
        nextSess[w.serial] = updated;
        applied.push(
          w.camera && w.profile
            ? describeProfile(w.profile, settingsStore.lang)
            : w.screenProfile
              ? describeScreen(w.screenProfile, settingsStore.lang)
              : ''
        );
      } else if (w.error) {
        failed.push(w.error);
      }
    }
    this.sessions = nextSess;

    const v = res.vcam;
    if (v?.restarted && v.profile) {
      this.vcam.profile = v.profile;
      this.vcam.resolution = profileRes(v.profile);
      applied.push(describeProfile(v.profile, settingsStore.lang));
    } else if (v?.error) {
      failed.push(v.error);
    }

    if (failed.length) {
      toasts.show(failed.join('. '), 'error');
    } else if (applied.filter(Boolean).length) {
      toasts.show(applied.filter(Boolean).join(' · '), 'success');
    }
  }

  // ── Acciones de Sesión (Pantalla y Cámara) ──────────────────────────

  async launchSession(serial: string, mode: 'mirror' | 'camera' = 'mirror'): Promise<void> {
    const dev = this.devices.find((d) => d.serial === serial);
    const opts = buildLaunchOptions(settingsStore.data, mode);
    toasts.show(this.tr(mode === 'camera' ? 'toastStartingCam' : 'toastStartingScreen'), 'info');

    const res = await api.launchScrcpy(serial, opts);
    if (res?.ok) {
      const p = res.profile;
      const sp = res.screenProfile;
      const rot = p && (p.orientation === 90 || p.orientation === 270);
      this.sessions = {
        ...this.sessions,
        [serial]: {
          serial,
          mode,
          startedAt: Date.now(),
          resolution: p
            ? rot
              ? `${p.height}×${p.width}`
              : `${p.width}×${p.height}`
            : sp?.width
              ? `${sp.width}×${sp.height}`
              : this.tr('nativeRes'),
          fps: p ? p.fps : sp ? sp.fps : 60,
          pid: res.pid,
        },
      };
      if (dev) settingsStore.rememberDevice(dev);
      if (p) {
        this.showProfileToast(p, this.tr('toastCamReady'));
      } else if (sp) {
        const desc = describeScreen(sp, settingsStore.lang);
        const notes = sp.notes?.length ? `. ${sp.notes.join('. ')}` : '';
        toasts.show(`${this.tr('toastScreenReady', { desc })}${notes}`, sp.notes?.length ? 'warn' : 'success');
      } else {
        toasts.show(this.tr('toastCamReady'), 'success');
      }
    } else {
      toasts.show(summarizeScrcpyError(res?.error, settingsStore.lang), 'error');
    }
  }

  private showProfileToast(p: ResolvedProfile | undefined, prefix: string): void {
    if (!p) {
      toasts.show(prefix, 'success');
      return;
    }
    const desc = describeProfile(p, settingsStore.lang);
    const notes = p.notes?.length ? `. ${p.notes.join('. ')}` : '';
    toasts.show(`${prefix}: ${desc}${notes}`, p.notes?.length ? 'warn' : 'success');
  }

  async stopSession(serial: string): Promise<void> {
    const next = { ...this.sessions };
    delete next[serial];
    this.sessions = next;
    await api.stopScrcpy(serial);
    toasts.show(this.tr('toastSessionStopped'), 'info');
  }

  async stopAllSessions(): Promise<void> {
    const serials = Object.keys(this.sessions);
    const hadVcam = this.vcam.running;
    this.sessions = {};
    if (hadVcam) this.clearVcamState();
    for (const s of serials) {
      await api.stopScrcpy(s);
    }
    if (hadVcam) await api.vcamStop();
    toasts.show(this.tr('toastAllStopped'), 'info');
  }

  // ── Herramientas de Pantalla (Captura, Grabación, Enviar APK) ───────

  async handleScreenTool(serial: string, action: string): Promise<void> {
    if (action === 'screenshot') {
      const res = await api.takeScreenshot(serial);
      if (res?.ok) {
        toasts.show(this.tr('toastScreenshotTaken', { file: res.filename || 'captura.png' }), 'success', {
          actionLabel: this.tr('toastOpenFolder'),
          onAction: () => {
            if (res.folder) api.openPath(res.folder);
          },
        });
      } else {
        toasts.show(res?.error || this.tr('errUnexpected'), 'error');
      }
    } else if (action === 'record') {
      const sess = this.sessions[serial];
      if (sess?.recording) {
        const res = await api.stopRecording(serial);
        if (this.sessions[serial]) {
          this.sessions = {
            ...this.sessions,
            [serial]: { ...this.sessions[serial], recording: false, pid: res?.pid ?? sess.pid },
          };
        }
        if (res?.ok) {
          toasts.show(this.tr('toastRecordingSaved', { file: res.filename || 'video.mp4' }), 'success', {
            actionLabel: this.tr('toastOpenFolder'),
            onAction: () => {
              if (res.folder) api.openPath(res.folder);
            },
          });
        } else {
          toasts.show(res?.error || this.tr('errUnexpected'), 'error');
        }
      } else {
        const res = await api.startRecording(serial, buildLaunchOptions(settingsStore.data, 'mirror'));
        if (res?.ok) {
          const sp = res.screenProfile;
          this.sessions = {
            ...this.sessions,
            [serial]: {
              ...(this.sessions[serial] ?? {
                serial,
                mode: 'mirror' as const,
                startedAt: Date.now(),
                resolution: sp?.width ? `${sp.width}×${sp.height}` : this.tr('nativeRes'),
                fps: sp?.fps ?? 60,
              }),
              pid: res.pid ?? this.sessions[serial]?.pid,
              recording: true,
            },
          };
          toasts.show(this.tr('toastRecordingStarted', { file: res.filename || 'video.mp4' }), 'info');
        } else {
          toasts.show(res?.error || this.tr('errUnexpected'), 'error');
        }
      }
    } else if (action === 'topmost') {
      settingsStore.data.alwaysOnTop = !settingsStore.data.alwaysOnTop;
      this.commitSettings();
    } else if (action === 'sendfile') {
      const pick = await api.pickFile();
      if (!pick || pick.cancelled || !pick.path) {
        if (pick?.error) toasts.show(pick.error, 'warn');
        return;
      }
      const res = await api.sendFile(serial, pick.path);
      if (res?.ok) {
        toasts.show(
          this.tr(res.kind === 'apk' ? 'toastApkInstalled' : 'toastFileSent', {
            file: res.filename || '',
          }),
          'success'
        );
      } else {
        toasts.show(res?.error || this.tr('errUnexpected'), 'error');
      }
    } else if (action === 'shortcuts') {
      this.shortcutsModalOpen = true;
    }
  }

  // ── Cámara Virtual ──────────────────────────────────────────────────

  clearVcamState(): void {
    this.vcam = {
      ...this.vcam,
      running: false,
      serial: null,
      showWindow: false,
      paused: false,
      screenOff: false,
      alwaysOnTop: false,
      consumerActive: false,
      startedAt: null,
      resolution: null,
      profile: null,
    };
  }

  async updateVcamStatus(): Promise<void> {
    try {
      const st = await api.vcamGetStatus();
      if (!st) return;
      this.vcam = {
        running: Boolean(st.running),
        serial: st.serial || null,
        showWindow: Boolean(st.running && st.showWindow),
        paused: Boolean(st.running && st.paused),
        screenOff: Boolean(st.running && st.screenOff),
        alwaysOnTop: Boolean(st.running && st.alwaysOnTop),
        consumerActive: Boolean(st.running && st.consumerActive),
        supportsLiveControls: Boolean(st.supportsLiveControls),
        isDriverInstalled: Boolean(st.isDriverInstalled),
        isDriver32Installed: Boolean(st.isDriver32Installed),
        deviceName: st.deviceName || null,
        fps: st.fps || 0,
        decodedFps: this.vcam.decodedFps,
        dropped: this.vcam.dropped,
        resolution: st.resolution || null,
        profile: st.profile || null,
        startedAt: st.running ? st.startedAt || this.vcam.startedAt || Date.now() : null,
      };
    } catch {
      // ignore
    }
  }

  async stopVirtualCam({ silent = false } = {}): Promise<void> {
    const wasWindow = this.vcam.showWindow;
    await api.vcamStop();
    this.clearVcamState();
    if (!silent) {
      toasts.show(this.tr(wasWindow ? 'toastCamStopped' : 'toastVcamStopped'), 'info');
    }
  }

  async startVirtualCam(serial: string, { showWindow = false } = {}): Promise<void> {
    if (this.vcamBusy) return;
    this.vcamBusy = true;
    try {
      if (this.vcam.running) {
        await this.stopVirtualCam({ silent: true });
      }
      if (this.sessions[serial]?.mode === 'camera') {
        const next = { ...this.sessions };
        delete next[serial];
        this.sessions = next;
        await api.stopScrcpy(serial);
      }
      toasts.show(this.tr(showWindow ? 'toastVcamStartingWin' : 'toastVcamStartingHeadless'), 'info');
      const opts = { ...buildLaunchOptions(settingsStore.data, 'camera'), showWindow };
      const res = await api.vcamStart(serial, opts);
      if (res?.ok) {
        const dev = this.devices.find((d) => d.serial === serial);
        if (dev) settingsStore.rememberDevice(dev);
        this.vcam.running = true;
        this.vcam.serial = serial;
        this.vcam.showWindow = showWindow;
        this.vcam.screenOff = Boolean(res.screenOff);
        this.vcam.startedAt = res.startedAt || Date.now();
        this.vcam.profile = res.profile || null;
        this.vcam.resolution = profileRes(res.profile);
        this.showProfileToast(res.profile, this.tr('toastCamReady'));
      } else {
        toasts.show(res?.error || this.tr('errUnexpected'), 'error');
      }
    } finally {
      this.vcamBusy = false;
    }
  }

  async toggleCameraWindow(serial: string): Promise<void> {
    if (this.vcamBusy) return;
    if (this.vcam.running && this.vcam.serial === serial) {
      if (this.vcam.showWindow) {
        await this.stopVirtualCam();
      } else {
        await this.handleLiveVcamControl('window');
      }
      return;
    }
    if (this.sessions[serial]?.mode === 'camera') {
      await this.stopSession(serial);
      return;
    }
    if (this.vcam.isDriverInstalled) {
      await this.startVirtualCam(serial, { showWindow: true });
      return;
    }
    await this.launchSession(serial, 'camera');
  }

  async toggleVirtualCam(serial: string): Promise<void> {
    if (this.vcamBusy) return;
    if (this.vcam.running && this.vcam.serial === serial) {
      if (!this.vcam.showWindow) {
        await this.stopVirtualCam();
      } else {
        await this.handleLiveVcamControl('window');
      }
      return;
    }
    if (!this.vcam.isDriverInstalled) {
      const linux = this.platform === 'linux';
      const ok = await this.confirm({
        title: linux ? this.tr('vcamBtnV4l2Enable') : this.tr('vcamBtnInstall'),
        message: linux ? this.tr('vcamHintLinuxSetup') : this.tr('vcamHintWinMissing'),
        okLabel: linux ? this.tr('vcamBtnV4l2Enable') : this.tr('vcamBtnInstall'),
      });
      if (ok) await this.installVcamDriver();
      return;
    }
    await this.startVirtualCam(serial, { showWindow: false });
  }

  async handleLiveVcamControl(action: string): Promise<void> {
    if (!this.vcam.running) return;
    if (action === 'facing') {
      settingsStore.data.cameraFacing =
        settingsStore.data.cameraFacing === 'back' ? 'front' : 'back';
      this.commitSettings();
    } else if (action === 'orient') {
      settingsStore.data.orientation =
        settingsStore.data.orientation === 'vertical' ? '0' : 'vertical';
      this.commitSettings();
    } else if (action === 'mirror') {
      const next = !settingsStore.data.cameraMirror;
      settingsStore.data.cameraMirror = next;
      settingsStore.save();
      if (this.vcam.supportsLiveControls) {
        const res = await api.vcamSetMirror(next);
        if (res?.ok) {
          if (this.vcam.profile) this.vcam.profile = { ...this.vcam.profile, mirror: next };
          this.scheduleProfilePreview();
          return;
        }
      }
      this.commitSettings();
    } else if (action === 'pause') {
      const res = await api.vcamSetPaused(!this.vcam.paused);
      if (res?.ok) {
        this.vcam.paused = Boolean(res.paused);
        toasts.show(this.tr(this.vcam.paused ? 'toastVcamPaused' : 'toastVcamResumed'), 'info');
      } else if (res?.error) {
        toasts.show(res.error, 'warn');
      }
    } else if (action === 'screenOff') {
      const res = await api.vcamSetScreenOff(!this.vcam.screenOff);
      if (res?.ok) {
        const on = Boolean(res.screenOff);
        this.vcam.screenOff = on;
        settingsStore.data.screenOff = on;
        settingsStore.save();
        toasts.show(this.tr(on ? 'toastScreenOffOn' : 'toastScreenOffOff'), 'info');
      } else if (res?.error) {
        toasts.show(res.error, 'warn');
      }
    } else if (action === 'torch') {
      settingsStore.data.cameraTorch = !settingsStore.data.cameraTorch;
      this.commitSettings();
    } else if (action === 'window') {
      const res = await api.vcamSetWindowVisible(!this.vcam.showWindow);
      if (res?.ok) {
        this.vcam.showWindow = Boolean(res.showWindow);
        toasts.show(this.tr(this.vcam.showWindow ? 'toastPreviewShown' : 'toastPreviewHidden'), 'info');
      } else if (res?.error) {
        toasts.show(res.error, 'error');
      }
    } else if (action === 'topmost') {
      const res = await api.vcamSetAlwaysOnTop(!this.vcam.alwaysOnTop);
      if (res?.ok) {
        this.vcam.alwaysOnTop = Boolean(res.alwaysOnTop);
        toasts.show(this.tr(this.vcam.alwaysOnTop ? 'toastPinned' : 'toastUnpinned'), 'info');
      } else if (res?.error) {
        toasts.show(res.error, 'error');
      }
    }
  }

  async installVcamDriver(): Promise<void> {
    const res = await api.vcamInstallDriver();
    if (res && res.ok === false) {
      toasts.show(res.error || this.tr('errUnexpected'), 'error');
    } else {
      toasts.show(
        this.platform === 'linux'
          ? 'Solicitando permisos para activar v4l2loopback…'
          : 'Abriendo instalador del driver con permisos de Administrador…',
        'info'
      );
      setTimeout(() => this.updateVcamStatus(), 3500);
    }
  }

  // ── Wi-Fi / ADB ─────────────────────────────────────────────────────

  async enableWifiForDevice(dev: DeviceInfo): Promise<void> {
    const res = await api.enableTcpip(dev.serial);
    if (!res?.ok || !res.ip) {
      toasts.show(res?.error || this.tr('errUnexpected'), 'error');
      return;
    }
    const conn = await api.connectWifi(res.ip, '5555');
    if (conn?.ok) {
      toasts.show(`Wi-Fi · ${dev.model || dev.serial} (${res.ip}:5555)`, 'success');
      await this.refreshDevices();
    } else {
      toasts.show(conn?.error || this.tr('errUnexpected'), 'error');
    }
  }

  async disconnectDevice(serial: string): Promise<void> {
    const res = await api.disconnect(serial);
    if (res?.ok) {
      toasts.show(this.tr('modalDisconnect'), 'info');
      await this.refreshDevices();
    } else {
      toasts.show(res?.error || this.tr('errUnexpected'), 'error');
    }
  }

  async toggleAutostart(want: boolean): Promise<void> {
    this.autostartBusy = true;
    const res = await api.setAutostart(want);
    this.autostartBusy = false;
    if (res?.ok) {
      this.autostartEnabled = Boolean(res.enabled);
    } else {
      toasts.show(res?.error || this.tr('errUnexpected'), 'error');
    }
  }

  async checkUpdatesManual(): Promise<void> {
    this.checkingUpdates = true;
    const res = await api.checkUpdates();
    this.checkingUpdates = false;
    if (res?.ok) {
      if (res.updateAvailable && res.latest) {
        toasts.show(this.tr('toastNewVersion', { ver: res.latest }), 'info', {
          actionLabel: this.tr('toastDownload'),
          onAction: () => {
            if (res.htmlUrl) api.openExternal(res.htmlUrl);
          },
          duration: 9000,
        });
      } else {
        toasts.show(this.tr('toastUpToDate', { ver: this.appVersion }), 'success');
      }
    } else {
      toasts.show(res?.error || this.tr('errUnexpected'), 'warn');
    }
  }
}

export const appStore = new AppStore();
