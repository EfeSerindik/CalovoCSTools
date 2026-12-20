use crate::i18n::{t, tf};
use crate::models::{app_data_dir, JwtTokenInfo, JwtValidationResult};
use base64::Engine;
use chrono::{DateTime, Local, TimeZone, Utc};
use hmac::{Hmac, Mac};
use indexmap::IndexMap;
use sha1::Sha1;
use std::fmt::Display;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;

// ===================== AppLog =====================

static LOG_LOCK: Mutex<()> = Mutex::new(());

pub fn log_file_path() -> std::path::PathBuf {
    app_data_dir().join("logs").join("calovo.log")
}

pub fn log_info(msg: impl AsRef<str>) { log_write("INFO", msg.as_ref()); }
pub fn log_warn(msg: impl AsRef<str>) { log_write("WARN", msg.as_ref()); }
pub fn log_error(msg: impl AsRef<str>) { log_write("ERROR", msg.as_ref()); }

fn log_write(level: &str, msg: &str) {
    let _guard = LOG_LOCK.lock();
    let path = log_file_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(meta) = fs::metadata(&path) {
        if meta.len() > 1024 * 1024 {
            let backup = path.with_extension("log.1");
            let _ = fs::remove_file(&backup);
            let _ = fs::rename(&path, &backup);
        }
    }
    let line = format!("{} [{}] {}\r\n", Local::now().format("%Y-%m-%d %H:%M:%S%.3f"), level, msg);
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

// ===================== FormatHelper =====================

/// Unicode-aware case-insensitive string equality without allocating.
pub fn eq_ignore_case_unicode(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        return a.eq_ignore_ascii_case(b);
    }
    let mut ai = a.chars().flat_map(char::to_lowercase);
    let mut bi = b.chars().flat_map(char::to_lowercase);
    loop {
        match (ai.next(), bi.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) if x == y => continue,
            _ => return false,
        }
    }
}

pub fn normalize_token(token: &str) -> String {
    token.replace(
        "EyAidHlwIjogIkpXVCIsICJhbGciOiAiRWREU0EiIH0",
        "eyAidHlwIjogIkpXVCIsICJhbGciOiAiRWREU0EiIH0",
    )
}

pub fn format_remaining(seconds: i64) -> String {
    let d = seconds.div_euclid(86400);
    let h = seconds.rem_euclid(86400) / 3600;
    let m = seconds.rem_euclid(3600) / 60;
    tf("Format_Remaining_Format", &[d.to_string(), h.to_string(), m.to_string()])
}

/// 以英文千分位格式显示整数（对应 C# `N0` 格式）。
pub fn format_with_thousands(value: i64) -> String {
    let neg = value < 0;
    let digits = value.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if neg {
        format!("-{}", out)
    } else {
        out
    }
}

pub fn format_date_time(value: DateTime<Local>) -> String {
    if value.timestamp() == 0 && value.timestamp_subsec_nanos() == 0 {
        t("Format_DateTime_Unknown")
    } else {
        value.format("%Y-%m-%d %H:%M:%S").to_string()
    }
}

pub fn format_opt_date_time(value: Option<DateTime<Local>>) -> String {
    match value {
        Some(v) => format_date_time(v),
        None => t("Format_DateTime_Unknown"),
    }
}

pub const MINIMUM_PREMIER_LEVEL: i32 = 10;

pub fn format_duration(seconds: u32) -> String {
    let days = seconds / 86400;
    let hours = seconds % 86400 / 3600;
    let minutes = seconds % 3600 / 60;
    let mut parts = Vec::new();
    if days > 0 { parts.push(tf("Format_Duration_Days_Format", &[days.to_string()])); }
    if hours > 0 { parts.push(tf("Format_Duration_Hours_Format", &[hours.to_string()])); }
    if minutes > 0 { parts.push(tf("Format_Duration_Minutes_Format", &[minutes.to_string()])); }
    if parts.is_empty() {
        tf("Format_Duration_Seconds_Format", &[seconds.to_string()])
    } else {
        parts.concat()
    }
}

pub fn describe_penalty_reason(reason: Option<u32>) -> String {
    match reason {
        None => String::new(),
        Some(7) => t("Format_Penalty_Abandon"),
        Some(22) => "vaclive".into(),
        Some(r) => tf("Format_Penalty_Reason_Format", &[r.to_string()]),
    }
}

