// Resolve `"auto"` sentinels in a profile config — port of
// `resolve_auto_fields` in `src-tauri/src/launch.rs`. Reads the live geo
// (through the bound proxy when present, direct otherwise), falls back to
// the host TZ/locale on failure, then mutates `cfg` in place to write
// concrete timezone / navigator.language / accept_language / languages /
// icu_locale / geolocation values.
import { readlinkSync } from 'node:fs';

import { geoCheckVia, type GeoInfo, type GeoProvider } from './geo.js';
import { acceptLanguageHeader, chromeLanguages } from './languages.js';
import type { ParsedProxy } from './proxy.js';

/** ISO-3166 alpha-2 → the language a Chrome there shows.  Ported 1:1 from
 *  launcher's Rust `country_to_locale` (src-tauri/src/space/local/proxy.rs).
 *  Hispanic America is es-419: Chrome has no es-MX/es-PE pack (#214). */
export function countryToLocale(cc: string): string {
  return CC_TO_LOCALE[(cc ?? '').toUpperCase()] ?? 'en-US';
}

const ES_419 = [
  'MX',
  'AR',
  'CO',
  'CL',
  'PE',
  'VE',
  'EC',
  'BO',
  'PY',
  'UY',
  'CR',
  'PA',
  'DO',
  'GT',
  'HN',
  'SV',
  'NI',
  'PR',
  'CU',
];
// Chrome has one Arabic pack, "ar", and no regional Arabic in its language list.
const AR = ['SA', 'AE', 'EG', 'IQ', 'JO', 'KW', 'QA', 'BH', 'OM', 'YE', 'LY', 'SY', 'SD', 'PS'];

const CC_TO_LOCALE: Record<string, string> = {
  US: 'en-US',
  GB: 'en-GB',
  UK: 'en-GB',
  CA: 'en-CA',
  AU: 'en-AU',
  NZ: 'en-NZ',
  IE: 'en-IE',
  ZA: 'en-ZA',
  IN: 'en-IN',
  DE: 'de-DE',
  LI: 'de-DE',
  AT: 'de-AT',
  CH: 'de-CH',
  FR: 'fr-FR',
  MC: 'fr-FR',
  BE: 'fr-BE',
  ES: 'es-ES',
  ...Object.fromEntries(ES_419.map(cc => [cc, 'es-419'])),
  IT: 'it-IT',
  SM: 'it-IT',
  NL: 'nl-NL',
  PL: 'pl-PL',
  BR: 'pt-BR',
  PT: 'pt-PT',
  AO: 'pt-PT',
  MZ: 'pt-PT',
  RO: 'ro-RO',
  MD: 'ro-RO',
  RU: 'ru-RU',
  BY: 'be-BY',
  UA: 'uk-UA',
  TR: 'tr-TR',
  GR: 'el-GR',
  CY: 'el-GR',
  CZ: 'cs-CZ',
  SK: 'sk-SK',
  HU: 'hu-HU',
  SE: 'sv-SE',
  FI: 'fi-FI',
  NO: 'nb-NO',
  DK: 'da-DK',
  EE: 'et-EE',
  LV: 'lv-LV',
  LT: 'lt',
  BG: 'bg-BG',
  HR: 'hr-HR',
  SI: 'sl-SI',
  RS: 'sr-RS',
  IL: 'he-IL',
  ...Object.fromEntries(AR.map(cc => [cc, 'ar'])),
  IR: 'fa',
  ID: 'id-ID',
  MY: 'ms-MY',
  PH: 'fil-PH',
  VN: 'vi-VN',
  TH: 'th-TH',
  CN: 'zh-CN',
  HK: 'zh-HK',
  TW: 'zh-TW',
  JP: 'ja-JP',
  KR: 'ko-KR',
};

/** Country → IANA timezone fallback for providers that omit timezone.
 *  Ported 1:1 from launcher's Rust `country_to_timezone`. */
export function countryToTimezone(cc: string): string {
  return CC_TO_TZ[(cc ?? '').toUpperCase()] ?? 'UTC';
}

