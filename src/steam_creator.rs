//! Steam Account Creation assistant & DPAPI-encrypted credential vault.
//!
//! Security & compliance note:
//! - Steam's official signup (`https://store.steampowered.com/join/`) requires human verification
//!   (hCaptcha/reCAPTCHA) and email confirmation. Calovo never bypasses CAPTCHAs or anti-bot checks.
//!   Users complete Steam's official verification directly, enter their verification code/status,
//!   and securely generate & store credentials locally.
//! - Passwords and verification codes are encrypted at rest with Windows DPAPI (per-user scope)
//!   before being written to `%AppData%\Calovo\vault\created-accounts.json`.

use crate::models::app_data_dir;
use crate::util::{dpapi_decrypt_from_hex, dpapi_encrypt_to_hex, log_info};
use chrono::{DateTime, Local};
use rand::rngs::OsRng;
use rand::seq::SliceRandom;
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

pub const STEAM_JOIN_URL: &str = "https://store.steampowered.com/join/";
const STEAM_CHECK_AVAIL_URL: &str = "https://store.steampowered.com/join/checkavail/";
const VAULT_ENTROPY_PREFIX: &str = "calovo-vault-v1:";

const LOWER: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
const UPPER: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const DIGITS: &[u8] = b"0123456789";
const SYMBOLS: &[u8] = b"!@#$%^&*_-+=?";

const ADJECTIVES: &[&str] = &[
    "apex", "azure", "bold", "brave", "calm", "cobalt", "crisp", "cyber",
    "drift", "echo", "frost", "ghost", "hyper", "iron", "jade", "lunar",
    "metro", "neon", "nova", "onyx", "pulse", "rapid", "shadow", "silent",
    "silver", "solar", "sonic", "stark", "steel", "storm", "swift", "titan",
    "ultra", "vortex", "zephyr",
];

const NOUNS: &[&str] = &[
    "ace", "arrow", "blade", "bolt", "cipher", "cobra", "comet", "crow",
    "dagger", "falcon", "flare", "forge", "fox", "hawk", "hound", "knight",
    "lynx", "nexus", "nomad", "orbit", "phantom", "pilot", "raven", "rider",
    "rover", "scout", "sentinel", "shark", "spark", "spectre", "striker",
    "viper", "warden", "wolf",
];

/// Password generation options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordOptions {
    pub length: usize,
    pub uppercase: bool,
    pub lowercase: bool,
    pub digits: bool,
    pub symbols: bool,
}

impl Default for PasswordOptions {
    fn default() -> Self {
        Self {
            length: 18,
            uppercase: true,
            lowercase: true,
            digits: true,
            symbols: true,
        }
    }
}

/// Strength assessment for a password.
#[derive(Debug, Clone, PartialEq)]
pub struct PasswordStrength {
    /// 0 (Very Weak) ..= 4 (Very Strong)
    pub score: u8,
    pub entropy_bits: f64,
    pub label: &'static str,
}

/// Availability check result from Steam's public `checkavail` endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsernameAvailability {
    Available,
    Taken { suggestions: Vec<String> },
    Error(String),
}

/// A saved account entry stored in the DPAPI-encrypted credential vault.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredCreatedAccount {
    pub id: String,
    pub username: String,
    pub email: String,
    /// DPAPI-encrypted password hex (empty when not set).
    #[serde(default)]
    pub password_dpapi: String,
    /// Optional DPAPI-encrypted email verification code hex.
    #[serde(default)]
    pub verification_code_dpapi: String,
    #[serde(default)]
    pub country: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub verified: bool,
    pub created_at: DateTime<Local>,
    pub updated_at: DateTime<Local>,
}

impl StoredCreatedAccount {
    fn entropy_for(&self) -> String {
        format!("{VAULT_ENTROPY_PREFIX}{}", self.id)
    }

    pub fn decrypt_password(&self) -> Result<String, String> {
        if self.password_dpapi.is_empty() {
            return Ok(String::new());
        }
        dpapi_decrypt_from_hex(&self.password_dpapi, &self.entropy_for())
    }

