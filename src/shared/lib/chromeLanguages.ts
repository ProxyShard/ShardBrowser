/// A profile's language list the way Chrome builds it (#214), as src-tauri/src/chrome_languages.rs does.
/// No imports, so `npm run test:unit` runs it as it is.

/** Chrome's default intl.accept_languages per UI pack (IDS_ACCEPT_LANGUAGES, Chromium 158). */
const PACK_DEFAULTS: Record<string, string> = {
  am: "am,en-GB,en", ar: "ar,en-US,en", bg: "bg-BG,bg", bn: "bn-IN,bn,en-US,en", ca: "ca-ES,ca",
  cs: "cs-CZ,cs", da: "da-DK,da,en-US,en", de: "de-DE,de,en-US,en", el: "el-GR,el",
  "en-GB": "en-GB,en-US,en", "en-US": "en-US,en", es: "es-ES,es", "es-419": "es-419,es",
  et: "et-EE,et,en-US,en", fa: "fa,en-US,en", fi: "fi-FI,fi,en-US,en", fil: "fil,fil-PH,tl,en-US,en",
  fr: "fr-FR,fr,en-US,en", gu: "gu-IN,gu,hi-IN,hi,en-US,en", he: "he-IL,he,en-US,en", hi: "hi-IN,hi,en-US,en",
  hr: "hr-HR,hr,en-US,en", hu: "hu-HU,hu,en-US,en", id: "id-ID,id,en-US,en", it: "it-IT,it,en-US,en",
  ja: "ja,en-US,en", kn: "kn-IN,kn,en-US,en", ko: "ko-KR,ko,en-US,en", lt: "lt,en-US,en,ru,pl",
  lv: "lv-LV,lv,en-US,en", ml: "ml-IN,ml,en-US,en", mr: "mr-IN,mr,hi-IN,hi,en-US,en",
  nb: "nb-NO,nb,no,nn,en-US,en", nl: "nl-NL,nl,en-US,en", pl: "pl-PL,pl,en-US,en",
  "pt-BR": "pt-BR,pt,en-US,en", "pt-PT": "pt-PT,pt,en-US,en", ro: "ro-RO,ro,en-US,en",
  ru: "ru-RU,ru,en-US,en", sk: "sk-SK,sk,cs,en-US,en", sl: "sl-SI,sl,en-GB,en", sr: "sr-RS,sr,en-US,en",
  sv: "sv-SE,sv,en-US,en", sw: "sw,en-GB,en", ta: "ta-IN,ta,en-US,en", te: "te-IN,te,hi-IN,hi,en-US,en",
  th: "th-TH,th", tr: "tr-TR,tr,en-US,en", uk: "uk-UA,uk,en-US,en", vi: "vi-VN,vi,fr-FR,fr,en-US,en",
  "zh-CN": "zh-CN,zh", "zh-TW": "zh-TW,zh,en-US,en",
};

/** Desktop packs named by the bare language. */
const LANGUAGE_PACKS = new Set([
  "af", "am", "ar", "bg", "bn", "ca", "cs", "da", "de", "el", "et", "fa", "fi", "fil", "fr", "gu",
  "he", "hi", "hr", "hu", "id", "it", "ja", "kn", "ko", "lt", "lv", "ml", "mr", "ms", "nb", "nl",
  "pl", "ro", "ru", "sk", "sl", "sr", "sv", "sw", "ta", "te", "th", "tr", "uk", "ur", "vi",
]);

const ES_419_REGIONS = new Set([
  "419", "AR", "BO", "BR", "BZ", "CL", "CO", "CR", "CU", "DO", "EC", "GT", "HN", "MX", "NI", "PA",
  "PE", "PR", "PY", "SV", "US", "UY", "VE",
]);

const EN_US_REGIONS = new Set(["", "US", "PH", "LR", "AS", "GU", "MH", "MP", "PR", "UM", "VI"]);

function parts(tag: string): { lang: string; script: string; region: string } {
  const [first = "", ...rest] = tag.trim().split(/[-_]/);
  let script = "";
  let region = "";
  for (const p of rest) {
    if (p.length === 4 && !script && /^[A-Za-z]+$/.test(p)) script = p;
    else if (/^[A-Za-z]{2}$/.test(p) || /^\d{3}$/.test(p)) { region = p.toUpperCase(); break; }
  }
  return { lang: first.toLowerCase(), script, region };
}

/** The UI pack desktop Chrome picks for an OS language: es-PE gives es-419. */
export function chromePack(tag: string): string {
  const { lang, script, region } = parts(tag);
  switch (lang) {
    case "en": return EN_US_REGIONS.has(region) ? "en-US" : "en-GB";
    case "es": return ES_419_REGIONS.has(region) ? "es-419" : "es";
    case "pt": return !region || region === "BR" ? "pt-BR" : "pt-PT";
    case "zh": return script.toLowerCase() === "hant" || ["TW", "HK", "MO"].includes(region) ? "zh-TW" : "zh-CN";
    case "iw": return "he";
    case "in": return "id";
    case "tl": return "fil";
    case "no": case "nn": return "nb";
    default: return LANGUAGE_PACKS.has(lang) ? lang : "en-US";
  }
}

/** navigator.languages for `tag`: the tag in front of its pack's default list (Chrome's
 *  PrependToAcceptLanguagesIfNecessary). A tag that leads its pack gives that list unchanged. */
export function chromeLanguages(tag: string): string[] {
  const t = tag.trim();
  const defaults = (PACK_DEFAULTS[chromePack(t)] ?? "en-US,en").split(",");
  const seen = new Set<string>();
  const unique: [string, string][] = [];
  for (const x of [t, ...defaults]) {
    const { lang, region } = parts(x);
    if (!lang || seen.has(`${lang}-${region}`)) continue;
    seen.add(`${lang}-${region}`);
    unique.push([lang, region]);
  }
  // A bare language goes right after the last tag of that language.
  const langs = new Set<string>();
  const out: string[] = [];
  for (const [lang, region] of unique.reverse()) {
    if (!langs.has(lang)) { langs.add(lang); out.push(lang); }
    if (region) out.push(`${lang}-${region}`);
  }
  return out.reverse();
}

/** The Accept-Language header Chrome sends for a list (ExpandLanguageList, then q-values). */
export function acceptLanguageHeader(languages: string[]): string {
  const base = (l: string) => l.split("-")[0].trim();
  const expanded: string[] = [];
  const add = (l: string) => { if (l && !expanded.includes(l)) expanded.push(l); };
  languages.forEach((l, i) => {
    add(l);
    const b = base(l);
    if (b === "x" || b === "i") return;
    if (i + 1 >= languages.length || base(languages[i + 1]) !== b) add(b);
  });
  let q = 10;
  return expanded.map((l) => {
    const s = q === 10 ? l : `${l};q=0.${q}`;
    if (q > 1) q -= 1;
    return s;
  }).join(",");
}
