//! Steam 登录配置读写、免密登录缓存与上号编排。
//!
//! 对应 C# 的：
//! - `Services/SteamConfigService.cs`
//! - `Services/SteamLoginCacheService.cs`
//! - `Services/SteamLoginService.cs`
//! - `Services/SteamAccountNameService.cs`

use crate::i18n::t;
use crate::models::{
    app_data_dir, CachedSteamLoginAccount, Cs2SettingsSource, LoginResult, SteamPaths,
};
use crate::settings::SettingsService;
use crate::steam_path::{ensure_steam_stopped, launch_steam_with_login, SteamPathCoordinator};
use crate::util::{
    dpapi_encrypt_to_hex, log_error, log_info, log_warn, steam_account_key, validate_jwt,
    vdf_ensure_object, vdf_get_object, vdf_get_string, vdf_load_or_empty, vdf_save, vdf_set_string,
    VdfObject, VdfValue,
};
use futures_util::StreamExt;
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

// ===================== 共用辅助 =====================

fn is_usable_account(account: &CachedSteamLoginAccount) -> bool {
    !account.account_name.trim().is_empty() && !account.steam_id.trim().is_empty()
}

fn get_path<'a>(root: &'a VdfObject, keys: &[&str]) -> Option<&'a VdfObject> {
    let mut current = root;
    for key in keys {
        current = vdf_get_object(current, key)?;
    }
    Some(current)
}

fn ensure_path<'a>(root: &'a mut VdfObject, keys: &[&str]) -> &'a mut VdfObject {
    let mut current = root;
    for key in keys {
        current = vdf_ensure_object(current, key);
    }
    current
}

fn file_length(path: &Path) -> i64 {
    fs::metadata(path)
        .map(|meta| meta.len() as i64)
        .unwrap_or(-1)
}

// ===================== SteamConfigService =====================

/// config.vdf / loginusers.vdf / local.vdf 的读写与账号解析。
#[derive(Debug, Clone, Copy, Default)]
pub struct SteamConfigService;

impl SteamConfigService {
    pub fn new() -> Self {
        Self
    }

    pub fn get_login_accounts(&self, paths: &SteamPaths) -> Vec<CachedSteamLoginAccount> {
        let config_dir = Path::new(&paths.config_path);
        let login_users_path = config_dir.join("loginusers.vdf");
        let login_users = vdf_load_or_empty(&login_users_path);
        let mut accounts: Vec<CachedSteamLoginAccount> = Vec::new();

        if let Some(active_account) = get_active_login_account(paths, &login_users) {
            accounts.push(active_account);
        }

        accounts.extend(Self::get_login_users_accounts(&login_users));
        accounts.extend(Self::get_config_accounts(config_dir.join("config.vdf")));

        let mut normalized = normalize_login_accounts(accounts);
        populate_connect_cache_tokens(paths, &mut normalized);
        normalized
    }

    pub fn update_login_files(
        &self,
        paths: &SteamPaths,
        account_name: &str,
        steam_id: &str,
        encrypted_jwt: &str,
        account_crc32: &str,
    ) -> Result<(), String> {
        let config_dir = Path::new(&paths.config_path);
        fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;

        let config_path = config_dir.join("config.vdf");
        let login_users_path = config_dir.join("loginusers.vdf");

        update_config_vdf(&config_path, account_name, steam_id)?;
        log_info(format!(
            "已写入 config.vdf（{} 字节）：\"{}\"",
            file_length(&config_path),
            config_path.display()
        ));

        update_login_users_vdf(&login_users_path, account_name, steam_id)?;
        log_info(format!(
            "已写入 loginusers.vdf（{} 字节）：\"{}\"",
            file_length(&login_users_path),
            login_users_path.display()
        ));

        let local_vdf_path = Path::new(&paths.local_vdf_path);
        update_local_vdf(local_vdf_path, account_crc32, encrypted_jwt)?;
        log_info(format!(
            "已写入 local.vdf（{} 字节）：\"{}\"",
            file_length(local_vdf_path),
            local_vdf_path.display()
        ));
        Ok(())
    }

    pub fn restore_login_files(
        &self,
        paths: &SteamPaths,
        account: &CachedSteamLoginAccount,
    ) -> Result<(), String> {
        let config_dir = Path::new(&paths.config_path);
        fs::create_dir_all(config_dir).map_err(|e| e.to_string())?;

        let config_path = config_dir.join("config.vdf");
        let login_users_path = config_dir.join("loginusers.vdf");

        update_config_vdf(&config_path, &account.account_name, &account.steam_id)?;
        log_info(format!(
            "已恢复 config.vdf（{} 字节）：\"{}\"",
            file_length(&config_path),
            config_path.display()
        ));

        restore_login_users_vdf(&login_users_path, account)?;
        log_info(format!(
            "已恢复 loginusers.vdf（{} 字节）：\"{}\"",
            file_length(&login_users_path),
            login_users_path.display()
        ));

        if let Some(token) = account
            .connect_cache_token
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            let local_vdf_path = Path::new(&paths.local_vdf_path);
            update_local_vdf(
                local_vdf_path,
                &steam_account_key(&account.account_name),
                token,
            )?;
            log_info(format!(
                "已恢复 local.vdf ConnectCache（{} 字节）：\"{}\"",
                file_length(local_vdf_path),
                local_vdf_path.display()
            ));
        } else {
            log_warn("缓存账号缺少 ConnectCache 令牌，恢复后 Steam 可能需要手动登录。");
        }
        Ok(())
    }

    /// 从 loginusers.vdf 文档解析账号列表。
    pub fn get_login_users_accounts(login_users: &VdfObject) -> Vec<CachedSteamLoginAccount> {
        let mut results = Vec::new();
        let Some(users) = vdf_get_object(login_users, "users") else {
            return results;
        };

        for (steam_id, value) in users {
            let VdfValue::Object(user) = value else {
                continue;
            };
            let account_name = vdf_get_string(user, "AccountName").unwrap_or_default();
            if account_name.trim().is_empty() || steam_id.trim().is_empty() {
                continue;
            }

            results.push(CachedSteamLoginAccount {
                account_name,
                steam_id: steam_id.clone(),
                persona_name: vdf_get_string(user, "PersonaName"),
                cached_at: chrono::Local::now(),
                ..Default::default()
            });
        }
        results
    }

    /// 从 config.vdf 的 InstallConfigStore/Software/Valve/Steam/Accounts 解析账号列表。
    pub fn get_config_accounts(config_path: impl AsRef<Path>) -> Vec<CachedSteamLoginAccount> {
        let mut results = Vec::new();
        let config = vdf_load_or_empty(config_path.as_ref());
        let Some(steam) = get_path(
            &config,
            &["InstallConfigStore", "Software", "Valve", "Steam"],
        ) else {
            return results;
        };
        let Some(accounts) = vdf_get_object(steam, "Accounts") else {
            return results;
        };

        for (account_name, value) in accounts {
            let VdfValue::Object(account) = value else {
                continue;
            };
            let steam_id = vdf_get_string(account, "SteamID").unwrap_or_default();
            if account_name.trim().is_empty() || steam_id.trim().is_empty() {
                continue;
            }

            results.push(CachedSteamLoginAccount {
                account_name: account_name.clone(),
                steam_id,
                cached_at: chrono::Local::now(),
                ..Default::default()
            });
        }
        results
    }
}

