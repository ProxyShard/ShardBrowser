"""A profile's language list the way Chrome builds it (#214): a port of the launcher's
src-tauri/src/chrome_languages.rs. Keep the tables in sync."""
from __future__ import annotations

import re
from typing import List, Tuple

# Chrome's default intl.accept_languages per UI pack (IDS_ACCEPT_LANGUAGES, Chromium 158).
_PACK_DEFAULTS = {
    "am": "am,en-GB,en", "ar": "ar,en-US,en", "bg": "bg-BG,bg", "bn": "bn-IN,bn,en-US,en", "ca": "ca-ES,ca",
    "cs": "cs-CZ,cs", "da": "da-DK,da,en-US,en", "de": "de-DE,de,en-US,en", "el": "el-GR,el",
    "en-GB": "en-GB,en-US,en", "en-US": "en-US,en", "es": "es-ES,es", "es-419": "es-419,es",
    "et": "et-EE,et,en-US,en", "fa": "fa,en-US,en", "fi": "fi-FI,fi,en-US,en", "fil": "fil,fil-PH,tl,en-US,en",
    "fr": "fr-FR,fr,en-US,en", "gu": "gu-IN,gu,hi-IN,hi,en-US,en", "he": "he-IL,he,en-US,en",
    "hi": "hi-IN,hi,en-US,en", "hr": "hr-HR,hr,en-US,en", "hu": "hu-HU,hu,en-US,en", "id": "id-ID,id,en-US,en",
    "it": "it-IT,it,en-US,en", "ja": "ja,en-US,en", "kn": "kn-IN,kn,en-US,en", "ko": "ko-KR,ko,en-US,en",
    "lt": "lt,en-US,en,ru,pl", "lv": "lv-LV,lv,en-US,en", "ml": "ml-IN,ml,en-US,en",
    "mr": "mr-IN,mr,hi-IN,hi,en-US,en", "nb": "nb-NO,nb,no,nn,en-US,en", "nl": "nl-NL,nl,en-US,en",
    "pl": "pl-PL,pl,en-US,en", "pt-BR": "pt-BR,pt,en-US,en", "pt-PT": "pt-PT,pt,en-US,en",
    "ro": "ro-RO,ro,en-US,en", "ru": "ru-RU,ru,en-US,en", "sk": "sk-SK,sk,cs,en-US,en",
    "sl": "sl-SI,sl,en-GB,en", "sr": "sr-RS,sr,en-US,en", "sv": "sv-SE,sv,en-US,en", "sw": "sw,en-GB,en",
    "ta": "ta-IN,ta,en-US,en", "te": "te-IN,te,hi-IN,hi,en-US,en", "th": "th-TH,th", "tr": "tr-TR,tr,en-US,en",
    "uk": "uk-UA,uk,en-US,en", "vi": "vi-VN,vi,fr-FR,fr,en-US,en", "zh-CN": "zh-CN,zh",
    "zh-TW": "zh-TW,zh,en-US,en",
}

# Desktop packs named by the bare language.
_LANGUAGE_PACKS = {
    "af", "am", "ar", "bg", "bn", "ca", "cs", "da", "de", "el", "et", "fa", "fi", "fil", "fr", "gu",
    "he", "hi", "hr", "hu", "id", "it", "ja", "kn", "ko", "lt", "lv", "ml", "mr", "ms", "nb", "nl",
    "pl", "ro", "ru", "sk", "sl", "sr", "sv", "sw", "ta", "te", "th", "tr", "uk", "ur", "vi",
}

_ES_419_REGIONS = {
    "419", "AR", "BO", "BR", "BZ", "CL", "CO", "CR", "CU", "DO", "EC", "GT", "HN", "MX", "NI", "PA",
    "PE", "PR", "PY", "SV", "US", "UY", "VE",
}

_EN_US_REGIONS = {"", "US", "PH", "LR", "AS", "GU", "MH", "MP", "PR", "UM", "VI"}


def _parts(tag: str) -> Tuple[str, str, str]:
    first, *rest = re.split(r"[-_]", tag.strip())
    script = region = ""
    for p in rest:
        if len(p) == 4 and not script and p.isalpha():
            script = p
        elif (len(p) == 2 and p.isalpha()) or (len(p) == 3 and p.isdigit()):
            region = p.upper()
            break
    return first.lower(), script, region


def chrome_pack(tag: str) -> str:
    """The UI pack desktop Chrome picks for an OS language: es-PE gives es-419."""
    lang, script, region = _parts(tag)
    if lang == "en":
        return "en-US" if region in _EN_US_REGIONS else "en-GB"
    if lang == "es":
        return "es-419" if region in _ES_419_REGIONS else "es"
    if lang == "pt":
        return "pt-BR" if region in ("", "BR") else "pt-PT"
    if lang == "zh":
        return "zh-TW" if script.lower() == "hant" or region in ("TW", "HK", "MO") else "zh-CN"
    aliases = {"iw": "he", "in": "id", "tl": "fil", "no": "nb", "nn": "nb"}
    if lang in aliases:
        return aliases[lang]
    return lang if lang in _LANGUAGE_PACKS else "en-US"


def chrome_languages(tag: str) -> List[str]:
    """navigator.languages for `tag`: the tag in front of its pack's default list (Chrome's
    PrependToAcceptLanguagesIfNecessary). A tag that leads its pack gives that list unchanged."""
    tag = tag.strip()
    defaults = _PACK_DEFAULTS.get(chrome_pack(tag), "en-US,en").split(",")
    seen, unique = set(), []
    for t in [tag, *defaults]:
        lang, _, region = _parts(t)
        if not lang or f"{lang}-{region}" in seen:
            continue
        seen.add(f"{lang}-{region}")
        unique.append((lang, region))
    # A bare language goes right after the last tag of that language.
    langs, out = set(), []
    for lang, region in reversed(unique):
        if lang not in langs:
            langs.add(lang)
            out.append(lang)
        if region:
            out.append(f"{lang}-{region}")
    return out[::-1]


def accept_language_header(languages: List[str]) -> str:
    """The Accept-Language header Chrome sends for a list (ExpandLanguageList, then q-values)."""
    def base(code: str) -> str:
        return code.split("-")[0].strip()

    expanded: List[str] = []

    def add(code: str) -> None:
        if code and code not in expanded:
            expanded.append(code)

    for i, code in enumerate(languages):
        add(code)
        b = base(code)
        if b in ("x", "i"):
            continue
        if i + 1 >= len(languages) or base(languages[i + 1]) != b:
            add(b)
    out, q = [], 10
    for code in expanded:
        out.append(code if q == 10 else f"{code};q=0.{q}")
        if q > 1:
            q -= 1
    return ",".join(out)