pub fn format_cooldown_text(seconds: Option<u32>, reason: Option<u32>, unknown_text: &str) -> String {
    let Some(s) = seconds else { return unknown_text.to_string() };
    if s == 0 || s > i32::MAX as u32 {
        return t("Format_Cooldown_None");
    }
    let duration = format_duration(s);
    let desc = describe_penalty_reason(reason);
    if desc.is_empty() {
        duration
    } else {
        tf("Format_Cooldown_WithReason_Format", &[duration, desc])
    }
}

pub fn format_countdown(seconds: u32) -> String {
    let days = seconds / 86400;
    let hours = seconds % 86400 / 3600;
    let minutes = seconds % 3600 / 60;
    let secs = seconds % 60;
    if days > 0 {
        tf("Format_Countdown_DHMS_Format", &[days.to_string(), hours.to_string(), minutes.to_string(), secs.to_string()])
    } else if hours > 0 {
        tf("Format_Countdown_HMS_Format", &[hours.to_string(), minutes.to_string(), secs.to_string()])
    } else if minutes > 0 {
        tf("Format_Countdown_MS_Format", &[minutes.to_string(), secs.to_string()])
    } else {
        tf("Format_Countdown_S_Format", &[secs.to_string()])
    }
}

pub fn format_cooldown_countdown_text(seconds: Option<u32>, reason: Option<u32>, unknown_text: &str) -> String {
    let Some(s) = seconds else { return unknown_text.to_string() };
    if s == 0 || s > i32::MAX as u32 {
        return t("Format_Cooldown_None");
    }
    let countdown = format_countdown(s);
    let desc = describe_penalty_reason(reason);
    if desc.is_empty() {
        countdown
    } else {
        tf("Format_Cooldown_WithReason_Format", &[countdown, desc])
    }
}

pub fn format_gc_vac_text(vac_banned: Option<i32>, unknown_text: &str) -> String {
    match vac_banned {
        None => unknown_text.to_string(),
        Some(0) => t("Format_GcVac_None"),
        Some(_) => t("Format_GcVac_Flagged"),
    }
}

pub fn format_cooldown_status_text(
    seconds: Option<u32>, reason: Option<u32>, vac_banned: Option<i32>,
    cooldown_unknown: &str, vac_unknown: &str,
) -> String {
    tf(
        "Format_CooldownStatus_Format",
        &[
            format_cooldown_text(seconds, reason, cooldown_unknown),
            format_gc_vac_text(vac_banned, vac_unknown),
        ],
    )
}

pub fn format_player_level_text(level: Option<i32>, unknown_text: &str) -> String {
    let Some(level) = level else { return unknown_text.to_string() };
    let status = if level >= MINIMUM_PREMIER_LEVEL {
        t("Format_PlayerLevel_Eligible")
    } else {
        tf("Format_PlayerLevel_Below_Format", &[MINIMUM_PREMIER_LEVEL.to_string()])
    };
    tf("Format_PlayerLevel_Format", &[level.to_string(), status])
}

pub fn format_file_size(bytes: Option<u64>) -> String {
    match bytes {
        None => t("Format_FileSize_Unknown"),
        Some(b) => {
            if b >= 1024 * 1024 {
                format!("{:.2} MB", b as f64 / 1024.0 / 1024.0)
            } else {
                format!("{:.0} KB", b as f64 / 1024.0)
            }
        }
    }
}

// ===================== JWT =====================