fn update_config_vdf(path: &Path, account_name: &str, steam_id: &str) -> Result<(), String> {
    // 对齐 Calovo_GUI.exe：config.vdf 从零生成、整体覆盖，绝不读取/合并旧文件。
    let mut config = VdfObject::new();
    {
        let steam = ensure_path(
            &mut config,
            &["InstallConfigStore", "Software", "Valve", "Steam"],
        );

        vdf_set_string(steam, "AutoUpdateWindowEnabled", "0");
        let mtbf = {
            use rand::Rng;
            rand::thread_rng().gen_range(100_000_000u32..999_999_999u32)
        };
        vdf_set_string(steam, "MTBF", mtbf.to_string());

        {
            let shader_cache_manager = vdf_ensure_object(steam, "ShaderCacheManager");
            vdf_set_string(shader_cache_manager, "DisableShaderCache", "1");
        }

        let accounts = vdf_ensure_object(steam, "Accounts");
        let mut account = VdfObject::new();
        vdf_set_string(&mut account, "SteamID", steam_id);
        accounts.insert(account_name.to_string(), VdfValue::Object(account));
    }

    vdf_save(path, &config)
}

fn update_login_users_vdf(path: &Path, account_name: &str, steam_id: &str) -> Result<(), String> {
    let mut login_users = vdf_load_or_empty(path);
    let users = vdf_ensure_object(&mut login_users, "users");

    for value in users.values_mut() {
        if let VdfValue::Object(user) = value {
            vdf_set_string(user, "MostRecent", "0");
        }
    }

    let mut user = VdfObject::new();
    vdf_set_string(&mut user, "AccountName", account_name);
    vdf_set_string(&mut user, "PersonaName", account_name);
    vdf_set_string(&mut user, "RememberPassword", "1");
    vdf_set_string(&mut user, "WantsOfflineMode", "0");
    vdf_set_string(&mut user, "SkipOfflineModeWarning", "0");
    vdf_set_string(&mut user, "AllowAutoLogin", "1");
    vdf_set_string(&mut user, "MostRecent", "1");
    vdf_set_string(
        &mut user,
        "Timestamp",
        chrono::Utc::now().timestamp().to_string(),
    );
    users.insert(steam_id.to_string(), VdfValue::Object(user));

    vdf_save(path, &login_users)
}

fn restore_login_users_vdf(
    path: &Path,
    account: &CachedSteamLoginAccount,
) -> Result<(), String> {
    let mut login_users = vdf_load_or_empty(path);
    let users = vdf_ensure_object(&mut login_users, "users");

    for value in users.values_mut() {
        if let VdfValue::Object(user) = value {
            vdf_set_string(user, "MostRecent", "0");
        }
    }

    let restored_user = vdf_ensure_object(users, &account.steam_id);
    vdf_set_string(restored_user, "AccountName", account.account_name.clone());

    // 优先保留 loginusers.vdf 里既有昵称，其次用缓存到的 Steam 昵称，最后才退回登录名。
    let existing_persona = vdf_get_string(restored_user, "PersonaName").unwrap_or_default();
    let persona_name = if !existing_persona.trim().is_empty() {
        existing_persona
    } else if let Some(persona) = account
        .persona_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        persona.to_string()
    } else {
        account.account_name.clone()
    };
    vdf_set_string(restored_user, "PersonaName", persona_name);
    vdf_set_string(restored_user, "RememberPassword", "1");
    vdf_set_string(restored_user, "WantsOfflineMode", "0");
    vdf_set_string(restored_user, "SkipOfflineModeWarning", "0");
    vdf_set_string(restored_user, "AllowAutoLogin", "1");
    vdf_set_string(restored_user, "MostRecent", "1");
    vdf_set_string(
        restored_user,
        "Timestamp",
        chrono::Utc::now().timestamp().to_string(),
    );

    vdf_save(path, &login_users)
}

fn update_local_vdf(path: &Path, account_crc32: &str, encrypted_jwt: &str) -> Result<(), String> {
    let mut local = vdf_load_or_empty(path);
    let connect_cache = ensure_path(
        &mut local,
        &[
            "MachineUserConfigStore",
            "Software",
            "Valve",
            "Steam",
            "ConnectCache",
        ],
    );
    connect_cache.insert(
        account_crc32.to_string(),
        VdfValue::String(encrypted_jwt.to_string()),
    );
    vdf_save(path, &local)
}

fn get_active_login_account(
    paths: &SteamPaths,
    login_users: &VdfObject,
) -> Option<CachedSteamLoginAccount> {
    let account_id = read_active_user_account_id()?;
    let steam_id = to_steam64(account_id);
    let config_path = Path::new(&paths.config_path).join("config.vdf");
    let account_name = find_account_name_by_steam_id(login_users, &steam_id)
        .or_else(|| find_account_name_by_steam_id_in_config(&config_path, &steam_id))
        .or_else(|| read_steam_registry_string("AutoLoginUser"));

    let Some(account_name) = account_name else {
        log_warn(format!(
            "找到活动 Steam 用户 {}，但无法解析其账户名。",
            steam_id
        ));
        return None;
    };
    if account_name.trim().is_empty() {
        log_warn(format!(
            "找到活动 Steam 用户 {}，但无法解析其账户名。",
            steam_id
        ));
        return None;
    }

    Some(CachedSteamLoginAccount {
        account_name,
        steam_id,
        cached_at: chrono::Local::now(),
        ..Default::default()
    })
}

