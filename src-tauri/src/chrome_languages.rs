//! A profile's language list the way Chrome builds it (#214): navigator.languages and the
//! Accept-Language header for a language tag. Same rules in src/shared/lib/chromeLanguages.ts and the SDKs.

use std::collections::HashSet;

/// Chrome's default `intl.accept_languages` per UI pack (IDS_ACCEPT_LANGUAGES in
/// components/strings/components_locale_settings_*.xtb, Chromium 158). Packs without one get en-US's.
const PACK_DEFAULTS: &[(&str, &str)] = &[
    ("am", "am,en-GB,en"), ("ar", "ar,en-US,en"), ("bg", "bg-BG,bg"), ("bn", "bn-IN,bn,en-US,en"),
    ("ca", "ca-ES,ca"), ("cs", "cs-CZ,cs"), ("da", "da-DK,da,en-US,en"), ("de", "de-DE,de,en-US,en"),
    ("el", "el-GR,el"), ("en-GB", "en-GB,en-US,en"), ("en-US", "en-US,en"), ("es", "es-ES,es"),
    ("es-419", "es-419,es"), ("et", "et-EE,et,en-US,en"), ("fa", "fa,en-US,en"), ("fi", "fi-FI,fi,en-US,en"),
    ("fil", "fil,fil-PH,tl,en-US,en"), ("fr", "fr-FR,fr,en-US,en"), ("gu", "gu-IN,gu,hi-IN,hi,en-US,en"),
    ("he", "he-IL,he,en-US,en"), ("hi", "hi-IN,hi,en-US,en"), ("hr", "hr-HR,hr,en-US,en"),
    ("hu", "hu-HU,hu,en-US,en"), ("id", "id-ID,id,en-US,en"), ("it", "it-IT,it,en-US,en"),
    ("ja", "ja,en-US,en"), ("kn", "kn-IN,kn,en-US,en"), ("ko", "ko-KR,ko,en-US,en"),
    ("lt", "lt,en-US,en,ru,pl"), ("lv", "lv-LV,lv,en-US,en"), ("ml", "ml-IN,ml,en-US,en"),
    ("mr", "mr-IN,mr,hi-IN,hi,en-US,en"), ("nb", "nb-NO,nb,no,nn,en-US,en"), ("nl", "nl-NL,nl,en-US,en"),
    ("pl", "pl-PL,pl,en-US,en"), ("pt-BR", "pt-BR,pt,en-US,en"), ("pt-PT", "pt-PT,pt,en-US,en"),
    ("ro", "ro-RO,ro,en-US,en"), ("ru", "ru-RU,ru,en-US,en"), ("sk", "sk-SK,sk,cs,en-US,en"),
    ("sl", "sl-SI,sl,en-GB,en"), ("sr", "sr-RS,sr,en-US,en"), ("sv", "sv-SE,sv,en-US,en"),
    ("sw", "sw,en-GB,en"), ("ta", "ta-IN,ta,en-US,en"), ("te", "te-IN,te,hi-IN,hi,en-US,en"),
    ("th", "th-TH,th"), ("tr", "tr-TR,tr,en-US,en"), ("uk", "uk-UA,uk,en-US,en"),
    ("vi", "vi-VN,vi,fr-FR,fr,en-US,en"), ("zh-CN", "zh-CN,zh"), ("zh-TW", "zh-TW,zh,en-US,en"),
];

/// Desktop packs named by the bare language (build/config/locales.gni minus extended_locales).
const LANGUAGE_PACKS: &[&str] = &[
    "af", "am", "ar", "bg", "bn", "ca", "cs", "da", "de", "el", "et", "fa", "fi", "fil", "fr", "gu",
    "he", "hi", "hr", "hu", "id", "it", "ja", "kn", "ko", "lt", "lv", "ml", "mr", "ms", "nb", "nl",
    "pl", "ro", "ru", "sk", "sl", "sr", "sv", "sw", "ta", "te", "th", "tr", "uk", "ur", "vi",
];

/// Regions whose Spanish Chrome shows in es-419 (CLDR's es-419 children).
const ES_419_REGIONS: &[&str] = &[
    "419", "AR", "BO", "BR", "BZ", "CL", "CO", "CR", "CU", "DO", "EC", "GT", "HN", "MX", "NI", "PA",
    "PE", "PR", "PY", "SV", "US", "UY", "VE",
];