pub fn inspect_jwt(refresh_token: &str) -> JwtTokenInfo {
    let mut parts = refresh_token.split('.');
    let (Some(_header), Some(payload), Some(_sig), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return jwt_invalid(t("Jwt_Status_BadFormat"), None, None);
    };
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .or_else(|_| base64::engine::general_purpose::STANDARD.decode(payload))
        .and_then(|b| String::from_utf8(b).map_err(|_| base64::DecodeError::InvalidByte(0, 0)));
    let Ok(json) = decoded else {
        return jwt_invalid(t("Jwt_Status_Unparseable"), None, None);
    };
    let Ok(serde_json::Value::Object(root)) = serde_json::from_str::<serde_json::Value>(&json) else {
        return jwt_invalid(t("Jwt_Status_Unparseable"), None, None);
    };
    let get_steam_id = |root: &serde_json::Map<String, serde_json::Value>| -> Option<String> {
        root.get("sub").and_then(|v| v.as_str()).map(|s| s.to_string())
    };
    let get_exp = |root: &serde_json::Map<String, serde_json::Value>| -> Option<DateTime<Local>> {
        root.get("exp").and_then(|v| v.as_i64()).and_then(from_unix_safe)
    };
    if root.get("iss").and_then(|v| v.as_str()) != Some("steam") {
        return jwt_invalid(t("Jwt_Status_NotSteamToken"), None, None);
    }
    let has_client_audience = match root.get("aud") {
        Some(serde_json::Value::String(s)) => s == "client",
        Some(serde_json::Value::Array(a)) => a.iter().any(|v| v.as_str() == Some("client")),
        _ => false,
    };
    if !has_client_audience {
        return jwt_invalid(t("Jwt_Status_MissingClientAudience"), get_steam_id(&root), get_exp(&root));
    }
    let Some(subject) = root.get("sub") else {
        return jwt_invalid(t("Jwt_Status_MissingSteamId"), None, get_exp(&root));
    };
    let Some(exp_value) = root.get("exp") else {
        return jwt_invalid(t("Jwt_Status_MissingExpiry"), get_steam_id(&root), None);
    };
    let steam_id = subject.as_str().map(|s| s.to_string());
    if steam_id.as_deref().map(|s| s.trim().is_empty()).unwrap_or(true) {
        return jwt_invalid(t("Jwt_Status_EmptySteamId"), steam_id, get_exp(&root));
    }
    let steam_id = steam_id.unwrap();
    let exp_seconds = exp_value.as_i64();
    let Some(expires_at) = exp_seconds.and_then(from_unix_safe) else {
        return jwt_invalid(t("Jwt_Status_ExpiryUnparseable"), Some(steam_id), None);
    };
    let now = Local::now();
    let remaining = (expires_at - now).num_seconds();
    if expires_at <= now {
        return JwtTokenInfo {
            steam_id: Some(steam_id),
            expires_at: Some(expires_at),
            is_valid: false,
            status: t("Jwt_Status_Expired"),
            remaining_seconds: Some(remaining),
        };
    }
    if let Some(nbf) = root.get("nbf").and_then(|v| v.as_i64()).and_then(from_unix_safe) {
        if nbf > now {
            return JwtTokenInfo {
                steam_id: Some(steam_id),
                expires_at: Some(expires_at),
                is_valid: false,
                status: t("Jwt_Status_NotYetValid"),
                remaining_seconds: Some(remaining),
            };
        }
    }
    JwtTokenInfo {
        steam_id: Some(steam_id),
        expires_at: Some(expires_at),
        is_valid: true,
        status: t("Jwt_Status_Valid"),
        remaining_seconds: Some(remaining),
    }
}

fn from_unix_safe(seconds: i64) -> Option<DateTime<Local>> {
    if (-62_135_596_800..=253_402_300_799).contains(&seconds) {
        Local.timestamp_opt(seconds, 0).single()
    } else {
        None
    }
}

fn jwt_invalid(status: String, steam_id: Option<String>, expires_at: Option<DateTime<Local>>) -> JwtTokenInfo {
    let remaining = expires_at.map(|e| (e - Local::now()).num_seconds());
    JwtTokenInfo { steam_id, expires_at, is_valid: false, status, remaining_seconds: remaining }
}

pub fn validate_jwt(refresh_token: &str) -> Result<JwtValidationResult, String> {
    let info = inspect_jwt(refresh_token);
    if !info.is_valid {
        return Err(info.status);
    }
    let steam_id = info.steam_id.ok_or_else(|| t("Jwt_Status_MissingSteamId"))?;
    let expires_at = info.expires_at.ok_or_else(|| t("Jwt_Status_MissingExpiry"))?;
    Ok(JwtValidationResult { steam_id, expires_at })
}

// ===================== CRC32 / TOTP =====================

const fn make_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut value = i as u32;
        let mut bit = 0;
        while bit < 8 {
            value = if value & 1 == 1 { 0xedb88320 ^ (value >> 1) } else { value >> 1 };
            bit += 1;
        }
        table[i] = value;
        i += 1;
    }
    table
}

static CRC32_TABLE: [u32; 256] = make_crc32_table();

pub fn crc32_bytes(bytes: &[u8]) -> u32 {
    let mut crc = 0xffffffffu32;
    for &b in bytes {
        crc = CRC32_TABLE[((crc ^ b as u32) & 0xff) as usize] ^ (crc >> 8);
    }
    crc ^ 0xffffffff
}

pub fn steam_account_key(account_name: &str) -> String {
    let value = crc32_bytes(account_name.as_bytes());
    if value == 0 {
        "1".to_string()
    } else {
        format!("{:x}1", value)
    }
}