fn populate_connect_cache_tokens(paths: &SteamPaths, accounts: &mut [CachedSteamLoginAccount]) {
    if accounts.is_empty() {
        return;
    }

    let local = vdf_load_or_empty(Path::new(&paths.local_vdf_path));
    let Some(connect_cache) = get_path(
        &local,
        &[
            "MachineUserConfigStore",
            "Software",
            "Valve",
            "Steam",
            "ConnectCache",
        ],
    ) else {
        return;
    };

    for account in accounts.iter_mut() {
        if account.account_name.trim().is_empty() {
            continue;
        }
        let token = vdf_get_string(connect_cache, &steam_account_key(&account.account_name));
        if let Some(token) = token.filter(|s| !s.trim().is_empty()) {
            account.connect_cache_token = Some(token);
        }
    }
}

fn normalize_login_accounts(accounts: Vec<CachedSteamLoginAccount>) -> Vec<CachedSteamLoginAccount> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut normalized = Vec::new();
    for account in accounts {
        if !is_usable_account(&account) {
            continue;
        }
        let key = account.cache_key().to_lowercase();
        if seen.insert(key) {
            normalized.push(account);
        }
    }
    normalized
}

fn to_steam64(account_id: u32) -> String {
    const INDIVIDUAL_ACCOUNT_UNIVERSE_BASE: u64 = 76_561_197_960_265_728;
    (INDIVIDUAL_ACCOUNT_UNIVERSE_BASE + account_id as u64).to_string()
}

fn find_account_name_by_steam_id(login_users: &VdfObject, steam_id: &str) -> Option<String> {
    let users = vdf_get_object(login_users, "users")?;
    let value = users.get(steam_id)?;
    let user = value.as_object()?;
    vdf_get_string(user, "AccountName")
}

fn find_account_name_by_steam_id_in_config(config_path: &Path, steam_id: &str) -> Option<String> {
    let config = vdf_load_or_empty(config_path);
    let steam = get_path(
        &config,
        &["InstallConfigStore", "Software", "Valve", "Steam"],
    )?;
    let accounts = vdf_get_object(steam, "Accounts")?;
    for (account_name, value) in accounts {
        let VdfValue::Object(account) = value else {
            continue;
        };
        if let Some(existing_id) = vdf_get_string(account, "SteamID") {
            if existing_id.eq_ignore_ascii_case(steam_id) {
                return Some(account_name.clone());
            }
        }
    }
    None
}

#[cfg(windows)]
fn read_active_user_account_id() -> Option<u32> {
    read_registry_u32(r"Software\Valve\Steam\ActiveProcess", "ActiveUser")
        .or_else(|| read_registry_u32(r"Software\Valve\Steam", "ActiveUser"))
}

#[cfg(not(windows))]
fn read_active_user_account_id() -> Option<u32> {
    None
}

#[cfg(windows)]
fn read_registry_u32(key_path: &str, value_name: &str) -> Option<u32> {
    use winreg::enums::{
        HKEY_CURRENT_USER, REG_DWORD, REG_EXPAND_SZ, REG_QWORD, REG_SZ,
    };
    use winreg::RegKey;

    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(key_path)
        .ok()?;
    let raw = key.get_raw_value(value_name).ok()?;
    match raw.vtype {
        REG_DWORD => {
            if raw.bytes.len() >= 4 {
                let value = i32::from_le_bytes([
                    raw.bytes[0],
                    raw.bytes[1],
                    raw.bytes[2],
                    raw.bytes[3],
                ]);
                if value > 0 {
                    return Some(value as u32);
                }
            }
            None
        }
        REG_QWORD => {
            if raw.bytes.len() >= 8 {
                let bytes: [u8; 8] = raw.bytes[..8].try_into().ok()?;
                let value = u64::from_le_bytes(bytes);
                if value > 0 && value <= u32::MAX as u64 {
                    return Some(value as u32);
                }
            }
            None
        }
        REG_SZ | REG_EXPAND_SZ => {
            let words: Vec<u16> = raw
                .bytes
                .chunks_exact(2)
                .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
                .collect();
            let text = String::from_utf16_lossy(&words);
            let text = text.trim_matches('\0').trim();
            text.parse::<u32>().ok().filter(|value| *value > 0)
        }
        _ => None,
    }
}

#[cfg(not(windows))]
fn read_registry_u32(_key_path: &str, _value_name: &str) -> Option<u32> {
    None
}

#[cfg(windows)]
fn read_steam_registry_string(value_name: &str) -> Option<String> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    let key = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Valve\Steam")
        .ok()?;
    key.get_value::<String, _>(value_name).ok()
}

#[cfg(not(windows))]
fn read_steam_registry_string(_value_name: &str) -> Option<String> {
    None
}

// ===================== SteamLoginCacheService =====================

const MAX_PROFILE_FETCH_CONCURRENCY: usize = 4;
const AVATAR_FOLDER_NAME: &str = "cached-avatars";
const CACHE_FILE_NAME: &str = "cached-login.json";

static CACHE_FILE_LOCK: Mutex<()> = Mutex::new(());