    pub fn decrypt_verification_code(&self) -> Result<String, String> {
        if self.verification_code_dpapi.is_empty() {
            return Ok(String::new());
        }
        dpapi_decrypt_from_hex(&self.verification_code_dpapi, &self.entropy_for())
    }

    pub fn masked_password(&self) -> &'static str {
        if self.password_dpapi.is_empty() {
            "(empty)"
        } else {
            "••••••••••••"
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VaultDocument {
    version: i32,
    accounts: Vec<StoredCreatedAccount>,
}

impl Default for VaultDocument {
    fn default() -> Self {
        Self { version: 1, accounts: Vec::new() }
    }
}

/// Validates a basic email format.
pub fn validate_email(email: &str) -> Result<(), String> {
    let trimmed = email.trim();
    if trimmed.is_empty() {
        return Err("Email address is required.".into());
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return Err("Email address must contain '@'.".into());
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return Err("Enter a valid email address.".into());
    }
    if !domain.contains('.') || domain.starts_with('.') || domain.ends_with('.') {
        return Err("Email domain looks invalid.".into());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("Email address must not contain spaces.".into());
    }
    Ok(())
}

/// Validates a Steam account login name (3..=32 ASCII alphanumeric / underscore).
pub fn validate_username(username: &str) -> Result<(), String> {
    let trimmed = username.trim();
    if trimmed.len() < 3 || trimmed.len() > 32 {
        return Err("Username must be between 3 and 32 characters.".into());
    }
    let Some(first) = trimmed.chars().next() else {
        return Err("Username is required.".into());
    };
    if !first.is_ascii_alphabetic() {
        return Err("Username must start with an English letter.".into());
    }
    if !trimmed.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err("Username may only contain letters, numbers, and underscores.".into());
    }
    Ok(())
}

/// Generates a random Steam-compliant username using a CSPRNG.
pub fn generate_username() -> String {
    let mut rng = OsRng;
    let adj = ADJECTIVES.choose(&mut rng).copied().unwrap_or("nova");
    let noun = NOUNS.choose(&mut rng).copied().unwrap_or("falcon");
    let num: u32 = rng.gen_range(100..9999);
    let sep = if rng.gen_bool(0.35) { "_" } else { "" };
    let candidate = format!("{adj}{sep}{noun}{num}");
    if candidate.len() > 32 {
        candidate[..32].to_string()
    } else {
        candidate
    }
}

/// Generates a cryptographically secure random password with guaranteed class diversity.
pub fn generate_password(options: &PasswordOptions) -> String {
    let len = options.length.clamp(8, 64);
    let mut pools: Vec<&[u8]> = Vec::with_capacity(4);
    if options.lowercase { pools.push(LOWER); }
    if options.uppercase { pools.push(UPPER); }
    if options.digits { pools.push(DIGITS); }
    if options.symbols { pools.push(SYMBOLS); }
    if pools.is_empty() {
        pools.push(LOWER);
        pools.push(DIGITS);
    }

    let mut combined = Vec::with_capacity(96);
    for pool in &pools {
        combined.extend_from_slice(pool);
    }

    let mut rng = OsRng;
    let mut chars: Vec<u8> = Vec::with_capacity(len);
    // Guarantee at least one character from each enabled class.
    for pool in &pools {
        if chars.len() < len {
            chars.push(pool[rng.gen_range(0..pool.len())]);
        }
    }
    while chars.len() < len {
        chars.push(combined[rng.gen_range(0..combined.len())]);
    }
    chars.shuffle(&mut rng);
    String::from_utf8(chars).unwrap_or_default()
}

/// Estimates password entropy and maps it to a 0..=4 strength level.
pub fn evaluate_password_strength(password: &str) -> PasswordStrength {
    if password.is_empty() {
        return PasswordStrength { score: 0, entropy_bits: 0.0, label: "Empty" };
    }
    let has_lower = password.chars().any(|c| c.is_ascii_lowercase());
    let has_upper = password.chars().any(|c| c.is_ascii_uppercase());
    let has_digit = password.chars().any(|c| c.is_ascii_digit());
    let has_symbol = password.chars().any(|c| !c.is_ascii_alphanumeric());

    let mut charset = 0usize;
    if has_lower { charset += 26; }
    if has_upper { charset += 26; }
    if has_digit { charset += 10; }
    if has_symbol { charset += 32; }
    if charset == 0 { charset = 26; }

    let entropy = (password.chars().count() as f64) * (charset as f64).log2();
    let (score, label) = if entropy >= 85.0 {
        (4, "Very Strong")
    } else if entropy >= 64.0 {
        (3, "Strong")
    } else if entropy >= 45.0 {
        (2, "Good")
    } else if entropy >= 28.0 {
        (1, "Fair")
    } else {
        (0, "Weak")
    };
    PasswordStrength { score, entropy_bits: entropy, label }
}

/// Checks username availability using Steam's public `checkavail` endpoint.
pub async fn check_steam_username_availability(
    client: &reqwest::Client,
    username: &str,
) -> UsernameAvailability {
    if let Err(e) = validate_username(username) {
        return UsernameAvailability::Error(e);
    }
    let resp = match client
        .post(STEAM_CHECK_AVAIL_URL)
        .form(&[("accountname", username.trim()), ("count", "3")])
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return UsernameAvailability::Error(format!("Network error: {e}")),
    };
    if !resp.status().is_success() {
        return UsernameAvailability::Error(format!("Steam returned HTTP {}", resp.status().as_u16()));
    }
    let json: serde_json::Value = match resp.json().await {
        Ok(v) => v,
        Err(e) => return UsernameAvailability::Error(format!("Invalid response: {e}")),
    };
    if json.get("bAvailable").and_then(|v| v.as_bool()).unwrap_or(false) {
        return UsernameAvailability::Available;
    }
    let suggestions = json
        .get("rgSuggestions")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    UsernameAvailability::Taken { suggestions }
}