pub fn generate_steam_totp(shared_secret_base64: Option<&str>, unix_time: Option<i64>) -> Option<String> {
    const ALPHABET: &[u8; 26] = b"23456789BCDFGHJKMNPQRTVWXY";
    let secret = shared_secret_base64?.trim();
    if secret.is_empty() { return None; }
    let key = base64::engine::general_purpose::STANDARD.decode(secret).ok()?;
    if key.is_empty() { return None; }
    let time = unix_time.unwrap_or_else(|| Utc::now().timestamp());
    let counter = (time / 30).to_be_bytes();
    let mut mac = <Hmac<Sha1> as Mac>::new_from_slice(&key).ok()?;
    mac.update(&counter);
    let hash = mac.finalize().into_bytes();
    let offset = (hash[19] & 0x0f) as usize;
    let mut code = (((hash[offset] & 0x7f) as u32) << 24)
        | ((hash[offset + 1] as u32) << 16)
        | ((hash[offset + 2] as u32) << 8)
        | (hash[offset + 3] as u32);
    let mut out = String::with_capacity(5);
    for _ in 0..5 {
        out.push(ALPHABET[(code % 26) as usize] as char);
        code /= 26;
    }
    Some(out)
}

// ===================== DPAPI =====================

#[cfg(windows)]
pub fn dpapi_encrypt_to_hex(token: &str, account_name: &str) -> Result<String, String> {
    use std::ffi::c_void;
    #[repr(C)]
    struct DataBlob { cb_data: u32, pb_data: *mut u8 }
    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            p_data_in: *const DataBlob,
            sz_data_descr: *const u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }
    let mut data = token.as_bytes().to_vec();
    let mut entropy = account_name.as_bytes().to_vec();
    let in_blob = DataBlob { cb_data: data.len() as u32, pb_data: data.as_mut_ptr() };
    let entropy_blob = DataBlob { cb_data: entropy.len() as u32, pb_data: entropy.as_mut_ptr() };
    let desc: Vec<u16> = "BObfuscateBuffer\0".encode_utf16().collect();
    let mut out = DataBlob { cb_data: 0, pb_data: std::ptr::null_mut() };
    let ok = unsafe {
        CryptProtectData(&in_blob, desc.as_ptr(), &entropy_blob, std::ptr::null_mut(), std::ptr::null_mut(), 0x1, &mut out)
    };
    zeroize_bytes(&mut data);
    zeroize_bytes(&mut entropy);
    if ok == 0 {
        return Err(t("Steam_Error_TokenEncryptFailed"));
    }
    let result = unsafe { std::slice::from_raw_parts(out.pb_data, out.cb_data as usize) }.to_vec();
    unsafe { LocalFree(out.pb_data as *mut c_void); }
    Ok(hex::encode(result))
}

#[cfg(not(windows))]
pub fn dpapi_encrypt_to_hex(_token: &str, _account_name: &str) -> Result<String, String> {
    Err(t("Steam_Error_TokenEncryptFailed"))
}

/// Decrypts a hex string produced by [`dpapi_encrypt_to_hex`] using the current Windows user scope.
#[cfg(windows)]
pub fn dpapi_decrypt_from_hex(cipher_hex: &str, entropy_label: &str) -> Result<String, String> {
    use std::ffi::c_void;
    #[repr(C)]
    struct DataBlob { cb_data: u32, pb_data: *mut u8 }
    #[link(name = "crypt32")]
    extern "system" {
        fn CryptUnprotectData(
            p_data_in: *const DataBlob,
            ppsz_data_descr: *mut *mut u16,
            p_optional_entropy: *const DataBlob,
            pv_reserved: *mut c_void,
            p_prompt_struct: *mut c_void,
            dw_flags: u32,
            p_data_out: *mut DataBlob,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }
    let mut encrypted = hex::decode(cipher_hex.trim())
        .map_err(|_| "Invalid encrypted credential encoding".to_string())?;
    let mut entropy = entropy_label.as_bytes().to_vec();
    let in_blob = DataBlob { cb_data: encrypted.len() as u32, pb_data: encrypted.as_mut_ptr() };
    let entropy_blob = DataBlob { cb_data: entropy.len() as u32, pb_data: entropy.as_mut_ptr() };
    let mut out = DataBlob { cb_data: 0, pb_data: std::ptr::null_mut() };
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            std::ptr::null_mut(),
            &entropy_blob,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0x1,
            &mut out,
        )
    };
    zeroize_bytes(&mut entropy);
    if ok == 0 {
        return Err("Failed to decrypt credential for the current Windows user".to_string());
    }
    let mut plain = unsafe { std::slice::from_raw_parts(out.pb_data, out.cb_data as usize) }.to_vec();
    unsafe {
        std::ptr::write_bytes(out.pb_data, 0, out.cb_data as usize);
        LocalFree(out.pb_data as *mut c_void);
    }
    let text = String::from_utf8(plain.clone())
        .map_err(|_| "Decrypted credential is not valid UTF-8".to_string());
    zeroize_bytes(&mut plain);
    text
}