fn lock_cache_file() -> std::sync::MutexGuard<'static, ()> {
    CACHE_FILE_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn default_cache_version() -> i32 {
    1
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct CachedSteamLoginDocument {
    #[serde(default = "default_cache_version")]
    version: i32,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    accounts: Vec<CachedSteamLoginAccount>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    token_accounts: Vec<CachedSteamLoginAccount>,
}

impl Default for CachedSteamLoginDocument {
    fn default() -> Self {
        Self {
            version: 1,
            accounts: Vec::new(),
            token_accounts: Vec::new(),
        }
    }
}

/// 免密登录账号缓存：%AppData%\Calovo\cached-login.json 与 cached-avatars 目录。
#[derive(Debug, Clone)]
pub struct SteamLoginCacheService {
    app_folder_path: PathBuf,
    cache_file_path: PathBuf,
    avatar_folder_path: PathBuf,
}

impl Default for SteamLoginCacheService {
    fn default() -> Self {
        Self::new()
    }
}

impl SteamLoginCacheService {
    pub fn new() -> Self {
        let app_folder_path = app_data_dir();
        Self::with_app_folder(app_folder_path)
    }

    pub fn with_app_folder(app_folder_path: impl Into<PathBuf>) -> Self {
        let app_folder_path = app_folder_path.into();
        let cache_file_path = app_folder_path.join(CACHE_FILE_NAME);
        let avatar_folder_path = app_folder_path.join(AVATAR_FOLDER_NAME);
        Self {
            app_folder_path,
            cache_file_path,
            avatar_folder_path,
        }
    }

    pub fn app_folder_path(&self) -> &Path {
        &self.app_folder_path
    }

    pub fn cache_file_path(&self) -> &Path {
        &self.cache_file_path
    }

    pub fn avatar_folder_path(&self) -> &Path {
        &self.avatar_folder_path
    }

    pub fn load_all(&self) -> Vec<CachedSteamLoginAccount> {
        let _guard = lock_cache_file();
        normalize_accounts(self.read_document().accounts)
    }

    pub fn mark_token_login(&self, account_name: &str, steam_id: &str) {
        let marker = CachedSteamLoginAccount {
            account_name: account_name.trim().to_string(),
            steam_id: steam_id.trim().to_string(),
            cached_at: chrono::Local::now(),
            ..Default::default()
        };
        if !is_usable_account(&marker) {
            return;
        }

        let _guard = lock_cache_file();
        let mut document = self.read_document();
        match find_existing_index(&document.token_accounts, &marker) {
            None => document.token_accounts.push(marker),
            Some(index) => {
                let existing = &mut document.token_accounts[index];
                existing.account_name = marker.account_name;
                existing.steam_id = marker.steam_id;
                existing.cached_at = marker.cached_at;
            }
        }
        document.token_accounts = normalize_accounts(std::mem::take(&mut document.token_accounts));
        self.write_document(&document);
    }

    pub fn is_token_login(&self, account: &CachedSteamLoginAccount) -> bool {
        let _guard = lock_cache_file();
        let document = self.read_document();
        find_existing_index(&document.token_accounts, account).is_some()
    }

    pub fn save_many(&self, accounts: &[CachedSteamLoginAccount]) -> Vec<CachedSteamLoginAccount> {
        let mut saved = Vec::new();
        {
            let _guard = lock_cache_file();
            let mut document = self.read_document();
            for source in accounts {
                let mut account = source.clone();
                account.account_name = account.account_name.trim().to_string();
                account.steam_id = account.steam_id.trim().to_string();
                if !is_usable_account(&account) {
                    continue;
                }
                account.cached_at = chrono::Local::now();

                match find_existing_index(&document.accounts, &account) {
                    None => {
                        document.accounts.push(account.clone());
                        saved.push(account);
                    }
                    Some(index) => {
                        let existing = &mut document.accounts[index];
                        existing.account_name = account.account_name;
                        existing.steam_id = account.steam_id;
                        existing.cached_at = account.cached_at;
                        if !account
                            .persona_name
                            .as_deref()
                            .map(|s| s.trim().is_empty())
                            .unwrap_or(true)
                        {
                            existing.persona_name = account.persona_name;
                        }
                        if !account
                            .avatar_url
                            .as_deref()
                            .map(|s| s.trim().is_empty())
                            .unwrap_or(true)
                        {
                            existing.avatar_url = account.avatar_url;
                        }
                        if !account
                            .avatar_path
                            .as_deref()
                            .map(|s| s.trim().is_empty())
                            .unwrap_or(true)
                        {
                            existing.avatar_path = account.avatar_path;
                        }
                        if !account
                            .connect_cache_token
                            .as_deref()
                            .map(|s| s.trim().is_empty())
                            .unwrap_or(true)
                        {
                            existing.connect_cache_token = account.connect_cache_token;
                        }
                        saved.push(existing.clone());
                    }
                }
            }

            document.accounts = normalize_accounts(std::mem::take(&mut document.accounts));
            self.write_document(&document);
        }
        saved
    }

    pub async fn refresh_profiles_async(&self, accounts: &[CachedSteamLoginAccount]) -> usize {
        let mut seen: HashSet<String> = HashSet::new();
        let mut targets: Vec<CachedSteamLoginAccount> = Vec::new();
        for account in accounts {
            if !is_usable_account(account) {
                continue;
            }
            let key = account.cache_key().to_lowercase();
            if seen.insert(key) {
                targets.push(account.clone());
            }
        }
        if targets.is_empty() {
            return 0;
        }

        let avatar_folder = self.avatar_folder_path.clone();
        let results: Vec<(
            CachedSteamLoginAccount,
            Option<SteamProfileData>,
            Option<String>,
        )> = futures_util::stream::iter(targets.into_iter().map(|account| {
            let avatar_folder = avatar_folder.clone();
            async move {
                let profile = try_get_steam_profile(&account.steam_id).await;
                let avatar_path = match profile
                    .as_ref()
                    .and_then(|p| p.avatar_url.as_deref())
                    .filter(|url| !url.trim().is_empty())
                {
                    Some(avatar_url) => {
                        try_download_avatar(
                            &avatar_folder,
                            &account.steam_id,
                            &account.account_name,
                            avatar_url,
                        )
                        .await
                    }
                    None => None,
                };
                (account, profile, avatar_path)
            }
        }))
        .buffer_unordered(MAX_PROFILE_FETCH_CONCURRENCY)
        .collect()
        .await;

        // 基于「当前」磁盘状态合并回写，避免覆盖抓取期间用户的删除/清空。
        let mut updated_count = 0usize;
        {
            let _guard = lock_cache_file();
            let mut document = self.read_document();
            for (account, profile, avatar_path) in results {
                let Some(profile) = profile else {
                    continue;
                };
                let Some(index) = find_existing_index(&document.accounts, &account) else {
                    continue;
                };
                let item = &mut document.accounts[index];
                let mut wrote = false;

                if let Some(persona_name) = profile
                    .persona_name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                {
                    item.persona_name = Some(persona_name.to_string());
                    wrote = true;
                }

                if let Some(avatar_url) = profile
                    .avatar_url
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                {
                    let url_changed = !item
                        .avatar_url
                        .as_deref()
                        .is_some_and(|existing| existing.eq_ignore_ascii_case(avatar_url));
                    item.avatar_url = Some(avatar_url.to_string());
                    if let Some(avatar_path) = avatar_path {
                        item.avatar_path = Some(avatar_path);
                    } else if url_changed {
                        // 头像已换但本次下载失败：清空本地路径让 UI 走新 URL 远程回退。
                        item.avatar_path = None;
                    }
                    wrote = true;
                }

                if wrote {
                    updated_count += 1;
                }
            }

            if updated_count > 0 {
                document.accounts = normalize_accounts(std::mem::take(&mut document.accounts));
                self.write_document(&document);
            }
        }

        updated_count
    }

    pub fn delete(&self, accounts: &[CachedSteamLoginAccount]) -> usize {
        if accounts.is_empty() {
            return 0;
        }

        let keys: HashSet<String> = accounts
            .iter()
            .map(|account| account.cache_key().to_lowercase())
            .collect();
        let removed;
        {
            let _guard = lock_cache_file();
            let mut document = self.read_document();
            let before = document.accounts.len();
            document
                .accounts
                .retain(|account| !keys.contains(&account.cache_key().to_lowercase()));
            removed = before - document.accounts.len();
            document.accounts = normalize_accounts(std::mem::take(&mut document.accounts));
            self.write_document(&document);
        }

        for account in accounts {
            try_delete_file(account.avatar_path.as_deref());
        }
        removed
    }

    pub fn clear_all(&self) -> usize {
        let count;
        let cleared_avatars;
        {
            let _guard = lock_cache_file();
            let document = self.read_document();
            count = normalize_accounts(document.accounts.clone()).len();
            cleared_avatars = document.accounts;
            let new_document = CachedSteamLoginDocument {
                version: 1,
                accounts: Vec::new(),
                token_accounts: normalize_accounts(document.token_accounts),
            };
            self.write_document(&new_document);
        }

        for account in &cleared_avatars {
            try_delete_file(account.avatar_path.as_deref());
        }
        count
    }

    fn read_document(&self) -> CachedSteamLoginDocument {
        if !self.cache_file_path.exists() {
            return CachedSteamLoginDocument::default();
        }
        let Ok(text) = fs::read_to_string(&self.cache_file_path) else {
            return CachedSteamLoginDocument::default();
        };
        let text = text.trim_start_matches('\u{feff}');
        let Ok(mut value) = serde_json::from_str::<serde_json::Value>(text) else {
            return CachedSteamLoginDocument::default();
        };

        // Migrate older cache files that used a different key for token-login accounts.
        if let Some(object) = value.as_object_mut() {
            if !object.contains_key("tokenAccounts") {
                let legacy_key = object
                    .keys()
                    .find(|key| {
                        let lower = key.to_ascii_lowercase();
                        lower != "accounts" && lower.ends_with("accounts")
                    })
                    .cloned();
                if let Some(key) = legacy_key {
                    if let Some(accounts) = object.remove(&key) {
                        object.insert("tokenAccounts".to_string(), accounts);
                    }
                }
            }
        }

        if value
            .as_object()
            .is_some_and(|object| object.contains_key("accounts"))
        {
            return serde_json::from_value::<CachedSteamLoginDocument>(value)
                .unwrap_or_default();
        }

        match serde_json::from_value::<CachedSteamLoginAccount>(value) {
            Ok(legacy) if is_usable_account(&legacy) => CachedSteamLoginDocument {
                version: 1,
                accounts: vec![legacy],
                token_accounts: Vec::new(),
            },
            _ => CachedSteamLoginDocument::default(),
        }
    }

    fn write_document(&self, document: &CachedSteamLoginDocument) {
        if let Some(directory) = self.cache_file_path.parent() {
            if !directory.as_os_str().is_empty() {
                if let Err(e) = fs::create_dir_all(directory) {
                    log_error(format!("写入免密登录缓存失败（创建目录）：{}", e));
                    return;
                }
            }
        }

        let json = match serde_json::to_string_pretty(document) {
            Ok(json) => json,
            Err(e) => {
                log_error(format!("写入免密登录缓存失败（序列化）：{}", e));
                return;
            }
        };

        // 原子写入：先写临时文件再整体替换。
        let temp_path = PathBuf::from(format!("{}.tmp", self.cache_file_path.to_string_lossy()));
        if let Err(e) = fs::write(&temp_path, json) {
            log_error(format!("写入免密登录缓存失败：{}", e));
            return;
        }
        if let Err(e) = fs::rename(&temp_path, &self.cache_file_path) {
            let replaced = self.cache_file_path.exists()
                && fs::remove_file(&self.cache_file_path).is_ok()
                && fs::rename(&temp_path, &self.cache_file_path).is_ok();
            if !replaced {
                log_error(format!("写入免密登录缓存失败（替换文件）：{}", e));
                let _ = fs::remove_file(&temp_path);
            }
        }
    }
}

fn find_existing_index(
    accounts: &[CachedSteamLoginAccount],
    target: &CachedSteamLoginAccount,
) -> Option<usize> {
    let target_key = target.cache_key();
    accounts
        .iter()
        .position(|account| account.cache_key().eq_ignore_ascii_case(&target_key))
}

fn normalize_accounts(accounts: Vec<CachedSteamLoginAccount>) -> Vec<CachedSteamLoginAccount> {
    let mut by_key: Vec<(String, CachedSteamLoginAccount)> = Vec::new();
    for account in accounts {
        if !is_usable_account(&account) {
            continue;
        }
        let key = account.cache_key().to_lowercase();
        match by_key.iter_mut().find(|(existing_key, _)| *existing_key == key) {
            Some((_, existing)) => {
                if account.cached_at > existing.cached_at {
                    *existing = account;
                }
            }
            None => by_key.push((key, account)),
        }
    }

    let mut normalized: Vec<CachedSteamLoginAccount> =
        by_key.into_iter().map(|(_, account)| account).collect();
    normalized.sort_by(|a, b| b.cached_at.cmp(&a.cached_at));
    normalized
}

// ---- 资料抓取（Steam 社区 XML + 头像下载） ----

#[derive(Debug, Clone)]
struct SteamProfileData {
    persona_name: Option<String>,
    avatar_url: Option<String>,
}

static HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn http_client() -> &'static reqwest::Client {
    HTTP_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(6))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn uri_escape_data(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for &byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

fn dotnet_ticks_now() -> i128 {
    let now = chrono::Utc::now();
    let nanos = now.timestamp_subsec_nanos() as i128;
    (now.timestamp() as i128) * 10_000_000 + 621_355_968_000_000_000i128 + nanos / 100
}

fn xml_unescape(value: &str) -> String {
    value
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn extract_xml_element_text(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{}>", tag);
    let close = format!("</{}>", tag);
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)?;
    let raw = &xml[start..start + end];
    let text = raw
        .strip_prefix("<![CDATA[")
        .and_then(|inner| inner.strip_suffix("]]>"))
        .map(|inner| inner.to_string())
        .unwrap_or_else(|| xml_unescape(raw));
    Some(text)
}

async fn try_get_steam_profile(steam_id: &str) -> Option<SteamProfileData> {
    let trimmed = steam_id.trim();
    if trimmed.is_empty() {
        return None;
    }

    let url = format!(
        "https://steamcommunity.com/profiles/{}?xml=1&nc={}",
        uri_escape_data(trimmed),
        dotnet_ticks_now()
    );
    let response = match http_client().get(&url).send().await {
        Ok(response) => response,
        Err(ex) => {
            if ex.is_timeout() {
                log_warn(format!("抓取 Steam 资料超时（{}）。", steam_id));
            } else {
                log_warn(format!("抓取 Steam 资料失败（{}）：{}", steam_id, ex));
            }
            return None;
        }
    };
    if !response.status().is_success() {
        log_warn(format!(
            "抓取 Steam 资料失败（{}）：HTTP {}",
            steam_id,
            response.status().as_u16()
        ));
        return None;
    }
    let xml = match response.text().await {
        Ok(xml) => xml,
        Err(ex) => {
            if ex.is_timeout() {
                log_warn(format!("抓取 Steam 资料超时（{}）。", steam_id));
            } else {
                log_warn(format!("抓取 Steam 资料失败（{}）：{}", steam_id, ex));
            }
            return None;
        }
    };

    // 不存在/被封禁的账号返回 200 + HTML 错误页，非 XML。
    if !xml.contains("<profile") {
        log_warn(format!("Steam 资料响应非 XML（{}），已跳过。", steam_id));
        return None;
    }

    let persona_name = extract_xml_element_text(&xml, "steamID");
    let avatar_url = extract_xml_element_text(&xml, "avatarFull")
        .or_else(|| extract_xml_element_text(&xml, "avatarMedium"));
    Some(SteamProfileData {
        persona_name,
        avatar_url,
    })
}

fn looks_like_image(bytes: &[u8]) -> bool {
    bytes.len() >= 4
        && ((bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF)
            || (bytes[0] == 0x89 && bytes[1] == 0x50 && bytes[2] == 0x4E && bytes[3] == 0x47)
            || (bytes[0] == 0x47 && bytes[1] == 0x49 && bytes[2] == 0x46))
}

fn get_safe_avatar_key(steam_id: &str, account_name: &str) -> String {
    let source = if steam_id.trim().is_empty() {
        account_name
    } else {
        steam_id
    };
    let value: String = source
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            {
                '_'
            } else {
                ch
            }
        })
        .collect();
    if value.trim().is_empty() {
        "unknown".to_string()
    } else {
        value
    }
}

