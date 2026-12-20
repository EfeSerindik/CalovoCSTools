use chrono::{DateTime, Local, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub fn default_theme() -> String {
    "Default".into()
}

pub fn default_proxy() -> String {
    "direct".into()
}

/// 一套 CS2 配装：两个阵营各自的「数字槽位 -> itemdef」。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CsLoadoutPreset {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub t: HashMap<u32, u32>,
    #[serde(default)]
    pub ct: HashMap<u32, u32>,
}

impl Default for CsLoadoutPreset {
    fn default() -> Self {
        Self::builtin_default()
    }
}

impl CsLoadoutPreset {
    pub fn builtin_default() -> Self {
        let t = HashMap::from([
            (2, 4), (3, 2), (4, 36), (5, 1), (6, 64),
            (8, 17), (9, 29), (10, 23), (11, 24), (12, 26),
            (14, 13), (15, 7), (16, 40), (17, 9), (18, 11),
        ]);
        let ct = HashMap::from([
            (2, 61), (3, 2), (4, 63), (5, 1), (6, 64),
            (8, 27), (9, 23), (10, 26), (11, 33), (12, 34),
            (14, 10), (15, 60), (16, 40), (17, 9), (18, 38),
        ]);
        Self { name: String::new(), t, ct }
    }

    pub fn slots_for(&self, counter_terrorist: bool) -> &HashMap<u32, u32> {
        if counter_terrorist { &self.ct } else { &self.t }
    }

    pub fn slots_for_mut(&mut self, counter_terrorist: bool) -> &mut HashMap<u32, u32> {
        if counter_terrorist { &mut self.ct } else { &mut self.t }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AccountGroup {
    #[serde(default = "new_group_id")]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub order: i32,
}

fn new_group_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

impl AccountGroup {
    pub fn new(name: impl Into<String>) -> Self {
        Self { id: new_group_id(), name: name.into(), order: 0 }
    }
}

/// 应用设置，持久化在 %AppData%\Calovo\settings.json。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default)]
    pub steam_install_path: Option<String>,
    #[serde(default = "CsLoadoutPreset::builtin_default")]
    pub loadout: CsLoadoutPreset,
    #[serde(default)]
    pub persona_name: Option<String>,
    #[serde(default)]
    pub profile_real_name: Option<String>,
    #[serde(default)]
    pub profile_summary: Option<String>,
    #[serde(default)]
    pub clear_alias_history_on_personalize: bool,
    #[serde(default)]
    pub groups: Vec<AccountGroup>,
    #[serde(default)]
    pub cs2_sync_on_login: bool,
    #[serde(default)]
    pub cs2_sync_source_steam_id: Option<String>,
    #[serde(default = "default_proxy")]
    pub update_proxy_site: String,
    /// Allow launching CS2 with the documented `-allow_third_party_software`
    /// compatibility flag (disables Trusted Mode restrictions for third-party DLLs).
    /// Disabled by default; does not bypass any anti-cheat protection.
    #[serde(default)]
    pub allow_third_party_software: bool,
    /// Locally saved Steam profile customization presets.
    #[serde(default)]
    pub customization_presets: Vec<ProfilePreset>,
}

/// A named snapshot of Steam profile fields for quick re-application.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ProfilePreset {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub persona_name: String,
    #[serde(default)]
    pub real_name: String,
    #[serde(default)]
    pub summary: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            language: None,
            theme: default_theme(),
            steam_install_path: None,
            loadout: CsLoadoutPreset::builtin_default(),
            persona_name: None,
            profile_real_name: None,
            profile_summary: None,
            clear_alias_history_on_personalize: false,
            groups: Vec::new(),
            cs2_sync_on_login: false,
            cs2_sync_source_steam_id: None,
            update_proxy_site: default_proxy(),
            allow_third_party_software: false,
            customization_presets: Vec::new(),
        }
    }
}

impl AppSettings {
    pub fn normalized(mut self) -> Self {
        self.update_proxy_site = match self.update_proxy_site.as_str() {
            "direct" | "gh-proxy.org" | "v4.gh-proxy.org" | "v6.gh-proxy.org" | "cdn.gh-proxy.org" => self.update_proxy_site,
            _ => "direct".into(),
        };
        self
    }
}

fn default_time() -> DateTime<Local> {
    Local.timestamp_opt(0, 0).single().unwrap_or_else(|| Utc::now().with_timezone(&Local))
}