#[cfg(not(windows))]
pub fn dpapi_decrypt_from_hex(_cipher_hex: &str, _entropy_label: &str) -> Result<String, String> {
    Err("DPAPI decryption is only available on Windows".to_string())
}

/// Best-effort volatile wipe for sensitive in-memory byte buffers.
#[inline]
pub fn zeroize_bytes(bytes: &mut [u8]) {
    for b in bytes.iter_mut() {
        unsafe { std::ptr::write_volatile(b, 0); }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

// ===================== VDF =====================

#[derive(Debug, Clone, PartialEq)]
pub enum VdfValue {
    String(String),
    Object(VdfObject),
}

pub type VdfObject = IndexMap<String, VdfValue>;

impl VdfValue {
    pub fn as_str(&self) -> Option<&str> {
        if let VdfValue::String(s) = self { Some(s) } else { None }
    }
    pub fn as_object(&self) -> Option<&VdfObject> {
        if let VdfValue::Object(o) = self { Some(o) } else { None }
    }
    pub fn as_object_mut(&mut self) -> Option<&mut VdfObject> {
        if let VdfValue::Object(o) = self { Some(o) } else { None }
    }
}

pub fn vdf_get_value<'a>(parent: &'a VdfObject, key: &str) -> Option<&'a VdfValue> {
    if let Some(v) = parent.get(key) { return Some(v); }
    parent.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v)
}

pub fn vdf_get_object<'a>(parent: &'a VdfObject, key: &str) -> Option<&'a VdfObject> {
    vdf_get_value(parent, key).and_then(|v| v.as_object())
}

pub fn vdf_get_object_mut<'a>(parent: &'a mut VdfObject, key: &str) -> Option<&'a mut VdfObject> {
    let found = if parent.contains_key(key) {
        Some(key.to_string())
    } else {
        parent.keys().find(|k| k.eq_ignore_ascii_case(key)).cloned()
    }?;
    parent.get_mut(&found).and_then(|v| v.as_object_mut())
}

pub fn vdf_get_string(parent: &VdfObject, key: &str) -> Option<String> {
    vdf_get_value(parent, key).and_then(|v| v.as_str()).map(|s| s.to_string())
}

pub fn vdf_set_string(parent: &mut VdfObject, key: &str, value: impl Into<String>) {
    let found = if parent.contains_key(key) {
        Some(key.to_string())
    } else {
        parent.keys().find(|k| k.eq_ignore_ascii_case(key)).cloned()
    };
    if let Some(k) = found {
        parent.insert(k, VdfValue::String(value.into()));
    } else {
        parent.insert(key.to_string(), VdfValue::String(value.into()));
    }
}

pub fn vdf_ensure_object<'a>(parent: &'a mut VdfObject, key: &str) -> &'a mut VdfObject {
    let found = if parent.contains_key(key) {
        Some(key.to_string())
    } else {
        parent.keys().find(|k| k.eq_ignore_ascii_case(key)).cloned()
    };
    let actual = found.unwrap_or_else(|| key.to_string());
    let needs_insert = !parent.contains_key(&actual) || !matches!(parent.get(&actual), Some(VdfValue::Object(_)));
    if needs_insert {
        parent.insert(actual.clone(), VdfValue::Object(VdfObject::new()));
    }
    parent.get_mut(&actual).unwrap().as_object_mut().unwrap()
}

pub fn vdf_parse(text: &str) -> Result<VdfObject, String> {
    let tokens = vdf_tokenize(text)?;
    let mut parser = VdfParser { tokens, pos: 0 };
    let doc = parser.parse_object()?;
    if parser.pos != parser.tokens.len() {
        return Err(t("Steam_Error_Vdf_TrailingContent"));
    }
    Ok(doc)
}