/// Regions whose English Chrome shows in en-US; every other English region gets en-GB.
const EN_US_REGIONS: &[&str] = &["", "US", "PH", "LR", "AS", "GU", "MH", "MP", "PR", "UM", "VI"];

/// Language, script and region of a tag: ("es", "", "PE") for "es-PE".
fn parts(tag: &str) -> (String, String, String) {
    let mut it = tag.trim().split(['-', '_']);
    let lang = it.next().unwrap_or("").to_ascii_lowercase();
    let (mut script, mut region) = (String::new(), String::new());
    for p in it {
        if p.len() == 4 && script.is_empty() && p.chars().all(|c| c.is_ascii_alphabetic()) {
            script = p.to_string();
        } else if (p.len() == 2 && p.chars().all(|c| c.is_ascii_alphabetic()))
            || (p.len() == 3 && p.chars().all(|c| c.is_ascii_digit()))
        {
            region = p.to_ascii_uppercase();
            break;
        }
    }
    (lang, script, region)
}

/// The UI pack desktop Chrome picks for an OS language (ui/base/l10n matcher): es-PE gives es-419.
pub fn chrome_pack(tag: &str) -> String {
    let (lang, script, region) = parts(tag);
    let r = region.as_str();
    let pack = match lang.as_str() {
        "en" => if EN_US_REGIONS.contains(&r) { "en-US" } else { "en-GB" },
        "es" => if ES_419_REGIONS.contains(&r) { "es-419" } else { "es" },
        "pt" => if r.is_empty() || r == "BR" { "pt-BR" } else { "pt-PT" },
        "zh" => if script.eq_ignore_ascii_case("Hant") || ["TW", "HK", "MO"].contains(&r) { "zh-TW" } else { "zh-CN" },
        "iw" => "he",
        "in" => "id",
        "tl" => "fil",
        "no" | "nn" => "nb",
        l if LANGUAGE_PACKS.contains(&l) => l,
        _ => "en-US",
    };
    pack.to_string()
}

fn pack_defaults(pack: &str) -> Vec<&'static str> {
    let list = PACK_DEFAULTS.iter().find(|(p, _)| *p == pack).map(|(_, l)| *l).unwrap_or("en-US,en");
    list.split(',').collect()
}

/// navigator.languages for `tag`: the tag in front of its pack's default list, as Chrome's
/// PrependToAcceptLanguagesIfNecessary does. A tag that leads its pack gives that list unchanged.
pub fn chrome_languages(tag: &str) -> Vec<String> {
    let tag = tag.trim();
    let mut seen_tags = HashSet::new();
    let mut unique: Vec<(String, String)> = Vec::new();
    for t in std::iter::once(tag).chain(pack_defaults(&chrome_pack(tag))) {
        let (lang, _, region) = parts(t);
        if lang.is_empty() || !seen_tags.insert(format!("{lang}-{region}")) {
            continue;
        }
        unique.push((lang, region));
    }
    // A bare language goes right after the last tag of that language.
    let mut seen_langs = HashSet::new();
    let mut out = Vec::new();
    for (lang, region) in unique.iter().rev() {
        if seen_langs.insert(lang.clone()) {
            out.push(lang.clone());
        }
        if !region.is_empty() {
            out.push(format!("{lang}-{region}"));
        }
    }
    out.reverse();
    out
}