async fn try_download_avatar(
    avatar_folder: &Path,
    steam_id: &str,
    account_name: &str,
    avatar_url: &str,
) -> Option<String> {
    let parsed = reqwest::Url::parse(avatar_url).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let response = http_client().get(parsed).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let bytes = response.bytes().await.ok()?;
    if bytes.is_empty() || !looks_like_image(&bytes) {
        return None;
    }

    if tokio::fs::create_dir_all(avatar_folder).await.is_err() {
        return None;
    }
    let avatar_path = avatar_folder.join(format!(
        "{}.jpg",
        get_safe_avatar_key(steam_id, account_name)
    ));
    let temp_path = PathBuf::from(format!(
        "{}.{}.tmp",
        avatar_path.to_string_lossy(),
        uuid::Uuid::new_v4().simple()
    ));

    if tokio::fs::write(&temp_path, bytes.as_ref()).await.is_err() {
        let _ = tokio::fs::remove_file(&temp_path).await;
        return None;
    }

    match tokio::fs::rename(&temp_path, &avatar_path).await {
        Ok(()) => Some(avatar_path.to_string_lossy().to_string()),
        Err(_) => {
            let _ = tokio::fs::remove_file(&avatar_path).await;
            match tokio::fs::rename(&temp_path, &avatar_path).await {
                Ok(()) => Some(avatar_path.to_string_lossy().to_string()),
                Err(_) => {
                    let _ = tokio::fs::remove_file(&temp_path).await;
                    None
                }
            }
        }
    }
}

