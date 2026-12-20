use crate::models::{app_data_dir, LanguagePack};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{OnceLock, RwLock};

struct LocState {
    packs: Vec<LanguagePack>,
    current: LanguagePack,
    fallback: LanguagePack,
}

static STATE: OnceLock<RwLock<LocState>> = OnceLock::new();

fn empty_pack() -> LanguagePack {
    LanguagePack { code: "en".into(), name: "English".into(), fallback: None, strings: HashMap::new() }
}

fn load_packs() -> Vec<LanguagePack> {
    let mut by_code: HashMap<String, LanguagePack> = HashMap::new();
    let embedded: [(&str, &str); 5] = [
        ("en", include_str!("../assets/languages/en.json")),
        ("tr", include_str!("../assets/languages/tr.json")),
        ("ru", include_str!("../assets/languages/ru.json")),
        ("zh-Hans", include_str!("../assets/languages/zh-Hans.json")),
        ("zh-Hant", include_str!("../assets/languages/zh-Hant.json")),
    ];
    for (code, json) in embedded {
        if let Ok(pack) = serde_json::from_str::<LanguagePack>(json) {
            by_code.insert(code.to_lowercase(), pack);
        }
    }
    let user_dir = app_data_dir().join("Languages");
    if let Ok(entries) = std::fs::read_dir(&user_dir) {
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            if path.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("json")) != Some(true) {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Ok(pack) = serde_json::from_str::<LanguagePack>(&text) {
                    if !pack.code.trim().is_empty() {
                        by_code.insert(pack.code.to_lowercase(), pack);
                    }
                }
            }
        }
    }
    let mut packs: Vec<LanguagePack> = by_code.into_values().collect();
    let order = |code: &str| match code {
        "en" => 0,
        "tr" => 1,
        "ru" => 2,
        "zh-Hans" => 3,
        "zh-Hant" => 4,
        _ => 10,
    };
    packs.sort_by(|a, b| order(&a.code).cmp(&order(&b.code)).then(a.code.cmp(&b.code)));
    packs
}

fn detect_system_language() -> String {
    // Default UI language is English; the choice is persisted in settings.json.
    "en".into()
}

fn find_pack<'a>(packs: &'a [LanguagePack], code: &str) -> Option<&'a LanguagePack> {
    packs.iter().find(|p| p.code.eq_ignore_ascii_case(code))
}

fn apply(state: &mut LocState, code: &str) {
    let current = find_pack(&state.packs, code)
        .or_else(|| find_pack(&state.packs, "en"))
        .cloned()
        .unwrap_or_else(empty_pack);
    let fallback = current
        .fallback
        .as_deref()
        .and_then(|c| find_pack(&state.packs, c))
        .or_else(|| find_pack(&state.packs, "en"))
        .cloned()
        .unwrap_or_else(|| current.clone());
    state.current = current;
    state.fallback = fallback;
}

pub fn ensure_init() {
    if STATE.get().is_some() {
        return;
    }
    let packs = load_packs();
    let mut state = LocState { packs, current: empty_pack(), fallback: empty_pack() };
    apply(&mut state, &detect_system_language());
    let _ = STATE.set(RwLock::new(state));
}

pub fn initialize(saved_language: Option<&str>) {
    let packs = load_packs();
    let mut state = LocState { packs, current: empty_pack(), fallback: empty_pack() };
    let code = saved_language
        .filter(|c| !c.trim().is_empty() && find_pack(&state.packs, c).is_some())
        .map(|s| s.to_string())
        .unwrap_or_else(detect_system_language);
    apply(&mut state, &code);
    match STATE.get() {
        Some(lock) => *lock.write().unwrap() = state,
        None => { let _ = STATE.set(RwLock::new(state)); }
    }
}

pub fn available_packs() -> Vec<LanguagePack> {
    ensure_init();
    STATE.get().map(|s| s.read().unwrap().packs.clone()).unwrap_or_default()
}

/// Lightweight language list for the settings page (avoids cloning full string tables).
pub fn available_languages() -> Vec<(String, String)> {
    ensure_init();
    STATE
        .get()
        .map(|s| {
            s.read()
                .unwrap()
                .packs
                .iter()
                .map(|p| (p.code.clone(), p.name.clone()))
                .collect()
        })
        .unwrap_or_default()
}

pub fn current_code() -> String {
    ensure_init();
    STATE.get().map(|s| s.read().unwrap().current.code.clone()).unwrap_or_else(|| "en".into())
}

pub fn is_current_language(code: &str) -> bool {
    ensure_init();
    STATE
        .get()
        .map(|s| s.read().unwrap().current.code.eq_ignore_ascii_case(code))
        .unwrap_or(false)
}