/// 历史账号条目（accounts.json）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteamAccountHistoryItem {
    #[serde(default)]
    pub account_name: String,
    #[serde(default)]
    pub steam_id: String,
    #[serde(default)]
    pub eya_token: String,
    #[serde(default)]
    pub persona_name: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub avatar_path: Option<String>,
    #[serde(default = "default_time")]
    pub last_login_at: DateTime<Local>,
    #[serde(default)]
    pub token_expires_at: Option<DateTime<Local>>,
    #[serde(default)]
    pub competitive_score: Option<String>,
    #[serde(default)]
    pub account_status: Option<String>,
    #[serde(default)]
    pub jwt_available: Option<bool>,
    #[serde(default)]
    pub jwt_status: Option<String>,
    #[serde(default)]
    pub jwt_validated_at: Option<DateTime<Local>>,
    #[serde(default)]
    pub premier_score: Option<i32>,
    #[serde(default)]
    pub premier_wins: Option<i32>,
    #[serde(default)]
    pub premier_score_updated_at: Option<DateTime<Local>>,
    #[serde(default)]
    pub cooldown_seconds: Option<u32>,
    #[serde(default)]
    pub cooldown_reason: Option<u32>,
    #[serde(default)]
    pub gc_vac_banned: Option<bool>,
    #[serde(default)]
    pub cs_player_level: Option<i32>,
    #[serde(default)]
    pub in_cs_match: Option<bool>,
    #[serde(default)]
    pub cs2_is_china: Option<bool>,
    #[serde(default)]
    pub cs_status_updated_at: Option<DateTime<Local>>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub group_ids: Vec<String>,
    #[serde(skip)]
    pub is_selected: bool,
}

impl Default for SteamAccountHistoryItem {
    fn default() -> Self {
        Self {
            account_name: String::new(),
            steam_id: String::new(),
            eya_token: String::new(),
            persona_name: None,
            avatar_url: None,
            avatar_path: None,
            last_login_at: default_time(),
            token_expires_at: None,
            competitive_score: None,
            account_status: None,
            jwt_available: None,
            jwt_status: None,
            jwt_validated_at: None,
            premier_score: None,
            premier_wins: None,
            premier_score_updated_at: None,
            cooldown_seconds: None,
            cooldown_reason: None,
            gc_vac_banned: None,
            cs_player_level: None,
            in_cs_match: None,
            cs2_is_china: None,
            cs_status_updated_at: None,
            note: None,
            group_ids: Vec::new(),
            is_selected: false,
        }
    }
}

impl SteamAccountHistoryItem {
    /// Case-insensitive check against a key produced by `account_key` (or its
    /// lowercase form) without allocating.
    pub fn key_matches(&self, key: &str) -> bool {
        let (prefix, value) = if self.steam_id.trim().is_empty() {
            ("name:", self.account_name.as_str())
        } else {
            ("id:", self.steam_id.as_str())
        };
        let kb = key.as_bytes();
        if kb.len() < prefix.len() || !kb[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes()) {
            return false;
        }
        match std::str::from_utf8(&kb[prefix.len()..]) {
            Ok(rest) => crate::util::eq_ignore_case_unicode(rest, value),
            Err(_) => false,
        }
    }

    pub fn remaining_cooldown_seconds(&self) -> Option<u32> {
        let snapshot = self.cooldown_seconds?;
        if snapshot == 0 || snapshot > i32::MAX as u32 {
            return Some(snapshot);
        }
        let anchor = self.cs_status_updated_at.or(self.premier_score_updated_at)?;
        let elapsed = (Local::now() - anchor).num_seconds();
        let remaining = snapshot as i64 - elapsed;
        Some(if remaining <= 0 { 0 } else { remaining as u32 })
    }
}

/// 缓存免密登录账号（cached-login.json）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CachedSteamLoginAccount {
    #[serde(default)]
    pub account_name: String,
    #[serde(default)]
    pub steam_id: String,
    #[serde(default)]
    pub persona_name: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub avatar_path: Option<String>,
    #[serde(default = "default_time")]
    pub cached_at: DateTime<Local>,
    #[serde(default)]
    pub connect_cache_token: Option<String>,
}

impl CachedSteamLoginAccount {
    pub fn cache_key(&self) -> String {
        if self.steam_id.trim().is_empty() {
            format!("name:{}", self.account_name)
        } else {
            format!("id:{}", self.steam_id)
        }
    }