fn vdf_tokenize(text: &str) -> Result<Vec<String>, String> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < len {
        let ch = text[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            i += ch.len_utf8();
            continue;
        }
        if ch == '/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\r' && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if ch == '{' || ch == '}' {
            tokens.push(ch.to_string());
            i += 1;
            continue;
        }
        if ch == '[' {
            i += 1;
            while i < len && bytes[i] != b']' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            continue;
        }
        if ch == ']' {
            i += 1;
            continue;
        }
        if ch == '"' {
            i += 1;
            let mut s = String::new();
            let mut closed = false;
            while i < len {
                let cur = text[i..].chars().next().unwrap();
                i += cur.len_utf8();
                if cur == '"' {
                    closed = true;
                    break;
                }
                if cur == '\\' && i < len {
                    let esc = text[i..].chars().next().unwrap();
                    i += esc.len_utf8();
                    match esc {
                        'n' => s.push('\n'),
                        'r' => s.push('\r'),
                        't' => s.push('\t'),
                        _ => s.push(esc),
                    }
                    continue;
                }
                s.push(cur);
            }
            if !closed {
                return Err(t("Steam_Error_Vdf_UnterminatedString"));
            }
            tokens.push(s);
            continue;
        }
        let start = i;
        while i < len {
            let cur = text[i..].chars().next().unwrap();
            if cur.is_whitespace() || matches!(cur, '{' | '}' | '[' | ']') {
                break;
            }
            i += cur.len_utf8();
        }
        if i == start {
            i += ch.len_utf8();
            continue;
        }
        tokens.push(text[start..i].to_string());
    }
    Ok(tokens)
}

struct VdfParser { tokens: Vec<String>, pos: usize }

impl VdfParser {
    fn parse_object(&mut self) -> Result<VdfObject, String> {
        let mut obj = VdfObject::new();
        while self.pos < self.tokens.len() {
            if self.tokens[self.pos] == "}" { break; }
            let key = self.tokens[self.pos].clone();
            self.pos += 1;
            if key == "{" || key == "}" {
                return Err(t("Steam_Error_Vdf_BadKeyPosition"));
            }
            if self.pos >= self.tokens.len() {
                return Err(t("Steam_Error_Vdf_MissingValue"));
            }
            if self.tokens[self.pos] == "{" {
                self.pos += 1;
                let child = self.parse_object()?;
                if self.pos >= self.tokens.len() || self.tokens[self.pos] != "}" {
                    return Err(tf("Steam_Error_Vdf_MissingExpected_Format", &["}".to_string()]));
                }
                self.pos += 1;
                obj.insert(key, VdfValue::Object(child));
            } else {
                let value = self.tokens[self.pos].clone();
                self.pos += 1;
                obj.insert(key, VdfValue::String(value));
            }
        }
        Ok(obj)
    }
}

fn push_vdf_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(ch),
        }
    }
}

fn push_indent(out: &mut String, indent: usize) {
    for _ in 0..indent {
        out.push('\t');
    }
}

fn vdf_write_object(out: &mut String, obj: &VdfObject, indent: usize) {
    for (key, value) in obj {
        push_indent(out, indent);
        out.push('"');
        push_vdf_escaped(out, key);
        out.push('"');
        match value {
            VdfValue::Object(child) => {
                out.push('\n');
                push_indent(out, indent);
                out.push_str("{\n");
                vdf_write_object(out, child, indent + 1);
                push_indent(out, indent);
                out.push_str("}\n");
            }
            VdfValue::String(s) => {
                out.push_str("\t\t\"");
                push_vdf_escaped(out, s);
                out.push_str("\"\n");
            }
        }
    }
}

pub fn vdf_to_string(doc: &VdfObject) -> String {
    let mut out = String::new();
    vdf_write_object(&mut out, doc, 0);
    out
}

pub fn vdf_load(path: &Path) -> Result<VdfObject, String> {
    if !path.exists() { return Ok(VdfObject::new()); }
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let text = text.trim_start_matches('\u{feff}');
    let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    vdf_parse(text).map_err(|e| tf("Steam_Error_VdfReadFailed_Format", &[file_name.to_string(), e]))
}

pub fn vdf_load_or_empty(path: &Path) -> VdfObject {
    match vdf_load(path) {
        Ok(doc) => doc,
        Err(e) => {
            log_warn(format!("解析 {} 失败，按空文档继续（将重新生成该文件）：{}", path.display(), e));
            VdfObject::new()
        }
    }
}

