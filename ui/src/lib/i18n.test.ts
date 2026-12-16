import { describe, expect, it } from 'vitest';
import { EN, ES, resolveLang, t, type I18nKey } from './i18n';

describe('i18n ES/EN parity', () => {
  it('has identical keys in ES and EN with non-empty strings', () => {
    const esKeys = Object.keys(ES).sort();
    const enKeys = Object.keys(EN).sort();
    expect(enKeys).toEqual(esKeys);

    for (const k of esKeys as I18nKey[]) {
      expect(ES[k].trim().length, `ES.${k} should not be empty`).toBeGreaterThan(0);
      expect(EN[k].trim().length, `EN.${k} should not be empty`).toBeGreaterThan(0);
    }
  });

  it('preserves identical {placeholders} across ES and EN', () => {
    const placeholders = (s: string) => [...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1]).sort();
    for (const k of Object.keys(ES) as I18nKey[]) {
      expect(placeholders(EN[k]), `Placeholder mismatch on key ${k}`).toEqual(placeholders(ES[k]));
    }
  });

  it('interpolates variables and resolves auto language cleanly', () => {
    expect(resolveLang('es', 'en-US')).toBe('es');
    expect(resolveLang('en', 'es-ES')).toBe('en');
    expect(resolveLang('auto', 'en-GB')).toBe('en');
    expect(resolveLang('auto', 'es-MX')).toBe('es');
    expect(t('en', 'batteryLabel', { level: 85 })).toBe('Battery 85%');
    expect(t('es', 'batteryLabel', { level: 85 })).toBe('Batería 85%');
  });
});