/// The Accept-Language header Chrome sends for a language list (net::HttpUtil's
/// ExpandLanguageList, then GenerateAcceptLanguageHeader's q-values).
pub fn accept_language_header(languages: &[String]) -> String {
    let base = |l: &str| l.split('-').next().unwrap_or("").trim().to_string();
    let mut expanded: Vec<String> = Vec::new();
    let mut add = |l: String| {
        if !l.is_empty() && !expanded.contains(&l) {
            expanded.push(l);
        }
    };
    for (i, l) in languages.iter().enumerate() {
        add(l.clone());
        let b = base(l);
        if b == "x" || b == "i" {
            continue;
        }
        if languages.get(i + 1).is_none_or(|next| base(next) != b) {
            add(b);
        }
    }
    let mut q = 10;
    let mut out = String::new();
    for l in expanded {
        if q == 10 {
            out = l;
        } else {
            out.push_str(&format!(",{l};q=0.{q}"));
        }
        if q > 1 {
            q -= 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn langs(tag: &str) -> Vec<String> {
        chrome_languages(tag)
    }

    #[test]
    fn a_tag_that_leads_its_pack_gives_chromes_own_default() {
        assert_eq!(langs("en-US"), ["en-US", "en"]);
        assert_eq!(langs("es-419"), ["es-419", "es"]);
        assert_eq!(langs("es-ES"), ["es-ES", "es"]);
        assert_eq!(langs("en-GB"), ["en-GB", "en-US", "en"]);
        assert_eq!(langs("de-DE"), ["de-DE", "de", "en-US", "en"]);
        assert_eq!(langs("zh-CN"), ["zh-CN", "zh"]);
        assert_eq!(langs("vi-VN"), ["vi-VN", "vi", "fr-FR", "fr", "en-US", "en"]);
        assert_eq!(langs("nb-NO"), ["nb-NO", "nb", "no", "nn", "en-US", "en"]);
        assert_eq!(langs("lt"), ["lt", "en-US", "en", "ru", "pl"]);
    }

    #[test]
    fn a_regional_tag_goes_in_front_of_its_packs_list() {
        // Chrome for Android in Peru, or a desktop user who put Spanish (Peru) first.
        assert_eq!(langs("es-PE"), ["es-PE", "es-419", "es"]);
        assert_eq!(langs("es-MX"), ["es-MX", "es-419", "es"]);
        assert_eq!(langs("de-AT"), ["de-AT", "de-DE", "de", "en-US", "en"]);
        assert_eq!(langs("en-AU"), ["en-AU", "en-GB", "en-US", "en"]);
        assert_eq!(langs("en-CA"), ["en-CA", "en-GB", "en-US", "en"]);
        assert_eq!(langs("ja-JP"), ["ja-JP", "ja", "en-US", "en"]);
        assert_eq!(langs("ms-MY"), ["ms-MY", "ms", "en-US", "en"]);
        assert_eq!(langs("be-BY"), ["be-BY", "be", "en-US", "en"]);
    }

    #[test]
    fn no_language_is_listed_twice() {
        for tag in ["en-GB", "en-AU", "en-IN", "es-AR", "pt-AO", "zh-HK", "fil-PH", "sk-SK", "no-NO"] {
            let l = langs(tag);
            let set: HashSet<&String> = l.iter().collect();
            assert_eq!(set.len(), l.len(), "{tag}: {l:?}");
            assert_eq!(l[0], tag, "{tag}");
        }
    }

    #[test]
    fn the_header_is_chromes() {
        let h = |tag: &str| accept_language_header(&langs(tag));
        assert_eq!(h("en-US"), "en-US,en;q=0.9");
        assert_eq!(h("es-419"), "es-419,es;q=0.9");
        assert_eq!(h("es-PE"), "es-PE,es-419;q=0.9,es;q=0.8");
        assert_eq!(h("de-DE"), "de-DE,de;q=0.9,en-US;q=0.8,en;q=0.7");
        assert_eq!(h("en-GB"), "en-GB,en-US;q=0.9,en;q=0.8");
        // ExpandLanguageList adds a base language a list leaves out.
        let picked = vec!["es-PE".to_string(), "en-US".to_string()];
        assert_eq!(accept_language_header(&picked), "es-PE,es;q=0.9,en-US;q=0.8,en;q=0.7");
        // q never drops below 0.1.
        let many: Vec<String> = (0..12).map(|i| format!("l{i}")).collect();
        assert!(accept_language_header(&many).ends_with("l11;q=0.1"));
    }

    #[test]
    fn packs_follow_chromes_matcher() {
        assert_eq!(chrome_pack("es-PE"), "es-419");
        assert_eq!(chrome_pack("es-ES"), "es");
        assert_eq!(chrome_pack("es"), "es");
        assert_eq!(chrome_pack("en-CA"), "en-GB");
        assert_eq!(chrome_pack("en-PH"), "en-US");
        assert_eq!(chrome_pack("pt-AO"), "pt-PT");
        assert_eq!(chrome_pack("zh-HK"), "zh-TW");
        assert_eq!(chrome_pack("kk-KZ"), "en-US");
    }
}