const CC_TO_TZ: Record<string, string> = {
  US: 'America/New_York',
  CA: 'America/Toronto',
  GB: 'Europe/London',
  UK: 'Europe/London',
  DE: 'Europe/Berlin',
  FR: 'Europe/Paris',
  ES: 'Europe/Madrid',
  IT: 'Europe/Rome',
  NL: 'Europe/Amsterdam',
  PL: 'Europe/Warsaw',
  PT: 'Europe/Lisbon',
  RO: 'Europe/Bucharest',
  RU: 'Europe/Moscow',
  UA: 'Europe/Kyiv',
  TR: 'Europe/Istanbul',
  GR: 'Europe/Athens',
  CZ: 'Europe/Prague',
  HU: 'Europe/Budapest',
  SE: 'Europe/Stockholm',
  FI: 'Europe/Helsinki',
  NO: 'Europe/Oslo',
  DK: 'Europe/Copenhagen',
  CH: 'Europe/Zurich',
  AT: 'Europe/Vienna',
  BR: 'America/Sao_Paulo',
  AR: 'America/Argentina/Buenos_Aires',
  MX: 'America/Mexico_City',
  AU: 'Australia/Sydney',
  NZ: 'Pacific/Auckland',
  IN: 'Asia/Kolkata',
  ID: 'Asia/Jakarta',
  MY: 'Asia/Kuala_Lumpur',
  SG: 'Asia/Singapore',
  TH: 'Asia/Bangkok',
  VN: 'Asia/Ho_Chi_Minh',
  CN: 'Asia/Shanghai',
  HK: 'Asia/Hong_Kong',
  TW: 'Asia/Taipei',
  JP: 'Asia/Tokyo',
  KR: 'Asia/Seoul',
  IL: 'Asia/Jerusalem',
  SA: 'Asia/Riyadh',
  AE: 'Asia/Dubai',
  // Every country CC_TO_LOCALE names has a zone here, so none starts on UTC.
  IE: 'Europe/Dublin',
  ZA: 'Africa/Johannesburg',
  LI: 'Europe/Vaduz',
  MC: 'Europe/Monaco',
  BE: 'Europe/Brussels',
  SM: 'Europe/San_Marino',
  SK: 'Europe/Bratislava',
  MD: 'Europe/Chisinau',
  BY: 'Europe/Minsk',
  CY: 'Asia/Nicosia',
  EE: 'Europe/Tallinn',
  LV: 'Europe/Riga',
  LT: 'Europe/Vilnius',
  BG: 'Europe/Sofia',
  HR: 'Europe/Zagreb',
  SI: 'Europe/Ljubljana',
  RS: 'Europe/Belgrade',
  CO: 'America/Bogota',
  CL: 'America/Santiago',
  PE: 'America/Lima',
  VE: 'America/Caracas',
  EC: 'America/Guayaquil',
  BO: 'America/La_Paz',
  PY: 'America/Asuncion',
  UY: 'America/Montevideo',
  CR: 'America/Costa_Rica',
  PA: 'America/Panama',
  DO: 'America/Santo_Domingo',
  GT: 'America/Guatemala',
  HN: 'America/Tegucigalpa',
  SV: 'America/El_Salvador',
  NI: 'America/Managua',
  PR: 'America/Puerto_Rico',
  CU: 'America/Havana',
  AO: 'Africa/Luanda',
  MZ: 'Africa/Maputo',
  EG: 'Africa/Cairo',
  IQ: 'Asia/Baghdad',
  JO: 'Asia/Amman',
  KW: 'Asia/Kuwait',
  QA: 'Asia/Qatar',
  BH: 'Asia/Bahrain',
  OM: 'Asia/Muscat',
  YE: 'Asia/Aden',
  LY: 'Africa/Tripoli',
  SY: 'Asia/Damascus',
  SD: 'Africa/Khartoum',
  PS: 'Asia/Hebron',
  IR: 'Asia/Tehran',
  PH: 'Asia/Manila',
};

