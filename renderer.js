/**
 * renderer.js — scrcpy GUI
 * Lógica de frontend para el nuevo diseño (Tauri v2 + Rust)
 */

(function () {
  'use strict';

  // ── 1. Estado de la Aplicación ─────────────────────────────────────
  const state = {
    devices: [],
    discoveredWifi: [],
    sessions: {},         // serial -> { serial, mode, startedAt, resolution, fps, pid }
    vcam: {
      running: false,
      serial: null,
      showWindow: false,
      paused: false,
      screenOff: false,
      alwaysOnTop: false,
      consumerActive: false,
      supportsLiveControls: false,
      isDriverInstalled: false,
      deviceName: null,
      fps: 0,
      startedAt: null,
      resolution: null,
      profile: null,
    },
    platform: /linux/i.test(navigator.platform || navigator.userAgent || '') ? 'linux' : 'windows',
    selectedDevice: null,
    settings: loadSettings(),
    recents: loadRecents(),
    pollTimer: null,
    clockTimer: null,
  };


  // ── 2. Selectores y DOM ────────────────────────────────────────────
  const $ = (id) => document.getElementById(id);
  const $$ = (sel) => document.querySelectorAll(sel);

  // Nav y Vistas
  const navButtons = $$('.nav');
  const views = $$('.view');

  // Titlebar
  const btnMin = $('btnMin');
  const btnMax = $('btnMax');
  const btnClose = $('btnClose');

  // Dispositivos + Wi-Fi unificados
  const viewDevices = $('viewDevices');
  const devicesSub = $('devicesSub');
  const devicesList = $('devicesList');
  const devicesEmpty = $('devicesEmpty');
  const btnRefreshEmpty = $('btnRefreshEmpty');
  const btnAddWifi = $('btnAddWifi');

  // Wi-Fi (integrado en Dispositivos y en modal al añadir otro teléfono)
  const wifiQrSlot = $('wifiQrSlot');
  const wifiQrCard = $('wifiQrCard');
  const wifiQrImg = $('wifiQrImg');
  const wifiQrLoading = $('wifiQrLoading');
  const wifiQrStatusPill = $('wifiQrStatusPill');
  const wifiQrStatusText = $('wifiQrStatusText');
  const btnRefreshQr = $('btnRefreshQr');
  const manualWifiSlot = $('manualWifiSlot');
  const manualWifiDetails = $('manualWifiDetails');
  const discoveredWifiBlock = $('discoveredWifiBlock');
  const discoveredWifiList = $('discoveredWifiList');
  const pairEndpoint = $('pairEndpoint');
  const pairCode = $('pairCode');
  const btnPairWifi = $('btnPairWifi');
  const wifiEndpoint = $('wifiEndpoint');
  const btnConnectWifi = $('btnConnectWifi');
  const recentsBlock = $('recentsBlock');
  const recentsList = $('recentsList');
  const wifiModal = $('wifiModal');
  const wifiModalBody = $('wifiModalBody');
  const wifiModalClose = $('wifiModalClose');

  // Acciones globales de sesión
  const btnStopAll = $('btnStopAll');

  // Ajustes
  const presetRadios = $$('input[name="preset"]');
  const selCamRes = $('camRes');
  const selScrRes = $('screenRes');
  const camFpsBox = $('camFps');
  const scrFpsBox = $('screenFps');
  const panelImage = $('panelImage');
  const autoBadge = $('autoBadge');
  const capsHint = $('capsHint');
  const specMax = $('specMax');
  const camFpsHint = $('camFpsHint');
  const sliderBr = $('br');
  const sliderZoom = $('zoom');
  const codecRadios = $$('input[name="codec"]');
  const facingRadios = $$('input[name="facing"]');
  const rotRadios = $$('input[name="rot"]');
  const chkCameraMirror = $('cameraMirror');
  const chkTorch = $('cameraTorch');
  const chkAudioEnabled = $('audioEnabled');
  const chkAlwaysOnTop = $('alwaysOnTop');
  const chkStayAwake = $('stayAwake');
  const chkScreenOff = $('screenOff');
  const chkProtection = $('deviceProtection');
  const autoActionRadios = $$('input[name="autoConnectAction"]');
  const chkAutoWifiOnUsb = $('autoWifiOnUsb');
  const chkAutoReconnectWifi = $('autoReconnectWifi');
  const chkAutostart = $('autostart');
  const langRadios = $$('input[name="lang"]');
  const btnDiagEmpty = $('btnDiagEmpty');
  const btnDiagnostics = $('btnDiagnostics');
  const btnCheckUpdates = $('btnCheckUpdates');
  const btnOpenGithub = $('btnOpenGithub');
  const btnResetSettings = $('btnResetSettings');
  const diagModal = $('diagModal');
  const diagClose = $('diagClose');
  const diagList = $('diagList');
  const btnDiagCopy = $('btnDiagCopy');
  const btnDiagRerun = $('btnDiagRerun');

  // Modal y Toasts
  const deviceModal = $('deviceModal');
  const modalClose = $('modalClose');
  const modalDeviceTitle = $('modalDeviceTitle');
  const modalDeviceInfo = $('modalDeviceInfo');
  const modalLaunch = $('modalLaunch');
  const modalCamera = $('modalCamera');
  const modalCameraLabel = $('modalCameraLabel');
  const modalVirtualCamera = $('modalVirtualCamera');
  const modalVirtualCameraLabel = $('modalVirtualCameraLabel');
  const modalScreenshot = $('modalScreenshot');
  const modalSendFile = $('modalSendFile');
  const modalEnableWifi = $('modalEnableWifi');
  const modalDisconnect = $('modalDisconnect');
  const shortcutsModal = $('shortcutsModal');
  const shortcutsClose = $('shortcutsClose');
  const confirmDialog = $('confirmDialog');
  const confirmTitle = $('confirmTitle');
  const confirmMessage = $('confirmMessage');
  const confirmClose = $('confirmClose');
  const confirmOkBtn = $('confirmOkBtn');
  const vcamDriverStatus = $('vcamDriverStatus');
  const btnInstallVcam = $('btnInstallVcam');
  const toastContainer = $('toastContainer');


  // ── 3. Persistencia de Ajustes y Recientes ─────────────────────────
  function defaultSettings() {
    return {
      settingsVersion: 3,
      quality: 'max',      // 'max' = lo mejor que dé el teléfono; 'custom' = elegido
      preset: 'max',
      maxSize: 0,          // cámara: altura (0 = máxima del teléfono)
      maxFps: 30,          // cámara
      screenRes: 0,        // pantalla: lado corto (0 = nativa)
      screenFps: 60,       // pantalla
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
      autoConnectAction: 'none', // 'none' | 'mirror' | 'vcam'
      autoWifiOnUsb: false,
      autoReconnectWifi: true,
      lang: 'auto', // 'auto' | 'es' | 'en'
    };
  }

  // ── 3.5 Idioma ligero (Español / English) ──────────────────────────
  const I18N_EN = {
    scanDevices: 'Scan phones',
    troubleshoot: 'Having trouble? Diagnostics',
    presetMaxTitle: 'Max quality',
    presetMaxDesc: 'Best your phone can do',
    presetBalTitle: 'Balanced',
    presetBalDesc: 'Daily use, OBS & calls',
    presetLightTitle: 'Light / Smooth',
    presetLightDesc: 'Slow Wi-Fi, cooler or gaming',
    presetLightSpec: '720p · max smoothness',
    autoReconnectWifiLbl: 'Auto-reconnect over Wi-Fi',
    autoReconnectWifiHint: 'Automatically connects paired phones when detected on your network (Android 11+).',
    languageLbl: 'Language',
    langAuto: 'Auto',
    diagnostics: 'Diagnostics',
    checkUpdates: 'Check for updates',
    diagTitle: 'Quick diagnostics',
    brandGuideTitle: 'Quick guide by brand (Xiaomi, Samsung, Linux)',
    copySummary: 'Copy summary',
    recheck: 'Check again',
  };
  const I18N_ES = {
    scanDevices: 'Buscar teléfonos',
    troubleshoot: '¿Problemas? Diagnóstico',
    presetMaxTitle: 'Máxima calidad',
    presetMaxDesc: 'Lo mejor de tu teléfono',
    presetBalTitle: 'Equilibrado',
    presetBalDesc: 'Diario, OBS y videollamadas',
    presetLightTitle: 'Ligero / Fluido',
    presetLightDesc: 'Wi-Fi lento, menos calor o juegos',
    presetLightSpec: '720p · máx. fluidez',
    autoReconnectWifiLbl: 'Reconectar automáticamente por Wi-Fi',
    autoReconnectWifiHint: 'Conecta solo teléfonos ya vinculados al detectarlos en tu red (Android 11+).',
    languageLbl: 'Idioma',
    langAuto: 'Auto',
    diagnostics: 'Diagnóstico',
    checkUpdates: 'Buscar actualizaciones',
    diagTitle: 'Diagnóstico rápido',
    brandGuideTitle: 'Guía rápida por marca (Xiaomi, Samsung, Linux)',
    copySummary: 'Copiar resumen',
    recheck: 'Volver a comprobar',
  };

  function activeLang() {
    const pref = state.settings?.lang || 'auto';
    if (pref === 'es' || pref === 'en') return pref;
    const nav = (navigator.language || 'es').toLowerCase();
    return nav.startsWith('en') ? 'en' : 'es';
  }

  function applyLanguage() {
    const lang = activeLang();
    document.documentElement.lang = lang;
    const dict = lang === 'en' ? I18N_EN : I18N_ES;
    $$('[data-i18n]').forEach((el) => {
      const key = el.dataset.i18n;
      if (!key || !(key in dict)) return;
      // Si el elemento tiene hijos <small class="row-hint">, solo reemplazar el primer nodo de texto.
      const firstText = [...el.childNodes].find((n) => n.nodeType === Node.TEXT_NODE);
      if (el.children.length > 0 && firstText) {
        firstText.textContent = dict[key];
      } else {
        el.textContent = dict[key];
      }
    });
    // Etiquetas principales de navegación y cabeceras
    const navDev = document.querySelector('.nav[data-view="devices"]');
    const navSet = document.querySelector('.nav[data-view="settings"]');
    if (navDev) navDev.lastChild.textContent = lang === 'en' ? 'Devices' : 'Dispositivos';
    if (navSet) navSet.lastChild.textContent = lang === 'en' ? 'Settings' : 'Ajustes';
    const hDev = document.querySelector('#viewDevices h1');
    const hSet = document.querySelector('#viewSettings h1');
    if (hDev) hDev.textContent = lang === 'en' ? 'Devices' : 'Dispositivos';
    if (hSet) hSet.textContent = lang === 'en' ? 'Settings' : 'Ajustes';
    const subSet = document.querySelector('#viewSettings .sub');
    if (subSet) {
      subSet.textContent = lang === 'en'
        ? 'Changes are saved and applied live.'
        : 'Los cambios se guardan y se aplican al momento.';
    }
    if (btnAddWifi) btnAddWifi.lastChild.textContent = lang === 'en' ? 'Connect Wi-Fi' : 'Conectar por Wi-Fi';
    if (btnStopAll) btnStopAll.lastChild.textContent = lang === 'en' ? 'Stop all' : 'Detener todo';
    if (btnResetSettings) btnResetSettings.lastChild.textContent = lang === 'en' ? 'Reset defaults' : 'Restablecer valores';
  }

  function loadSettings() {
    try {
      const raw = localStorage.getItem('scrcpy_gui_settings');
      if (!raw) return defaultSettings();
      const parsed = JSON.parse(raw);
      const merged = { ...defaultSettings(), ...parsed };
      if (!('quality' in parsed)) {
        // Ajustes de antes de separar Cámara/Pantalla: se respetan tal cual.
        merged.quality = 'custom';
        merged.preset = null;
        merged.screenRes = 1080;
        merged.screenFps = parsed.maxFps || 60;
      }
      if (!('audioEnabled' in parsed)) {
        // v2.2+: el audio en «Ver pantalla» viene activado por defecto (interruptor en positivo).
        merged.audioEnabled = true;
        merged.noAudio = false;
      } else {
        merged.audioEnabled = !!parsed.audioEnabled;
        merged.noAudio = !merged.audioEnabled;
      }
      if (!['0', 'vertical'].includes(String(merged.orientation))) {
        merged.orientation = '0';
      }
      // v2.2.1: consolidar 5 presets en 3 sin solapamiento (max / balanced / light)
      // y desactivar el antiguo valor por defecto `screenOff: true` que cortaba el vídeo en Android 15+.
      let migrated = false;
      if (merged.preset === 'normal' || merged.preset === 'stream') {
        merged.preset = 'balanced';
        migrated = true;
      } else if (merged.preset === 'calls' || merged.preset === 'games') {
        merged.preset = 'light';
        migrated = true;
      }
      if (!(Number(parsed.settingsVersion) >= 2)) {
        merged.screenOff = false;
        merged.settingsVersion = 2;
        migrated = true;
      }
      if (!(Number(parsed.settingsVersion) >= 3)) {
        // v2.5.1: activar reconexión automática por Wi-Fi para teléfonos ya vinculados.
        merged.autoReconnectWifi = true;
        merged.settingsVersion = 3;
        migrated = true;
      }
      if (migrated) {
        try { localStorage.setItem('scrcpy_gui_settings', JSON.stringify(merged)); } catch (_) {}
      }
      return merged;
    } catch (_) {
      return defaultSettings();
    }
  }

  function saveSettings() {
    try {
      localStorage.setItem('scrcpy_gui_settings', JSON.stringify(state.settings));
    } catch (_) {}
  }

  function loadRecents() {
    try {
      const raw = localStorage.getItem('scrcpy_gui_recents');
      return raw ? JSON.parse(raw) : [];
    } catch (_) {
      return [];
    }
  }

  function saveRecents() {
    try {
      localStorage.setItem('scrcpy_gui_recents', JSON.stringify(state.recents.slice(0, 8)));
    } catch (_) {}
  }

  function rememberDevice(dev) {
    if (!dev || !dev.serial || !dev.isWifi) return;
    // Las conexiones mDNS se reconectan solas: no guardarlas ni duplicar puertos efímeros.
    if (dev.serial.includes('_adb-tls-connect') || !dev.serial.includes(':')) return;
    const ip = dev.ip || dev.serial.split(':')[0];
    const modelKey = (dev.model || '').trim().toLowerCase();
    state.recents = state.recents.filter((r) => {
      if (r.serial === dev.serial) return false;
      const rIp = r.ip || (r.serial && r.serial.includes(':') ? r.serial.split(':')[0] : '');
      if (ip && rIp === ip) return false;
      if (modelKey && (r.model || '').trim().toLowerCase() === modelKey) return false;
      return true;
    });
    state.recents.unshift({
      serial: dev.serial,
      model: dev.model || dev.serial,
      brand: dev.brand || 'Android',
      isWifi: true,
      ip,
      lastSeen: Date.now(),
    });
    saveRecents();
    renderRecents();
  }

  // ── 4. Notificaciones Toast ───────────────────────────────────────
  function showToast(message, type = 'info', opts = {}) {
    if (!toastContainer) return;
    const toast = document.createElement('div');
    toast.className = `toast ${type}`;
    const span = document.createElement('span');
    span.textContent = message;
    toast.appendChild(span);
    if (opts && opts.actionLabel && typeof opts.onAction === 'function') {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'toast-action';
      btn.textContent = opts.actionLabel;
      btn.addEventListener('click', () => {
        opts.onAction();
        toast.remove();
      });
      toast.appendChild(btn);
    }
    toastContainer.appendChild(toast);
    const ms = opts?.duration || (opts?.actionLabel ? 6500 : 3500);
    setTimeout(() => {
      toast.style.transition = 'opacity .3s, transform .3s';
      toast.style.opacity = '0';
      toast.style.transform = 'translateY(10px)';
      setTimeout(() => toast.remove(), 300);
    }, ms);
  }

  function summarizeScrcpyError(raw) {
    const text = String(raw || '').trim();
    const low = text.toLowerCase();
    if (low.includes('higher-priority client') || low.includes('camera_in_use') || low.includes('max_cameras_in_use')) {
      return 'Otra app está usando la cámara del teléfono ahora mismo';
    }
    if (low.includes('camera disconnected')) {
      return 'La cámara se desconectó en el teléfono';
    }
    if (low.includes('unauthorized')) {
      return 'Acepta el permiso de depuración USB en tu teléfono';
    }
    if (low.includes('device disconnected') || low.includes('device not found') || low.includes('offline')) {
      return 'Se perdió la conexión con el teléfono';
    }
    if (low.includes('too hot') || low.includes('demasiado caliente')
      || low.includes('no incluye modo cámara') || low.includes('no soporta cámara')
      || low.includes('no encontrado')) {
      return text;
    }
    if (low.includes('unrecognized option') || low.includes('unknown option') || low.includes('invalid option')) {
      return 'Tu versión de scrcpy es antigua para esta opción (actualiza scrcpy)';
    }
    if (low.includes('symbol lookup error') || low.includes('cannot open shared object') || low.includes('glibc_')) {
      return 'Error de librerías al lanzar scrcpy del sistema';
    }
    if (low.includes('could not find scrcpy-server') || low.includes('scrcpy-server')) {
      return 'No se encontró scrcpy-server junto a scrcpy';
    }
    if (low.includes('sdl') || low.includes('wayland') || low.includes('no available video device')) {
      return 'No se pudo abrir la ventana gráfica de scrcpy (SDL/Wayland/X11)';
    }
    if (low.includes('encoder') || low.includes('codec') || low.includes('configure')) {
      return 'No se pudo iniciar el vídeo con esta configuración';
    }
    const errLine = text.split(/\r?\n/).map((l) => l.trim()).find((l) => /^error:/i.test(l) || /^scrcpy:/i.test(l));
    if (errLine) {
      const clean = errLine.replace(/^error:\s*/i, '').trim();
      return clean.length > 110 ? `${clean.slice(0, 107)}…` : clean;
    }
    return 'La sesión se detuvo inesperadamente';
  }

  // ── 5. Formateadores y Utilidades ─────────────────────────────────
  function escHtml(str) {
    return String(str || '')
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;');
  }

  function renderBattBar(levelStr) {
    const level = parseInt(levelStr, 10) || 0;
    const filled = Math.min(Math.max(Math.round(level / 20), 0), 5);
    let html = '';
    for (let i = 0; i < 5; i++) {
      html += i < filled ? '<span></span>' : '<span class="off"></span>';
    }
    return html;
  }

  function formatDuration(startedAt) {
    if (!startedAt) return '00:00:00';
    const totalSec = Math.floor((Date.now() - startedAt) / 1000);
    const hrs = String(Math.floor(totalSec / 3600)).padStart(2, '0');
    const mins = String(Math.floor((totalSec % 3600) / 60)).padStart(2, '0');
    const secs = String(totalSec % 60).padStart(2, '0');
    return `${hrs}:${mins}:${secs}`;
  }

  function paintSlider(range) {
    if (!range) return;
    const min = parseFloat(range.min) || 0;
    const max = parseFloat(range.max) || 100;
    const val = parseFloat(range.value) || 0;
    const pct = ((val - min) / (max - min)) * 100;
    range.style.setProperty('--fill', `${pct}%`);
    const output = range.parentElement.querySelector('output');
    if (output) {
      const dec = parseInt(range.dataset.dec, 10) || 0;
      const unit = range.dataset.unit || '';
      output.textContent = `${val.toFixed(dec)}${unit}`;
    }
  }

  // ── 6. Navegación por Pestañas ─────────────────────────────────────
  let currentView = 'devices';

  function switchView(targetView) {
    if (!targetView) return;
    currentView = targetView;

    navButtons.forEach((b) => {
      if (b.dataset.view === targetView) {
        b.setAttribute('aria-current', 'page');
      } else {
        b.removeAttribute('aria-current');
      }
    });
    views.forEach((v) => {
      v.hidden = v.dataset.view !== targetView;
    });

    syncWifiQrLifecycle();
  }

  function setupNavigation() {
    navButtons.forEach((btn) => {
      btn.addEventListener('click', () => switchView(btn.dataset.view));
    });
  }

  // ── 7. Titlebar & Control de Ventana ───────────────────────────────
  function setupTitlebar() {
    if (btnMin) btnMin.addEventListener('click', () => window.api.minimize());
    if (btnMax) btnMax.addEventListener('click', () => window.api.maximize());
    if (btnClose) btnClose.addEventListener('click', () => window.api.close());

    updateToolStatus();
  }

  async function updateToolStatus() {
    try {
      const status = await window.api.getToolsStatus();
      const linux = state.platform === 'linux';
      if (!status.adb && !status.scrcpy && linux) {
        showToast('Instala adb y scrcpy en Linux para conectar tu teléfono (ej. sudo apt install adb scrcpy)', 'error');
      } else if (!status.adb) {
        showToast(linux
          ? 'No se encontró adb en Linux (instala adb / android-tools)'
          : 'No se encontró adb.exe en la carpeta de la app', 'error');
      } else if (!status.scrcpy) {
        showToast(linux
          ? 'No se encontró scrcpy en Linux (instala scrcpy con tu gestor de paquetes)'
          : 'No se encontró scrcpy.exe en la carpeta de la app', 'warn');
      }
    } catch (_) {}
  }

  // ── 8. Renderizado de Dispositivos ────────────────────────────────
  let lastDevicesRenderKey = null;

  function buildDevicesRenderKey() {
    const devices = state.devices || [];
    if (!devices.length) return 'EMPTY';
    return devices.map((dev) => {
      const s = state.sessions[dev.serial];
      const vcam = state.vcam && state.vcam.running && state.vcam.serial === dev.serial;
      const h = (state.health || {})[dev.serial];
      const hKey = h && h.active !== false && h.batteryTemp != null
        ? `${Number(h.batteryTemp).toFixed(1)}:${h.level || 0}:${h.thermalStatus ?? 0}:${h.protection !== false}`
        : '';
      const rec = !!(state.reconnecting || {})[dev.serial];
      return [
        dev.serial, dev.state || 'device', dev.brand, dev.model, dev.isWifi ? 1 : 0, dev.androidVersion, dev.batteryLevel,
        s ? `S:${s.mode}:${s.resolution}:${s.fps}:${s.recording ? 1 : 0}:${state.settings.alwaysOnTop ? 1 : 0}` : '',
        vcam
          ? `V:${state.vcam.showWindow ? 'W' : 'H'}:${state.vcam.paused ? 'P' : 'L'}:${state.vcam.screenOff ? 'O' : ''}:${state.vcam.alwaysOnTop ? 'T' : ''}:${state.vcam.consumerActive ? 'C' : ''}:${state.vcam.resolution || ''}:${state.settings.cameraFacing}:${state.settings.orientation}:${state.settings.cameraMirror ? 1 : 0}:${state.settings.cameraTorch ? 1 : 0}:${Number(state.settings.cameraZoom || 1).toFixed(1)}`
          : (state.vcam.isDriverInstalled ? 'D1' : 'D0'),
        hKey, rec ? 1 : 0,
      ].join('|');
    }).join('\n');
  }

  function renderDeviceCards({ force = false } = {}) {
    if (!devicesList) return;

    const key = buildDevicesRenderKey();
    if (!force && key === lastDevicesRenderKey) return;
    lastDevicesRenderKey = key;

    // Preservar el foco de teclado si el usuario estaba navegando las tarjetas.
    let focusTarget = null;
    const activeEl = document.activeElement;
    if (activeEl && devicesList.contains(activeEl)) {
      const activeCard = activeEl.closest('.device');
      const btnCls = ['go', 'stop', 'btn-cam', 'btn-vcam', 'btn-to-wifi', 'btn-more'].find((c) => activeEl.classList.contains(c));
      if (activeCard?.dataset?.serial && btnCls) {
        focusTarget = { serial: activeCard.dataset.serial, cls: btnCls };
      }
    }

    devicesList.innerHTML = '';

    const devices = state.devices;
    const hasDevices = devices && devices.length > 0;

    if (!hasDevices) {
      viewDevices.classList.add('is-empty');
      if (devicesSub) devicesSub.textContent = 'Conecta tu Android por Wi-Fi con código QR o por cable USB.';
      renderRecents();
      syncWifiQrLifecycle();
      return;
    }

    viewDevices.classList.remove('is-empty');
    if (devicesSub) devicesSub.textContent = 'Toca «Ver pantalla» o el icono de cámara para empezar.';

    const hasWifiPeer = (dev) => {
      const key = deviceStableKey(dev);
      return devices.some((other) => other.isWifi && (!other.state || other.state === 'device') && deviceStableKey(other) === key);
    };

    devices.forEach((dev) => {
      if (dev.state === 'unauthorized') {
        const card = document.createElement('article');
        card.className = 'device';
        card.dataset.serial = dev.serial;
        card.dataset.state = 'unauthorized';
        card.dataset.live = 'false';
        card.innerHTML = `
          <div class="device-top">
            <div class="thumb"><svg class="ico"><use href="#i-warn"/></svg></div>
            <div>
              <h3>Permiso pendiente en el teléfono</h3>
              <span class="serial mono">${escHtml(dev.serial)}</span>
            </div>
          </div>
          <div class="meta">
            <span class="chip">
              <svg class="ico"><use href="${dev.isWifi ? '#i-wifi' : '#i-usb'}"/></svg>
              ${dev.isWifi ? 'Wi-Fi' : 'USB'}
            </span>
            <span class="chip temp warm">Esperando autorización</span>
          </div>
          <p class="unauth-note">Desbloquea tu Android, marca <b>«Permitir siempre desde esta computadora»</b> y toca <b>Permitir</b>.</p>
          <div class="actions">
            <button type="button" class="btn btn-recheck">
              <svg class="ico"><use href="#i-refresh"/></svg>Volver a comprobar
            </button>
          </div>
        `;
        card.querySelector('.btn-recheck').addEventListener('click', () => refreshDevices());
        devicesList.appendChild(card);
        return;
      }

      const isRunning = !!state.sessions[dev.serial];
      const isCamFallbackRunning = !!(isRunning && state.sessions[dev.serial]?.mode === 'camera');
      const isVcamRunning = !!(state.vcam && state.vcam.running && state.vcam.serial === dev.serial);
      const isVcamWindow = isVcamRunning && !!state.vcam.showWindow;
      const isVcamHeadless = isVcamRunning && !state.vcam.showWindow;
      const isVcamPaused = isVcamRunning && !!state.vcam.paused;
      const isCamWindowActive = isVcamWindow || isCamFallbackRunning;
      const session = state.sessions[dev.serial] || {};
      const showVcamStrip = isVcamRunning && !isRunning;
      const card = document.createElement('article');
      card.className = 'device';
      card.dataset.serial = dev.serial;
      card.dataset.live = (isRunning || isVcamRunning) ? 'true' : 'false';

      const vcamDisplayName = state.platform === 'linux'
        ? (state.vcam.deviceName || 'v4l2loopback')
        : (state.vcam.deviceName || 'Unity Video Capture');
      const liveTag = showVcamStrip
        ? (isVcamPaused ? 'En pausa' : (isVcamWindow ? 'Cámara + Webcam' : 'Webcam activa'))
        : 'En vivo';
      const liveRes = showVcamStrip
        ? (state.vcam.resolution || '1920x1080').replace('x', '×')
        : (session.resolution || 'nativa');
      const liveFpsHtml = showVcamStrip
        ? `<span class="vcam-fps" title="Decodificados: ${state.vcam.decodedFps ?? '—'} fps · Descartados (2 s): ${state.vcam.dropped ?? '—'}">${state.vcam.fps ? state.vcam.fps : '—'} fps</span>`
        : `<span>${session.fps || state.settings.maxFps || 30} fps</span>`;
      const timerKind = showVcamStrip ? 'vcam' : 'window';
      const timerStart = showVcamStrip ? state.vcam.startedAt : session.startedAt;

      const canEnableWifi = !dev.isWifi && !hasWifiPeer(dev);
      const camBtnTitle = isCamWindowActive
        ? (isVcamWindow ? 'Detener cámara y webcam' : 'Detener cámara en ventana')
        : isVcamHeadless
          ? 'Mostrar ventana scrcpy Cámara (sin cortar la webcam)'
          : state.vcam.isDriverInstalled
            ? `Abrir ventana de cámara y activar webcam «${vcamDisplayName}»`
            : 'Cámara en ventana';
      const vcamBtnTitle = isVcamHeadless
        ? 'Detener cámara virtual'
        : isVcamWindow
          ? 'Ocultar ventana (seguir como webcam en segundo plano)'
          : 'Webcam en segundo plano (sin ventana)';

      const vcamChipHtml = isVcamRunning
        ? isVcamPaused
          ? `<span class="chip temp warm" title="Enviando pantalla de privacidad sin desconectar la webcam">Webcam en pausa</span>`
          : state.vcam.consumerActive
            ? `<span class="chip" style="color:var(--accent);border-color:var(--accent)" title="Una app externa está recibiendo tu webcam ahora mismo">En uso · ${escHtml(vcamDisplayName)}</span>`
            : `<span class="chip" style="color:var(--accent);border-color:var(--accent)" title="Elige esta cámara en OBS, Discord, Zoom, Meet o navegador">Webcam · ${escHtml(vcamDisplayName)}</span>`
        : '';

      const curFacing = (state.vcam.profile?.facing || state.settings.cameraFacing || 'front') === 'back' ? 'back' : 'front';
      const curVert = state.settings.orientation === 'vertical';
      const curMirror = !!state.settings.cameraMirror;
      const curTorch = !!state.settings.cameraTorch;
      const curZoom = Number(state.settings.cameraZoom || 1);
      const maxZoom = sliderZoom ? (parseFloat(sliderZoom.max) || 5) : 5;
      const torchAllowed = curFacing === 'back' && (!chkTorch || !chkTorch.disabled);

      const vcamQuickBarHtml = isVcamRunning ? `
        <div class="vcam-bar" aria-label="Controles rápidos de cámara">
          <div class="vcam-ctrls">
            <button type="button" class="vcam-ctrl" data-vc="facing" title="Cambiar entre cámara frontal y trasera">
              <svg class="ico"><use href="#i-switch-cam"/></svg>${curFacing === 'back' ? 'Trasera' : 'Frontal'}
            </button>
            <button type="button" class="vcam-ctrl ${curVert ? 'is-on' : ''}" data-vc="orient" title="Cambiar entre Horizontal (16:9) y Vertical (9:16)">
              <svg class="ico"><use href="#i-rotate"/></svg>${curVert ? 'Vertical' : 'Horizontal'}
            </button>
            <button type="button" class="vcam-ctrl ${curMirror ? 'is-on' : ''}" data-vc="mirror" title="Efecto espejo horizontal${state.vcam.supportsLiveControls ? ' (al instante, sin corte)' : ''}">
              <svg class="ico"><use href="#i-flip"/></svg>Espejo
            </button>
            ${state.vcam.supportsLiveControls ? `
            <button type="button" class="vcam-ctrl ${isVcamPaused ? 'is-warn' : ''}" data-vc="pause" title="${isVcamPaused ? 'Reanudar vídeo de la cámara' : 'Pausar vídeo (pantalla de privacidad sin desconectar la webcam)'}">
              <svg class="ico"><use href="${isVcamPaused ? '#i-play' : '#i-pause'}"/></svg>${isVcamPaused ? 'Reanudar' : 'Pausar'}
            </button>` : ''}
            <button type="button" class="vcam-ctrl ${state.vcam.screenOff ? 'is-on' : ''}" data-vc="screenOff" title="${state.vcam.screenOff ? 'Encender la pantalla física del teléfono' : 'Apagar la pantalla del teléfono para ahorrar batería sin cortar la cámara (evita pulsar el botón físico)'}">
              <svg class="ico"><use href="#i-screen-off"/></svg>${state.vcam.screenOff ? 'Pantalla off' : 'Apagar pant.'}
            </button>
            <button type="button" class="vcam-ctrl ${curTorch && torchAllowed ? 'is-on' : ''}" data-vc="torch" ${torchAllowed ? '' : 'disabled'} title="${torchAllowed ? 'Encender o apagar la linterna' : 'La linterna solo está disponible en la cámara trasera'}">
              <svg class="ico"><use href="#i-flash"/></svg>Linterna
            </button>
            <button type="button" class="vcam-ctrl ${isVcamWindow ? 'is-on' : ''}" data-vc="window" title="${isVcamWindow ? 'Ocultar ventana sin cortar la webcam' : 'Abrir ventana de vista previa sin cortar la webcam'}">
              <svg class="ico"><use href="${isVcamWindow ? '#i-eye-off' : '#i-eye'}"/></svg>${isVcamWindow ? 'Ocultar ventana' : 'Ver ventana'}
            </button>
            ${isVcamWindow ? `
            <button type="button" class="vcam-ctrl ${state.vcam.alwaysOnTop ? 'is-on' : ''}" data-vc="topmost" title="Mantener la ventana scrcpy Cámara siempre encima">
              <svg class="ico"><use href="#i-pin"/></svg>Fijar
            </button>` : ''}
          </div>
          <div class="vcam-zoom-row">
            <span>Zoom</span>
            <input type="range" class="vcam-zoom-input" min="1" max="${maxZoom}" step="0.1" value="${curZoom.toFixed(1)}" aria-label="Zoom de la cámara">
            <output class="mono">${curZoom.toFixed(1)}×</output>
          </div>
          <div class="vcam-bar-tip">
            ${state.vcam.screenOff ? '<b>Pantalla apagada (ahorro activo)</b> · ' : ''}${state.platform === 'linux'
              ? `Elige <b>${escHtml(vcamDisplayName)}</b> en OBS, Discord, Zoom o navegador.`
              : `Elige <b>${escHtml(vcamDisplayName)}</b> en Cámara, Teams, Discord, OBS, Zoom o navegador${isVcamWindow ? ' · clic derecho en «scrcpy Cámara» para atajos.' : '.'}`}
          </div>
        </div>
      ` : '';

      const isScreenRunning = isRunning && !isCamFallbackRunning;
      const isRecording = !!(isScreenRunning && session.recording);
      const screenQuickBarHtml = isScreenRunning ? `
        <div class="vcam-bar screen-bar" aria-label="Herramientas de pantalla">
          <div class="vcam-ctrls">
            <button type="button" class="vcam-ctrl" data-sc="screenshot" title="Guardar captura de pantalla PNG en Imágenes">
              <svg class="ico"><use href="#i-screenshot"/></svg>Captura
            </button>
            <button type="button" class="vcam-ctrl ${isRecording ? 'is-rec' : ''}" data-sc="record" title="${isRecording ? 'Detener y guardar vídeo MP4' : 'Grabar pantalla en vídeo MP4'}">
              <svg class="ico"><use href="#i-record"/></svg>${isRecording ? 'Parar grab.' : 'Grabar'}
            </button>
            <button type="button" class="vcam-ctrl ${state.settings.alwaysOnTop ? 'is-on' : ''}" data-sc="topmost" title="Mantener la ventana del teléfono siempre encima">
              <svg class="ico"><use href="#i-pin"/></svg>Fijar
            </button>
            <button type="button" class="vcam-ctrl" data-sc="sendfile" title="Enviar archivo a Descargas o instalar un APK">
              <svg class="ico"><use href="#i-upload"/></svg>Enviar / APK
            </button>
            <button type="button" class="vcam-ctrl" data-sc="shortcuts" title="Ver atajos de teclado de scrcpy">
              <svg class="ico"><use href="#i-keyboard"/></svg>Atajos
            </button>
          </div>
          <div class="vcam-bar-tip">
            ${isRecording
              ? '<b>Grabando MP4…</b> Pulsa «Parar grab.» o cierra la ventana para guardar el vídeo.'
              : 'Arrastra cualquier archivo o <b>.apk</b> a la ventana del teléfono para enviarlo o instalarlo.'}
          </div>
        </div>
      ` : '';

      card.innerHTML = `
        <div class="device-top">
          <div class="thumb"><svg class="ico"><use href="#i-phone"/></svg></div>
          <div>
            <h3>${escHtml(dev.brand ? `${dev.brand} ${dev.model}` : dev.model || dev.serial)}</h3>
            <span class="serial mono">${escHtml(dev.serial)}</span>
          </div>
          <button class="btn btn-icon btn-ghost btn-more" aria-label="Más opciones" title="Más opciones">
            <svg class="ico"><use href="#i-more"/></svg>
          </button>
        </div>
        <div class="meta">
          <span class="chip">
            <svg class="ico"><use href="${dev.isWifi ? '#i-wifi' : '#i-usb'}"/></svg>
            ${dev.isWifi ? 'Wi-Fi' : 'USB'}
          </span>
          ${dev.androidVersion ? `<span class="chip">Android ${escHtml(dev.androidVersion)}</span>` : ''}
          ${dev.batteryLevel ? `
          <span class="batt">
            <span class="batt-bar" aria-hidden="true">${renderBattBar(dev.batteryLevel)}</span>
            ${escHtml(dev.batteryLevel)}%
          </span>` : ''}
          ${isRecording ? `<span class="chip temp hot">Grabando MP4</span>` : ''}
          ${vcamChipHtml}
          ${renderHealthChip(dev.serial)}
          ${(state.reconnecting || {})[dev.serial] ? `<span class="chip temp warm reconn">Reconectando…</span>` : ''}
        </div>
        <div class="live-strip ${showVcamStrip && isVcamPaused ? 'is-paused' : ''}">
          <span class="tag"><span class="led"></span>${liveTag}</span>
          <span class="readout mono">
            <span class="session-res">${escHtml(liveRes)}</span>
            ${liveFpsHtml}
            <span class="session-timer" data-timer-kind="${timerKind}">${formatDuration(timerStart)}</span>
          </span>
        </div>
        ${screenQuickBarHtml}
        ${vcamQuickBarHtml}
        <div class="actions">
          <button class="btn btn-primary go">
            <svg class="ico"><use href="#i-monitor"/></svg>Pantalla
          </button>
          <button class="btn btn-danger stop">
            <svg class="ico"><use href="#i-stop"/></svg>Detener
          </button>
          <button class="btn btn-cam ${isCamWindowActive ? 'btn-danger' : ''}" aria-label="Webcam y ventana" title="${escHtml(camBtnTitle)}">
            <svg class="ico"><use href="${isCamWindowActive ? '#i-stop' : '#i-camera'}"/></svg>${isCamWindowActive ? 'Detener' : (isVcamHeadless ? 'Ver ventana' : 'Webcam')}
          </button>
          <button class="btn btn-icon btn-vcam ${isVcamHeadless ? 'btn-danger' : ''}" aria-label="Solo webcam (sin ventana)" title="${escHtml(vcamBtnTitle)}">
            <svg class="ico"><use href="${isVcamHeadless ? '#i-stop' : '#i-vcam'}"/></svg>
          </button>
          ${canEnableWifi ? `
          <button class="btn btn-icon btn-to-wifi" aria-label="Pasar a Wi-Fi" title="Pasar a Wi-Fi (sin cable)">
            <svg class="ico"><use href="#i-wifi"/></svg>
          </button>` : ''}
        </div>
      `;

      // Eventos directos
      card.querySelector('.go').addEventListener('click', () => launchSession(dev.serial, 'mirror'));
      card.querySelector('.stop').addEventListener('click', () => {
        if (state.sessions[dev.serial]) {
          stopSession(dev.serial);
        } else if (state.vcam.running && state.vcam.serial === dev.serial) {
          stopVirtualCam();
        }
      });
      card.querySelector('.btn-cam').addEventListener('click', () => toggleCameraWindow(dev.serial));
      card.querySelector('.btn-vcam').addEventListener('click', () => toggleVirtualCam(dev.serial));
      const toWifiBtn = card.querySelector('.btn-to-wifi');
      if (toWifiBtn) toWifiBtn.addEventListener('click', () => enableWifiForDevice(dev, toWifiBtn));
      card.querySelector('.btn-more').addEventListener('click', () => openDeviceModal(dev));

      // Eventos de la barra rápida de pantalla en vivo
      const screenBar = card.querySelector('.screen-bar');
      if (screenBar) {
        screenBar.querySelectorAll('.vcam-ctrl').forEach((btn) => {
          btn.addEventListener('click', () => handleScreenTool(dev.serial, btn.dataset.sc));
        });
      }

      // Eventos de la barra rápida de webcam en vivo
      const vcamBar = card.querySelector('.vcam-bar:not(.screen-bar)');
      if (vcamBar) {
        vcamBar.querySelectorAll('.vcam-ctrl').forEach((btn) => {
          btn.addEventListener('click', () => handleLiveVcamControl(btn.dataset.vc));
        });
        const zInput = vcamBar.querySelector('.vcam-zoom-input');
        const zOut = vcamBar.querySelector('.vcam-zoom-row output');
        if (zInput) {
          paintSlider(zInput);
          zInput.addEventListener('input', () => {
            paintSlider(zInput);
            if (zOut) zOut.textContent = `${parseFloat(zInput.value).toFixed(1)}×`;
          });
          zInput.addEventListener('change', () => {
            const val = parseFloat(zInput.value) || 1;
            if (sliderZoom) {
              sliderZoom.value = val;
              paintSlider(sliderZoom);
            }
            state.settings.cameraZoom = val;
            commitSettingsFromUI();
          });
        }
      }

      devicesList.appendChild(card);
    });

    if (focusTarget) {
      const targetCard = [...devicesList.querySelectorAll('.device')].find((c) => c.dataset.serial === focusTarget.serial);
      const targetBtn = targetCard?.querySelector(`.${focusTarget.cls}`);
      if (targetBtn && targetBtn.offsetParent !== null) targetBtn.focus({ preventScroll: true });
    }

    renderRecents();
    syncWifiQrLifecycle();
  }

  // ── 9. Estado de Sesiones Activas (botón Detener todo si hay ≥2) ──
  function renderSessionsUI() {
    const sessionCount = Object.keys(state.sessions).length;
    const hasVcam = !!(state.vcam && state.vcam.running && state.vcam.serial);
    const total = sessionCount + (hasVcam ? 1 : 0);
    if (btnStopAll) btnStopAll.hidden = total < 2;
    if (btnClose) {
      btnClose.title = total > 0
        ? (activeLang() === 'en'
          ? 'Minimize to tray (active session keeps running)'
          : 'Ocultar en la bandeja (la sesión seguirá activa)')
        : (activeLang() === 'en' ? 'Close' : 'Cerrar');
    }
  }

  // ── 10. Lista de Dispositivos Recientes (Wi-Fi sin conexión) ──────
  function renderRecents() {
    if (!recentsList) return;
    recentsList.innerHTML = '';

    const connected = state.devices || [];
    const connectedSerials = new Set(connected.map((d) => d.serial));
    const connectedIps = new Set(connected.map((d) => d.ip).filter(Boolean));
    const connectedModels = new Set(
      connected.map((d) => (d.model || '').trim().toLowerCase()).filter(Boolean)
    );

    const seenKeys = new Set();
    const offlineRecents = (state.recents || []).filter((item) => {
      if (!item || !item.isWifi || !item.serial || !item.serial.includes(':')) return false;
      if (item.serial.includes('_adb-tls-connect')) return false;
      if (connectedSerials.has(item.serial)) return false;
      const ip = item.ip || item.serial.split(':')[0];
      if (ip && connectedIps.has(ip)) return false;
      const modelKey = (item.model || '').trim().toLowerCase();
      if (modelKey && connectedModels.has(modelKey)) return false;
      const dedupeKey = modelKey || ip || item.serial;
      if (seenKeys.has(dedupeKey)) return false;
      seenKeys.add(dedupeKey);
      return true;
    });

    if (recentsBlock) recentsBlock.hidden = offlineRecents.length === 0;
    if (offlineRecents.length === 0) return;

    offlineRecents.forEach((item) => {
      const div = document.createElement('div');
      div.className = 'recent-item';
      div.innerHTML = `
        <svg class="ico"><use href="#i-wifi"/></svg>
        <b>${escHtml(item.model || item.serial)}</b>
        <span class="mono">${escHtml(item.serial)}</span>
        <button class="btn btn-reconnect">Reconectar</button>
      `;

      div.querySelector('.btn-reconnect').addEventListener('click', async () => {
        const target = item.serial;
        const [ip, port] = target.split(':');
        showToast(`Conectando a ${item.model || target}…`, 'info');
        const res = await window.api.connectWifi(ip, port || '5555');
        if (res.ok) {
          showToast(`Conectado a ${item.model || target}`, 'success');
          refreshDevices();
        } else {
          showToast(`Error al conectar: ${res.error || res.message}`, 'error');
        }
      });

      recentsList.appendChild(div);
    });
  }

  // ── 11. Lanzamiento y Control de scrcpy ────────────────────────────
  function getLaunchOptions(mode = 'mirror') {
    const s = state.settings;
    const isCamera = mode === 'camera';
    return {
      windowTitle: isCamera ? 'scrcpy Cámara' : 'scrcpy',
      cameraOnly: isCamera,
      cameraFacing: s.cameraFacing || 'front',
      maxFps: s.maxFps || 30,
      maxSize: s.maxSize ?? 1080, // 0 = Original (no usar ||)
      cameraZoom: s.cameraZoom || 1,
      cameraTorch: !!s.cameraTorch,
      noAudio: isCamera ? true : s.audioEnabled === false,
      alwaysOnTop: !!s.alwaysOnTop,
      stayAwake: !!s.stayAwake,
      screenOff: !!s.screenOff,
      bitrate: s.bitrate || 8,
      codec: s.codec || 'h264',
      orientation: s.orientation || '0',
      cameraMirror: !!s.cameraMirror,
      screenRes: s.screenRes ?? 0,
      screenFps: s.screenFps || 60,
      quality: s.quality || 'custom',
    };
  }

  async function launchSession(serial, mode = 'mirror') {
    const dev = state.devices.find((d) => d.serial === serial);
    const opts = getLaunchOptions(mode);

    showToast(`Iniciando ${mode === 'camera' ? 'cámara' : 'pantalla'}…`, 'info');

    const res = await window.api.launchScrcpy(serial, opts);
    if (res.ok) {
      const p = res.profile;
      const sp = res.screenProfile;
      const rot = p && (p.orientation === 90 || p.orientation === 270);
      state.sessions[serial] = {
        serial,
        mode,
        startedAt: Date.now(),
        resolution: p ? (rot ? `${p.height}×${p.width}` : `${p.width}×${p.height}`)
          : (sp && sp.width ? `${sp.width}×${sp.height}` : 'nativa'),
        fps: p ? p.fps : (sp ? sp.fps : opts.screenFps),
        pid: res.pid,
      };
      if (dev) rememberDevice(dev);
      if (p) {
        showProfileNotes(p, 'Cámara lista');
      } else if (sp) {
        showToast(`Pantalla lista: ${describeScreen(sp)}${sp.notes && sp.notes.length ? '. ' + sp.notes.join('. ') : ''}`,
          sp.notes && sp.notes.length ? 'warn' : 'success');
      } else {
        showToast(`${mode === 'camera' ? 'Cámara' : 'Pantalla'} lista`, 'success');
      }
      renderDeviceCards();
      renderSessionsUI();
    } else {
      console.warn('[scrcpy launch error]', res.error);
      showToast(summarizeScrcpyError(res.error), 'error');
    }
  }

  async function takeScreenshotForDevice(serial) {
    if (!window.api.takeScreenshot) return;
    showToast('Tomando captura…', 'info');
    const res = await window.api.takeScreenshot(serial);
    if (res && res.ok) {
      showToast(`Captura guardada: ${res.filename || 'captura.png'}`, 'success', {
        actionLabel: 'Abrir carpeta',
        onAction: () => res.folder && window.api.openPath(res.folder),
      });
    } else {
      showToast(res?.error || 'No se pudo tomar la captura', 'error');
    }
  }

  async function toggleRecordingForDevice(serial) {
    const sess = state.sessions[serial];
    if (sess && sess.recording) {
      showToast('Finalizando grabación MP4…', 'info');
      const res = await window.api.stopRecording(serial);
      if (state.sessions[serial]) {
        state.sessions[serial].recording = false;
        if (res && res.pid) state.sessions[serial].pid = res.pid;
      }
      renderDeviceCards();
      if (res && res.ok) {
        showToast(`Grabación guardada: ${res.filename || 'vídeo.mp4'}`, 'success', {
          actionLabel: 'Abrir carpeta',
          onAction: () => res.folder && window.api.openPath(res.folder),
        });
      } else {
        showToast(res?.error || 'No se pudo detener la grabación', 'error');
      }
      return;
    }

    showToast('Iniciando grabación MP4…', 'info');
    const res = await window.api.startRecording(serial, getLaunchOptions('mirror'));
    if (res && res.ok) {
      const sp = res.screenProfile;
      if (!state.sessions[serial]) {
        state.sessions[serial] = {
          serial,
          mode: 'mirror',
          startedAt: Date.now(),
          resolution: sp && sp.width ? `${sp.width}×${sp.height}` : 'nativa',
          fps: sp ? sp.fps : (state.settings.screenFps || 60),
          pid: res.pid,
          recording: true,
        };
      } else {
        state.sessions[serial].recording = true;
        if (res.pid) state.sessions[serial].pid = res.pid;
      }
      renderDeviceCards();
      renderSessionsUI();
      showToast(`Grabando en Vídeos › scrcpy GUI (${res.filename})`, 'info');
    } else {
      showToast(res?.error || 'No se pudo iniciar la grabación', 'error');
    }
  }

  async function sendFileFlow(serial) {
    if (!window.api.pickFile || !window.api.sendFile) return;
    const pick = await window.api.pickFile();
    if (!pick || pick.cancelled || !pick.path) {
      if (pick && pick.error) showToast(pick.error, 'warn');
      return;
    }
    const isApk = /\.apk$/i.test(pick.path);
    showToast(isApk ? 'Instalando APK en el teléfono…' : 'Enviando archivo al teléfono…', 'info');
    const res = await window.api.sendFile(serial, pick.path);
    if (res && res.ok) {
      showToast(
        res.kind === 'apk'
          ? `APK instalado correctamente: ${res.filename}`
          : `Archivo enviado a Descargas: ${res.filename}`,
        'success'
      );
    } else {
      showToast(res?.error || 'No se pudo enviar el archivo', 'error');
    }
  }

  function openShortcutsModal() {
    if (shortcutsModal && !shortcutsModal.open) shortcutsModal.showModal();
  }

  async function handleScreenTool(serial, action) {
    if (action === 'screenshot') {
      await takeScreenshotForDevice(serial);
    } else if (action === 'record') {
      await toggleRecordingForDevice(serial);
    } else if (action === 'topmost') {
      const next = !state.settings.alwaysOnTop;
      state.settings.alwaysOnTop = next;
      if (chkAlwaysOnTop) chkAlwaysOnTop.checked = next;
      commitSettingsFromUI();
      renderDeviceCards();
    } else if (action === 'sendfile') {
      await sendFileFlow(serial);
    } else if (action === 'shortcuts') {
      openShortcutsModal();
    }
  }

  async function stopSession(serial) {
    delete state.sessions[serial];
    renderDeviceCards();
    renderSessionsUI();
    await window.api.stopScrcpy(serial);
    showToast('Sesión detenida', 'info');
  }

  async function stopAllSessions() {
    const serials = Object.keys(state.sessions);
    const hadVcam = state.vcam.running;
    state.sessions = {};
    if (hadVcam) {
      clearVcamState();
    }
    renderDeviceCards();
    renderSessionsUI();
    for (const s of serials) {
      await window.api.stopScrcpy(s);
    }
    if (hadVcam) {
      await window.api.vcamStop();
    }
    showToast('Todas las sesiones detenidas', 'info');
  }

  // ── 12.5 Cámara Virtual (Unity Video Capture / v4l2loopback) ───────
  let vcamBusy = false;

  function clearVcamState() {
    state.vcam.running = false;
    state.vcam.serial = null;
    state.vcam.showWindow = false;
    state.vcam.paused = false;
    state.vcam.screenOff = false;
    state.vcam.alwaysOnTop = false;
    state.vcam.consumerActive = false;
    state.vcam.startedAt = null;
    state.vcam.resolution = null;
    state.vcam.profile = null;
  }

  async function handleLiveVcamControl(action) {
    if (!state.vcam.running) return;
    if (action === 'facing') {
      const next = (state.settings.cameraFacing || 'front') === 'back' ? 'front' : 'back';
      state.settings.cameraFacing = next;
      facingRadios.forEach((r) => { r.checked = r.value === next; });
      renderOptions(lastCaps);
      commitSettingsFromUI();
      renderDeviceCards();
    } else if (action === 'orient') {
      const next = state.settings.orientation === 'vertical' ? '0' : 'vertical';
      state.settings.orientation = next;
      rotRadios.forEach((r) => { r.checked = r.value === next; });
      renderOptions(lastCaps);
      commitSettingsFromUI();
      renderDeviceCards();
    } else if (action === 'mirror') {
      const next = !state.settings.cameraMirror;
      state.settings.cameraMirror = next;
      if (chkCameraMirror) chkCameraMirror.checked = next;
      saveSettings();
      if (state.vcam.supportsLiveControls && window.api.vcamSetMirror) {
        const res = await window.api.vcamSetMirror(next);
        if (res && res.ok) {
          if (state.vcam.profile) state.vcam.profile.mirror = next;
          renderDeviceCards();
          scheduleProfilePreview();
          return;
        }
      }
      commitSettingsFromUI();
      renderDeviceCards();
    } else if (action === 'pause') {
      if (!window.api.vcamSetPaused) return;
      const next = !state.vcam.paused;
      const res = await window.api.vcamSetPaused(next);
      if (res && res.ok) {
        state.vcam.paused = !!res.paused;
        renderDeviceCards();
        showToast(state.vcam.paused ? 'Webcam en pausa (privacidad)' : 'Webcam reanudada', 'info');
      } else if (res && res.error) {
        showToast(res.error, 'warn');
      }
    } else if (action === 'screenOff') {
      if (!window.api.vcamSetScreenOff) return;
      const next = !state.vcam.screenOff;
      const res = await window.api.vcamSetScreenOff(next);
      if (res && res.ok) {
        state.vcam.screenOff = !!res.screenOff;
        state.settings.screenOff = !!res.screenOff;
        if (chkScreenOff) chkScreenOff.checked = !!res.screenOff;
        saveSettings();
        renderDeviceCards();
        showToast(
          state.vcam.screenOff
            ? 'Pantalla del teléfono apagada · La webcam sigue activa ahorrando batería'
            : 'Pantalla del teléfono encendida',
          'info'
        );
      } else if (res && res.error) {
        showToast(res.error, 'warn');
      }
    } else if (action === 'torch') {
      if (chkTorch && chkTorch.disabled) return;
      const next = !state.settings.cameraTorch;
      state.settings.cameraTorch = next;
      if (chkTorch) chkTorch.checked = next;
      commitSettingsFromUI();
      renderDeviceCards();
    } else if (action === 'window') {
      if (!window.api.vcamSetWindowVisible) return;
      const next = !state.vcam.showWindow;
      const res = await window.api.vcamSetWindowVisible(next);
      if (res && res.ok) {
        state.vcam.showWindow = !!res.showWindow;
        renderDeviceCards();
        showToast(
          state.vcam.showWindow
            ? 'Vista previa abierta'
            : 'Vista previa ocultada · Tu webcam sigue activa en segundo plano',
          'info'
        );
      } else if (res && res.error) {
        showToast(res.error, 'error');
      }
    } else if (action === 'topmost') {
      if (!window.api.vcamSetAlwaysOnTop) return;
      const next = !state.vcam.alwaysOnTop;
      const res = await window.api.vcamSetAlwaysOnTop(next);
      if (res && res.ok) {
        state.vcam.alwaysOnTop = !!res.alwaysOnTop;
        renderDeviceCards();
        showToast(state.vcam.alwaysOnTop ? 'Ventana fijada siempre encima' : 'Ventana desfijada', 'info');
      } else if (res && res.error) {
        showToast(res.error, 'error');
      }
    }
  }

  async function stopVirtualCam({ silent = false } = {}) {
    const wasWindow = state.vcam.showWindow;
    await window.api.vcamStop();
    clearVcamState();
    renderDeviceCards();
    renderSessionsUI();
    if (!silent) {
      showToast(wasWindow ? 'Cámara detenida' : 'Cámara virtual detenida', 'info');
    }
  }

  async function startVirtualCam(serial, { showWindow = false } = {}) {
    if (vcamBusy) return;
    vcamBusy = true;
    try {
      // Si ya hay una sesión de cámara virtual (en otro modo u otro teléfono),
      // detenerla y esperar a que libere la cámara Android antes de abrir la nueva.
      if (state.vcam.running) {
        await stopVirtualCam({ silent: true });
      }
      // Si había una cámara en ventana clásica en este teléfono, cerrarla también
      // para evitar bloqueo exclusivo de la cámara Android.
      if (state.sessions[serial]?.mode === 'camera') {
        delete state.sessions[serial];
        renderDeviceCards();
        renderSessionsUI();
        await window.api.stopScrcpy(serial);
      }

      showToast(showWindow ? 'Iniciando cámara en ventana + webcam…' : 'Iniciando cámara virtual…', 'info');
      state.vcam.fps = 0;
      state.vcam.decodedFps = undefined;
      state.vcam.dropped = undefined;

      const opts = { ...getLaunchOptions('camera'), showWindow: !!showWindow };
      const res = await window.api.vcamStart(serial, opts);

      if (res && res.ok) {
        const dev = state.devices.find((d) => d.serial === serial);
        if (dev) rememberDevice(dev);
        state.vcam.running = true;
        state.vcam.serial = serial;
        state.vcam.showWindow = !!showWindow;
        state.vcam.screenOff = !!res.screenOff;
        state.vcam.startedAt = res.startedAt || Date.now();
        state.vcam.profile = res.profile || null;
        if (res.profile) {
          const p = res.profile;
          const rot = p.orientation === 90 || p.orientation === 270;
          state.vcam.resolution = rot ? `${p.height}x${p.width}` : `${p.width}x${p.height}`;
        }
        renderDeviceCards();
        renderSessionsUI();
        const vcamName = state.platform === 'linux'
          ? (state.vcam.deviceName || 'v4l2loopback')
          : (state.vcam.deviceName || 'Unity Video Capture');
        const label = showWindow
          ? `Cámara lista (también webcam «${vcamName}»)`
          : `Cámara virtual activa en «${vcamName}»`;
        showProfileNotes(res.profile, label);
      } else {
        showToast(
          (showWindow ? 'Error iniciando cámara: ' : 'Error iniciando cámara virtual: ') + (res?.error || 'Desconocido'),
          'error'
        );
      }
    } finally {
      vcamBusy = false;
    }
  }

  async function updateVcamStatus() {
    try {
      const status = await window.api.vcamGetStatus();
      if (!status) return;
      state.vcam.running = !!status.running;
      state.vcam.serial = status.serial || null;
      state.vcam.showWindow = !!(status.running && status.showWindow);
      state.vcam.paused = !!(status.running && status.paused);
      state.vcam.screenOff = !!(status.running && status.screenOff);
      state.vcam.alwaysOnTop = !!(status.running && status.alwaysOnTop);
      state.vcam.consumerActive = !!(status.running && status.consumerActive);
      state.vcam.supportsLiveControls = !!status.supportsLiveControls;
      state.vcam.isDriverInstalled = !!status.isDriverInstalled;
      state.vcam.deviceName = status.deviceName || null;
      state.vcam.fps = status.fps || 0;
      state.vcam.resolution = status.resolution || null;
      state.vcam.profile = status.profile || null;
      state.vcam.startedAt = status.running ? (status.startedAt || state.vcam.startedAt || Date.now()) : null;

      if (vcamDriverStatus) {
        const linux = state.platform === 'linux';
        const has64 = state.vcam.isDriverInstalled;
        const has32 = linux ? true : !!status.isDriver32Installed;
        const complete = has64 && has32;
        const label = $('btnInstallVcamLabel');
        const hint = $('vcamDriverHint');
        vcamDriverStatus.className = 'chip';
        vcamDriverStatus.style.color = complete ? 'var(--accent)' : 'var(--warn)';
        vcamDriverStatus.style.borderColor = complete ? 'var(--accent)' : 'var(--warn)';
        if (linux) {
          const isPipeWire = !!(status.deviceName && status.deviceName.includes('PipeWire'));
          vcamDriverStatus.textContent = isPipeWire ? 'Listo (PipeWire)' : (complete ? 'Listo' : 'Sin activar');
          if (label) {
            label.textContent = isPipeWire
              ? 'Activar v4l2loopback (opcional)'
              : (complete ? 'Recargar v4l2loopback' : 'Activar v4l2loopback');
          }
        } else {
          vcamDriverStatus.textContent = complete ? 'Instalado'
            : has64 ? 'Incompleto (falta 32 bits)'
            : 'No instalado';
          if (label) label.textContent = complete ? 'Reparar driver' : 'Instalar driver';
        }
        if (btnInstallVcam) {
          btnInstallVcam.classList.toggle('btn-primary', !complete);
          btnInstallVcam.classList.toggle('btn-ghost', complete);
        }
        if (hint) {
          if (linux) {
            const isPipeWire = !!(status.deviceName && status.deviceName.includes('PipeWire'));
            hint.innerHTML = isPipeWire
              ? 'Cámara virtual nativa <b>PipeWire</b> lista sin permisos de administrador (compatible con Secure Boot): elige <b>scrcpy Camera</b> en Firefox, Chrome, OBS, Zoom o Discord.'
              : complete
                ? `Dispositivo virtual detectado: <b>${escHtml(status.deviceName || 'v4l2loopback')}</b>. Elígelo en OBS, Zoom, Meet o Discord.`
                : 'En Linux usa <b>PipeWire</b> automáticamente (sin contraseña) o <b>v4l2loopback</b> como respaldo. Pulsa «Activar v4l2loopback» si tu sistema no usa PipeWire.';
          } else {
            const hasMf = status.deviceName === 'scrcpy Camera';
            hint.innerHTML = hasMf
              ? 'Cámara nativa de Windows 11 activa: elige <b>scrcpy Camera</b> en cualquier app (Cámara de Windows, Teams, WhatsApp, Discord, OBS, Zoom, navegador). También alimenta <b>Unity Video Capture</b> por compatibilidad.'
              : complete
                ? 'Se instala junto con la app. Elige <b>Unity Video Capture</b> en OBS, Discord, Zoom, Meet, Teams o navegador. <small style="color:var(--text-3)">(En Windows 11, pulsa «Reparar driver» para activar «scrcpy Camera» en la app Cámara nativa.)</small>'
                : has64
                  ? 'Las apps de 64 bits ya ven la cámara; algunas de 32 bits no. Pulsa «Instalar driver» para completarlo (pedirá permiso de Administrador).'
                  : 'Sin el driver, Zoom, Meet o OBS no verán la cámara del teléfono. Pulsa «Instalar driver» (pedirá permiso de Administrador).';
          }
        }
      }
      renderDeviceCards();
      renderSessionsUI();
    } catch (err) {
      console.error('[vcam] Error al obtener estado:', err);
    }
  }

  async function toggleCameraWindow(serial) {
    if (vcamBusy) return;
    if (state.vcam.running && state.vcam.serial === serial) {
      if (state.vcam.showWindow) {
        await stopVirtualCam();
      } else if (window.api.vcamSetWindowVisible) {
        // Abrir la vista previa al instante sin cortar la webcam activa.
        await handleLiveVcamControl('window');
      } else {
        await startVirtualCam(serial, { showWindow: true });
      }
      return;
    }
    if (state.sessions[serial]?.mode === 'camera') {
      await stopSession(serial);
      return;
    }
    // Si el driver virtual está instalado, una sola captura alimenta la ventana
    // nativa "scrcpy Cámara" Y la webcam del sistema al mismo tiempo.
    if (state.vcam.isDriverInstalled) {
      await startVirtualCam(serial, { showWindow: true });
      return;
    }
    // Sin driver virtual, usar la ventana clásica de scrcpy para no fallar nunca.
    await launchSession(serial, 'camera');
  }

  async function toggleVirtualCam(serial) {
    if (vcamBusy) return;
    if (state.vcam.running && state.vcam.serial === serial) {
      if (!state.vcam.showWindow) {
        await stopVirtualCam();
      } else if (window.api.vcamSetWindowVisible) {
        // Ocultar la vista previa en 0 ms manteniendo la webcam viva.
        await handleLiveVcamControl('window');
      } else {
        await startVirtualCam(serial, { showWindow: false });
      }
      return;
    }

    if (!state.vcam.isDriverInstalled) {
      const linux = state.platform === 'linux';
      const ok = await showConfirmDialog(linux ? {
        title: 'Activar cámara virtual (v4l2loopback)',
        message: 'No se detectó ningún dispositivo v4l2loopback activo en Linux. ¿Quieres cargarlo ahora? El sistema pedirá tu contraseña una sola vez.',
        okLabel: 'Activar v4l2loopback',
      } : {
        title: 'Instalar driver de cámara virtual',
        message: 'El driver «Unity Video Capture» aún no está registrado en Windows. ¿Quieres instalarlo ahora? Windows pedirá permiso de Administrador una sola vez.',
        okLabel: 'Instalar driver',
      });
      if (ok) {
        const inst = await window.api.vcamInstallDriver();
        if (inst && inst.ok === false) {
          showToast(inst.error || 'No se pudo activar la cámara virtual', 'error');
        } else {
          showToast(linux
            ? 'Solicitando permisos para activar v4l2loopback…'
            : 'Abriendo instalador del driver con permisos de Administrador…', 'info');
          setTimeout(updateVcamStatus, 3500);
        }
      }
      return;
    }

    await startVirtualCam(serial, { showWindow: false });
  }

  // ── 13. Modal de Dispositivo y Confirmación (<dialog> nativo) ──────
  function showConfirmDialog({ title, message, okLabel = 'Continuar' }) {
    if (!confirmDialog || typeof confirmDialog.showModal !== 'function') {
      return Promise.resolve(window.confirm(message));
    }
    if (confirmTitle) confirmTitle.textContent = title;
    if (confirmMessage) confirmMessage.textContent = message;
    if (confirmOkBtn) confirmOkBtn.textContent = okLabel;

    return new Promise((resolve) => {
      const onClose = () => {
        const confirmed = confirmDialog.returnValue === 'ok';
        confirmDialog.returnValue = '';
        resolve(confirmed);
      };
      confirmDialog.addEventListener('close', onClose, { once: true });
      confirmDialog.showModal();
    });
  }

  function openDeviceModal(dev) {
    state.selectedDevice = dev;
    if (!deviceModal) return;

    modalDeviceTitle.textContent = `${dev.brand || ''} ${dev.model || 'Dispositivo'}`.trim();
    modalDeviceInfo.innerHTML = `
      <div style="display:flex;align-items:center;gap:var(--s3);margin:var(--s2) 0">
        <div class="thumb"><svg class="ico"><use href="#i-phone"/></svg></div>
        <div>
          <b style="font-size:14px">${escHtml(dev.model || dev.serial)}</b>
          <p class="mono" style="color:var(--text-3);margin-top:2px">${escHtml(dev.serial)}</p>
        </div>
      </div>
      <div class="meta" style="margin-bottom:var(--s3)">
        <span class="chip"><svg class="ico"><use href="${dev.isWifi ? '#i-wifi' : '#i-usb'}"/></svg>${dev.isWifi ? 'Wi-Fi' : 'USB'}</span>
        ${dev.androidVersion ? `<span class="chip">Android ${escHtml(dev.androidVersion)}</span>` : ''}
        ${dev.batteryLevel ? `<span class="chip">Batería ${escHtml(dev.batteryLevel)}%</span>` : ''}
      </div>
    `;

    const vcamHere = state.vcam.running && state.vcam.serial === dev.serial;
    const camWinHere = (vcamHere && state.vcam.showWindow) || state.sessions[dev.serial]?.mode === 'camera';
    const vcamHeadlessHere = vcamHere && !state.vcam.showWindow;
    if (modalCameraLabel) {
      modalCameraLabel.textContent = camWinHere
        ? 'Detener cámara en ventana'
        : (state.vcam.isDriverInstalled ? 'Cámara en ventana (+ webcam)' : 'Cámara en ventana');
    }
    if (modalVirtualCameraLabel) {
      modalVirtualCameraLabel.textContent = vcamHeadlessHere ? 'Detener cámara virtual' : 'Cámara virtual (solo webcam)';
    }

    if (modalEnableWifi) {
      const key = deviceStableKey(dev);
      const hasWifi = (state.devices || []).some(
        (other) => other.isWifi && (!other.state || other.state === 'device') && deviceStableKey(other) === key
      );
      modalEnableWifi.hidden = !!dev.isWifi || (dev.state && dev.state !== 'device') || hasWifi;
    }

    if (!deviceModal.open) {
      deviceModal.showModal();
    }
  }

  function closeDeviceModal() {
    if (deviceModal && deviceModal.open) deviceModal.close();
  }

  function setupModal() {
    if (modalClose) modalClose.addEventListener('click', closeDeviceModal);
    if (shortcutsClose && shortcutsModal) {
      shortcutsClose.addEventListener('click', () => shortcutsModal.close());
    }
    if (diagClose && diagModal) {
      diagClose.addEventListener('click', () => diagModal.close());
    }
    if (btnDiagEmpty) btnDiagEmpty.addEventListener('click', openDiagnosticsModal);
    if (btnDiagnostics) btnDiagnostics.addEventListener('click', openDiagnosticsModal);
    if (btnDiagRerun) btnDiagRerun.addEventListener('click', runDiagnosticsUI);
    if (btnDiagCopy) {
      btnDiagCopy.addEventListener('click', async () => {
        if (!lastDiagSummary) return;
        try {
          await navigator.clipboard.writeText(lastDiagSummary);
          showToast('Resumen de diagnóstico copiado', 'success');
        } catch (_) {
          showToast('No se pudo copiar al portapapeles', 'warn');
        }
      });
    }
    if (confirmClose && confirmDialog) {
      confirmClose.addEventListener('click', () => confirmDialog.close('cancel'));
    }

    // Fallback de light-dismiss para WebViews sin soporte nativo de `closedby="any"`.
    if (!('closedBy' in HTMLDialogElement.prototype)) {
      const outside = (e, dialog) => {
        const r = dialog.getBoundingClientRect();
        return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
      };
      for (const dialog of $$('dialog[closedby="any"]')) {
        let pressedOutside = false;
        dialog.addEventListener('pointerdown', (e) => { pressedOutside = outside(e, dialog); });
        dialog.addEventListener('pointerup', (e) => {
          if (pressedOutside && outside(e, dialog)) dialog.close();
          pressedOutside = false;
        });
      }
    }

    if (modalLaunch) {
      modalLaunch.addEventListener('click', () => {
        if (state.selectedDevice) {
          closeDeviceModal();
          launchSession(state.selectedDevice.serial, 'mirror');
        }
      });
    }

    if (modalCamera) {
      modalCamera.addEventListener('click', () => {
        if (state.selectedDevice) {
          const serial = state.selectedDevice.serial;
          closeDeviceModal();
          toggleCameraWindow(serial);
        }
      });
    }

    if (modalVirtualCamera) {
      modalVirtualCamera.addEventListener('click', () => {
        if (state.selectedDevice) {
          const serial = state.selectedDevice.serial;
          closeDeviceModal();
          toggleVirtualCam(serial);
        }
      });
    }

    if (modalScreenshot) {
      modalScreenshot.addEventListener('click', () => {
        if (state.selectedDevice) {
          const serial = state.selectedDevice.serial;
          closeDeviceModal();
          takeScreenshotForDevice(serial);
        }
      });
    }

    if (modalSendFile) {
      modalSendFile.addEventListener('click', () => {
        if (state.selectedDevice) {
          const serial = state.selectedDevice.serial;
          closeDeviceModal();
          sendFileFlow(serial);
        }
      });
    }

    if (modalEnableWifi) {
      modalEnableWifi.addEventListener('click', () => {
        if (state.selectedDevice) {
          const dev = state.selectedDevice;
          closeDeviceModal();
          enableWifiForDevice(dev);
        }
      });
    }

    if (modalDisconnect) {
      modalDisconnect.addEventListener('click', async () => {
        if (state.selectedDevice) {
          const dev = state.selectedDevice;
          const serial = dev.serial;
          closeDeviceModal();
          if (state.sessions[serial]) {
            await stopSession(serial);
          }
          if (state.vcam.running && state.vcam.serial === serial) {
            await stopVirtualCam({ silent: true });
          }
          if (dev.isWifi) {
            await window.api.disconnect(serial);
            showToast('Dispositivo Wi-Fi desconectado', 'info');
            refreshDevices();
          }
        }
      });
    }
  }

  // ── 13. Funciones Wi-Fi (integradas en Dispositivos y modal) ──────
  async function enableWifiForDevice(dev, triggerBtn = null) {
    if (!dev || !dev.serial) return;
    if (triggerBtn) triggerBtn.disabled = true;
    showToast(`Activando Wi-Fi en ${dev.model || dev.serial}…`, 'info');
    try {
      const res = await window.api.enableTcpip(dev.serial);
      if (res && res.ok && res.ip) {
        showToast(`Modo Wi-Fi listo en ${res.ip}. Conectando…`, 'info');
        const conn = await window.api.connectWifi(res.ip, '5555');
        if (conn && conn.ok) {
          showToast('Conectado por Wi-Fi. Ya puedes quitar el cable.', 'success');
          refreshDevices();
        } else {
          showToast(`Activado pero no conectó: ${conn?.error || 'Reintenta manualmente'}`, 'warn');
        }
      } else {
        showToast(`Error al activar Wi-Fi: ${res?.error || 'Fallo desconocido'}`, 'error');
      }
    } finally {
      if (triggerBtn) triggerBtn.disabled = false;
    }
  }

  function openWifiModal() {
    if (!wifiModal || !wifiModalBody) return;
    if (wifiQrCard) wifiModalBody.appendChild(wifiQrCard);
    if (manualWifiDetails) wifiModalBody.appendChild(manualWifiDetails);
    if (!wifiModal.open) wifiModal.showModal();
    syncWifiQrLifecycle();
  }

  function closeWifiModal() {
    if (wifiModal && wifiModal.open) wifiModal.close();
  }

  function setupWifi() {
    if (btnAddWifi) {
      btnAddWifi.addEventListener('click', openWifiModal);
    }
    if (wifiModalClose) {
      wifiModalClose.addEventListener('click', closeWifiModal);
    }
    if (wifiModal) {
      wifiModal.addEventListener('close', () => {
        if (wifiQrSlot && wifiQrCard) wifiQrSlot.appendChild(wifiQrCard);
        if (manualWifiSlot && manualWifiDetails) manualWifiSlot.appendChild(manualWifiDetails);
        syncWifiQrLifecycle();
      });
    }

    if (btnPairWifi) {
      btnPairWifi.addEventListener('click', async () => {
        const ep = (pairEndpoint.value || '').trim();
        const code = (pairCode.value || '').trim();
        if (!ep || !code) {
          showToast('Introduce la dirección de vinculación y el código', 'warn');
          return;
        }
        const [host, port] = ep.split(':');
        btnPairWifi.disabled = true;
        showToast('Vinculando dispositivo…', 'info');
        const res = await window.api.pairWifi(host, port || '5555', code);
        btnPairWifi.disabled = false;
        if (res.ok) {
          showToast('Dispositivo vinculado correctamente', 'success');
        } else {
          showToast(`Error al vincular: ${res.error || res.message}`, 'error');
        }
      });
    }

    if (btnConnectWifi) {
      btnConnectWifi.addEventListener('click', async () => {
        const ep = (wifiEndpoint.value || '').trim();
        if (!ep) {
          showToast('Introduce la dirección del teléfono', 'warn');
          return;
        }
        const [ip, port] = ep.split(':');
        btnConnectWifi.disabled = true;
        showToast(`Conectando a ${ep}…`, 'info');
        const res = await window.api.connectWifi(ip, port || '5555');
        btnConnectWifi.disabled = false;
        if (res.ok) {
          showToast('Conectado por Wi-Fi con éxito', 'success');
          wifiEndpoint.value = '';
          closeWifiModal();
          refreshDevices();
        } else {
          showToast(`Error al conectar: ${res.error || res.message}`, 'error');
        }
      });
    }

    if (btnRefreshQr) {
      btnRefreshQr.addEventListener('click', () => {
        qrActive = true;
        startWifiQr();
      });
    }
  }

  let qrRequestSeq = 0;
  let qrActive = false;
  let devicesLoaded = false;

  function shouldRunWifiQr() {
    const modalOpen = !!(wifiModal && wifiModal.open);
    const emptyDevicesVisible = devicesLoaded && currentView === 'devices' && (!state.devices || state.devices.length === 0);
    return modalOpen || emptyDevicesVisible;
  }

  function syncWifiQrLifecycle() {
    const want = shouldRunWifiQr();
    if (want && !qrActive) {
      qrActive = true;
      startWifiQr();
    } else if (!want && qrActive) {
      qrActive = false;
      qrRequestSeq++;
      if (window.api.wifiQrCancel) window.api.wifiQrCancel();
    }
  }

  function setQrStatus(pillState, text) {
    if (wifiQrStatusPill) wifiQrStatusPill.dataset.state = pillState;
    if (wifiQrStatusText) wifiQrStatusText.textContent = text;
  }

  async function startWifiQr() {
    if (!window.api.wifiQrStart) return;
    const seq = ++qrRequestSeq;
    if (wifiQrImg) wifiQrImg.hidden = true;
    if (wifiQrLoading) {
      wifiQrLoading.hidden = false;
      wifiQrLoading.textContent = 'Generando QR…';
    }
    setQrStatus('ok', 'Preparando código QR…');

    const res = await window.api.wifiQrStart();
    if (seq !== qrRequestSeq) return;

    if (!res || !res.ok || !res.qrDataUrl) {
      if (wifiQrLoading) wifiQrLoading.textContent = 'No disponible';
      setQrStatus('error', res?.error || 'No se pudo generar el QR');
      if (manualWifiDetails) manualWifiDetails.open = true;
      return;
    }

    if (wifiQrImg) {
      wifiQrImg.src = res.qrDataUrl;
      wifiQrImg.hidden = false;
    }
    if (wifiQrLoading) wifiQrLoading.hidden = true;

    if (res.mdnsAvailable === false) {
      setQrStatus('warn', 'Descubrimiento mDNS inactivo; usa la conexión manual abajo.');
      if (manualWifiDetails) manualWifiDetails.open = true;
    } else {
      setQrStatus('ok', 'Esperando escaneo…');
    }
  }

  let lastDiagSummary = '';

  async function runDiagnosticsUI() {
    if (!diagList || !window.api.runDiagnostics) return;
    diagList.innerHTML = '<p class="desc">Comprobando entorno…</p>';
    const res = await window.api.runDiagnostics();
    if (!res || !res.ok || !Array.isArray(res.checks)) {
      diagList.innerHTML = '<p class="desc">No se pudo ejecutar el diagnóstico.</p>';
      return;
    }
    lastDiagSummary = res.summaryText || '';
    diagList.innerHTML = res.checks.map((c) => {
      const icon = c.status === 'ok' ? '✓' : c.status === 'error' ? '✕' : '!';
      return `
        <div class="diag-item">
          <span class="diag-dot ${escHtml(c.status)}">${icon}</span>
          <div class="diag-body">
            <b>${escHtml(c.label)}</b>
            <span>${escHtml(c.detail || '')}</span>
            ${c.hint ? `<small>${escHtml(c.hint)}</small>` : ''}
          </div>
        </div>
      `;
    }).join('');
  }

  function openDiagnosticsModal() {
    if (!diagModal) return;
    if (!diagModal.open) diagModal.showModal();
    runDiagnosticsUI();
  }

  const autoWifiConnectTried = new Map();

  function renderDiscoveredWifi() {
    if (!discoveredWifiBlock || !discoveredWifiList) return;
    const connected = state.devices || [];
    const connectedSerials = new Set(connected.map((d) => d.serial));
    const connectedIps = new Set(connected.map((d) => d.ip).filter(Boolean));
    const list = (state.discoveredWifi || []).filter(
      (svc) => !connectedSerials.has(svc.endpoint) && !connectedIps.has(svc.host)
    );
    discoveredWifiList.innerHTML = '';
    if (!list.length) {
      discoveredWifiBlock.hidden = true;
      return;
    }
    discoveredWifiBlock.hidden = false;

    const now = Date.now();
    list.forEach((svc) => {
      // Auto-reconexión inteligente Wi-Fi (Android 11+ mDNS) con enfriamiento de 10 s
      const lastTry = autoWifiConnectTried.get(svc.endpoint) || 0;
      if (state.settings.autoReconnectWifi && (now - lastTry) >= 10000) {
        autoWifiConnectTried.set(svc.endpoint, now);
        window.api.connectWifi(svc.host, svc.port).then((res) => {
          if (res && res.ok) {
            autoWifiConnectTried.delete(svc.endpoint);
            showToast(`Reconectado automáticamente por Wi-Fi (${svc.name})`, 'success');
            refreshDevices();
          }
        }).catch(() => {});
      }

      const div = document.createElement('div');
      div.className = 'recent-item';
      div.innerHTML = `
        <svg class="ico"><use href="#i-wifi"/></svg>
        <b>${escHtml(svc.name)}</b>
        <span class="mono">${escHtml(svc.endpoint)}</span>
        <button type="button" class="btn btn-primary btn-reconnect">Conectar</button>
      `;
      div.querySelector('.btn-reconnect').addEventListener('click', async () => {
        showToast(`Conectando a ${svc.endpoint}…`, 'info');
        const res = await window.api.connectWifi(svc.host, svc.port);
        if (res.ok) {
          showToast('Conectado por Wi-Fi', 'success');
          await refreshDevices();
        } else {
          showToast(`No se pudo conectar: ${res.error || res.message}`, 'error');
        }
      });
      discoveredWifiList.appendChild(div);
    });
  }

  // ── 14. Ajustes y Presets ─────────────────────────────────────────
  function setupSettings() {
    // Controles que definen la calidad: tocarlos pasa a "personalizado".
    const onQuality = () => { markCustom(); commitSettingsFromUI(); };

    if (sliderBr) {
      paintSlider(sliderBr);
      sliderBr.addEventListener('input', () => { paintSlider(sliderBr); onQuality(); });
    }
    if (sliderZoom) {
      paintSlider(sliderZoom);
      sliderZoom.addEventListener('input', () => { paintSlider(sliderZoom); commitSettingsFromUI(); });
    }
    if (selCamRes) {
      selCamRes.addEventListener('change', () => {
        const cam = activeCameraOption();
        syncCamFpsForResolution(cam, state.settings.maxFps || 30, hasRealCameraCaps());
        onQuality();
      });
    }
    if (selScrRes) selScrRes.addEventListener('change', onQuality);
    if (camFpsBox) {
      camFpsBox.addEventListener('change', () => {
        updateCamFpsHint(activeCameraOption(), hasRealCameraCaps());
        onQuality();
      });
    }
    if (scrFpsBox) scrFpsBox.addEventListener('change', onQuality);
    codecRadios.forEach((r) => r.addEventListener('change', onQuality));

    facingRadios.forEach((r) => {
      r.addEventListener('change', () => {
        state.settings.cameraFacing = r.value;
        renderOptions(lastCaps);
        commitSettingsFromUI();
      });
    });
    rotRadios.forEach((r) => {
      r.addEventListener('change', () => {
        state.settings.orientation = r.value;
        renderOptions(lastCaps);
        commitSettingsFromUI();
      });
    });

    [chkTorch, chkCameraMirror, chkAudioEnabled, chkAlwaysOnTop, chkStayAwake, chkScreenOff, chkProtection].forEach((c) => {
      if (c) c.addEventListener('change', commitSettingsFromUI);
    });

    // Preferencias de automatización e idioma (no reinician sesiones activas)
    const saveAutomation = () => {
      const checkedAction = [...autoActionRadios].find((r) => r.checked);
      state.settings.autoConnectAction = checkedAction ? checkedAction.value : 'none';
      state.settings.autoWifiOnUsb = chkAutoWifiOnUsb ? chkAutoWifiOnUsb.checked : false;
      state.settings.autoReconnectWifi = chkAutoReconnectWifi ? chkAutoReconnectWifi.checked : true;
      const checkedLang = [...langRadios].find((r) => r.checked);
      state.settings.lang = checkedLang ? checkedLang.value : 'auto';
      saveSettings();
      applyLanguage();
      renderDeviceCards({ force: true });
      renderSessionsUI();
      applyLive({ silent: true });
    };
    autoActionRadios.forEach((r) => r.addEventListener('change', saveAutomation));
    if (chkAutoWifiOnUsb) chkAutoWifiOnUsb.addEventListener('change', saveAutomation);
    if (chkAutoReconnectWifi) chkAutoReconnectWifi.addEventListener('change', saveAutomation);
    langRadios.forEach((r) => r.addEventListener('change', saveAutomation));

    if (chkAutostart && window.api.getAutostart && window.api.setAutostart) {
      window.api.getAutostart().then((res) => {
        if (res && res.ok) chkAutostart.checked = !!res.enabled;
      }).catch(() => {});
      chkAutostart.addEventListener('change', async () => {
        const want = chkAutostart.checked;
        chkAutostart.disabled = true;
        const res = await window.api.setAutostart(want);
        chkAutostart.disabled = false;
        if (res && res.ok) {
          chkAutostart.checked = !!res.enabled;
          const osName = state.platform === 'linux' ? 'el sistema' : 'Windows';
          showToast(res.enabled
            ? `scrcpy GUI arrancará en la bandeja al iniciar ${osName}`
            : `Inicio automático con ${osName} desactivado`, 'info');
        } else {
          chkAutostart.checked = !want;
          showToast(res?.error || 'No se pudo cambiar el inicio automático', 'error');
        }
      });
    }

    // Presets rápidos
    presetRadios.forEach((p) => {
      p.addEventListener('change', () => {
        if (p.dataset.quality !== 'max') {
          // Valores del perfil, ajustados a lo que ofrece este teléfono y resolución.
          selectNearest(selCamRes, parseInt(p.dataset.camRes, 10));
          syncCamFpsForResolution(activeCameraOption(), parseInt(p.dataset.camFps, 10), hasRealCameraCaps());
          selectNearest(selScrRes, parseInt(p.dataset.scrRes, 10));
          checkNearest(scrFpsBox, parseInt(p.dataset.scrFps, 10));
          if (sliderBr) { sliderBr.value = parseInt(p.dataset.br, 10); paintSlider(sliderBr); }
        }

        commitSettingsFromUI();
        showToast(`Perfil aplicado: ${p.parentElement.querySelector('b')?.textContent || ''}`, 'info');
      });
    });

    // Versión real del ejecutable (Cargo.toml) y plataforma (windows/linux)
    const applyPlatformCopy = () => {
      const lbl = $('autostartLabel');
      if (lbl && state.platform === 'linux') {
        lbl.textContent = 'Iniciar con el sistema (en la bandeja)';
      }
    };
    applyPlatformCopy();
    window.api.getAppInfo().then((info) => {
      if (!info) return;
      if (info.platform) {
        state.platform = info.platform;
        applyPlatformCopy();
        updateVcamStatus();
      }
      if (!info.version) return;
      const aboutVersion = $('aboutVersion');
      if (aboutVersion) aboutVersion.textContent = info.version;
    }).catch(() => {});

    // About buttons
    if (btnCheckUpdates) {
      btnCheckUpdates.addEventListener('click', async () => {
        btnCheckUpdates.disabled = true;
        showToast('Buscando actualizaciones…', 'info');
        const res = await window.api.checkUpdates();
        btnCheckUpdates.disabled = false;
        if (res.ok) {
          showToast(res.message || (res.updateAvailable ? `Nueva versión: v${res.latest}` : 'Estás al día'), 'info');
          if (res.updateAvailable && res.htmlUrl) {
            window.api.openExternal(res.htmlUrl);
          }
        } else {
          showToast(res.error || 'No se pudo comprobar', 'warn');
        }
      });
    }

    if (btnOpenGithub) {
      btnOpenGithub.addEventListener('click', () => {
        window.api.openExternal('https://github.com/danieth-dev/scrcpy-gui/releases');
      });
    }

    if (btnResetSettings) {
      btnResetSettings.addEventListener('click', () => {
        state.settings = defaultSettings();
        saveSettings();
        applySettingsToUI();
        scheduleProfilePreview();
        scheduleApplyLive();
        showToast('Ajustes restablecidos', 'info');
      });
    }

    if (btnInstallVcam) {
      btnInstallVcam.addEventListener('click', async () => {
        const res = await window.api.vcamInstallDriver();
        if (res && res.ok === false) {
          showToast(res.error || 'No se pudo activar la cámara virtual', 'error');
          return;
        }
        showToast(state.platform === 'linux'
          ? 'Solicitando permisos para activar v4l2loopback…'
          : 'Solicitando permisos de Administrador para registrar el driver DirectShow…', 'info');
        setTimeout(updateVcamStatus, 3500);
      });
    }

    applySettingsToUI();

  }

  function applySettingsToUI() {
    const s = state.settings;
    presetRadios.forEach((r) => { r.checked = s.quality === 'max' ? r.value === 'max' : r.value === s.preset; });
    renderOptions(lastCaps);
    if (sliderBr) { sliderBr.value = s.bitrate || 8; paintSlider(sliderBr); }
    if (sliderZoom) { sliderZoom.value = s.cameraZoom || 1; paintSlider(sliderZoom); }

    codecRadios.forEach((r) => { r.checked = r.value === (s.codec || 'h264'); });
    facingRadios.forEach((r) => { r.checked = r.value === (s.cameraFacing || 'front'); });
    const rotVal = ['0', 'vertical'].includes(String(s.orientation)) ? String(s.orientation) : '0';
    rotRadios.forEach((r) => { r.checked = r.value === rotVal; });
    if (chkCameraMirror) chkCameraMirror.checked = !!s.cameraMirror;

    if (chkTorch) chkTorch.checked = !!s.cameraTorch;
    if (chkAudioEnabled) chkAudioEnabled.checked = s.audioEnabled !== false;
    if (chkAlwaysOnTop) chkAlwaysOnTop.checked = !!s.alwaysOnTop;
    if (chkStayAwake) chkStayAwake.checked = !!s.stayAwake;
    if (chkScreenOff) chkScreenOff.checked = !!s.screenOff;
    if (chkProtection) chkProtection.checked = s.deviceProtection !== false;
    autoActionRadios.forEach((r) => { r.checked = r.value === (s.autoConnectAction || 'none'); });
    if (chkAutoWifiOnUsb) chkAutoWifiOnUsb.checked = !!s.autoWifiOnUsb;
    if (chkAutoReconnectWifi) chkAutoReconnectWifi.checked = !!s.autoReconnectWifi;
    langRadios.forEach((r) => { r.checked = r.value === (s.lang || 'auto'); });
    applyLanguage();
  }

  function commitSettingsFromUI() {
    const getRadioVal = (radios, def) => {
      const checked = [...radios].find((r) => r.checked);
      return checked ? checked.value : def;
    };

    const preset = [...presetRadios].find((r) => r.checked);
    state.settings = {
      settingsVersion: 2,
      quality: preset && preset.value === 'max' ? 'max' : 'custom',
      preset: preset ? preset.value : null,
      maxSize: selCamRes && selCamRes.value !== '' ? parseInt(selCamRes.value, 10) : 0,
      maxFps: parseInt(getRadioVal($$('input[name="camFps"]'), '30'), 10),
      screenRes: selScrRes && selScrRes.value !== '' ? parseInt(selScrRes.value, 10) : 0,
      screenFps: parseInt(getRadioVal($$('input[name="screenFps"]'), '60'), 10),
      bitrate: sliderBr ? parseInt(sliderBr.value, 10) : 8,
      cameraZoom: sliderZoom ? parseFloat(sliderZoom.value) : 1,
      codec: getRadioVal(codecRadios, 'h264'),
      cameraFacing: getRadioVal(facingRadios, 'front'),
      orientation: getRadioVal(rotRadios, '0'),
      cameraMirror: chkCameraMirror ? chkCameraMirror.checked : false,
      cameraTorch: chkTorch ? chkTorch.checked : false,
      audioEnabled: chkAudioEnabled ? chkAudioEnabled.checked : true,
      noAudio: chkAudioEnabled ? !chkAudioEnabled.checked : false,
      alwaysOnTop: chkAlwaysOnTop ? chkAlwaysOnTop.checked : false,
      stayAwake: chkStayAwake ? chkStayAwake.checked : true,
      screenOff: chkScreenOff ? chkScreenOff.checked : false,
      deviceProtection: chkProtection ? chkProtection.checked : true,
      autoConnectAction: getRadioVal(autoActionRadios, 'none'),
      autoWifiOnUsb: chkAutoWifiOnUsb ? chkAutoWifiOnUsb.checked : false,
      autoReconnectWifi: chkAutoReconnectWifi ? chkAutoReconnectWifi.checked : false,
      lang: getRadioVal(langRadios, 'auto'),
    };

    saveSettings();
    scheduleProfilePreview();
    scheduleApplyLive();
  }

  // ── 15.4 Aplicar ajustes en vivo a las sesiones abiertas ──────────
  // El backend sólo relanza lo que cambia de verdad y conserva la posición
  // de las ventanas. Espera a que el usuario termine de mover un deslizador.
  let applyTimer = null;

  function liveSettingsPayload() {
    const s = state.settings;
    return {
      cameraFacing: s.cameraFacing || 'front',
      maxFps: s.maxFps || 30,
      maxSize: s.maxSize ?? 1080,
      cameraZoom: s.cameraZoom || 1,
      cameraTorch: !!s.cameraTorch,
      noAudio: s.audioEnabled === false,
      alwaysOnTop: !!s.alwaysOnTop,
      stayAwake: !!s.stayAwake,
      screenOff: !!s.screenOff,
      bitrate: s.bitrate || 8,
      codec: s.codec || 'h264',
      orientation: s.orientation || '0',
      cameraMirror: !!s.cameraMirror,
      screenRes: s.screenRes ?? 0,
      screenFps: s.screenFps || 60,
      quality: s.quality || 'custom',
      deviceProtection: s.deviceProtection !== false,
      autoReconnectWifi: s.autoReconnectWifi !== false,
    };
  }

  function scheduleApplyLive() {
    clearTimeout(applyTimer);
    applyTimer = setTimeout(applyLive, 700);
  }

  async function applyLive({ silent = false } = {}) {
    if (!window.api.applySettings) return;
    const hasSessions = Object.keys(state.sessions).length > 0 || state.vcam.running;
    let res;
    try {
      res = await window.api.applySettings(liveSettingsPayload());
    } catch (e) {
      console.error('[applySettings]', e);
      if (hasSessions && !silent) showToast('No se pudieron aplicar los ajustes en vivo', 'error');
      return;
    }
    if (!res || !res.ok || !hasSessions || silent) return;

    const applied = [];
    const failed = [];
    (res.window || []).forEach((w) => {
      const s = state.sessions[w.serial];
      if (w.restarted && s) {
        if (w.pid) s.pid = w.pid;
        if (w.profile) {
          s.resolution = profileRes(w.profile).replace('x', '×');
          s.fps = w.profile.fps;
        }
        if (!w.camera && w.screenProfile) {
          const sp = w.screenProfile;
          s.resolution = sp.width ? `${sp.width}×${sp.height}` : 'nativa';
          s.fps = sp.fps;
        }
        applied.push(w.camera ? `Cámara en ventana: ${describeProfile(w.profile)}`
          : `Pantalla: ${w.screenProfile ? describeScreen(w.screenProfile) : 'actualizada'}`);
      } else if (w.error) {
        failed.push(w.error);
      }
    });
    const v = res.vcam;
    if (v && v.restarted && v.profile) {
      state.vcam.profile = v.profile;
      state.vcam.resolution = profileRes(v.profile);
      applied.push(`${state.vcam.showWindow ? 'Cámara + Webcam' : 'Cámara virtual'}: ${describeProfile(v.profile)}`);
    } else if (v && v.error) {
      failed.push(v.error);
    }

    renderDeviceCards();
    renderSessionsUI();
    if (failed.length) {
      showToast(`No se pudo aplicar: ${failed.join('. ')}`, 'error');
    } else if (applied.length) {
      showToast(`Ajustes aplicados. ${applied.join(' · ')}`, 'success');
    } else {
      showToast('Ajustes guardados (sin cambios para las sesiones abiertas)', 'info');
    }
  }

  // ── 15.5 Vista previa del perfil real por dispositivo ─────────────
  // Los ajustes son deseos; el backend los traduce a lo que el teléfono
  // soporta de verdad (cámaras, tamaños, fps, codificadores hardware).
  const CODEC_LABEL = { h264: 'H.264', h265: 'H.265', av1: 'AV1' };
  const FACING_LABEL = { front: 'frontal', back: 'trasera', external: 'externa' };
  let previewTimer = null;
  let previewSeq = 0;

  function previewDevice() {
    const online = (state.devices || []).filter((d) => !d.state || d.state === 'device');
    return state.selectedDevice && online.find((d) => d.serial === state.selectedDevice.serial)
      || online[0] || null;
  }

  function scheduleProfilePreview() {
    clearTimeout(previewTimer);
    previewTimer = setTimeout(updateProfilePreview, 250);
  }

  function describeProfile(p) {
    const w = (p.orientation === 90 || p.orientation === 270) ? p.height : p.width;
    const h = (p.orientation === 90 || p.orientation === 270) ? p.width : p.height;
    const parts = [
      `${w}×${h}`,
      `${p.fps} fps${p.highSpeed ? ' (alta velocidad)' : ''}`,
      `${CODEC_LABEL[p.codec] || p.codec}${p.encoder ? ' por hardware' : ''}`,
      `${p.bitrateMbps} Mbps`,
      `cámara ${FACING_LABEL[p.facing] || p.facing}`,
    ];
    if (p.vertical) parts.push('vertical');
    if (p.mirror) parts.push('espejo');
    if (p.zoom > 1) parts.push(`zoom ${Number(p.zoom).toFixed(1)}×`);
    if (p.torch) parts.push('linterna');
    return parts.join(' · ');
  }

  // Opciones sin teléfono conectado (genéricas).
  const GENERIC_CAM = {
    sizes: [[3840, 2160], [2560, 1440], [1920, 1080], [1280, 720]],
    sizeOptions: [
      { width: 3840, height: 2160, fps: [15, 24, 30] },
      { width: 2560, height: 1440, fps: [15, 24, 30] },
      { width: 1920, height: 1080, fps: [15, 24, 30, 60] },
      { width: 1280, height: 720, fps: [15, 24, 30, 60] },
    ],
    fps: [15, 24, 30, 60],
    torch: true,
  };
  const GENERIC_SCR = { sizes: [[0, 0, 0], [1080, 0, 0], [720, 0, 0]], fps: [30, 60, 90, 120] };
  let lastCaps = null;

  function hasRealCameraCaps(res = lastCaps) {
    return !!(res && res.cameraOptions && res.cameraOptions.length);
  }

  function activeCameraOption(res = lastCaps) {
    const camList = hasRealCameraCaps(res) ? res.cameraOptions : null;
    if (!camList) return GENERIC_CAM;
    return camList.find((c) => c.facing === state.settings.cameraFacing) || camList[0];
  }

  function fpsInfoForCamSize(cam, sizeVal) {
    const opts = cam && Array.isArray(cam.sizeOptions) && cam.sizeOptions.length ? cam.sizeOptions : null;
    if (!opts) {
      const baseFps = (cam && cam.fps && cam.fps.length) ? cam.fps : [15, 24, 30];
      return { fps: baseFps, highSpeedFps: [], selectedHeight: sizeVal || 0, best60Height: 0 };
    }
    const targetH = sizeVal > 0 ? sizeVal : opts[0].height;
    const match = opts.find((o) => o.height === targetH)
      || opts.find((o) => o.height <= targetH)
      || opts[opts.length - 1];
    const best60 = opts
      .filter((o) => Array.isArray(o.fps) && o.fps.includes(60))
      .reduce((max, o) => Math.max(max, o.height), 0);
    return {
      fps: match.fps && match.fps.length ? match.fps : (cam.fps || [30]),
      highSpeedFps: Array.isArray(match.highSpeedFps) ? match.highSpeedFps : [],
      selectedHeight: match.height,
      best60Height: best60,
    };
  }

  function updateCamFpsHint(cam, isReal) {
    if (!camFpsHint) return;
    const sizeVal = selCamRes && selCamRes.value !== '' ? parseInt(selCamRes.value, 10) : 0;
    const info = fpsInfoForCamSize(cam, sizeVal);
    const checked = camFpsBox ? camFpsBox.querySelector('input[type=radio]:checked') : null;
    const selFps = checked ? +checked.value : 0;

    if (!info.fps.includes(60) && info.best60Height && info.best60Height < info.selectedHeight) {
      camFpsHint.textContent = isReal
        ? `60 fps disponibles en ${tierName(info.best60Height)} o menos.`
        : `Al bajar a ${tierName(info.best60Height)} se habilitan 60 fps si tu móvil los admite.`;
      camFpsHint.hidden = false;
    } else if (isReal && selFps === 60 && info.highSpeedFps.includes(60)) {
      camFpsHint.textContent = 'Usa modo alta velocidad; bajará a 30 fps automáticamente si tu móvil lo rechaza.';
      camFpsHint.hidden = false;
    } else {
      camFpsHint.textContent = '';
      camFpsHint.hidden = true;
    }
  }

  function syncCamFpsForResolution(cam, wantedFps, isReal) {
    const sizeVal = selCamRes && selCamRes.value !== '' ? parseInt(selCamRes.value, 10) : 0;
    const info = fpsInfoForCamSize(cam, sizeVal);
    fillSeg(camFpsBox, 'camFps', info.fps, wantedFps || 30);
    updateCamFpsHint(cam, isReal);
  }

  function tierName(short) {
    if (short >= 2160) return '4K';
    if (short >= 1600) return '3K';
    if (short >= 1440) return '1440p';
    if (short >= 1080) return '1080p';
    if (short >= 720) return '720p';
    return `${short}p`;
  }

  // Rellena un <select> con {value, label, eq} y elige el valor pedido o el
  // más cercano por debajo (eq = valor equivalente, p. ej. nativa = 1080).
  function fillSelect(sel, items, wanted) {
    if (!sel) return;
    const sig = items.map((i) => `${i.value}:${i.label}`).join('|');
    if (sel.dataset.sig !== sig) {
      sel.innerHTML = '';
      items.forEach((i) => {
        const o = document.createElement('option');
        o.value = String(i.value);
        o.textContent = i.label;
        if (i.eq) o.dataset.eq = String(i.eq);
        sel.appendChild(o);
      });
      sel.dataset.sig = sig;
    }
    selectNearest(sel, wanted);
  }

  function selectNearest(sel, wanted) {
    if (!sel || !sel.options.length || Number.isNaN(wanted)) return;
    const opts = [...sel.options];
    const exact = opts.find((o) => +o.value === wanted || (o.dataset.eq && +o.dataset.eq <= wanted && wanted > 0));
    if (wanted === 0 || exact) { sel.value = wanted === 0 ? '0' : exact.value; return; }
    const lower = opts.filter((o) => +o.value > 0 && +o.value <= wanted).sort((x, y) => +y.value - +x.value)[0];
    sel.value = (lower || opts[opts.length - 1]).value;
  }

  function fillSeg(box, name, values, wanted) {
    if (!box) return;
    const sig = values.join(',');
    if (box.dataset.sig !== sig) {
      box.innerHTML = values.map((v) =>
        `<label><input type="radio" name="${name}" value="${v}"><span>${v} fps</span></label>`).join('');
      box.dataset.sig = sig;
    }
    checkNearest(box, wanted);
  }

  function checkNearest(box, wanted) {
    if (!box || Number.isNaN(wanted)) return;
    const radios = [...box.querySelectorAll('input[type=radio]')];
    if (!radios.length) return;
    const vals = radios.map((r) => +r.value);
    const pick = vals.includes(wanted) ? wanted
      : (vals.filter((v) => v <= wanted).sort((x, y) => y - x)[0] ?? Math.min(...vals));
    radios.forEach((r) => { r.checked = +r.value === pick; });
  }

  // Construye las opciones de Cámara y Pantalla a partir de lo que ofrece el
  // teléfono (o genéricas si no hay ninguno conectado).
  function renderOptions(res) {
    const s = state.settings;
    const camList = hasRealCameraCaps(res) ? res.cameraOptions : null;
    const cam = activeCameraOption(res);
    const best = cam.sizes[0];
    const isVert = s.orientation === 'vertical';
    const fmtSize = (w, h) => isVert ? `${h}×${w}` : `${w}×${h}`;
    fillSelect(selCamRes, [
      { value: 0, label: camList && best ? `Máxima del teléfono (${fmtSize(best[0], best[1])})` : 'Máxima del teléfono' },
      ...cam.sizes.map(([w, h]) => ({ value: h, label: `${tierName(h)} · ${fmtSize(w, h)}` })),
    ], s.maxSize ?? 0);
    syncCamFpsForResolution(cam, s.maxFps || 30, !!camList);

    const so = res && res.screenOptions ? res.screenOptions : null;
    const native = so ? so.sizes[0] : null;
    const nativeShort = native ? Math.min(native[1], native[2]) : 0;
    fillSelect(selScrRes, (so || GENERIC_SCR).sizes.map(([short, w, h]) => short === 0
      ? { value: 0, label: so ? `Nativa (${w}×${h})` : 'Nativa', eq: nativeShort || undefined }
      : { value: short, label: so ? `${tierName(short)} (${w}×${h})` : tierName(short) }), s.screenRes ?? 0);
    fillSeg(scrFpsBox, 'screenFps', (so || GENERIC_SCR).fps, s.screenFps || 60);

    // Linterna: sólo si la cámara elegida la tiene.
    if (chkTorch) {
      const ok = camList ? !!cam.torch : true;
      chkTorch.disabled = !ok;
      const row = chkTorch.closest('.row');
      if (row) {
        row.classList.toggle('is-disabled', !ok);
        row.title = ok ? '' : 'Esta cámara no tiene linterna';
      }
    }

    // Formatos sin codificador por hardware: no se ofrecen.
    const hw = (res && res.hwCodecs) || [];
    codecRadios.forEach((r) => {
      const missing = hw.length > 0 && !hw.includes(r.value);
      r.disabled = missing;
      const lbl = r.closest('label');
      lbl.classList.toggle('unavailable', missing);
      lbl.title = missing ? `Este teléfono no tiene codificador por hardware para ${CODEC_LABEL[r.value]}` : '';
    });
    if (hw.length && codecRadios.length && [...codecRadios].every((r) => !r.checked || r.disabled)) {
      const first = [...codecRadios].find((r) => !r.disabled);
      if (first) first.checked = true;
    }

    // Zoom máximo real de la cámara elegida
    if (sliderZoom && camList && cam.zoomMax) {
      const max = Math.max(1, Math.min(10, cam.zoomMax));
      if (String(sliderZoom.max) !== String(max)) {
        sliderZoom.max = max;
        if (parseFloat(sliderZoom.value) > max) sliderZoom.value = max;
        paintSlider(sliderZoom);
      }
    }

    if (capsHint) {
      capsHint.hidden = !!camList;
      if (res && res.capsError && !camList) capsHint.textContent = `No se pudieron leer las opciones del teléfono: ${res.capsError}`;
    }
  }

  // Al tocar un control de calidad se abandona el perfil (pasa a personalizado).
  function markCustom() {
    presetRadios.forEach((r) => { r.checked = false; });
  }

  function describeScreen(sp) {
    const size = sp.width ? `${sp.width}×${sp.height}` : 'nativa';
    return `${size} · ${sp.fps} fps · ${CODEC_LABEL[sp.codec] || sp.codec}${sp.encoder ? ' por hardware' : ''} · ${sp.bitrateMbps} Mbps`;
  }

  async function updateProfilePreview() {
    const box = $('profilePreview');
    if (!window.api.deviceProfile) return;
    const dev = previewDevice();
    if (!dev) {
      lastCaps = null;
      renderOptions(null);
      if (box) box.hidden = true;
      if (specMax) specMax.textContent = 'Automático';
      return;
    }

    const seq = ++previewSeq;
    let res;
    try {
      res = await window.api.deviceProfile(dev.serial, getLaunchOptions('camera'), 'window');
    } catch (e) {
      console.error('[profile]', e);
      return;
    }
    if (seq !== previewSeq || !res || !res.ok) return;
    lastCaps = res;
    renderOptions(res);

    const p = res.profile;
    const sp = res.screenProfile;
    const isMax = state.settings.quality === 'max';

    // En "Máxima calidad" los controles muestran lo que se aplicará.
    if (isMax) {
      selectNearest(selCamRes, p.height);
      syncCamFpsForResolution(activeCameraOption(res), p.fps, hasRealCameraCaps(res));
      codecRadios.forEach((r) => { r.checked = r.value === p.codec; });
      if (sliderBr) { sliderBr.value = p.bitrateMbps; paintSlider(sliderBr); }
      if (selScrRes) selScrRes.value = '0';
      if (sp) checkNearest(scrFpsBox, sp.fps);
    } else {
      updateCamFpsHint(activeCameraOption(res), hasRealCameraCaps(res));
    }
    if (panelImage) panelImage.classList.toggle('auto', isMax);
    if (autoBadge) autoBadge.hidden = !isMax;

    const mp = res.maxProfile;
    if (specMax && mp) specMax.textContent = `${tierName(Math.min(mp.width, mp.height))} · ${mp.fps} fps`;

    if (!box) return;
    box.hidden = false;
    $('ppDevice').textContent = dev.model || dev.serial;
    $('ppSummary').textContent = `Cámara: ${describeProfile(p)}` + (sp ? `\nPantalla: ${describeScreen(sp)}` : '');
    const notes = $('ppNotes');
    notes.innerHTML = '';
    const all = [
      ...(p.verified ? [] : [res.capsError || 'No se pudieron leer las capacidades']),
      ...p.notes,
      ...((sp && sp.notes) || []).map((n) => `Pantalla: ${n}`),
    ];
    all.forEach((n) => {
      const li = document.createElement('li');
      li.textContent = n;
      notes.appendChild(li);
    });
  }

  function showProfileNotes(profile, what) {
    if (!profile) return;
    const summary = describeProfile(profile);
    if (profile.notes && profile.notes.length) {
      showToast(`${what}: ${summary}. ${profile.notes.join('. ')}`, 'warn');
    } else {
      showToast(`${what}: ${summary}`, 'success');
    }
  }

  // ── 15.6 Salud del teléfono (temperatura / batería) ──────────────
  // El backend la vigila durante las sesiones y baja la calidad si se calienta.
  const THROTTLE_LABEL = ['', 'calidad reducida', 'calidad mínima', 'detenido'];
  state.health = {};

  function renderHealthChip(serial) {
    const h = (state.health || {})[serial];
    if (!h || h.active === false || h.batteryTemp == null) return '';
    const lvl = h.protection === false ? 0 : (h.level || 0);
    const hotUnprotected = h.protection === false && (h.thermalStatus ?? 0) >= 2;
    const cls = lvl >= 2 ? 'hot' : (lvl === 1 || hotUnprotected) ? 'warm' : '';
    const status = ['normal', 'leve', 'moderado', 'grave', 'crítico', 'emergencia', 'apagado'][h.thermalStatus ?? 0] || '';
    const title = `Temperatura de la batería · estado térmico ${status}` +
      (h.protection === false ? ' · Protección desactivada'
        : lvl ? ` · Protección activa: ${THROTTLE_LABEL[lvl]}` : '');
    return `<span class="chip temp ${cls}" title="${escHtml(title)}">${Number(h.batteryTemp).toFixed(1)} °C${lvl ? ` · ${THROTTLE_LABEL[lvl]}` : ''}</span>`;
  }

  function profileRes(p) {
    if (!p) return null;
    const rot = p.orientation === 90 || p.orientation === 270;
    return rot ? `${p.height}x${p.width}` : `${p.width}x${p.height}`;
  }

  // Reconexión automática tras un corte (cable, cargador, Wi-Fi).
  state.reconnecting = {};

  function setupReconnectEvents() {
    if (window.api.onReconnecting) {
      window.api.onReconnecting((r) => {
        if (!r || !r.serial) return;
        state.reconnecting[r.serial] = r;
        const what = r.kind === 'vcam' ? 'Cámara Virtual' : 'Sesión';
        showToast(`${what}: se perdió la conexión con el teléfono. Reconectando (${r.attempt}/${r.of})…`, 'warn');
        renderDeviceCards();
      });
    }
    if (window.api.onReconnected) {
      window.api.onReconnected((r) => {
        if (!r || !r.serial) return;
        delete state.reconnecting[r.serial];
        if (r.oldSerial) delete state.reconnecting[r.oldSerial];
        if (r.kind === 'vcam') {
          state.vcam.serial = r.serial;
          if (r.profile) {
            state.vcam.profile = r.profile;
            state.vcam.resolution = profileRes(r.profile);
          }
        } else {
          if (r.oldSerial && r.oldSerial !== r.serial && state.sessions[r.oldSerial]) {
            state.sessions[r.serial] = { ...state.sessions[r.oldSerial], serial: r.serial };
            delete state.sessions[r.oldSerial];
          }
          if (state.sessions[r.serial]) {
            const s = state.sessions[r.serial];
            if (r.pid) s.pid = r.pid;
            if (r.profile) {
              s.resolution = profileRes(r.profile).replace('x', '×');
              s.fps = r.profile.fps;
            }
          }
        }
        showToast(r.kind === 'vcam' ? 'Cámara Virtual reconectada' : 'Sesión reconectada', 'success');
        refreshDevices();
        renderDeviceCards();
        renderSessionsUI();
        scheduleProfilePreview();
      });
    }
  }

  function setupHealthEvents() {
    setupReconnectEvents();
    if (window.api.onDeviceHealth) {
      window.api.onDeviceHealth((h) => {
        if (!h || !h.serial) return;
        state.health[h.serial] = { ...(state.health[h.serial] || {}), ...h };
        // Actualizar el chip de temperatura en sitio si ya existe, sin reconstruir toda la rejilla.
        const card = devicesList && [...devicesList.querySelectorAll('.device')].find((c) => c.dataset.serial === h.serial);
        const existingChip = card?.querySelector('.meta > .chip.temp:not(.reconn)');
        const nextHtml = renderHealthChip(h.serial);
        if (card && existingChip && nextHtml) {
          const tpl = document.createElement('template');
          tpl.innerHTML = nextHtml.trim();
          existingChip.replaceWith(tpl.content.firstChild);
          lastDevicesRenderKey = buildDevicesRenderKey();
        } else {
          renderDeviceCards();
        }
      });
    }
    if (window.api.onDeviceAlert) {
      window.api.onDeviceAlert((a) => a && a.message && showToast(a.message, 'warn'));
    }
    if (window.api.onDeviceThrottle) {
      window.api.onDeviceThrottle((t) => {
        if (!t || !t.serial) return;
        state.health[t.serial] = { ...(state.health[t.serial] || {}), level: t.level };
        const why = t.reason ? ` (${t.reason})` : '';
        if (t.action === 'stopped') {
          delete state.sessions[t.serial];
          if (state.vcam.serial === t.serial) {
            clearVcamState();
          }
          renderSessionsUI();
          showToast(`Cámara detenida para proteger el teléfono${why}. Déjalo enfriar unos minutos.`, 'error');
        } else if (t.action === 'restarted') {
          const s = state.sessions[t.serial];
          if (s && t.windowProfile) {
            s.resolution = profileRes(t.windowProfile).replace('x', '×');
            s.fps = t.windowProfile.fps;
          }
          if (t.vcamProfile && state.vcam.serial === t.serial) {
            state.vcam.profile = t.vcamProfile;
            state.vcam.resolution = profileRes(t.vcamProfile);
          }
          renderSessionsUI();
          showToast(t.level > 0
            ? `Protección térmica: ${THROTTLE_LABEL[t.level]}${why}`
            : 'El teléfono se enfrió: calidad completa restaurada', t.level > 0 ? 'warn' : 'success');
        } else if (t.level > 0) {
          showToast(`El teléfono se está calentando${why}. Considera bajar la calidad.`, 'warn');
        }
        renderDeviceCards();
      });
    }
  }

  // ── 16. Actualización Periódica de Dispositivos y Automatización ───
  let lastPreviewSerial = null;
  const seenOnlineKeys = new Set();
  const autoWifiDone = new Set();
  const autoActionBusy = new Set();

  function deviceStableKey(dev) {
    return dev.hardwareSerial || dev.ip || dev.serial;
  }

  async function autoEnableWifiForDevice(dev) {
    const res = await window.api.enableTcpip(dev.serial);
    if (res && res.ok && res.ip) {
      const conn = await window.api.connectWifi(res.ip, '5555');
      if (conn && conn.ok) {
        showToast(`Wi-Fi activado en ${dev.model || dev.serial}. Ya puedes quitar el cable.`, 'success');
        refreshDevices();
      }
    }
  }

  function handleNewOnlineDevices(devices) {
    const online = (devices || []).filter((d) => !d.state || d.state === 'device');
    const currentKeys = new Set(online.map(deviceStableKey));
    const currentUsbKeys = new Set(online.filter((d) => !d.isWifi).map(deviceStableKey));

    // Limpiar claves desconectadas para volver a actuar en la próxima reconexión.
    for (const k of [...seenOnlineKeys]) {
      if (!currentKeys.has(k)) seenOnlineKeys.delete(k);
    }
    for (const k of [...autoWifiDone]) {
      if (!currentUsbKeys.has(k)) autoWifiDone.delete(k);
    }

    const action = state.settings.autoConnectAction || 'none';
    const wantAutoWifi = !!state.settings.autoWifiOnUsb;

    online.forEach((dev) => {
      const key = deviceStableKey(dev);
      const isNew = !seenOnlineKeys.has(key);
      seenOnlineKeys.add(key);

      // 1. Pasar a Wi-Fi automáticamente al enchufar por USB (una vez por conexión).
      if (wantAutoWifi && !dev.isWifi && !autoWifiDone.has(key)) {
        const alreadyHasWifi = online.some((other) => other.isWifi && deviceStableKey(other) === key);
        autoWifiDone.add(key);
        if (!alreadyHasWifi) {
          autoEnableWifiForDevice(dev).catch(() => {});
        }
      }

      if (!isNew || action === 'none' || autoActionBusy.has(key)) return;

      // 2. Acción automática al conectar (Pantalla o Cámara virtual).
      if (action === 'mirror' && !state.sessions[dev.serial]) {
        autoActionBusy.add(key);
        launchSession(dev.serial, 'mirror').finally(() => autoActionBusy.delete(key));
      } else if (action === 'vcam' && !state.vcam.running && state.vcam.isDriverInstalled) {
        autoActionBusy.add(key);
        toggleVirtualCam(dev.serial).finally(() => autoActionBusy.delete(key));
      }
    });
  }

  async function refreshDevices() {
    try {
      const res = await window.api.getDevices();
      if (res.ok) {
        devicesLoaded = true;
        state.devices = res.devices || [];
        state.discoveredWifi = res.discoveredWifi || [];
        renderDeviceCards();
        renderDiscoveredWifi();
        syncWifiQrLifecycle();
        handleNewOnlineDevices(state.devices);
        const dev = previewDevice();
        const serial = dev ? dev.serial : null;
        if (serial !== lastPreviewSerial) {
          lastPreviewSerial = serial;
          scheduleProfilePreview();
        }
      }
    } catch (e) {
      console.error('[refreshDevices error]', e);
    }
  }

  // ── 17. Eventos de scrcpy del Backend ──────────────────────────────
  function setupTauriEvents() {
    window.api.onScrcpyStopped((data) => {
      const serial = data.serial;
      if (state.reconnecting) delete state.reconnecting[serial];
      if (state.sessions[serial]) {
        delete state.sessions[serial];
        renderDeviceCards();
        renderSessionsUI();
        if (data.error) {
          console.warn('[scrcpy stopped]', data.error);
          showToast(summarizeScrcpyError(data.error), 'warn');
        } else if (data.recordedPath) {
          const folder = data.recordedPath.replace(/[\\/][^\\/]+$/, '');
          showToast('Grabación MP4 guardada', 'success', {
            actionLabel: 'Abrir carpeta',
            onAction: () => folder && window.api.openPath(folder),
          });
        } else {
          showToast(`Sesión de ${serial} cerrada`, 'info');
        }
      }
    });

    window.api.onScrcpyTexture((data) => {
      const session = state.sessions[data.serial];
      if (session) {
        session.resolution = data.resolution || `${data.width}×${data.height}`;
        renderDeviceCards();
        renderSessionsUI();
      }
    });

    setupHealthEvents();

    if (window.api.onVcamStats) {
      window.api.onVcamStats((stats) => {
        state.vcam.fps = stats.fps;
        state.vcam.decodedFps = stats.decodedFps;
        state.vcam.dropped = stats.dropped;
        if (typeof stats.consumerActive === 'boolean' && stats.consumerActive !== state.vcam.consumerActive) {
          state.vcam.consumerActive = stats.consumerActive;
          renderDeviceCards();
        }
        // Actualizar los fps en sitio sin reconstruir las tarjetas.
        const text = `${stats.fps ? stats.fps : '—'} fps`;
        const title = `Decodificados: ${stats.decodedFps ?? '—'} fps · Descartados (2 s): ${stats.dropped ?? '—'}`;
        $$('.vcam-fps').forEach((el) => {
          el.textContent = text;
          el.title = title;
        });
      });
    }

    if (window.api.onVcamState) {
      window.api.onVcamState((st) => {
        if (!st || !state.vcam.running) return;
        if (typeof st.showWindow === 'boolean') state.vcam.showWindow = st.showWindow;
        if (typeof st.paused === 'boolean') state.vcam.paused = st.paused;
        if (typeof st.screenOff === 'boolean') {
          state.vcam.screenOff = st.screenOff;
          state.settings.screenOff = st.screenOff;
          if (chkScreenOff) chkScreenOff.checked = st.screenOff;
          saveSettings();
        }
        if (typeof st.alwaysOnTop === 'boolean') state.vcam.alwaysOnTop = st.alwaysOnTop;
        if (typeof st.consumerActive === 'boolean') state.vcam.consumerActive = st.consumerActive;
        if (typeof st.mirror === 'boolean') {
          state.settings.cameraMirror = st.mirror;
          if (chkCameraMirror) chkCameraMirror.checked = st.mirror;
          if (state.vcam.profile) state.vcam.profile.mirror = st.mirror;
          saveSettings();
        }
        renderDeviceCards();
        renderSessionsUI();
        if (st.reason === 'hidden_consumer_active') {
          showToast('Vista previa ocultada · Tu webcam sigue activa en segundo plano', 'info');
        }
      });
    }

    if (window.api.onVcamAction) {
      window.api.onVcamAction((ev) => {
        if (!ev || !ev.action) return;
        if (ev.action === 'mirror' && typeof ev.value === 'boolean') {
          state.settings.cameraMirror = ev.value;
          if (chkCameraMirror) chkCameraMirror.checked = ev.value;
          if (state.vcam.profile) state.vcam.profile.mirror = ev.value;
          saveSettings();
          renderDeviceCards();
        } else if (ev.action === 'switch_facing') {
          handleLiveVcamControl('facing');
        } else if (ev.action === 'toggle_orientation') {
          handleLiveVcamControl('orient');
        } else if (ev.action === 'toggle_torch') {
          handleLiveVcamControl('torch');
        }
      });
    }

    if (window.api.onHiddenToTray) {
      let trayNoticeShown = false;
      window.api.onHiddenToTray(() => {
        if (!trayNoticeShown) {
          trayNoticeShown = true;
          // Se verá brevemente si el usuario vuelve a abrir la ventana o como constancia.
          console.info('[tray] Ventana oculta en la bandeja porque hay una sesión activa.');
        }
      });
    }

    if (window.api.onWifiQrStatus) {
      window.api.onWifiQrStatus((ev) => {
        if (!ev) return;
        const st = ev.state;
        if (st === 'pairing' || st === 'connecting') {
          setQrStatus('warn', ev.message || 'Conectando…');
        } else if (st === 'waiting_hint') {
          setQrStatus('warn', ev.message || 'Esperando escaneo…');
        } else if (st === 'connected') {
          setQrStatus('ok', ev.message || '¡Conectado por Wi-Fi!');
          showToast('Teléfono conectado por Wi-Fi mediante código QR', 'success');
          closeWifiModal();
          refreshDevices();
        } else if (st === 'paired') {
          setQrStatus('ok', ev.message || 'Teléfono vinculado');
          showToast(ev.message || 'Teléfono vinculado', 'info');
          refreshDevices();
        } else if (st === 'expired') {
          setQrStatus('warn', ev.message || 'El QR caducó');
        } else if (st === 'error') {
          setQrStatus('error', ev.message || 'Error vinculando con QR');
          showToast(ev.message || 'Error vinculando con QR', 'error');
        }
      });
    }

    if (window.api.onVcamStopped) {
      window.api.onVcamStopped((info) => {
        const wasRunning = state.vcam.running;
        const wasWindow = state.vcam.showWindow;
        if (state.reconnecting && info && info.serial) delete state.reconnecting[info.serial];
        clearVcamState();
        renderDeviceCards();
        renderSessionsUI();
        const label = wasWindow ? 'Cámara' : 'Cámara virtual';
        if (info && info.error) {
          console.error('[vcam]', info.error);
          showToast(`${label} detenida: ` + info.error, 'error');
        } else if (wasRunning) {
          showToast(`${label} detenida`, 'info');
        }
      });
    }
  }

  // ── 18. Inicialización General ─────────────────────────────────────
  async function init() {
    setupNavigation();
    setupTitlebar();
    setupWifi();
    setupSettings();
    setupModal();
    setupTauriEvents();

    if (btnRefreshEmpty) btnRefreshEmpty.addEventListener('click', refreshDevices);
    if (btnStopAll) btnStopAll.addEventListener('click', stopAllSessions);

    renderRecents();
    await updateVcamStatus();
    await refreshDevices();
    syncWifiQrLifecycle();
    // El backend arranca con la protección activada: sincronizar la elección.
    applyLive({ silent: true });

    // Comprobación discreta de actualizaciones 4 s después de arrancar (silenciosa si no hay red).
    setTimeout(() => {
      if (!window.api.checkUpdates) return;
      window.api.checkUpdates().then((res) => {
        if (res && res.ok && res.updateAvailable && res.latest) {
          showToast(`Nueva versión v${res.latest} disponible`, 'info', {
            actionLabel: 'Descargar',
            onAction: () => res.htmlUrl && window.api.openExternal(res.htmlUrl),
            duration: 9000,
          });
        }
      }).catch(() => {});
    }, 4000);


    // Timer de actualización de dispositivos cada 4s
    state.pollTimer = setInterval(refreshDevices, 4000);

    // Timer de reloj para duraciones en vivo cada 1s (ventanas y cámara virtual)
    state.clockTimer = setInterval(() => {
      if (Object.keys(state.sessions).length > 0 || state.vcam.running) {
        $$('.session-timer').forEach((el) => {
          if (el.dataset.timerKind === 'vcam') {
            if (state.vcam.running && state.vcam.startedAt) {
              el.textContent = formatDuration(state.vcam.startedAt);
            }
            return;
          }
          const card = el.closest('.device');
          const serial = card?.dataset?.serial;
          if (serial && state.sessions[serial]) {
            el.textContent = formatDuration(state.sessions[serial].startedAt);
          }
        });
      }
    }, 1000);
  }

  // Arrancar al cargar el DOM
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }
})();