fn try_delete_file(path: Option<&str>) {
    let Some(path) = path else {
        return;
    };
    if path.trim().is_empty() {
        return;
    }
    if Path::new(path).is_file() {
        let _ = fs::remove_file(path);
    }
}

// ===================== SteamLoginService =====================

/// 登录触发的后台头像刷新落盘后通知 UI 重载（对应 AppState.CachedLoginAccountsRefreshed）。
type CachedRefreshedHook = dyn Fn() + Send + Sync;
static CACHED_REFRESHED_HOOK: OnceLock<RwLock<Option<Arc<CachedRefreshedHook>>>> = OnceLock::new();

pub fn set_cached_login_accounts_refreshed_hook<F>(hook: F)
where
    F: Fn() + Send + Sync + 'static,
{
    let lock = CACHED_REFRESHED_HOOK.get_or_init(|| RwLock::new(None));
    *lock.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(hook));
}

fn notify_cached_login_accounts_refreshed() {
    let hook = CACHED_REFRESHED_HOOK
        .get()
        .and_then(|lock| lock.read().unwrap_or_else(|e| e.into_inner()).clone());
    if let Some(hook) = hook {
        hook();
    }
}

/// 登录时同步 CS2 设置：由集成方注册实际推送实现（对应 AppState.Cs2CloudService.PushSourceForLogin）。
type Cs2CloudPushHook = dyn Fn(&SteamPaths, &str, &str) + Send + Sync;
static CS2_CLOUD_PUSH_HOOK: OnceLock<RwLock<Option<Arc<Cs2CloudPushHook>>>> = OnceLock::new();

pub fn set_cs2_cloud_push_hook<F>(hook: F)
where
    F: Fn(&SteamPaths, &str, &str) + Send + Sync + 'static,
{
    let lock = CS2_CLOUD_PUSH_HOOK.get_or_init(|| RwLock::new(None));
    *lock.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(hook));
}

fn report(progress: Option<&dyn Fn(&str)>, message: &str) {
    if let Some(progress) = progress {
        progress(message);
    }
}

fn block_on_future<F: Future>(future: F) -> Result<F::Output, String> {
    match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => Ok(runtime.block_on(future)),
        Err(e) => Err(e.to_string()),
    }
}

/// 上号 / 恢复缓存账号的总编排。
#[derive(Debug, Clone, Default)]
pub struct SteamLoginService {
    config_service: SteamConfigService,
    login_cache_service: SteamLoginCacheService,
}

impl SteamLoginService {
    pub fn new() -> Self {
        Self {
            config_service: SteamConfigService::new(),
            login_cache_service: SteamLoginCacheService::new(),
        }
    }

