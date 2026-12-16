import { describe, expect, it } from 'vitest';
import {
  batterySegments,
  buildLaunchOptions,
  defaultSettings,
  describeProfile,
  formatDuration,
  formatSizeForOrientation,
  fpsInfoForCamSize,
  GENERIC_CAM,
  migrateSettings,
  parseHostPort,
  pickNearestNumber,
  profileRes,
  summarizeScrcpyError,
  tierName,
} from './format';

describe('migrateSettings (v2.1 → v2.2 → v2.5.1 → v2.6)', () => {
  it('migrates legacy v2.1 settings safely', () => {
    const { settings, migrated } = migrateSettings({
      maxSize: 1080,
      maxFps: 60,
      preset: 'normal',
      orientation: '90',
      screenOff: true,
      screenRes: 720,
      screenFps: 120,
    });
    expect(migrated).toBe(true);
    expect(settings.quality).toBe('custom');
    expect(settings.preset).toBe('balanced');
    expect(settings.audioEnabled).toBe(true);
    expect(settings.noAudio).toBe(false);
    expect(settings.orientation).toBe('0');
    expect(settings.screenOff).toBe(false);
    expect(settings.screenRes).toBe(0);
    expect(settings.screenFps).toBe(0);
    expect(settings.autoReconnectWifi).toBe(true);
    expect(settings.settingsVersion).toBe(3);
  });

  it('consolidates legacy 5 presets into 3 (max / balanced / light)', () => {
    expect(migrateSettings({ preset: 'stream', quality: 'custom', settingsVersion: 3 }).settings.preset).toBe('balanced');
    expect(migrateSettings({ preset: 'calls', quality: 'custom', settingsVersion: 3 }).settings.preset).toBe('light');
    expect(migrateSettings({ preset: 'games', quality: 'custom', settingsVersion: 3 }).settings.preset).toBe('light');
  });

  it('keeps fresh v2.6 defaults clean without unnecessary migration', () => {
    const { settings, migrated } = migrateSettings(defaultSettings());
    expect(migrated).toBe(false);
    expect(settings.screenRes).toBe(0);
    expect(settings.screenFps).toBe(0);
    expect(settings.autoReconnectWifi).toBe(true);
  });
});

describe('formatting & orientation helpers', () => {
  it('formats vertical vs horizontal resolutions properly', () => {
    expect(formatSizeForOrientation(1920, 1080, '0')).toBe('1920×1080');
    expect(formatSizeForOrientation(1920, 1080, 'vertical')).toBe('1080×1920');
  });

  it('computes profileRes honoring 90/270 rotation', () => {
    const base = {
      facing: 'front',
      width: 1920,
      height: 1080,
      fps: 30,
      highSpeed: false,
      codec: 'h264',
      encoder: 'c2.hw',
      bitrateMbps: 12,
      zoom: 1,
      torch: false,
      orientation: 0,
      vertical: false,
      mirror: false,
      notes: [],
      verified: true,
      throttle: 0,
    };
    expect(profileRes(base)).toBe('1920x1080');
    expect(profileRes({ ...base, orientation: 270, vertical: true })).toBe('1080x1920');
    expect(describeProfile(base, 'es')).toContain('1920×1080 · 30 fps · H.264 por hardware');
    expect(describeProfile(base, 'en')).toContain('1920×1080 · 30 fps · H.264 (HW)');
  });

  it('formats durations, tiers, and battery segments', () => {
    expect(formatDuration(1000, 66_000)).toBe('01:05');
    expect(formatDuration(0, 3_661_000)).toBe('00:00');
    expect(formatDuration(1000, 3_662_000)).toBe('1:01:01');
    expect(tierName(2160)).toBe('4K');
    expect(tierName(1440)).toBe('1440p');
    expect(tierName(1080)).toBe('1080p');
    expect(tierName(720)).toBe('720p');
    expect(batterySegments('100')).toBe(5);
    expect(batterySegments('42')).toBe(2);
    expect(batterySegments('0')).toBe(0);
  });

  it('parses host:port and summarizes scrcpy errors in ES and EN', () => {
    expect(parseHostPort('192.168.1.42:37123')).toEqual({ host: '192.168.1.42', port: '37123' });
    expect(parseHostPort('192.168.1.42', '5555')).toEqual({ host: '192.168.1.42', port: '5555' });
    expect(parseHostPort('192.168.1.42:abc')).toBeNull();

    expect(summarizeScrcpyError('ERROR: CAMERA_IN_USE', 'es')).toContain('Otra app');
    expect(summarizeScrcpyError('ERROR: CAMERA_IN_USE', 'en')).toContain('Another app');
    expect(summarizeScrcpyError('device disconnected', 'en')).toContain('Lost connection');
  });

  it('resolves per-resolution FPS caps and launch options', () => {
    const info4k = fpsInfoForCamSize(GENERIC_CAM, 2160);
    expect(info4k.fps).toEqual([15, 24, 30]);
    expect(info4k.best60Height).toBe(1080);
    expect(pickNearestNumber([15, 24, 30], 60)).toBe(30);

    const opts = buildLaunchOptions(defaultSettings(), 'mirror');
    expect(opts.screenRes).toBe(0);
    expect(opts.screenFps).toBe(0);
  });
});