pub fn vdf_save(path: &Path, doc: &VdfObject) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let temp = path.with_file_name(format!(
        "{}.{}.tmp",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        uuid::Uuid::new_v4().simple()
    ));
    let result = (|| -> Result<(), String> {
        fs::write(&temp, vdf_to_string(doc).as_bytes()).map_err(|e| e.to_string())?;
        if fs::rename(&temp, path).is_err() {
            if path.exists() {
                let _ = fs::remove_file(path);
            }
            fs::rename(&temp, path).map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

// ===================== Steam Proto =====================

#[derive(Default, Clone)]
pub struct SteamProtoWriter { buf: Vec<u8> }

impl SteamProtoWriter {
    pub fn new() -> Self { Self::default() }
    pub fn into_bytes(self) -> Vec<u8> { self.buf }
    pub fn as_bytes(&self) -> &[u8] { &self.buf }
    pub fn write_varint(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.buf.push(((value & 0x7f) as u8) | 0x80);
            value >>= 7;
        }
        self.buf.push(value as u8);
    }
    fn write_tag(&mut self, field: u32, wire_type: u32) {
        self.write_varint(((field << 3) | wire_type) as u64);
    }
    pub fn write_int32(&mut self, field: u32, value: i32) {
        self.write_tag(field, 0);
        self.write_varint(value as u32 as u64);
    }
    pub fn write_uint32(&mut self, field: u32, value: u32) {
        self.write_tag(field, 0);
        self.write_varint(value as u64);
    }
    pub fn write_int64(&mut self, field: u32, value: i64) {
        self.write_tag(field, 0);
        self.write_varint(value as u64);
    }
    pub fn write_uint64(&mut self, field: u32, value: u64) {
        self.write_tag(field, 0);
        self.write_varint(value);
    }
    pub fn write_fixed32(&mut self, field: u32, value: u32) {
        self.write_tag(field, 5);
        self.buf.extend_from_slice(&value.to_le_bytes());
    }
    pub fn write_fixed64(&mut self, field: u32, value: u64) {
        self.write_tag(field, 1);
        self.buf.extend_from_slice(&value.to_le_bytes());
    }
    pub fn write_bool(&mut self, field: u32, value: bool) {
        self.write_tag(field, 0);
        self.write_varint(if value { 1 } else { 0 });
    }
    pub fn write_string(&mut self, field: u32, value: &str) {
        self.write_bytes(field, value.as_bytes());
    }
    pub fn write_bytes(&mut self, field: u32, value: &[u8]) {
        self.write_tag(field, 2);
        self.write_varint(value.len() as u64);
        self.buf.extend_from_slice(value);
    }
}

#[derive(Debug, Clone)]
pub struct SteamProtoReader<'a> { data: &'a [u8], offset: usize }

impl<'a> SteamProtoReader<'a> {
    pub fn new(data: &'a [u8]) -> Self { Self { data, offset: 0 } }
    pub fn is_eof(&self) -> bool { self.offset >= self.data.len() }
    pub fn position(&self) -> usize { self.offset }
    pub fn try_read_tag(&mut self) -> Result<Option<(u32, u32)>, String> {
        if self.offset >= self.data.len() { return Ok(None); }
        let tag = self.read_varint_raw()?;
        Ok(Some(((tag >> 3) as u32, (tag & 7) as u32)))
    }
    pub fn read_varint(&mut self, wire_type: u32) -> Result<u64, String> {
        Self::ensure_wire_type(wire_type, 0)?;
        self.read_varint_raw()
    }
    pub fn read_fixed32(&mut self, wire_type: u32) -> Result<u32, String> {
        Self::ensure_wire_type(wire_type, 5)?;
        self.ensure_available(4)?;
        let v = u32::from_le_bytes(self.data[self.offset..self.offset + 4].try_into().unwrap());
        self.offset += 4;
        Ok(v)
    }
    pub fn read_fixed64(&mut self, wire_type: u32) -> Result<u64, String> {
        Self::ensure_wire_type(wire_type, 1)?;
        self.ensure_available(8)?;
        let v = u64::from_le_bytes(self.data[self.offset..self.offset + 8].try_into().unwrap());
        self.offset += 8;
        Ok(v)
    }
    pub fn read_bool(&mut self, wire_type: u32) -> Result<bool, String> {
        Ok(self.read_varint(wire_type)? != 0)
    }
    pub fn read_string(&mut self, wire_type: u32) -> Result<String, String> {
        let bytes = self.read_length_delimited(wire_type)?;
        Ok(String::from_utf8_lossy(&bytes).to_string())
    }
    pub fn read_length_delimited(&mut self, wire_type: u32) -> Result<Vec<u8>, String> {
        Self::ensure_wire_type(wire_type, 2)?;
        let length = self.read_varint_raw()? as usize;
        self.ensure_available(length)?;
        let v = self.data[self.offset..self.offset + length].to_vec();
        self.offset += length;
        Ok(v)
    }
    pub fn skip(&mut self, wire_type: u32) -> Result<(), String> {
        match wire_type {
            0 => { self.read_varint_raw()?; }
            1 => { self.ensure_available(8)?; self.offset += 8; }
            2 => { let len = self.read_varint_raw()? as usize; self.ensure_available(len)?; self.offset += len; }
            5 => { self.ensure_available(4)?; self.offset += 4; }
            _ => return Err(tf("Cm_Proto_UnsupportedWireType_Format", &[wire_type.to_string()])),
        }
        Ok(())
    }
    fn read_varint_raw(&mut self) -> Result<u64, String> {
        let mut value = 0u64;
        let mut shift = 0u32;
        while shift < 64 {
            self.ensure_available(1)?;
            let current = self.data[self.offset];
            self.offset += 1;
            value |= ((current & 0x7f) as u64) << shift;
            if current & 0x80 == 0 { return Ok(value); }
            shift += 7;
        }
        Err(t("Cm_Proto_VarintTooLong"))
    }
    fn ensure_wire_type(actual: u32, expected: u32) -> Result<(), String> {
        if actual != expected {
            return Err(tf("Cm_Proto_WireTypeMismatch_Format", &[actual.to_string(), expected.to_string()]));
        }
        Ok(())
    }
    fn ensure_available(&self, len: usize) -> Result<(), String> {
        match self.offset.checked_add(len) {
            Some(end) if end <= self.data.len() => Ok(()),
            _ => Err(t("Cm_Proto_Incomplete")),
        }
    }
}

pub fn unix_seconds_to_local(seconds: i64) -> Option<DateTime<Local>> {
    Local.timestamp_opt(seconds, 0).single()
}

pub fn display_err(e: impl Display) -> String { e.to_string() }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_and_account_key_match_reference() {
        assert_eq!(crc32_bytes(b"123456789"), 0xCBF4_3926);
        assert_eq!(steam_account_key("test"), "d87f7e0c1");
        // A name whose CRC has a leading zero nibble must not emit leading zeros.
        let mut found = None;
        for i in 0..100_000u32 {
            let name = format!("acc{}", i);
            let crc = crc32_bytes(name.as_bytes());
            if crc < 0x1000_0000 {
                found = Some((name, crc));
                break;
            }
        }
        let (name, crc) = found.expect("crc with leading zero nibble");
        assert_eq!(steam_account_key(&name), format!("{:x}1", crc));
    }

    #[test]
    fn eq_ignore_case_unicode_handles_non_ascii() {
        assert!(eq_ignore_case_unicode("SteamUser", "steamuser"));
        assert!(eq_ignore_case_unicode("Привет", "привет"));
        assert!(!eq_ignore_case_unicode("abc", "abd"));
        assert!(!eq_ignore_case_unicode("abc", "abcd"));
    }

    #[test]
    fn vdf_tokenizer_and_writer_roundtrip() {
        let text = "// comment\n\"Root\"\n{\n\t\"Key\"\t\t\"va\\\\l\\\"ue\"\n\t\"Nested\"\n\t{\n\t\t\"名\"\t\"世界\"\n\t\t\"list\"\t\"[a b]\"\n\t}\n}\n";
        let doc = vdf_parse(text).expect("parse vdf");
        let root = vdf_get_object(&doc, "Root").expect("root");
        assert_eq!(vdf_get_string(root, "Key").as_deref(), Some("va\\l\"ue"));
        let nested = vdf_get_object(root, "Nested").expect("nested");
        assert_eq!(vdf_get_string(nested, "名").as_deref(), Some("世界"));
        let written = vdf_to_string(&doc);
        let reparsed = vdf_parse(&written).expect("reparse");
        let root2 = vdf_get_object(&reparsed, "Root").expect("root2");
        assert_eq!(vdf_get_string(root2, "Key").as_deref(), Some("va\\l\"ue"));
        let nested2 = vdf_get_object(root2, "Nested").expect("nested2");
        assert_eq!(vdf_get_string(nested2, "名").as_deref(), Some("世界"));
    }

    #[test]
    fn vdf_unterminated_string_is_error() {
        assert!(vdf_parse("\"Root\" { \"Key\" \"oops }").is_err());
    }

    #[test]
    fn account_key_matching_is_case_insensitive_without_allocating() {
        let acc = crate::models::SteamAccountHistoryItem {
            steam_id: "76561198000000000".into(),
            account_name: "Player".into(),
            ..Default::default()
        };
        assert!(acc.key_matches("id:76561198000000000"));
        assert!(acc.key_matches("ID:76561198000000000"));
        assert!(!acc.key_matches("name:Player"));
        let named = crate::models::SteamAccountHistoryItem {
            account_name: "Привет".into(),
            ..Default::default()
        };
        assert!(named.key_matches("name:привет"));
        let cached = crate::models::CachedSteamLoginAccount {
            steam_id: String::new(),
            account_name: "NamedUser".into(),
            ..Default::default()
        };
        assert!(cached.cache_key_matches("name:nameduser"));
        assert!(!cached.cache_key_matches("id:nameduser"));
    }
}