    pub fn login(
        &self,
        account_name: &str,
        steam_token: &str,
        progress: Option<&dyn Fn(&str)>,
    ) -> Result<LoginResult, String> {
        log_info(format!(
            "==== 开始上号：账号=\"{}\"  OS={}  64位进程={} ====",
            account_name,
            std::env::consts::OS,
            cfg!(target_pointer_width = "64")
        ));

        let result = (|| -> Result<LoginResult, String> {
            report(progress, &t("Steam_Progress_ValidatingToken"));
            let token = validate_jwt(steam_token)?;
            log_info(format!(
                "Steam 令牌校验通过：SteamID={} 过期={}",
                token.steam_id,
                token.expires_at.format("%Y-%m-%d %H:%M:%S")
            ));

            report(progress, &t("Steam_Progress_LocatingInstall"));
            let paths = SteamPathCoordinator::resolve_paths_or_throw()?;
            let mut cached_account_candidates = self.config_service.get_login_accounts(&paths);

            report(progress, &t("Steam_Progress_EncryptingToken"));
            let encrypted_jwt = dpapi_encrypt_to_hex(steam_token, account_name)?;
            let account_crc32 = steam_account_key(account_name);
            log_info(format!(
                "令牌已加密（{} hex 字符）；ConnectCache key={}",
                encrypted_jwt.len(),
                account_crc32
            ));

            ensure_steam_stopped(&paths, progress)?;

            report(progress, &t("Steam_Progress_WritingConfig"));
            if cached_account_candidates.is_empty() {
                cached_account_candidates = self.config_service.get_login_accounts(&paths);
            }

            self.login_cache_service
                .mark_token_login(account_name, &token.steam_id);
            self.cache_login_accounts(
                &cached_account_candidates,
                account_name,
                &token.steam_id,
            );
            self.config_service.update_login_files(
                &paths,
                account_name,
                &token.steam_id,
                &encrypted_jwt,
                &account_crc32,
            )?;

            report(progress, &t("Steam_Progress_StartingSteam"));
            launch_steam_with_login(&paths, account_name)?;

            self.try_push_cs2_cloud(&paths, &token.steam_id);

            log_info("==== 上号流程完成（已请求启动 Steam）====");
            Ok(LoginResult {
                account_name: account_name.to_string(),
                steam_id: token.steam_id,
                expires_at: token.expires_at,
            })
        })();

        if let Err(error) = &result {
            log_error(format!("上号流程失败：{}", error));
        }
        result
    }

    pub fn get_cached_login_accounts(&self) -> Vec<CachedSteamLoginAccount> {
        self.login_cache_service
            .load_all()
            .into_iter()
            .filter(|account| !self.is_known_token_account(account))
            .collect()
    }

    pub fn restore_cached_login(
        &self,
        account: &CachedSteamLoginAccount,
        progress: Option<&dyn Fn(&str)>,
    ) -> Result<CachedSteamLoginAccount, String> {
        log_info("==== 开始恢复缓存 Steam 账号 ====");

        let result = (|| -> Result<CachedSteamLoginAccount, String> {
            report(progress, &t("Steam_Progress_LocatingInstall"));
            let paths = SteamPathCoordinator::resolve_paths_or_throw()?;

            ensure_steam_stopped(&paths, progress)?;

            report(progress, &t("Steam_Progress_RestoringConfig"));
            self.config_service.restore_login_files(&paths, account)?;

            report(progress, &t("Steam_Progress_StartingSteam"));
            launch_steam_with_login(&paths, &account.account_name)?;

            self.try_push_cs2_cloud(&paths, &account.steam_id);

            log_info(format!(
                "==== 已请求恢复缓存账号：{} ({}) ====",
                account.account_name, account.steam_id
            ));
            Ok(account.clone())
        })();

        if let Err(error) = &result {
            log_error(format!("恢复缓存 Steam 账号失败：{}", error));
        }
        result
    }

    pub fn delete_cached_login_accounts(&self, accounts: &[CachedSteamLoginAccount]) -> usize {
        self.login_cache_service.delete(accounts)
    }

    pub fn clear_cached_login_accounts(&self) -> usize {
        self.login_cache_service.clear_all()
    }

    pub async fn refresh_cached_login_profiles_async(
        &self,
        accounts: &[CachedSteamLoginAccount],
    ) -> usize {
        self.login_cache_service
            .refresh_profiles_async(accounts)
            .await
    }

    // 若开启「登录时同步 CS2 设置」，登录后把来源账号的 CS2 配置强推到目标账号的 Steam 云。
    fn try_push_cs2_cloud(&self, paths: &SteamPaths, target_steam_id: &str) {
        let settings = SettingsService::new().load();
        if !settings.cs2_sync_on_login {
            return;
        }
        let Some(source_steam_id) = settings
            .cs2_sync_source_steam_id
            .filter(|s| !s.trim().is_empty())
        else {
            return;
        };

        let hook = CS2_CLOUD_PUSH_HOOK
            .get()
            .and_then(|lock| lock.read().unwrap_or_else(|e| e.into_inner()).clone());
        match hook {
            Some(hook) => {
                let paths = paths.clone();
                let target_steam_id = target_steam_id.to_string();
                let spawn_result = std::thread::Builder::new()
                    .name("cs2-cloud-push".to_string())
                    .spawn(move || {
                        hook(&paths, &source_steam_id, &target_steam_id);
                    });
                if let Err(ex) = spawn_result {
                    log_warn(format!("CS2 云推送调度失败，忽略：{}", ex));
                }
            }
            None => {
                log_warn(
                    "CS2 同步已开启，但尚未注册 CS2 云推送钩子（set_cs2_cloud_push_hook），已跳过推送。",
                );
            }
        }
    }

    fn cache_login_accounts(
        &self,
        accounts: &[CachedSteamLoginAccount],
        next_account_name: &str,
        next_steam_id: &str,
    ) {
        let filtered: Vec<CachedSteamLoginAccount> = accounts
            .iter()
            .filter(|account| {
                !account.account_name.eq_ignore_ascii_case(next_account_name)
                    && !account.steam_id.eq_ignore_ascii_case(next_steam_id)
                    && !self.is_known_token_account(account)
            })
            .cloned()
            .collect();

        if filtered.is_empty() {
            return;
        }

        let saved = self.login_cache_service.save_many(&filtered);
        log_info(format!(
            "Cached {} regular Steam account(s) for restore.",
            saved.len()
        ));
        self.start_cached_profile_refresh(saved);
    }

    fn start_cached_profile_refresh(&self, accounts: Vec<CachedSteamLoginAccount>) {
        let cache = self.login_cache_service.clone();
        let spawn_result = std::thread::Builder::new()
            .name("cached-profile-refresh".to_string())
            .spawn(move || match block_on_future(cache.refresh_profiles_async(&accounts)) {
                Ok(updated) => {
                    log_info(format!(
                        "Updated cached Steam profile data for {} account(s).",
                        updated
                    ));
                    if updated > 0 {
                        notify_cached_login_accounts_refreshed();
                    }
                }
                Err(error) => {
                    log_warn(format!("同步缓存账号头像失败：{}", error));
                }
            });
        if let Err(ex) = spawn_result {
            log_warn(format!("同步缓存账号头像失败：{}", ex));
        }
    }

