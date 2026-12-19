//! Port of `Services/AccountHistoryService.cs` and `Services/HistoryAccountFilter.cs`.
//!
//! Persists login/query history in `%AppData%\Calovo\history\accounts.json`
//! with cached avatars under `%AppData%\Calovo\avatars`.

use crate::i18n::{t, tf};
use crate::models::{
    app_data_dir, AccountImportEntry, CsPremierScoreResult, SteamAccountHistoryItem,
    SteamTokenOnlineValidationResult,
};
use crate::util::{format_cooldown_text, log_error, log_warn};
use anyhow::{anyhow, Result};
use chrono::{DateTime, Local, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

const MAX_PROFILE_FETCH_CONCURRENCY: usize = 4;
const HTTP_TIMEOUT: Duration = Duration::from_secs(6);

// ===================== History filter (HistoryAccountFilter.cs) =====================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HistoryBooleanFilter {
    #[default]
    All,
    Yes,
    No,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HistoryScoreFilter {
    #[default]
    All,
    HasScore,
    NoScore,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HistoryAccountFilter {
    pub vac: HistoryBooleanFilter,
    pub china: HistoryBooleanFilter,
    pub score: HistoryScoreFilter,
    pub min_score: Option<i32>,
    pub max_score: Option<i32>,
}

impl HistoryAccountFilter {
    pub fn new(
        vac: HistoryBooleanFilter,
        china: HistoryBooleanFilter,
        score: HistoryScoreFilter,
        min_score: Option<i32>,
        max_score: Option<i32>,
    ) -> Self {
        Self { vac, china, score, min_score, max_score }
    }

    pub fn is_valid_score_range(&self) -> bool {
        !matches!(self.min_score, Some(v) if v < 0)
            && !matches!(self.max_score, Some(v) if v < 0)
            && !matches!((self.min_score, self.max_score), (Some(min), Some(max)) if min > max)
    }

    pub fn matches(&self, account: &SteamAccountHistoryItem) -> bool {
        if !self.is_valid_score_range()
            || !matches_boolean(self.vac, account.gc_vac_banned)
            || !matches_boolean(self.china, account.cs2_is_china)
        {
            return false;
        }

        let score = account.premier_score;
        let score_state = match score {
            Some(v) if v > 0 => HistoryScoreFilter::HasScore,
            None | Some(0) if account.premier_score_updated_at.is_some() => HistoryScoreFilter::NoScore,
            _ => HistoryScoreFilter::Unknown,
        };

        if self.score != HistoryScoreFilter::All && self.score != score_state {
            return false;
        }

        if self.min_score.is_none() && self.max_score.is_none() {
            return true;
        }

        match score {
            Some(numeric_score) if numeric_score > 0 => {
                self.min_score.map_or(true, |min| numeric_score >= min)
                    && self.max_score.map_or(true, |max| numeric_score <= max)
            }
            _ => false,
        }
    }
}

fn matches_boolean(filter: HistoryBooleanFilter, value: Option<bool>) -> bool {
    match filter {
        HistoryBooleanFilter::All => true,
        HistoryBooleanFilter::Yes => value == Some(true),
        HistoryBooleanFilter::No => value == Some(false),
        HistoryBooleanFilter::Unknown => value.is_none(),
    }
}

// ===================== CS status text helpers =====================

/// Port of `CsPremierScoreResult.DisplayText` (localized, as written into history).
pub fn cs_score_display_text(score: &CsPremierScoreResult) -> String {
    if score.has_premier_score() {
        if let Some(ranking) = score.premier_ranking.as_ref() {
            return tf(
                "Account_Score_WithWins_Format",
                &[ranking.rank_id.to_string(), ranking.wins.to_string()],
            );
        }
    }
    t("Cs_Premier_NoScore")
}

/// Port of `CsPremierScoreResult.CooldownText` as used by `StatusText`.
pub fn cs_score_cooldown_text(score: &CsPremierScoreResult) -> String {
    format_cooldown_text(
        score.penalty_seconds,
        score.penalty_reason,
        &t("Cs_Unknown_GcNoResponse"),
    )
}

/// Port of `CsPremierScoreResult.StatusText` (localized, as written into history).
pub fn cs_score_status_text(score: &CsPremierScoreResult) -> String {
    let mut restrictions: Vec<String> = Vec::new();
    if score.is_gc_vac_banned() {
        restrictions.push(t("Cs_Premier_Restriction_GcVac"));
    }
    if score.has_cooldown() {
        let seconds = score.penalty_seconds.unwrap_or(0);
        let kind = if seconds > 365u32 * 86400u32 {
            t("Cs_Premier_Cooldown_LongBan")
        } else {
            t("Cs_Premier_Cooldown_Normal")
        };
        restrictions.push(tf(
            "Cs_Premier_Restriction_Format",
            &[kind, cs_score_cooldown_text(score)],
        ));
    }

    if !restrictions.is_empty() {
        return restrictions.join(&t("Cs_Premier_Restriction_Separator"));
    }

    if score.has_cooldown_data() {
        t("Cs_Premier_NoRestrictions")
    } else {
        t("Cs_Premier_CooldownUnknown")
    }
}

// ===================== Account history document / JSON compatibility =====================

fn default_history_version() -> i32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountHistoryDocument {
    #[serde(default = "default_history_version")]
    pub version: i32,
    #[serde(default)]
    pub accounts: Vec<SteamAccountHistoryItem>,
}

impl Default for AccountHistoryDocument {
    fn default() -> Self {
        Self { version: 1, accounts: Vec::new() }
    }
}

/// Dedup key matching C# `AccountHistoryService.GetAccountKey`.
pub fn get_account_key(account: &SteamAccountHistoryItem) -> String {
    if account.steam_id.trim().is_empty() {
        format!("name:{}", account.account_name)
    } else {
        format!("id:{}", account.steam_id)
    }
}

fn eq_ignore_case(a: &str, b: &str) -> bool {
    // C# StringComparison.OrdinalIgnoreCase; Unicode-aware lowercasing is close enough here.
    crate::util::eq_ignore_case_unicode(a, b)
}

fn lower_account_key(account: &SteamAccountHistoryItem) -> String {
    let (prefix, value) = if account.steam_id.trim().is_empty() {
        ("name:", account.account_name.as_str())
    } else {
        ("id:", account.steam_id.as_str())
    };
    let mut out = String::with_capacity(prefix.len() + value.len());
    out.push_str(prefix);
    if value.is_ascii() {
        out.push_str(&value.to_ascii_lowercase());
    } else {
        out.extend(value.chars().flat_map(char::to_lowercase));
    }
    out
}

fn is_blank(value: &str) -> bool {
    value.trim().is_empty()
}

fn find_existing_index(accounts: &[SteamAccountHistoryItem], steam_id: &str, account_name: &str) -> Option<usize> {
    if !is_blank(steam_id) {
        if let Some(index) = accounts
            .iter()
            .position(|account| eq_ignore_case(&account.steam_id, steam_id))
        {
            return Some(index);
        }
    }
    accounts
        .iter()
        .position(|account| eq_ignore_case(&account.account_name, account_name))
}

fn normalize_accounts(accounts: Vec<SteamAccountHistoryItem>) -> Vec<SteamAccountHistoryItem> {
    // Group by account key (case-insensitive), choose the newest LastLoginAt per group
    // (first occurrence wins on ties, matching LINQ OrderByDescending().First()), then
    // sort groups newest-first (stable).
    let mut groups: Vec<(String, SteamAccountHistoryItem)> = Vec::new();
    for account in accounts {
        if is_blank(&account.account_name) || is_blank(&account.steam_token) {
            continue;
        }
        let key = lower_account_key(&account);
        if let Some((_, existing)) = groups.iter_mut().find(|(k, _)| *k == key) {
            if account.last_login_at > existing.last_login_at {
                *existing = account;
            }
        } else {
            groups.push((key, account));
        }
    }

    let mut normalized: Vec<SteamAccountHistoryItem> = groups.into_iter().map(|(_, a)| a).collect();
    normalized.sort_by(|a, b| b.last_login_at.cmp(&a.last_login_at));
    normalized
}

fn canonicalize_history_document(value: Value) -> std::result::Result<Value, String> {
    let Value::Object(root) = value else {
        return Err("invalid account history document".into());
    };

    let mut out = Map::new();
    let mut accounts_value: Option<Value> = None;

    for (key, val) in root {
        match key.to_ascii_lowercase().as_str() {
            "version" => {
                if !val.is_null() {
                    out.insert("version".into(), val);
                }
            }
            "accounts" => accounts_value = Some(val),
            _ => {}
        }
    }

    let accounts = match accounts_value {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => {
            let mut result = Vec::with_capacity(items.len());
            for item in items {
                result.push(canonicalize_history_item(item)?);
            }
            result
        }
        Some(_) => return Err("accounts must be an array".into()),
    };

    if !out.contains_key("version") {
        out.insert("version".into(), json!(1));
    }
    out.insert("accounts".into(), Value::Array(accounts));
    Ok(Value::Object(out))
}

fn canonicalize_history_item(value: Value) -> std::result::Result<Value, String> {
    let Value::Object(obj) = value else {
        return Err("account entry must be an object".into());
    };

    let mut out = Map::new();
    for (key, val) in obj {
        let lower = key.to_ascii_lowercase();
        let canonical = match lower.as_str() {
            "accountname" => "accountName",
            "steamid" => "steamId",
            _ if lower.ends_with("token") => "steamToken",
            "personaname" => "personaName",
            "avatarurl" => "avatarUrl",
            "avatarpath" => "avatarPath",
            "lastloginat" => "lastLoginAt",
            "tokenexpiresat" => "tokenExpiresAt",
            "competitivescore" => "competitiveScore",
            "accountstatus" => "accountStatus",
            "jwtavailable" => "jwtAvailable",
            "jwtstatus" => "jwtStatus",
            "jwtvalidatedat" => "jwtValidatedAt",
            "premierscore" => "premierScore",
            "premierwins" => "premierWins",
            "premierscoreupdatedat" => "premierScoreUpdatedAt",
            "cooldownseconds" => "cooldownSeconds",
            "cooldownreason" => "cooldownReason",
            "gcvacbanned" => "gcVacBanned",
            "csplayerlevel" => "csPlayerLevel",
            "incsmatch" => "inCsMatch",
            "cs2ischina" => "cs2IsChina",
            "csstatusupdatedat" => "csStatusUpdatedAt",
            "note" => "note",
            "groupids" => "groupIds",
            _ => continue,
        };

        let cleaned = match canonical {
            "accountName" | "steamId" | "steamToken" if val.is_null() => Value::String(String::new()),
            "groupIds" => match val {
                Value::Null => Value::Array(Vec::new()),
                Value::Array(items) => Value::Array(
                    items
                        .into_iter()
                        .filter_map(|entry| match entry {
                            Value::String(s) => Some(Value::String(s)),
                            _ => None,
                        })
                        .collect(),
                ),
                other => other,
            },
            _ => val,
        };
        out.insert(canonical.to_string(), cleaned);
    }

    Ok(Value::Object(out))
}

fn with_parent(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

#[cfg(windows)]
fn replace_file_windows(replacement: &Path, replaced: &Path, backup: Option<&Path>) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn ReplaceFileW(
            lpReplacedFileName: *const u16,
            lpReplacementFileName: *const u16,
            lpBackupFileName: *const u16,
            dwReplaceFlags: u32,
            lpExclude: *mut std::ffi::c_void,
            lpReserved: *mut std::ffi::c_void,
        ) -> i32;
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    let replaced_w = wide(replaced);
    let replacement_w = wide(replacement);
    let backup_w = backup.map(wide);
    let backup_ptr = backup_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());

    // REPLACEFILE_IGNORE_MERGE_ERRORS = 0x2 (matches File.Replace ignoreMetadataErrors: true)
    let ok = unsafe {
        ReplaceFileW(
            replaced_w.as_ptr(),
            replacement_w.as_ptr(),
            backup_ptr,
            0x0000_0002,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok != 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn move_overwrite(temp: &Path, dest: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        if dest.exists() {
            if replace_file_windows(temp, dest, None).is_ok() {
                return Ok(());
            }
            match fs::remove_file(dest) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            return fs::rename(temp, dest);
        }
    }
    fs::rename(temp, dest)
}

// ===================== Profile fetch / avatar helpers =====================

struct SteamProfileData {
    persona_name: Option<String>,
    avatar_url: Option<String>,
}

fn percent_encode_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &byte in input.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

fn decode_xml_entities(input: &str) -> String {
    let mut out = input
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'");
    out = out.replace("&amp;", "&");
    out
}

fn extract_xml_element(xml: &str, tag: &str) -> Option<String> {
    let pattern = format!(r"(?s)<{tag}(?:\s[^>]*)?>(.*?)</{tag}\s*>");
    let re = Regex::new(&pattern).ok()?;
    let caps = re.captures(xml)?;
    let raw = caps.get(1)?.as_str().trim();
    if let Some(inner) = raw
        .strip_prefix("<![CDATA[")
        .and_then(|s| s.strip_suffix("]]>"))
    {
        Some(inner.to_string())
    } else {
        Some(decode_xml_entities(raw))
    }
}

fn looks_like_image(bytes: &[u8]) -> bool {
    bytes.len() >= 4
        && ((bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF)
            || (bytes[0] == 0x89 && bytes[1] == 0x50 && bytes[2] == 0x4E && bytes[3] == 0x47)
            || (bytes[0] == 0x47 && bytes[1] == 0x49 && bytes[2] == 0x46))
}

fn safe_avatar_key(steam_id: &str, account_name: &str) -> String {
    let value = if steam_id.trim().is_empty() { account_name } else { steam_id };
    let mut cleaned = String::with_capacity(value.len());
    for ch in value.chars() {
        let invalid = matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            || (ch as u32) < 32;
        cleaned.push(if invalid { '_' } else { ch });
    }
    if cleaned.trim().is_empty() {
        "unknown".into()
    } else {
        cleaned
    }
}

fn try_delete_file(path: Option<&str>) {
    let Some(path) = path else { return };
    if path.trim().is_empty() {
        return;
    }
    let path = Path::new(path);
    if path.exists() {
        let _ = fs::remove_file(path);
    }
}

async fn try_delete_file_async(path: &Path) {
    if path.exists() {
        let _ = tokio::fs::remove_file(path).await;
    }
}

// ===================== AccountHistoryService =====================

#[derive(Debug)]
pub struct AccountHistoryService {
    app_folder: PathBuf,
    history_folder: PathBuf,
    history_file: PathBuf,
    avatar_folder: PathBuf,
    file_gate: Mutex<()>,
    http: reqwest::Client,
}

impl Default for AccountHistoryService {
    fn default() -> Self {
        Self::new()
    }
}

impl AccountHistoryService {
    pub fn new() -> Self {
        let app_folder = app_data_dir();
        let history_folder = app_folder.join("history");
        let history_file = history_folder.join("accounts.json");
        let avatar_folder = app_folder.join("avatars");
        let http = reqwest::Client::builder()
            .timeout(HTTP_TIMEOUT)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { app_folder, history_folder, history_file, avatar_folder, file_gate: Mutex::new(()), http }
    }

    pub fn app_folder_path(&self) -> &Path {
        &self.app_folder
    }

    pub fn history_folder_path(&self) -> &Path {
        &self.history_folder
    }

    pub fn history_file_path(&self) -> &Path {
        &self.history_file
    }

    pub fn avatar_folder_path(&self) -> &Path {
        &self.avatar_folder
    }

    /// Static helper equivalent to C# `AccountHistoryService.GetAccountKey`.
    pub fn get_account_key(account: &SteamAccountHistoryItem) -> String {
        get_account_key(account)
    }

    fn lock_gate(&self) -> MutexGuard<'_, ()> {
        self.file_gate.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// C# `Load()`: read-only failures degrade to an empty list (logged).
    /// Returns a `Result` for callers that want to display errors; this implementation
    /// still degrades to `Ok(Vec::new())` just like C# `ReadDocument()`.
    pub fn load(&self) -> std::result::Result<Vec<SteamAccountHistoryItem>, String> {
        match self.read_document_for_write() {
            Ok(document) => Ok(normalize_accounts(document.accounts)),
            Err(error) => {
                log_error(format!("读取账号历史失败，按空文档降级（只读场景）。：{}", error));
                Ok(Vec::new())
            }
        }
    }

    pub async fn get_profile_preview_async(
        &self,
        account_name: &str,
        steam_id: &str,
        steam_token: &str,
        token_expires_at: Option<DateTime<Local>>,
    ) -> Option<SteamAccountHistoryItem> {
        let profile = self.try_get_steam_profile(steam_id).await?;
        let avatar_path = match profile.avatar_url.as_deref() {
            Some(url) if !is_blank(url) => {
                self.try_download_avatar(steam_id, account_name, url).await
            }
            _ => None,
        };
        Some(SteamAccountHistoryItem {
            account_name: account_name.to_string(),
            steam_id: steam_id.to_string(),
            steam_token: steam_token.to_string(),
            token_expires_at,
            persona_name: profile.persona_name,
            avatar_url: profile.avatar_url,
            avatar_path,
            ..Default::default()
        })
    }

    pub async fn save_login_async(
        &self,
        account_name: &str,
        steam_id: &str,
        steam_token: &str,
        token_expires_at: Option<DateTime<Local>>,
        prefetched_persona_name: Option<&str>,
        prefetched_avatar_url: Option<&str>,
        prefetched_avatar_path: Option<&str>,
    ) -> Result<()> {
        let account_name = account_name.trim().to_string();
        let steam_id = steam_id.trim().to_string();
        let steam_token = steam_token.trim().to_string();

        if account_name.is_empty() {
            return Err(anyhow!(t("Account_Error_AccountNameEmpty")));
        }
        if steam_token.is_empty() {
            return Err(anyhow!(t("Account_Error_TokenEmpty")));
        }

        let prefetched_persona_name = prefetched_persona_name.map(|s| s.to_string());
        let prefetched_avatar_path = prefetched_avatar_path.map(|s| s.to_string());

        let need_persona = prefetched_persona_name.is_none();
        let need_avatar = prefetched_avatar_path.is_none();
        let mut avatar_url = prefetched_avatar_url
            .filter(|s| !is_blank(s))
            .map(|s| s.to_string());
        let need_profile_fetch = need_persona || (need_avatar && avatar_url.is_none());
        let skip_network = !need_profile_fetch && !need_avatar;

        // Critical section 1: basic fields + prefetched profile merge.
        {
            let _guard = self.lock_gate();
            let mut document = self.read_document_for_write()?;
            let index = match find_existing_index(&document.accounts, &steam_id, &account_name) {
                Some(index) => index,
                None => {
                    document.accounts.push(SteamAccountHistoryItem::default());
                    document.accounts.len() - 1
                }
            };
            let item = &mut document.accounts[index];
            item.account_name = account_name.clone();
            item.steam_id = steam_id.clone();
            item.steam_token = steam_token.clone();
            item.token_expires_at = token_expires_at;
            item.last_login_at = Local::now();

            if let Some(persona) = prefetched_persona_name.as_deref().filter(|s| !is_blank(s)) {
                item.persona_name = Some(persona.to_string());
            }
            if let Some(url) = avatar_url.as_deref() {
                item.avatar_url = Some(url.to_string());
            }
            if let Some(path) = prefetched_avatar_path.as_deref().filter(|s| !is_blank(s)) {
                item.avatar_path = Some(path.to_string());
            }

            document.accounts = normalize_accounts(document.accounts);
            self.write_document(&document).map_err(anyhow::Error::msg)?;
        }

        if skip_network {
            return Ok(());
        }

        // Network requests happen outside the file lock.
        let profile = if need_profile_fetch {
            self.try_get_steam_profile(&steam_id).await
        } else {
            None
        };

        let persona_name = if need_persona {
            profile.as_ref().and_then(|p| p.persona_name.clone())
        } else {
            prefetched_persona_name.clone()
        };
        if avatar_url.is_none() {
            avatar_url = profile.as_ref().and_then(|p| p.avatar_url.clone());
        }

        let mut avatar_path = prefetched_avatar_path.clone();
        if need_avatar {
            if let Some(url) = avatar_url.as_deref().filter(|s| !is_blank(s)) {
                avatar_path = self.try_download_avatar(&steam_id, &account_name, url).await;
            }
        }

        let has_persona = persona_name.as_deref().is_some_and(|s| !is_blank(s));
        let has_avatar_url = avatar_url.as_deref().is_some_and(|s| !is_blank(s));
        let has_avatar_path = avatar_path.as_deref().is_some_and(|s| !is_blank(s));
        if !has_persona && !has_avatar_url && !has_avatar_path {
            return Ok(());
        }

        // Critical section 2: re-read and merge only profile/avatar fields.
        {
            let _guard = self.lock_gate();
            let mut document = self.read_document_for_write()?;
            let Some(index) = find_existing_index(&document.accounts, &steam_id, &account_name) else {
                return Ok(());
            };
            let item = &mut document.accounts[index];
            if has_persona {
                if let Some(persona) = persona_name.as_deref() {
                    item.persona_name = Some(persona.to_string());
                }
            }
            if has_avatar_url {
                if let Some(url) = avatar_url.as_deref() {
                    item.avatar_url = Some(url.to_string());
                }
            }
            if has_avatar_path {
                if let Some(path) = avatar_path.as_deref() {
                    item.avatar_path = Some(path.to_string());
                }
            }
            document.accounts = normalize_accounts(document.accounts);
            self.write_document(&document).map_err(anyhow::Error::msg)?;
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn save_cs_account_status(
        &self,
        account_name: &str,
        steam_id: &str,
        steam_token: &str,
        token_expires_at: Option<DateTime<Local>>,
        score: &CsPremierScoreResult,
        jwt_validation: &SteamTokenOnlineValidationResult,
        persona_name: Option<&str>,
        avatar_url: Option<&str>,
        avatar_path: Option<&str>,
    ) -> Result<()> {
        let account_name = account_name.trim();
        let steam_id = steam_id.trim();
        let steam_token = steam_token.trim();

        if is_blank(account_name) || is_blank(steam_id) || is_blank(steam_token) {
            return Ok(());
        }

        let display_text = cs_score_display_text(score);
        let status_text = cs_score_status_text(score);

        let _guard = self.lock_gate();
        let mut document = self.read_document_for_write()?;
        let index = match find_existing_index(&document.accounts, steam_id, account_name) {
            Some(index) => index,
            None => {
                let item = SteamAccountHistoryItem {
                    account_name: account_name.to_string(),
                    steam_id: steam_id.to_string(),
                    steam_token: steam_token.to_string(),
                    token_expires_at,
                    ..Default::default()
                };
                document.accounts.push(item);
                document.accounts.len() - 1
            }
        };

        let item = &mut document.accounts[index];
        item.account_name = account_name.to_string();
        item.steam_id = steam_id.to_string();
        item.steam_token = steam_token.to_string();
        item.token_expires_at = token_expires_at;
        item.competitive_score = Some(display_text);
        item.account_status = Some(status_text);
        item.jwt_available = Some(jwt_validation.is_valid);
        item.jwt_status = Some(if jwt_validation.is_valid {
            t("Account_Jwt_Valid")
        } else {
            t("Account_Jwt_Invalid")
        });
        item.jwt_validated_at = Some(Local::now());
        item.premier_score = score.premier_ranking.as_ref().map(|r| r.rank_id as i32);
        item.premier_wins = score.premier_ranking.as_ref().map(|r| r.wins as i32);
        item.premier_score_updated_at = Some(Local::now());
        item.cooldown_seconds = score.penalty_seconds;
        item.cooldown_reason = score.penalty_reason;
        item.gc_vac_banned = score.gc_vac_banned_or_unknown();
        item.cs_player_level = score.player_level;
        item.in_cs_match = Some(score.in_match);
        item.cs2_is_china = score.cs2_is_china;
        item.cs_status_updated_at = Some(Local::now());

        if let Some(persona) = persona_name.filter(|s| !is_blank(s)) {
            item.persona_name = Some(persona.to_string());
        }
        if let Some(url) = avatar_url.filter(|s| !is_blank(s)) {
            item.avatar_url = Some(url.to_string());
        }
        if let Some(path) = avatar_path.filter(|s| !is_blank(s)) {
            item.avatar_path = Some(path.to_string());
        }

        document.accounts = normalize_accounts(document.accounts);
        self.write_document(&document).map_err(anyhow::Error::msg)?;
        Ok(())
    }

    pub fn update_profile_locally(
        &self,
        steam_id: &str,
        persona_name: Option<&str>,
        avatar_image_source_path: Option<&str>,
    ) -> Result<()> {
        let steam_id = steam_id.trim();
        if steam_id.is_empty() {
            return Ok(());
        }

        let mut avatar_path: Option<String> = None;
        if let Some(source) = avatar_image_source_path.filter(|s| !is_blank(s)) {
            let source_path = Path::new(source);
            if source_path.is_file() {
                let copy_result = (|| -> std::io::Result<PathBuf> {
                    fs::create_dir_all(&self.avatar_folder)?;
                    let dest = self
                        .avatar_folder
                        .join(format!("{}.jpg", safe_avatar_key(steam_id, steam_id)));
                    let temp = with_parent(
                        &dest,
                        &format!(".{}.tmp", uuid::Uuid::new_v4().simple()),
                    );
                    if let Err(e) = fs::copy(source_path, &temp) {
                        let _ = fs::remove_file(&temp);
                        return Err(e);
                    }
                    if let Err(e) = move_overwrite(&temp, &dest) {
                        let _ = fs::remove_file(&temp);
                        return Err(e);
                    }
                    Ok(dest)
                })();
                match copy_result {
                    Ok(dest) => avatar_path = Some(dest.to_string_lossy().into_owned()),
                    Err(e) => {
                        log_warn(format!("复制个性化头像到头像库失败：{}", e));
                    }
                }
            }
        }

        let has_persona = persona_name.is_some_and(|s| !is_blank(s));
        if !has_persona && avatar_path.is_none() {
            return Ok(());
        }

        let _guard = self.lock_gate();
        let mut document = self.read_document_for_write()?;
        let Some(item) = document
            .accounts
            .iter_mut()
            .find(|account| eq_ignore_case(&account.steam_id, steam_id))
        else {
            return Ok(());
        };

        if let Some(persona) = persona_name.filter(|s| !is_blank(s)) {
            item.persona_name = Some(persona.trim().to_string());
        }
        if let Some(path) = avatar_path {
            item.avatar_path = Some(path);
        }

        document.accounts = normalize_accounts(document.accounts);
        self.write_document(&document).map_err(anyhow::Error::msg)?;
        Ok(())
    }

    pub fn set_note(&self, account: &SteamAccountHistoryItem, note: Option<&str>) -> Result<()> {
        let normalized = note.filter(|s| !is_blank(s)).map(|s| s.trim().to_string());

        let _guard = self.lock_gate();
        let mut document = self.read_document_for_write()?;
        let Some(index) =
            find_existing_index(&document.accounts, &account.steam_id, &account.account_name)
        else {
            return Ok(());
        };
        document.accounts[index].note = normalized;
        document.accounts = normalize_accounts(document.accounts);
        self.write_document(&document).map_err(anyhow::Error::msg)?;
        Ok(())
    }

    pub fn set_group_membership(
        &self,
        accounts: &[SteamAccountHistoryItem],
        group_id: &str,
        is_member: bool,
    ) -> Result<usize> {
        if accounts.is_empty() || is_blank(group_id) {
            return Ok(0);
        }

        let keys: HashSet<String> = accounts.iter().map(lower_account_key).collect();
        let mut changed = 0usize;

        let _guard = self.lock_gate();
        let mut document = self.read_document_for_write()?;
        for item in &mut document.accounts {
            if !keys.iter().any(|k| item.key_matches(k)) {
                continue;
            }
            if is_member {
                if !item.group_ids.iter().any(|g| g == group_id) {
                    item.group_ids.push(group_id.to_string());
                    changed += 1;
                }
            } else if let Some(pos) = item.group_ids.iter().position(|g| g == group_id) {
                item.group_ids.remove(pos);
                changed += 1;
            }
        }

        if changed > 0 {
            document.accounts = normalize_accounts(document.accounts);
            self.write_document(&document).map_err(anyhow::Error::msg)?;
        }
        Ok(changed)
    }

    pub fn remove_group_from_all_accounts(&self, group_id: &str) -> Result<usize> {
        if is_blank(group_id) {
            return Ok(0);
        }

        let mut changed = 0usize;
        let _guard = self.lock_gate();
        let mut document = self.read_document_for_write()?;
        for item in &mut document.accounts {
            if let Some(pos) = item.group_ids.iter().position(|g| g == group_id) {
                item.group_ids.remove(pos);
                changed += 1;
            }
        }

        if changed > 0 {
            document.accounts = normalize_accounts(document.accounts);
            self.write_document(&document).map_err(anyhow::Error::msg)?;
        }
        Ok(changed)
    }

    pub fn import_accounts(&self, entries: &[AccountImportEntry]) -> Result<(usize, usize)> {
        let _guard = self.lock_gate();
        let mut document = self.read_document_for_write()?;
        let mut added = 0usize;
        let mut updated = 0usize;

        for entry in entries {
            let account_name = entry.account_name.trim();
            let steam_id = entry.steam_id.trim();
            let steam_token = entry.steam_token.trim();
            if is_blank(account_name) || is_blank(steam_token) {
                continue;
            }

            let index = match find_existing_index(&document.accounts, steam_id, account_name) {
                Some(index) => {
                    updated += 1;
                    index
                }
                None => {
                    document.accounts.push(SteamAccountHistoryItem::default());
                    added += 1;
                    document.accounts.len() - 1
                }
            };

            let item = &mut document.accounts[index];
            item.account_name = account_name.to_string();
            item.steam_id = steam_id.to_string();
            item.steam_token = steam_token.to_string();
            item.token_expires_at = entry.token_expires_at;
        }

        document.accounts = normalize_accounts(document.accounts);
        self.write_document(&document).map_err(anyhow::Error::msg)?;
        Ok((added, updated))
    }

    pub async fn refresh_profiles_async(&self, steam_ids: &[String]) -> Result<usize> {
        let mut seen: HashSet<String> = HashSet::new();
        let mut distinct_ids: Vec<String> = Vec::new();
        for steam_id in steam_ids {
            if is_blank(steam_id) {
                continue;
            }
            let trimmed = steam_id.trim();
            let key = trimmed.to_lowercase();
            if seen.insert(key) {
                distinct_ids.push(trimmed.to_string());
            }
        }
        if distinct_ids.is_empty() {
            return Ok(0);
        }

        // Snapshot current profile fields for optimistic concurrency checks (read-only:
        // read errors degrade to an empty document, matching C# ReadDocument()).
        let baseline: HashMap<String, (Option<String>, Option<String>)> = {
            let _guard = self.lock_gate();
            self.read_document()
                .accounts
                .into_iter()
                .map(|a| (a.steam_id.to_lowercase(), (a.persona_name, a.avatar_url)))
                .collect()
        };

        // Throttle network fetch to 4 concurrent tasks (separate from the file gate).
        let semaphore = tokio::sync::Semaphore::new(MAX_PROFILE_FETCH_CONCURRENCY);
        let results: Vec<(String, Option<SteamProfileData>, Option<String>)> =
            futures_util::future::join_all(distinct_ids.iter().map(|steam_id| {
                let semaphore = &semaphore;
                async move {
                    let _permit = semaphore.acquire().await.ok();
                    let profile = self.try_get_steam_profile(steam_id).await;
                    let avatar_path = match profile
                        .as_ref()
                        .and_then(|p| p.avatar_url.as_deref())
                        .filter(|url| !is_blank(url))
                    {
                        Some(url) => self.try_download_avatar(steam_id, steam_id, url).await,
                        None => None,
                    };
                    (steam_id.clone(), profile, avatar_path)
                }
            }))
            .await;

        let _guard = self.lock_gate();
        let mut document = self.read_document_for_write()?;
        let mut updated_count = 0usize;

        for (steam_id, profile, avatar_path) in results {
            let Some(profile) = profile else { continue };
            let Some(item) = document
                .accounts
                .iter_mut()
                .find(|account| eq_ignore_case(&account.steam_id, &steam_id))
            else {
                continue;
            };

            let (snap_persona, snap_avatar_url) = baseline
                .get(&steam_id.to_lowercase())
                .cloned()
                .unwrap_or((None, None));
            let mut wrote = false;

            if let Some(persona) = profile.persona_name.as_deref().filter(|s| !is_blank(s)) {
                if item.persona_name == snap_persona {
                    item.persona_name = Some(persona.to_string());
                    wrote = true;
                }
            }

            if let Some(url) = profile.avatar_url.as_deref().filter(|s| !is_blank(s)) {
                if item.avatar_url == snap_avatar_url {
                    let url_changed = match item.avatar_url.as_deref() {
                        Some(existing) => !eq_ignore_case(existing, url),
                        None => true,
                    };
                    item.avatar_url = Some(url.to_string());
                    if let Some(path) = avatar_path.as_deref() {
                        item.avatar_path = Some(path.to_string());
                    } else if url_changed {
                        item.avatar_path = None;
                    }
                    wrote = true;
                }
            }

            if wrote {
                updated_count += 1;
            }
        }

        if updated_count > 0 {
            document.accounts = normalize_accounts(document.accounts);
            self.write_document(&document).map_err(anyhow::Error::msg)?;
        }
        Ok(updated_count)
    }

    pub fn delete_accounts(&self, accounts: &[SteamAccountHistoryItem]) -> Result<usize> {
        if accounts.is_empty() {
            return Ok(0);
        }

        let keys: HashSet<String> = accounts.iter().map(lower_account_key).collect();

        let removed = {
            let _guard = self.lock_gate();
            let mut document = self.read_document_for_write()?;
            let before = document.accounts.len();
            document
                .accounts
                .retain(|account| !keys.iter().any(|k| account.key_matches(k)));
            let removed = before - document.accounts.len();
            document.accounts = normalize_accounts(document.accounts);
            self.write_document(&document).map_err(anyhow::Error::msg)?;
            removed
        };

        for account in accounts {
            try_delete_file(account.avatar_path.as_deref());
        }
        Ok(removed)
    }

    pub fn clear_all(&self) -> Result<usize> {
        let count = {
            let _guard = self.lock_gate();
            let document = self.read_document();
            let count = normalize_accounts(document.accounts).len();
            self.write_document(&AccountHistoryDocument::default())
                .map_err(anyhow::Error::msg)?;
            count
        };

        if let Ok(entries) = fs::read_dir(&self.avatar_folder) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    let _ = fs::remove_file(path);
                }
            }
        }
        Ok(count)
    }

    // ---------- persistence helpers ----------

    fn read_document(&self) -> AccountHistoryDocument {
        match self.read_document_for_write() {
            Ok(document) => document,
            Err(error) => {
                log_error(format!("读取账号历史失败，按空文档降级（只读场景）。：{}", error));
                AccountHistoryDocument::default()
            }
        }
    }

    fn read_document_for_write(&self) -> Result<AccountHistoryDocument> {
        if !self.history_file.exists() {
            return Ok(AccountHistoryDocument::default());
        }
        let parsed = (|| -> std::result::Result<AccountHistoryDocument, String> {
            let text = fs::read_to_string(&self.history_file).map_err(|e| e.to_string())?;
            let value: Value =
                serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
            let sanitized = canonicalize_history_document(value)?;
            serde_json::from_value::<AccountHistoryDocument>(sanitized).map_err(|e| e.to_string())
        })();
        match parsed {
            Ok(document) => Ok(document),
            Err(detail) => {
                log_error(format!(
                    "账号历史文件存在但无法读取，已中止本次保存以避免覆盖丢失数据。：{}",
                    detail
                ));
                Err(anyhow!(t("Account_Error_HistoryFileUnreadable")))
            }
        }
    }

    fn write_document(&self, document: &AccountHistoryDocument) -> std::result::Result<(), String> {
        fs::create_dir_all(&self.history_folder).map_err(|e| e.to_string())?;
        let json = serde_json::to_string_pretty(document).map_err(|e| e.to_string())?;
        let temp_path = with_parent(
            &self.history_file,
            &format!(".{}.tmp", uuid::Uuid::new_v4().simple()),
        );

        let result = (|| -> std::result::Result<(), String> {
            fs::write(&temp_path, json.as_bytes()).map_err(|e| e.to_string())?;
            let backup_path = with_parent(&self.history_file, ".bak");

            if self.history_file.exists() {
                #[cfg(windows)]
                {
                    replace_file_windows(&temp_path, &self.history_file, Some(&backup_path))
                        .map_err(|e| e.to_string())?;
                }
                #[cfg(not(windows))]
                {
                    if backup_path.exists() {
                        fs::remove_file(&backup_path).map_err(|e| e.to_string())?;
                    }
                    fs::rename(&self.history_file, &backup_path).map_err(|e| e.to_string())?;
                    if let Err(e) = fs::rename(&temp_path, &self.history_file) {
                        let _ = fs::rename(&backup_path, &self.history_file);
                        return Err(e.to_string());
                    }
                }
            } else {
                fs::rename(&temp_path, &self.history_file).map_err(|e| e.to_string())?;
            }
            Ok(())
        })();

        if let Err(error) = result {
            let _ = fs::remove_file(&temp_path);
            return Err(error);
        }
        Ok(())
    }

    // ---------- network helpers ----------

    async fn try_get_steam_profile(&self, steam_id: &str) -> Option<SteamProfileData> {
        if is_blank(steam_id) {
            return None;
        }

        let encoded_id = percent_encode_segment(steam_id.trim());
        let ticks = Utc::now()
            .timestamp_nanos_opt()
            .map(|n| 621_355_968_000_000_000i64.saturating_add(n / 100))
            .unwrap_or(0);
        let url = format!(
            "https://steamcommunity.com/profiles/{}?xml=1&nc={}",
            encoded_id, ticks
        );

        let response = match self.http.get(&url).send().await {
            Ok(response) => response,
            Err(error) => {
                if error.is_timeout() {
                    log_warn(format!("抓取 Steam 资料超时（{}）。", steam_id));
                } else {
                    log_warn(format!("抓取 Steam 资料失败（{}）：{}", steam_id, error));
                }
                return None;
            }
        };

        if !response.status().is_success() {
            log_warn(format!(
                "抓取 Steam 资料失败（{}）：HTTP {}",
                steam_id,
                response.status()
            ));
            return None;
        }

        let xml = match response.text().await {
            Ok(text) => text,
            Err(error) => {
                if error.is_timeout() {
                    log_warn(format!("抓取 Steam 资料超时（{}）。", steam_id));
                } else {
                    log_warn(format!("抓取 Steam 资料失败（{}）：{}", steam_id, error));
                }
                return None;
            }
        };

        let trimmed = xml.trim_start_matches('\u{feff}').trim_start();
        let looks_like_xml = (trimmed.starts_with("<?xml") || trimmed.starts_with("<profile"))
            && trimmed.contains("<profile")
            && trimmed.contains("</profile>");
        if !looks_like_xml {
            // Non-XML HTML error page for nonexistent/banned accounts.
            log_warn(format!("Steam 资料响应非 XML（{}），已跳过。", steam_id));
            return None;
        }

        let persona_name = extract_xml_element(&xml, "steamID");
        let avatar_url = extract_xml_element(&xml, "avatarFull")
            .or_else(|| extract_xml_element(&xml, "avatarMedium"));
        Some(SteamProfileData { persona_name, avatar_url })
    }

    async fn try_download_avatar(
        &self,
        steam_id: &str,
        account_name: &str,
        avatar_url: &str,
    ) -> Option<String> {
        let url = reqwest::Url::parse(avatar_url).ok()?;
        if url.scheme() != "http" && url.scheme() != "https" {
            return None;
        }

        let response = self.http.get(url).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let bytes = response.bytes().await.ok()?;
        if bytes.is_empty() || !looks_like_image(&bytes) {
            return None;
        }

        if tokio::fs::create_dir_all(&self.avatar_folder).await.is_err() {
            return None;
        }
        let avatar_path = self
            .avatar_folder
            .join(format!("{}.jpg", safe_avatar_key(steam_id, account_name)));
        let temp_path = with_parent(
            &avatar_path,
            &format!(".{}.tmp", uuid::Uuid::new_v4().simple()),
        );

        if tokio::fs::write(&temp_path, &bytes).await.is_err() {
            try_delete_file_async(&temp_path).await;
            return None;
        }
        match move_overwrite(&temp_path, &avatar_path) {
            Ok(()) => Some(avatar_path.to_string_lossy().into_owned()),
            Err(_) => {
                try_delete_file_async(&temp_path).await;
                None
            }
        }
    }
}