export function hasAutoFields(cfg: Record<string, unknown>): boolean {
  if (cfg['timezone'] === 'auto') return true;
  const nav = cfg['navigator'] as Record<string, unknown> | undefined;
  if (nav && nav['language'] === 'auto') return true;
  const geo = cfg['geolocation'] as Record<string, unknown> | undefined;
  if (geo && typeof geo === 'object' && geo['mode'] === 'auto') return true;
  return false;
}

function hostTimezone(): string | null {
  const tz = (process.env.TZ ?? '').trim();
  if (tz && tz.includes('/')) return tz;
  try {
    const target = readlinkSync('/etc/localtime');
    for (const prefix of ['/usr/share/zoneinfo/', '/var/db/timezone/zoneinfo/']) {
      const i = target.indexOf(prefix);
      if (i >= 0) return target.slice(i + prefix.length);
    }
  } catch {
    /* not a symlink / not unix */
  }
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || null;
  } catch {
    return null;
  }
}

function hostLocale(): string {
  for (const v of [process.env.LANG, process.env.LC_ALL, process.env.LC_MESSAGES]) {
    if (!v) continue;
    const stripped = v.split('.', 1)[0].replace(/_/g, '-');
    if (stripped.includes('-')) return stripped;
  }
  return 'en-US';
}

/**
 * Apply the launcher's "auto" resolution. Returns the GeoInfo that fed the
 * resolution, or null when both proxy + direct probes failed and the host
 * fallback was used.
 */
export async function resolveAutoFields(
  cfg: Record<string, unknown>,
  proxy: ParsedProxy | null,
  opts?: { geoCheckProvider?: GeoProvider },
): Promise<GeoInfo | null> {
  const wantTz = cfg['timezone'] === 'auto';
  const nav = cfg['navigator'] as Record<string, unknown> | undefined;
  const wantLang = !!(nav && nav['language'] === 'auto');
  const geoCfg = cfg['geolocation'] as Record<string, unknown> | undefined;
  const wantGeo = !!(geoCfg && typeof geoCfg === 'object' && geoCfg['mode'] === 'auto');
  if (!wantTz && !wantLang && !wantGeo) return null;

  let geo: GeoInfo | null = null;
  if (proxy) {
    try {
      geo = await geoCheckVia(proxy, opts?.geoCheckProvider);
    } catch {
      geo = null;
    }
  }

  let resolvedTz: string;
  let resolvedLocale: string;
  let lat: number | null;
  let lng: number | null;
  if (geo) {
    // Timezone: always from API. If the provider didn't return one,
    // fall back to the country-code table — NOT the host TZ (would
    // leak the launcher's real zone).
    resolvedTz = geo.timezone || countryToTimezone(geo.countryCode);
    resolvedLocale = countryToLocale(geo.countryCode);
    lat = geo.latitude !== 0 ? geo.latitude : null;
    lng = geo.longitude !== 0 ? geo.longitude : null;
  } else {
    resolvedTz = hostTimezone() ?? 'UTC';
    resolvedLocale = hostLocale();
    lat = null;
    lng = null;
  }

  if (wantTz) cfg['timezone'] = resolvedTz;

  if (wantLang) {
    // Chrome's own list for that language, not a fixed English tail (#214).
    const languages = chromeLanguages(resolvedLocale);
    const accept = acceptLanguageHeader(languages);
    const navObj = (cfg['navigator'] ??= {}) as Record<string, unknown>;
    navObj['language'] = resolvedLocale;
    navObj['accept_language'] = accept;
    navObj['languages'] = languages;
    // Always overwrite — matches launch.rs (even hardcoded values are replaced).
    cfg['icu_locale'] = resolvedLocale;
  }

  if (wantGeo) {
    if (lat !== null && lng !== null) {
      cfg['geolocation'] = {
        mode: 'manual',
        latitude: lat,
        longitude: lng,
        accuracy: 50.0,
      };
    } else {
      delete cfg['geolocation'];
    }
  }

  return geo;
}