    fn is_known_token_account(&self, account: &CachedSteamLoginAccount) -> bool {
        if self.login_cache_service.is_token_login(account) {
            return true;
        }
        match load_history_account_keys() {
            Some(history_accounts) => history_accounts.iter().any(|(steam_id, account_name)| {
                steam_id.eq_ignore_ascii_case(&account.steam_id)
                    || account_name.eq_ignore_ascii_case(&account.account_name)
            }),
            None => false,
        }
    }
}

/// 读取 %AppData%\Calovo\history\accounts.json 的 (steamId, accountName) 列表。
fn load_history_account_keys() -> Option<Vec<(String, String)>> {
    let path = app_data_dir().join("history").join("accounts.json");
    let text = fs::read_to_string(path).ok()?;
    let text = text.trim_start_matches('\u{feff}');
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let accounts = value
        .get("accounts")
        .or_else(|| value.get("Accounts"))?
        .as_array()?;
    let keys = accounts
        .iter()
        .filter_map(|item| item.as_object())
        .map(|item| {
            let get_str = |names: &[&str]| -> String {
                names
                    .iter()
                    .find_map(|name| item.get(*name).and_then(|v| v.as_str()))
                    .unwrap_or("")
                    .to_string()
            };
            (
                get_str(&["steamId", "SteamId", "steamID"]),
                get_str(&["accountName", "AccountName"]),
            )
        })
        .collect();
    Some(keys)
}

// ===================== SteamAccountNameService =====================

/// 某账号的离线可读名：昵称 + 登录账号名，两者都可能缺。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OfflineAccountName {
    pub persona_name: Option<String>,
    pub account_name: Option<String>,
}

/// 离线把 SteamID64 映射为可读账号名，用于 CS2 设置同步的「来源账号」下拉。
pub struct SteamAccountNameService;

impl SteamAccountNameService {
    pub fn build_offline_names(
        paths: &SteamPaths,
        sources: &[Cs2SettingsSource],
    ) -> HashMap<String, OfflineAccountName> {
        let mut map: HashMap<String, OfflineAccountName> = HashMap::new();
        let config_dir = Path::new(&paths.config_path);

        // 1. Steam config/loginusers.vdf
        let login_users = vdf_load_or_empty(&config_dir.join("loginusers.vdf"));
        let mut login_user_accounts = SteamConfigService::get_login_users_accounts(&login_users);
        for account in &mut login_user_accounts {
            // 上号流程写 loginusers.vdf 时会把 PersonaName 占位成登录名，不算真昵称。
            if let Some(persona) = account.persona_name.as_deref() {
                if persona.eq_ignore_ascii_case(&account.account_name) {
                    account.persona_name = None;
                }
            }
        }
        merge_offline_names(&mut map, login_user_accounts);

        // 2. 应用缓存 cached-login.json
        let cached_accounts = SteamLoginCacheService::new().load_all();
        merge_offline_names(&mut map, cached_accounts);

        // 3. Steam config/config.vdf Accounts
        let config_accounts = SteamConfigService::get_config_accounts(config_dir.join("config.vdf"));
        merge_offline_names(&mut map, config_accounts);

        // 4. userdata/<accountId>/config/localconfig.vdf
        for source in sources {
            let existing_persona = lookup_offline_name(&map, &source.steam_id_64)
                .and_then(|existing| existing.persona_name.clone())
                .unwrap_or_default();
            if !existing_persona.trim().is_empty() {
                continue;
            }

            if let Some(persona) =
                try_read_local_config_persona(&paths.userdata_path, source.account_id)
            {
                if !persona.trim().is_empty() {
                    let existing_account = lookup_offline_name(&map, &source.steam_id_64)
                        .and_then(|existing| existing.account_name.clone());
                    upsert_offline_name(
                        &mut map,
                        &source.steam_id_64,
                        OfflineAccountName {
                            persona_name: Some(persona),
                            account_name: existing_account,
                        },
                    );
                }
            }
        }

        map
    }
}

fn lookup_offline_name<'a>(
    map: &'a HashMap<String, OfflineAccountName>,
    key: &str,
) -> Option<&'a OfflineAccountName> {
    if let Some(value) = map.get(key) {
        return Some(value);
    }
    map.iter()
        .find(|(existing, _)| existing.eq_ignore_ascii_case(key))
        .map(|(_, value)| value)
}

fn upsert_offline_name(
    map: &mut HashMap<String, OfflineAccountName>,
    key: &str,
    value: OfflineAccountName,
) {
    if let Some(existing_key) = map
        .keys()
        .find(|existing| existing.eq_ignore_ascii_case(key))
        .cloned()
    {
        map.insert(existing_key, value);
    } else {
        map.insert(key.to_string(), value);
    }
}

fn first_non_empty(first: Option<&str>, second: Option<&str>) -> Option<String> {
    first
        .filter(|s| !s.trim().is_empty())
        .or_else(|| second.filter(|s| !s.trim().is_empty()))
        .map(|s| s.to_string())
}

fn merge_offline_names(
    map: &mut HashMap<String, OfflineAccountName>,
    accounts: Vec<CachedSteamLoginAccount>,
) {
    for account in accounts {
        if account.steam_id.trim().is_empty() {
            continue;
        }
        let existing = lookup_offline_name(map, &account.steam_id).cloned();
        let persona_name = first_non_empty(
            existing.as_ref().and_then(|e| e.persona_name.as_deref()),
            account.persona_name.as_deref(),
        );
        let account_name = first_non_empty(
            existing.as_ref().and_then(|e| e.account_name.as_deref()),
            Some(account.account_name.as_str()),
        );
        upsert_offline_name(
            map,
            &account.steam_id,
            OfflineAccountName {
                persona_name,
                account_name,
            },
        );
    }
}

/// 读 userdata/<accountId>/config/localconfig.vdf 里自己的昵称；读不到返回 None。
fn try_read_local_config_persona(userdata_path: &str, account_id: u32) -> Option<String> {
    if userdata_path.trim().is_empty() {
        return None;
    }

    let path = Path::new(userdata_path)
        .join(account_id.to_string())
        .join("config")
        .join("localconfig.vdf");
    if !path.is_file() {
        return None;
    }

    let document = vdf_load_or_empty(&path);
    let store = vdf_get_object(&document, "UserLocalConfigStore")?;
    let friends = vdf_get_object(store, "friends")?;

    if let Some(self_entry) = vdf_get_object(friends, &account_id.to_string()) {
        if let Some(name) = vdf_get_string(self_entry, "name") {
            if !name.trim().is_empty() {
                return Some(name);
            }
        }
    }

    vdf_get_string(friends, "PersonaName")
}