    /// Case-insensitive check against a key produced by `cache_key` without allocating.
    pub fn cache_key_matches(&self, key: &str) -> bool {
        let (prefix, value) = if self.steam_id.trim().is_empty() {
            ("name:", self.account_name.as_str())
        } else {
            ("id:", self.steam_id.as_str())
        };
        let kb = key.as_bytes();
        if kb.len() < prefix.len() || !kb[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes()) {
            return false;
        }
        match std::str::from_utf8(&kb[prefix.len()..]) {
            Ok(rest) => crate::util::eq_ignore_case_unicode(rest, value),
            Err(_) => false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct JwtTokenInfo {
    #[serde(skip)]
    pub steam_id: Option<String>,
    #[serde(skip)]
    pub expires_at: Option<DateTime<Local>>,
    #[serde(skip)]
    pub is_valid: bool,
    #[serde(skip)]
    pub status: String,
    #[serde(skip)]
    pub remaining_seconds: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JwtValidationResult {
    pub steam_id: String,
    pub expires_at: DateTime<Local>,
}

impl JwtValidationResult {
    pub fn remaining_seconds(&self) -> i64 {
        (self.expires_at - Local::now()).num_seconds()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LoginResult {
    pub account_name: String,
    pub steam_id: String,
    pub expires_at: DateTime<Local>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LoginResultInfo {
    pub steam_id: String,
    pub expires_at: DateTime<Local>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct SteamTokenOnlineValidationResult {
    pub is_valid: bool,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CsRankingInfo {
    #[serde(default)]
    pub rank_type_id: u32,
    #[serde(default)]
    pub rank_id: u32,
    #[serde(default)]
    pub wins: u32,
    #[serde(default)]
    pub map_id: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CsPremierScoreResult {
    #[serde(default)]
    pub steam_id: String,
    #[serde(default)]
    pub account_id: u32,
    #[serde(default)]
    pub premier_ranking: Option<CsRankingInfo>,
    #[serde(default)]
    pub rankings: Vec<CsRankingInfo>,
    #[serde(default)]
    pub penalty_seconds: Option<u32>,
    #[serde(default)]
    pub penalty_reason: Option<u32>,
    #[serde(default)]
    pub vac_banned: Option<i32>,
    #[serde(default)]
    pub player_level: Option<i32>,
    #[serde(default)]
    pub in_match: bool,
    #[serde(default)]
    pub cs2_is_china: Option<bool>,
}

impl CsPremierScoreResult {
    pub fn has_premier_score(&self) -> bool {
        self.premier_ranking.as_ref().is_some_and(|r| r.rank_id > 0)
    }
    pub fn has_cooldown_data(&self) -> bool { self.penalty_seconds.is_some() }
    pub fn has_cooldown(&self) -> bool {
        matches!(self.penalty_seconds, Some(s) if s > 0 && s <= i32::MAX as u32)
    }
    pub fn is_gc_vac_banned(&self) -> bool {
        matches!(self.vac_banned, Some(v) if v != 0)
    }
    pub fn gc_vac_banned_or_unknown(&self) -> Option<bool> {
        self.vac_banned.map(|v| v != 0)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CsLoadoutApplyResult {
    pub requested: usize,
    pub confirmed: usize,
    pub failures: Vec<String>,
}

impl CsLoadoutApplyResult {
    pub fn is_success(&self) -> bool {
        self.requested > 0 && self.confirmed == self.requested && self.failures.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GitHubUpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub latest_tag: String,
    pub is_update_available: bool,
    pub release_url: String,
    pub artifact_name: Option<String>,
    pub artifact_url: Option<String>,
    pub artifact_size: Option<u64>,
    pub artifact_type: Option<String>,
    pub artifact_sha256: Option<String>,
    pub changelog: Vec<String>,
    #[serde(skip)]
    pub checked_at: Option<DateTime<Local>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanguagePack {
    pub code: String,
    #[serde(default)]
    pub name: String,
    pub fallback: Option<String>,
    #[serde(default)]
    pub strings: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AccountImportEntry {
    #[serde(default)]
    pub account_name: String,
    #[serde(default)]
    pub eya_token: String,
    #[serde(default)]
    pub steam_id: String,
    #[serde(default)]
    pub token_expires_at: Option<DateTime<Local>>,
    #[serde(default)]
    pub token_is_valid: bool,
    #[serde(default)]
    pub token_status: String,
    #[serde(default)]
    pub already_exists: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InfoSeverity {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct StatusMessage {
    pub text: String,
    pub severity: InfoSeverity,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SteamPaths {
    pub install_path: String,
    pub local_vdf_path: String,
    pub config_path: String,
    pub userdata_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Cs2CfgFile {
    pub name: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Cs2CloudPushResult {
    pub ok: bool,
    pub pushed: i32,
    pub error: Option<String>,
    pub account_cloud_disabled: bool,
    pub partial_failed: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Cs2SettingsSource {
    pub steam_id_64: String,
    pub account_id: u32,
}

/// 数据根目录 %AppData%\Calovo
pub fn app_data_dir() -> std::path::PathBuf {
    std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Calovo")
}

pub fn now_utc() -> DateTime<Utc> { Utc::now() }