/// Encrypted credential vault for accounts created through the Steam Account Creation workflow.
#[derive(Debug, Clone)]
pub struct CreatedAccountsVault {
    folder: PathBuf,
    file: PathBuf,
}

impl Default for CreatedAccountsVault {
    fn default() -> Self {
        Self::new()
    }
}

impl CreatedAccountsVault {
    pub fn new() -> Self {
        Self::with_folder(app_data_dir().join("vault"))
    }

    pub fn with_folder(folder: PathBuf) -> Self {
        let file = folder.join("created-accounts.json");
        Self { folder, file }
    }

    pub fn file_path(&self) -> &Path {
        &self.file
    }

    pub fn load(&self) -> Result<Vec<StoredCreatedAccount>, String> {
        if !self.file.exists() {
            return Ok(Vec::new());
        }
        let text = fs::read_to_string(&self.file).map_err(|e| e.to_string())?;
        let doc: VaultDocument = serde_json::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("Failed to parse credential vault: {e}"))?;
        let mut items = doc.accounts;
        items.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        Ok(items)
    }

    fn save_all(&self, accounts: &[StoredCreatedAccount]) -> Result<(), String> {
        fs::create_dir_all(&self.folder).map_err(|e| e.to_string())?;
        let doc = VaultDocument {
            version: 1,
            accounts: accounts.to_vec(),
        };
        let json = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
        let temp = self.folder.join(format!(
            "created-accounts.{}.tmp",
            uuid::Uuid::new_v4().simple()
        ));
        let res = (|| -> Result<(), String> {
            fs::write(&temp, json.as_bytes()).map_err(|e| e.to_string())?;
            if fs::rename(&temp, &self.file).is_err() {
                if self.file.exists() {
                    let _ = fs::remove_file(&self.file);
                }
                fs::rename(&temp, &self.file).map_err(|e| e.to_string())?;
            }
            Ok(())
        })();
        if res.is_err() {
            let _ = fs::remove_file(&temp);
        }
        res
    }

    /// Encrypts sensitive fields with Windows DPAPI and appends/updates an account in the vault.
    #[allow(clippy::too_many_arguments)]
    pub fn add_account(
        &self,
        username: &str,
        email: &str,
        password: &str,
        verification_code: &str,
        country: &str,
        notes: &str,
        verified: bool,
    ) -> Result<StoredCreatedAccount, String> {
        validate_username(username)?;
        validate_email(email)?;
        if password.is_empty() {
            return Err("Password is required.".into());
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let entropy = format!("{VAULT_ENTROPY_PREFIX}{id}");
        let password_dpapi = dpapi_encrypt_to_hex(password, &entropy)?;
        let verification_code_dpapi = if verification_code.trim().is_empty() {
            String::new()
        } else {
            dpapi_encrypt_to_hex(verification_code.trim(), &entropy)?
        };
        let now = Local::now();
        let entry = StoredCreatedAccount {
            id,
            username: username.trim().to_string(),
            email: email.trim().to_string(),
            password_dpapi,
            verification_code_dpapi,
            country: country.trim().to_string(),
            notes: notes.trim().to_string(),
            verified,
            created_at: now,
            updated_at: now,
        };
        let mut items = self.load().unwrap_or_default();
        items.insert(0, entry.clone());
        self.save_all(&items)?;
        log_info(format!("Saved created Steam account '{}' to encrypted vault", entry.username));
        Ok(entry)
    }

    pub fn update_notes(&self, id: &str, notes: &str) -> Result<(), String> {
        let mut items = self.load()?;
        if let Some(item) = items.iter_mut().find(|a| a.id == id) {
            item.notes = notes.trim().to_string();
            item.updated_at = Local::now();
            self.save_all(&items)?;
        }
        Ok(())
    }

    pub fn delete(&self, id: &str) -> Result<bool, String> {
        let mut items = self.load()?;
        let before = items.len();
        items.retain(|a| a.id != id);
        if items.len() != before {
            self.save_all(&items)?;
            log_info("Deleted account entry from encrypted vault");
            return Ok(true);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn username_generation_and_validation() {
        for _ in 0..20 {
            let u = generate_username();
            assert!(validate_username(&u).is_ok(), "invalid generated username: {u}");
        }
        assert!(validate_username("ab").is_err());
        assert!(validate_username("1abc").is_err());
        assert!(validate_username("bad name!").is_err());
        assert!(validate_username("Valid_Name_99").is_ok());
    }

    #[test]
    fn password_generation_respects_options_and_strength() {
        let opts = PasswordOptions {
            length: 20,
            uppercase: true,
            lowercase: true,
            digits: true,
            symbols: true,
        };
        let pw = generate_password(&opts);
        assert_eq!(pw.len(), 20);
        assert!(pw.chars().any(|c| c.is_ascii_uppercase()));
        assert!(pw.chars().any(|c| c.is_ascii_lowercase()));
        assert!(pw.chars().any(|c| c.is_ascii_digit()));
        assert!(pw.chars().any(|c| !c.is_ascii_alphanumeric()));
        assert!(evaluate_password_strength(&pw).score >= 3);
    }

    #[test]
    fn email_validation() {
        assert!(validate_email("player@example.com").is_ok());
        assert!(validate_email("").is_err());
        assert!(validate_email("not-an-email").is_err());
        assert!(validate_email("a@b").is_err());
        assert!(validate_email("a b@example.com").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn vault_encrypts_and_decrypts_roundtrip() {
        let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-scratch")
            .join(format!("vault-test-{}", uuid::Uuid::new_v4().simple()));
        let vault = CreatedAccountsVault::with_folder(dir.clone());
        let saved = vault
            .add_account("test_user_99", "test@example.com", "S3cur3!Pass#2026", "ABC12", "US", "main", true)
            .expect("save account");
        let raw_json = fs::read_to_string(vault.file_path()).expect("read json");
        assert!(!raw_json.contains("S3cur3!Pass#2026"), "password must never be stored in plaintext");
        assert!(!raw_json.contains("ABC12"), "verification code must never be stored in plaintext");
        let loaded = vault.load().expect("load vault");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].decrypt_password().unwrap(), "S3cur3!Pass#2026");
        assert_eq!(loaded[0].decrypt_verification_code().unwrap(), "ABC12");
        assert!(vault.delete(&saved.id).unwrap());
        assert!(vault.load().unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
