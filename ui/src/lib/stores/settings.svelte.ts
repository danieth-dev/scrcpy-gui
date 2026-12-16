import {
  defaultSettings,
  migrateSettings,
  RECENTS_STORAGE_KEY,
  SETTINGS_STORAGE_KEY,
} from '../format';
import { resolveLang, t, type I18nKey } from '../i18n';
import type { ActiveLang, DeviceInfo, RecentDevice, UserSettings } from '../types';

function loadInitialSettings(): UserSettings {
  try {
    const raw = localStorage.getItem(SETTINGS_STORAGE_KEY);
    if (!raw) return defaultSettings();
    const { settings, migrated } = migrateSettings(JSON.parse(raw));
    if (migrated) {
      try {
        localStorage.setItem(SETTINGS_STORAGE_KEY, JSON.stringify(settings));
      } catch {
        // ignore storage quota errors
      }
    }
    return settings;
  } catch {
    return defaultSettings();
  }
}

function loadInitialRecents(): RecentDevice[] {
  try {
    const raw = localStorage.getItem(RECENTS_STORAGE_KEY);
    return raw ? (JSON.parse(raw) as RecentDevice[]) : [];
  } catch {
    return [];
  }
}

class SettingsStore {
  data = $state<UserSettings>(loadInitialSettings());
  recents = $state<RecentDevice[]>(loadInitialRecents());

  lang: ActiveLang = $derived(resolveLang(this.data.lang));

  tr(key: I18nKey, vars?: Record<string, string | number>): string {
    return t(this.lang, key, vars);
  }

  save(): void {
    try {
      localStorage.setItem(SETTINGS_STORAGE_KEY, JSON.stringify(this.data));
    } catch {
      // ignore
    }
    if (typeof document !== 'undefined') {
      document.documentElement.lang = this.lang;
    }
  }

  reset(): void {
    this.data = defaultSettings();
    this.save();
  }

  rememberDevice(dev: DeviceInfo): void {
    if (!dev || !dev.serial || !dev.isWifi) return;
    if (dev.serial.includes('_adb-tls-connect') || !dev.serial.includes(':')) return;
    const ip = dev.ip || dev.serial.split(':')[0];
    const modelKey = (dev.model || '').trim().toLowerCase();
    const filtered = this.recents.filter((r) => {
      if (r.serial === dev.serial) return false;
      const rIp = r.ip || (r.serial && r.serial.includes(':') ? r.serial.split(':')[0] : '');
      if (ip && rIp === ip) return false;
      if (modelKey && (r.model || '').trim().toLowerCase() === modelKey) return false;
      return true;
    });
    this.recents = [
      {
        serial: dev.serial,
        model: dev.model || dev.serial,
        brand: dev.brand || 'Android',
        isWifi: true,
        ip,
        lastSeen: Date.now(),
      },
      ...filtered,
    ].slice(0, 8);
    try {
      localStorage.setItem(RECENTS_STORAGE_KEY, JSON.stringify(this.recents));
    } catch {
      // ignore
    }
  }
}

export const settingsStore = new SettingsStore();