pub fn set_language(code: &str) -> bool {
    ensure_init();
    let Some(lock) = STATE.get() else { return false };
    let mut state = lock.write().unwrap();
    if code.trim().is_empty() || state.current.code.eq_ignore_ascii_case(code) || find_pack(&state.packs, code).is_none() {
        return false;
    }
    apply(&mut state, code);
    true
}

fn lookup<'a>(state: &'a LocState, key: &str) -> Option<&'a str> {
    state
        .current
        .strings
        .get(key)
        .or_else(|| state.fallback.strings.get(key))
        .map(String::as_str)
}

pub fn t(key: &str) -> String {
    ensure_init();
    let lock = STATE.get().unwrap();
    let state = lock.read().unwrap();
    lookup(&state, key).unwrap_or(key).to_owned()
}

/// 对齐 C# 的 string.Format(T(key), args)：支持 {0} 与 {{ / }} 转义。
pub fn tf(key: &str, args: &[String]) -> String {
    ensure_init();
    let lock = STATE.get().unwrap();
    let state = lock.read().unwrap();
    let template = lookup(&state, key).unwrap_or(key);
    format_template(template, args)
}

/// Formats `{0}` / `{0:fmt}` placeholders and `{{` / `}}` escapes without
/// collecting the template into a temporary `Vec<char>` or allocating inner strings.
pub fn format_template(template: &str, args: &[String]) -> String {
    let bytes = template.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(template.len());
    let mut i = 0;
    let mut chunk_start = 0;
    while i < len {
        match bytes[i] {
            b'{' => {
                if i + 1 < len && bytes[i + 1] == b'{' {
                    out.push_str(&template[chunk_start..i]);
                    out.push('{');
                    i += 2;
                    chunk_start = i;
                    continue;
                }
                if let Some(rel_end) = bytes[i + 1..].iter().position(|&b| b == b'}') {
                    let end = i + 1 + rel_end;
                    let inner = &template[i + 1..end];
                    let (idx_part, fmt) = match inner.split_once(':') {
                        Some((idx, fmt)) => (idx.trim(), Some(fmt)),
                        None => (inner.trim(), None),
                    };
                    if let Ok(idx) = idx_part.parse::<usize>() {
                        if let Some(arg) = args.get(idx) {
                            out.push_str(&template[chunk_start..i]);
                            match fmt {
                                Some(fmt) => out.push_str(&format_arg(arg, fmt)),
                                None => out.push_str(arg),
                            }
                            i = end + 1;
                            chunk_start = i;
                            continue;
                        }
                    }
                }
                out.push_str(&template[chunk_start..i]);
                out.push('{');
                i += 1;
                chunk_start = i;
            }
            b'}' => {
                if i + 1 < len && bytes[i + 1] == b'}' {
                    out.push_str(&template[chunk_start..i]);
                    out.push('}');
                    i += 2;
                    chunk_start = i;
                    continue;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    out.push_str(&template[chunk_start..]);
    out
}

fn parse_arg_number(arg: &str) -> Option<f64> {
    if arg.as_bytes().contains(&b',') {
        arg.replace(',', "").parse::<f64>().ok()
    } else {
        arg.parse::<f64>().ok()
    }
}

fn format_arg(arg: &str, fmt: &str) -> String {
    // 支持常见数字格式：N0 / F0 / F2 / 0.00
    if fmt.eq_ignore_ascii_case("n0") || fmt.eq_ignore_ascii_case("n") {
        if let Some(v) = parse_arg_number(arg) {
            return format_with_commas(v.round() as i64);
        }
    }
    if fmt.eq_ignore_ascii_case("f0") {
        if let Some(v) = parse_arg_number(arg) {
            return format!("{}", v.round() as i64);
        }
    }
    if fmt.eq_ignore_ascii_case("f2") {
        if let Some(v) = parse_arg_number(arg) {
            return format!("{:.2}", v);
        }
    }
    if fmt.starts_with("0.") && fmt.bytes().skip(2).all(|c| c == b'0' || c == b'#') {
        let decimals = fmt.len().saturating_sub(2);
        if let Some(v) = parse_arg_number(arg) {
            return format!("{:.*}", decimals, v);
        }
    }
    arg.to_string()
}

fn format_with_commas(v: i64) -> String {
    let neg = v < 0;
    let digits = v.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + usize::from(neg));
    if neg {
        out.push('-');
    }
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn t_owned(key: &str) -> String { t(key) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_template_replaces_and_unescapes() {
        let args = vec!["42".to_string(), "1234.5".to_string()];
        assert_eq!(
            format_template("{{{0}}} {{x}} {1:N0} {1:F2}", &args),
            "{42} {x} 1,235 1234.50"
        );
        assert_eq!(format_template("missing {9} and {", &args), "missing {9} and {");
    }

    #[test]
    fn format_template_keeps_unicode() {
        let args = vec!["世界".to_string()];
        assert_eq!(format_template("你好 {0}!", &args), "你好 世界!");
    }

    fn embedded(code: &str) -> LanguagePack {
        let json = match code {
            "en" => include_str!("../assets/languages/en.json"),
            "tr" => include_str!("../assets/languages/tr.json"),
            "ru" => include_str!("../assets/languages/ru.json"),
            "zh-Hans" => include_str!("../assets/languages/zh-Hans.json"),
            "zh-Hant" => include_str!("../assets/languages/zh-Hant.json"),
            other => panic!("unknown embedded pack {other}"),
        };
        serde_json::from_str(json).expect("embedded language pack must be valid JSON")
    }

    #[test]
    fn embedded_packs_include_about_credits_and_cs2_injection() {
        let required = [
            "Nav_Injection",
            "About_Tagline",
            "About_Credits_Section",
            "About_Credits_Authors_Label",
            "About_Credits_Thanks",
            "About_Credits_Yasin",
            "About_Credits_Efe",
            "Inject_Title",
            "Inject_Subtitle",
            "Inject_NoProcesses_Title",
            "Inject_NoProcesses_Body",
            "Inject_TrustedMode_Title",
            "Inject_TrustedMode_Body",
            "Inject_Footer",
        ];
        let en = embedded("en");
        for code in ["en", "tr", "ru", "zh-Hans", "zh-Hant"] {
            let pack = embedded(code);
            assert_eq!(pack.code, code);
            assert_eq!(pack.fallback.as_deref(), Some("en"), "{code} should fall back to English");
            for key in required {
                assert!(pack.strings.contains_key(key), "{code} is missing {key}");
            }
            for key in en.strings.keys() {
                if code == "ru" {
                    // Russian ships a translated core subset and relies on English fallback.
                    continue;
                }
                assert!(pack.strings.contains_key(key), "{code} is missing {key}");
            }
        }
        // Removed VAC-bypass leftovers and old launch-state injection keys must stay gone.
        for code in ["en", "tr", "ru", "zh-Hans", "zh-Hant"] {
            let pack = embedded(code);
            assert!(
                !pack.strings.keys().any(|key| key == "Nav_Vacnet" || key.starts_with("Vacnet_")),
                "{code} still contains removed VACnet keys"
            );
            assert!(
                !pack
                    .strings
                    .keys()
                    .any(|key| key.starts_with("Inject_Cs2_") || key.starts_with("Inject_Guard_")),
                "{code} still contains removed injection launch-state keys"
            );
            assert!(
                !pack.strings.contains_key("Nav_TrustScore") && !pack.strings.contains_key("Nav_Inventory"),
                "{code} still contains removed Trust Score / Inventory navigation keys"
            );
        }
        // Translations are actually localized rather than copied English strings.
        let tr = embedded("tr");
        assert_ne!(tr.strings["Inject_NoProcesses_Title"], en.strings["Inject_NoProcesses_Title"]);
        let ru = embedded("ru");
        assert_ne!(ru.strings["Inject_NoProcesses_Title"], en.strings["Inject_NoProcesses_Title"]);
    }

    #[test]
    fn russian_pack_falls_back_to_english_per_key() {
        let packs = vec![embedded("en"), embedded("ru")];
        let mut state = LocState { packs, current: empty_pack(), fallback: empty_pack() };
        apply(&mut state, "ru");
        assert_eq!(state.current.code, "ru");
        assert_eq!(state.fallback.code, "en");
        assert_eq!(
            lookup(&state, "Inject_Title"),
            Some(embedded("ru").strings["Inject_Title"].as_str())
        );
        let key = "Workshop_Progress_ValidatingToken";
        assert!(!state.current.strings.contains_key(key), "expected {key} to be untranslated in ru");
        assert_eq!(
            lookup(&state, key),
            Some(embedded("en").strings[key].as_str()),
            "missing Russian keys must fall back to English"
        );
        assert!(lookup(&state, "__no_such_key__").is_none());

        // Unknown language codes fall back to the English pack entirely.
        apply(&mut state, "xx-unknown");
        assert_eq!(state.current.code, "en");
        assert_eq!(state.fallback.code, "en");
    }

    #[test]
    fn default_language_is_english() {
        assert_eq!(detect_system_language(), "en");
        let state = LocState {
            packs: vec![embedded("en"), embedded("tr")],
            current: empty_pack(),
            fallback: empty_pack(),
        };
        assert_eq!(state.current.code, "en");
    }
}
