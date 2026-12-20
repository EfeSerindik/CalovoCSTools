use crate::i18n::{t, tf};
use crate::license::percent_encode;
use crate::util::{inspect_jwt, log_error, log_warn, SteamProtoReader, SteamProtoWriter};
pub use crate::models::SteamTokenOnlineValidationResult;
use base64::Engine;
use rand::RngCore;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::time::Duration;

// ===================== 常量 =====================

const AUTH_BASE_URL: &str = "https://api.steampowered.com/IAuthenticationService/";
const ERESULT_OK: i32 = 1;
const PLATFORM_TYPE_STEAM_CLIENT: u32 = 1; // EAuthTokenPlatformType_SteamClient
const PERSISTENCE_PERSISTENT: u32 = 1; // ESessionPersistence_Persistent
const OS_TYPE_WINDOWS_10: i32 = 16; // EOSType
const DEVICE_NAME: &str = "Calovo";
const POLL_INTERVAL_MS: u64 = 2500;
const POLL_TIMEOUT_SECONDS: u64 = 120;
const AUTH_HTTP_TIMEOUT_SECONDS: u64 = 30;
const USER_AGENT: &str = "Mozilla/5.0";

pub const FINALIZE_LOGIN_URL: &str = "https://login.steampowered.com/jwt/finalizelogin";
pub const GENERATE_ACCESS_TOKEN_METHOD: &str = "GenerateAccessTokenForApp";

// ===================== 类型 =====================

/// Steam 令牌验证器（Steam Guard）类型，仅保留本流程会处理的几种。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum SteamGuardType {
    EmailCode = 2,          // 发到邮箱的验证码
    DeviceCode = 3,         // 手机令牌 TOTP 验证码
    DeviceConfirmation = 4, // 在手机 App 上点确认（无需输码）
    EmailConfirmation = 5,  // 在邮箱里点确认（无需输码）
}

impl SteamGuardType {
    pub fn from_i32(value: i32) -> Option<Self> {
        match value {
            2 => Some(Self::EmailCode),
            3 => Some(Self::DeviceCode),
            4 => Some(Self::DeviceConfirmation),
            5 => Some(Self::EmailConfirmation),
            _ => None,
        }
    }

    pub fn as_i32(self) -> i32 {
        self as i32
    }

    pub fn is_code(self) -> bool {
        matches!(self, Self::EmailCode | Self::DeviceCode)
    }

    pub fn is_confirmation(self) -> bool {
        matches!(self, Self::DeviceConfirmation | Self::EmailConfirmation)
    }
}

/// 需要用户输入 Steam Guard 验证码时的提示信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamGuardPrompt {
    pub guard_type: SteamGuardType,
    pub associated_message: Option<String>,
}

impl SteamGuardPrompt {
    pub fn new(guard_type: SteamGuardType, associated_message: Option<String>) -> Self {
        Self { guard_type, associated_message }
    }

    pub fn is_mobile(&self) -> bool {
        self.guard_type == SteamGuardType::DeviceCode
    }
}

/// 账号密码登录换取到的 refresh token（EYA 令牌）结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialsAuthResult {
    pub refresh_token: String,
    pub account_name: String,
    pub steam_id: String,
}

/// 对应 C# `SteamCredentialsAuthException`；`cancelled` 对应 C# `OperationCanceledException`
/// （用户在 Guard 提示框取消时）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamCredentialsAuthException {
    pub message: String,
    pub cancelled: bool,
}

impl SteamCredentialsAuthException {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), cancelled: false }
    }

    pub fn cancelled() -> Self {
        Self { message: t("Creds_Status_Cancelled"), cancelled: true }
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled
    }
}

impl fmt::Display for SteamCredentialsAuthException {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SteamCredentialsAuthException {}

// ===================== SteamCredentialsAuthService =====================

/// 用账号密码经 Steam Web API（IAuthenticationService）换取 refresh token（即 EYA 令牌）。
/// 全程 HTTPS、不连 CM：GetPasswordRSAPublicKey → RSA(PKCS#1 v1.5) 加密密码 →
/// BeginAuthSessionViaCredentials →（按需）Steam Guard 验证码 → 轮询 PollAuthSessionStatus 拿 refresh_token。
///
/// 关键：platform_type=SteamClient，签发的 refresh token 才带 client 受众（aud 含 client/web/renew/derive），
/// 与正常 EYA 令牌权限一致，可用于客户端登录。
#[derive(Debug, Clone)]
pub struct SteamCredentialsAuthService {
    http: reqwest::Client,
}

impl Default for SteamCredentialsAuthService {
    fn default() -> Self {
        Self::new()
    }
}

impl SteamCredentialsAuthService {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(AUTH_HTTP_TIMEOUT_SECONDS))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { http: client }
    }

    pub fn with_client(http: reqwest::Client) -> Self {
        Self { http }
    }

    /// 对应 C# `GetRefreshTokenAsync`。
    ///
    /// `guard_code_provider` 仅在 Steam 要求输入邮箱/手机令牌验证码时调用一次；
    /// 返回 `None` 或空白字符串表示用户取消（对应 C# `OperationCanceledException`，错误带 `cancelled` 标记）。
    pub async fn get_refresh_token_async<F, Fut>(
        &self,
        account_name: &str,
        password: &str,
        guard_code_provider: F,
        progress: Option<&(dyn Fn(&str) + Send + Sync)>,
    ) -> Result<CredentialsAuthResult, SteamCredentialsAuthException>
    where
        F: FnOnce(SteamGuardPrompt) -> Fut + Send,
        Fut: Future<Output = Option<String>> + Send,
    {
        report_progress(progress, &t("Creds_Progress_GettingKey"));
        let rsa_key = get_rsa_key_async(&self.http, account_name).await?;
        let encrypted_password = encrypt_password(password, &rsa_key.modulus, &rsa_key.exponent)?;

        report_progress(progress, &t("Creds_Progress_Authenticating"));
        let begin = begin_auth_async(
            &self.http,
            account_name,
            &encrypted_password,
            rsa_key.timestamp,
        )
        .await?;

        let mut client_id = begin.client_id;
        let steam_id = begin.steam_id;

        // 需要输码（邮箱/手机令牌）的先要码并提交；只需手机/邮箱点确认的直接轮询。
        let code_type = begin
            .allowed_confirmations
            .iter()
            .copied()
            .find(|guard_type| matches!(guard_type, SteamGuardType::EmailCode | SteamGuardType::DeviceCode));

        if let Some(code_type) = code_type {
            let prompt = SteamGuardPrompt::new(code_type, begin.guard_message.clone());
            let code = guard_code_provider(prompt).await;
            let Some(code) = code.filter(|code| !code.trim().is_empty()) else {
                return Err(SteamCredentialsAuthException::cancelled());
            };

            report_progress(progress, &t("Creds_Progress_SubmittingCode"));
            submit_guard_code_async(&self.http, client_id, steam_id, code.trim(), code_type).await?;
            report_progress(progress, &t("Creds_Progress_Polling"));
        } else if begin
            .allowed_confirmations
            .iter()
            .any(|guard_type| guard_type.is_confirmation())
        {
            report_progress(progress, &t("Creds_Progress_WaitingConfirm"));
        } else {
            report_progress(progress, &t("Creds_Progress_Polling"));
        }

        let max_attempts = POLL_TIMEOUT_SECONDS * 1000 / POLL_INTERVAL_MS;
        for attempt in 0..max_attempts {
            let poll = poll_auth_session_status_async(&self.http, client_id, &begin.request_id).await?;
            if poll.new_client_id != 0 {
                client_id = poll.new_client_id;
            }

            if !poll.refresh_token.is_empty() {
                let account_name = if poll.account_name.trim().is_empty() {
                    account_name.to_string()
                } else {
                    poll.account_name
                };
                return Ok(CredentialsAuthResult {
                    refresh_token: poll.refresh_token,
                    account_name,
                    steam_id: steam_id.to_string(),
                });
            }

            if attempt + 1 < max_attempts {
                tokio::time::sleep(Duration::from_millis(POLL_INTERVAL_MS)).await;
            }
        }

        Err(SteamCredentialsAuthException::new(t("Creds_Error_Timeout")))
    }
}

fn report_progress(progress: Option<&(dyn Fn(&str) + Send + Sync)>, message: &str) {
    if let Some(callback) = progress {
        callback(message);
    }
}

// ---- 各步骤 ----

#[derive(Debug, Clone)]
struct RsaKey {
    modulus: Vec<u8>,
    exponent: Vec<u8>,
    timestamp: u64,
}

#[derive(Debug, Clone)]
struct BeginResult {
    client_id: u64,
    request_id: Vec<u8>,
    steam_id: u64,
    allowed_confirmations: Vec<SteamGuardType>,
    guard_message: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct PollResult {
    new_client_id: u64,
    refresh_token: String,
    account_name: String,
}

fn proto_error(message: String) -> SteamCredentialsAuthException {
    SteamCredentialsAuthException::new(message)
}

async fn get_rsa_key_async(
    http: &reqwest::Client,
    account_name: &str,
) -> Result<RsaKey, SteamCredentialsAuthException> {
    let mut writer = SteamProtoWriter::new();
    writer.write_string(1, account_name);
    let request = writer.into_bytes();
    let body = call_async(http, "GetPasswordRSAPublicKey", request, true).await?;

    let mut modulus: Option<String> = None;
    let mut exponent: Option<String> = None;
    let mut timestamp: u64 = 0;

    let mut reader = SteamProtoReader::new(&body);
    while let Some((field, wire_type)) = reader.try_read_tag().map_err(proto_error)? {
        match field {
            1 => modulus = Some(reader.read_string(wire_type).map_err(proto_error)?),
            2 => exponent = Some(reader.read_string(wire_type).map_err(proto_error)?),
            3 => timestamp = reader.read_varint(wire_type).map_err(proto_error)?,
            _ => reader.skip(wire_type).map_err(proto_error)?,
        }
    }

    let (Some(modulus), Some(exponent)) = (modulus, exponent) else {
        return Err(SteamCredentialsAuthException::new(t("Creds_Error_NoRsaKey")));
    };
    if modulus.is_empty() || exponent.is_empty() {
        return Err(SteamCredentialsAuthException::new(t("Creds_Error_NoRsaKey")));
    }

    Ok(RsaKey {
        modulus: from_hex_even(&modulus)?,
        exponent: from_hex_even(&exponent)?,
        timestamp,
    })
}

fn from_hex_even(value: &str) -> Result<Vec<u8>, SteamCredentialsAuthException> {
    let prefixed;
    let hex_text = if !value.len().is_multiple_of(2) {
        prefixed = format!("0{}", value);
        prefixed.as_str()
    } else {
        value
    };
    hex::decode(hex_text).map_err(|e| {
        SteamCredentialsAuthException::new(format!("invalid RSA key hex: {}", e))
    })
}

async fn begin_auth_async(
    http: &reqwest::Client,
    account_name: &str,
    encrypted_password: &str,
    timestamp: u64,
) -> Result<BeginResult, SteamCredentialsAuthException> {
    // device_details.platform_type=SteamClient → refresh token 带 client 受众。
    let mut details = SteamProtoWriter::new();
    details.write_string(1, DEVICE_NAME);
    details.write_uint32(2, PLATFORM_TYPE_STEAM_CLIENT);
    details.write_int32(3, OS_TYPE_WINDOWS_10);
    let device_details = details.into_bytes();

    let mut writer = SteamProtoWriter::new();
    writer.write_string(1, DEVICE_NAME);
    writer.write_string(2, account_name);
    writer.write_string(3, encrypted_password);
    writer.write_uint64(4, timestamp);
    writer.write_bool(5, true); // remember_login
    writer.write_uint32(6, PLATFORM_TYPE_STEAM_CLIENT); // platform_type
    writer.write_uint32(7, PERSISTENCE_PERSISTENT); // persistence
    writer.write_bytes(9, &device_details);
    let request = writer.into_bytes();

    let body = call_async(http, "BeginAuthSessionViaCredentials", request, false).await?;

    let mut client_id: u64 = 0;
    let mut steam_id: u64 = 0;
    let mut request_id: Vec<u8> = Vec::new();
    let mut confirmations: Vec<SteamGuardType> = Vec::new();
    let mut guard_message: Option<String> = None;

    let mut reader = SteamProtoReader::new(&body);
    while let Some((field, wire_type)) = reader.try_read_tag().map_err(proto_error)? {
        match field {
            1 => client_id = reader.read_varint(wire_type).map_err(proto_error)?,
            2 => request_id = reader.read_length_delimited(wire_type).map_err(proto_error)?,
            4 => {
                let allowed = reader.read_length_delimited(wire_type).map_err(proto_error)?;
                let (guard_type, message) = read_allowed_confirmation(&allowed)?;
                if let Some(guard_type) = SteamGuardType::from_i32(guard_type) {
                    confirmations.push(guard_type);
                    if guard_message.is_none() {
                        guard_message = message;
                    }
                }
            }
            5 => steam_id = reader.read_varint(wire_type).map_err(proto_error)?,
            _ => reader.skip(wire_type).map_err(proto_error)?,
        }
    }

    if client_id == 0 {
        return Err(SteamCredentialsAuthException::new(t("Creds_Error_BeginFailed")));
    }

    Ok(BeginResult {
        client_id,
        request_id,
        steam_id,
        allowed_confirmations: confirmations,
        guard_message,
    })
}

fn read_allowed_confirmation(body: &[u8]) -> Result<(i32, Option<String>), SteamCredentialsAuthException> {
    let mut reader = SteamProtoReader::new(body);
    let mut guard_type: i32 = 0;
    let mut message: Option<String> = None;

    while let Some((field, wire_type)) = reader.try_read_tag().map_err(proto_error)? {
        match field {
            1 => guard_type = reader.read_varint(wire_type).map_err(proto_error)? as i32,
            2 => message = Some(reader.read_string(wire_type).map_err(proto_error)?),
            _ => reader.skip(wire_type).map_err(proto_error)?,
        }
    }

    Ok((guard_type, message))
}

async fn submit_guard_code_async(
    http: &reqwest::Client,
    client_id: u64,
    steam_id: u64,
    code: &str,
    code_type: SteamGuardType,
) -> Result<(), SteamCredentialsAuthException> {
    let mut writer = SteamProtoWriter::new();
    writer.write_uint64(1, client_id);
    writer.write_fixed64(2, steam_id); // proto: steamid 是 fixed64（wire type 1），不是 varint
    writer.write_string(3, code);
    writer.write_uint32(4, code_type.as_i32() as u32);
    let request = writer.into_bytes();

    call_async(http, "UpdateAuthSessionWithSteamGuardCode", request, false).await?;
    Ok(())
}

async fn poll_auth_session_status_async(
    http: &reqwest::Client,
    client_id: u64,
    request_id: &[u8],
) -> Result<PollResult, SteamCredentialsAuthException> {
    let mut writer = SteamProtoWriter::new();
    writer.write_uint64(1, client_id);
    writer.write_bytes(2, request_id);
    let request = writer.into_bytes();

    let body = call_async(http, "PollAuthSessionStatus", request, false).await?;

    let mut result = PollResult::default();
    let mut reader = SteamProtoReader::new(&body);
    while let Some((field, wire_type)) = reader.try_read_tag().map_err(proto_error)? {
        match field {
            1 => result.new_client_id = reader.read_varint(wire_type).map_err(proto_error)?,
            3 => result.refresh_token = reader.read_string(wire_type).map_err(proto_error)?,
            6 => result.account_name = reader.read_string(wire_type).map_err(proto_error)?,
            _ => reader.skip(wire_type).map_err(proto_error)?,
        }
    }
    Ok(result)
}

// ---- Web 传输：input_protobuf_encoded（base64 protobuf），响应是 protobuf，状态在 x-eresult 头。
//      GetPasswordRSAPublicKey 是 GET-only（POST 返回 405），其余方法用 POST。 ----

async fn call_async(
    http: &reqwest::Client,
    method: &str,
    request: Vec<u8>,
    use_get: bool,
) -> Result<Vec<u8>, SteamCredentialsAuthException> {
    let encoded = base64::engine::general_purpose::STANDARD.encode(&request);

    let response_result = if use_get {
        let url = format!(
            "{}{}/v1/?input_protobuf_encoded={}",
            AUTH_BASE_URL,
            method,
            percent_encode(&encoded)
        );
        http.get(url).send().await
    } else {
        let url = format!("{}{}/v1/", AUTH_BASE_URL, method);
        http.post(url)
            .form(&[("input_protobuf_encoded", encoded.as_str())])
            .send()
            .await
    };

    let response = response_result.map_err(|e| {
        log_error(format!("Steam 登录 API 请求失败（{}）：{}", method, e));
        SteamCredentialsAuthException::new(e.to_string())
    })?;

    let mut eresult = ERESULT_OK;
    if let Some(parsed) = response
        .headers()
        .get("x-eresult")
        .and_then(|value| value.to_str().ok())
        .and_then(|text| text.trim().parse::<i32>().ok())
    {
        eresult = parsed;
    } else if !response.status().is_success() {
        eresult = -1;
    }
    let error_message = response
        .headers()
        .get("x-error_message")
        .and_then(|value| value.to_str().ok())
        .map(|text| text.to_string());

    let body = response
        .bytes()
        .await
        .map_err(|e| SteamCredentialsAuthException::new(e.to_string()))?
        .to_vec();

    if eresult != ERESULT_OK {
        let message = map_eresult(eresult, error_message.as_deref());
        log_warn(format!("Steam 登录 API 返回错误（{}）：{}", method, message));
        return Err(SteamCredentialsAuthException::new(message));
    }

    Ok(body)
}

fn map_eresult(eresult: i32, error_message: Option<&str>) -> String {
    match eresult {
        5 => t("Creds_Error_InvalidPassword"),       // InvalidPassword
        84 => t("Creds_Error_RateLimited"),           // RateLimitExceeded
        65 | 88 => t("Creds_Error_GuardMismatch"),    // InvalidLoginAuthCode / TwoFactorCodeMismatch
        _ => {
            let message = error_message.unwrap_or("");
            if message.trim().is_empty() {
                tf("Creds_Error_Failed_Format", &[eresult.to_string()])
            } else {
                tf(
                    "Creds_Error_FailedMsg_Format",
                    &[eresult.to_string(), message.to_string()],
                )
            }
        }
    }
}

fn encrypt_password(
    password: &str,
    modulus_bytes: &[u8],
    exponent_bytes: &[u8],
) -> Result<String, SteamCredentialsAuthException> {
    let modulus = BigUint::from_be_bytes(modulus_bytes);
    if modulus.is_zero() || modulus_bytes.is_empty() {
        return Err(SteamCredentialsAuthException::new(t("Creds_Error_NoRsaKey")));
    }
    let exponent = BigUint::from_be_bytes(exponent_bytes);

    let key_len = modulus_bytes.len();
    let message = password.as_bytes();
    if key_len < 11 || message.len() > key_len - 11 {
        return Err(SteamCredentialsAuthException::new(
            "RSA encryption failed: password too long for key",
        ));
    }

    // PKCS#1 v1.5 type 2 padding: 0x00 || 0x02 || PS(non-zero random) || 0x00 || M
    let padding_len = key_len - message.len() - 3;
    let mut padding = vec![0u8; padding_len];
    let mut rng = rand::thread_rng();
    let mut filled = 0;
    while filled < padding_len {
        let mut byte = [0u8; 1];
        rng.fill_bytes(&mut byte);
        if byte[0] != 0 {
            padding[filled] = byte[0];
            filled += 1;
        }
    }

    let mut block = Vec::with_capacity(key_len);
    block.push(0x00);
    block.push(0x02);
    block.extend_from_slice(&padding);
    block.push(0x00);
    block.extend_from_slice(message);

    let value = BigUint::from_be_bytes(&block);
    let encrypted = value.pow_mod(&exponent, &modulus);
    Ok(base64::engine::general_purpose::STANDARD.encode(encrypted.to_be_bytes_padded(key_len)))
}

// ===================== 大整数模幂（无额外 crate） =====================

/// 极简无符号大整数（little-endian base 2^32），仅实现 RSA PKCS#1 v1.5 加密所需的运算。
#[derive(Clone, Debug, PartialEq, Eq)]
struct BigUint {
    limbs: Vec<u32>,
}

impl BigUint {
    fn zero() -> Self {
        Self { limbs: Vec::new() }
    }

    fn one() -> Self {
        Self { limbs: vec![1] }
    }

    fn from_be_bytes(bytes: &[u8]) -> Self {
        let mut limbs = Vec::with_capacity(bytes.len().div_ceil(4));
        let mut end = bytes.len();
        while end > 0 {
            let start = end.saturating_sub(4);
            let mut value: u32 = 0;
            for &byte in &bytes[start..end] {
                value = (value << 8) | byte as u32;
            }
            limbs.push(value);
            end = start;
        }
        let mut out = Self { limbs };
        out.normalize();
        out
    }

    fn normalize(&mut self) {
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
    }

    fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    fn bit_len(&self) -> usize {
        match self.limbs.last() {
            None => 0,
            Some(&top) => (self.limbs.len() - 1) * 32 + (32 - top.leading_zeros() as usize),
        }
    }

    fn bit(&self, index: usize) -> bool {
        let limb = index / 32;
        if limb >= self.limbs.len() {
            false
        } else {
            ((self.limbs[limb] >> (index % 32)) & 1) == 1
        }
    }

    fn cmp_big(&self, other: &Self) -> Ordering {
        if self.limbs.len() != other.limbs.len() {
            return self.limbs.len().cmp(&other.limbs.len());
        }
        for index in (0..self.limbs.len()).rev() {
            match self.limbs[index].cmp(&other.limbs[index]) {
                Ordering::Equal => continue,
                ordering => return ordering,
            }
        }
        Ordering::Equal
    }

    fn sub(&self, other: &Self) -> Self {
        // precondition: self >= other
        let mut limbs = Vec::with_capacity(self.limbs.len());
        let mut borrow: i64 = 0;
        for (index, limb) in self.limbs.iter().enumerate() {
            let a = *limb as i64;
            let b = *other.limbs.get(index).unwrap_or(&0) as i64;
            let mut diff = a - b - borrow;
            if diff < 0 {
                diff += 1i64 << 32;
                borrow = 1;
            } else {
                borrow = 0;
            }
            limbs.push(diff as u32);
        }
        debug_assert_eq!(borrow, 0);
        let mut out = Self { limbs };
        out.normalize();
        out
    }

    fn mul(&self, other: &Self) -> Self {
        if self.is_zero() || other.is_zero() {
            return Self::zero();
        }
        let mut limbs = vec![0u32; self.limbs.len() + other.limbs.len()];
        for (i, &a) in self.limbs.iter().enumerate() {
            let mut carry: u64 = 0;
            for (j, &b) in other.limbs.iter().enumerate() {
                let index = i + j;
                let current = limbs[index] as u64 + a as u64 * b as u64 + carry;
                limbs[index] = current as u32;
                carry = current >> 32;
            }
            let mut index = i + other.limbs.len();
            while carry != 0 {
                if index >= limbs.len() {
                    limbs.push(0);
                }
                let current = limbs[index] as u64 + carry;
                limbs[index] = current as u32;
                carry = current >> 32;
                index += 1;
            }
        }
        let mut out = Self { limbs };
        out.normalize();
        out
    }

    fn shl1(&mut self) {
        let mut carry: u32 = 0;
        for limb in self.limbs.iter_mut() {
            let next_carry = *limb >> 31;
            *limb = (*limb << 1) | carry;
            carry = next_carry;
        }
        if carry != 0 {
            self.limbs.push(carry);
        }
    }

    fn set_low_bit(&mut self) {
        if self.limbs.is_empty() {
            self.limbs.push(1);
        } else {
            self.limbs[0] |= 1;
        }
    }

    fn rem(&self, modulus: &Self) -> Self {
        if modulus.is_zero() {
            return Self::zero();
        }
        if self.cmp_big(modulus) == Ordering::Less {
            return self.clone();
        }
        let mut remainder = Self::zero();
        for index in (0..self.bit_len()).rev() {
            remainder.shl1();
            if self.bit(index) {
                remainder.set_low_bit();
            }
            if remainder.cmp_big(modulus) != Ordering::Less {
                remainder = remainder.sub(modulus);
            }
        }
        remainder
    }

    fn pow_mod(&self, exponent: &Self, modulus: &Self) -> Self {
        if modulus.is_zero() {
            return Self::zero();
        }
        if modulus.limbs.len() == 1 && modulus.limbs[0] == 1 {
            return Self::zero();
        }
        let mut result = Self::one();
        let base = self.rem(modulus);
        let exp_bits = exponent.bit_len();
        for index in (0..exp_bits).rev() {
            result = result.mul(&result).rem(modulus);
            if exponent.bit(index) {
                result = result.mul(&base).rem(modulus);
            }
        }
        result
    }

    fn to_be_bytes_padded(&self, len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        for (offset, slot) in out.iter_mut().enumerate() {
            let little_endian_index = len - 1 - offset;
            let limb_index = little_endian_index / 4;
            let byte_in_limb = little_endian_index % 4;
            if limb_index < self.limbs.len() {
                *slot = ((self.limbs[limb_index] >> (byte_in_limb * 8)) & 0xff) as u8;
            }
        }
        out
    }
}

// ===================== SteamWebSession =====================

/// steamcommunity.com 的已认证 Web 会话凭据。
///
/// C# 版通过已登录的 CM 会话调用 GenerateAccessTokenForApp；Rust 侧用纯 HTTP 等价流程：
/// POST login.steampowered.com/jwt/finalizelogin（nonce=refresh token）→ 按 transfer_info
/// POST 到各域 /login/settoken 转移 Cookie → 从 steamLoginSecure Cookie 取出 access token
/// （若未取到则回退调用 IAuthenticationService/GenerateAccessTokenForApp），最后拼出
/// steamLoginSecure / sessionid / clientsessionid Cookie 头。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamWebSession {
    pub cookie_header: String,
    pub session_id: String,
    pub access_token: String,
}

impl SteamWebSession {
    pub fn new(cookie_header: impl Into<String>, session_id: impl Into<String>, access_token: impl Into<String>) -> Self {
        Self {
            cookie_header: cookie_header.into(),
            session_id: session_id.into(),
            access_token: access_token.into(),
        }
    }

    /// 由已知 access token 直接构造会话 Cookie（与 C# `BuildAsync` 的 Cookie 拼法一致）。
    pub fn from_access_token(steam_id: &str, access_token: &str) -> Self {
        let session_id = random_hex(12);
        let client_session_id = random_hex(8);
        let steam_login_secure = percent_encode(&format!("{}||{}", steam_id, access_token));
        let cookie_header = format!(
            "steamLoginSecure={}; sessionid={}; clientsessionid={}",
            steam_login_secure, session_id, client_session_id
        );
        Self { cookie_header, session_id, access_token: access_token.to_string() }
    }

    /// 用 EYA refresh token 通过 Steam 登录 Web 流程换取 steamcommunity Web 会话。
    pub async fn build(refresh_token: &str, steam_id: &str) -> Result<Self, String> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(AUTH_HTTP_TIMEOUT_SECONDS))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self::build_with_client(&client, refresh_token, steam_id).await
    }

    /// 可配置 HTTP 客户端版本。建议客户端关闭自动重定向并手动管理 Cookie。
    pub async fn build_with_client(
        client: &reqwest::Client,
        refresh_token: &str,
        steam_id: &str,
    ) -> Result<Self, String> {
        let session_id = random_hex(12);
        let client_session_id = random_hex(8);
        let mut jar: HashMap<String, String> = HashMap::new();
        jar.insert("sessionid".to_string(), session_id.clone());

        let response = client
            .post(FINALIZE_LOGIN_URL)
            .header(reqwest::header::USER_AGENT, USER_AGENT)
            .form(&[
                ("nonce", refresh_token),
                ("sessionid", session_id.as_str()),
                ("redir", "https://steamcommunity.com/login/home/?goto="),
            ])
            .send()
            .await
            .map_err(|e| format!("{}: {}", t("Cm_Error_GetAccessTokenFailed"), e))?;

        let status = response.status();
        capture_set_cookies(response.headers(), &mut jar);
        let text = response.text().await.unwrap_or_default();
        let json: Option<Value> = serde_json::from_str(&text).ok();

        if !status.is_success() {
            if let Some(root) = json.as_ref() {
                if let Some(eresult) = json_eresult(root) {
                    if eresult != ERESULT_OK {
                        let message = map_eresult(eresult, json_error_message(root).as_deref());
                        log_warn(format!("finalizelogin 失败（HTTP {}）：{}", status.as_u16(), message));
                        return Err(message);
                    }
                }
            }
            log_warn(format!("finalizelogin 失败：HTTP {}", status.as_u16()));
            return Err(format!("{} (HTTP {})", t("Cm_Error_GetAccessTokenFailed"), status.as_u16()));
        }

        let Some(root) = json else {
            return Err(t("Cm_Error_GetAccessTokenFailed"));
        };

        if root.get("success").and_then(Value::as_bool) == Some(false)
            || json_eresult(&root).is_some_and(|result| result != ERESULT_OK)
        {
            let eresult = json_eresult(&root).unwrap_or(-1);
            let message = map_eresult(eresult, json_error_message(&root).as_deref());
            log_warn(format!("finalizelogin 被拒绝：{}", message));
            return Err(message);
        }

        if let Some(transfers) = root.get("transfer_info").and_then(Value::as_array) {
            for transfer in transfers {
                let Some(url) = transfer.get("url").and_then(Value::as_str) else {
                    continue;
                };
                let Some(params) = transfer.get("params").and_then(Value::as_object) else {
                    continue;
                };
                let form_pairs: Vec<(String, String)> = params
                    .iter()
                    .map(|(key, value)| (key.clone(), json_scalar_to_string(value)))
                    .collect();
                let form_refs: Vec<(&str, &str)> = form_pairs
                    .iter()
                    .map(|(key, value)| (key.as_str(), value.as_str()))
                    .collect();

                let mut request = client
                    .post(url)
                    .header(reqwest::header::USER_AGENT, USER_AGENT)
                    .form(&form_refs);
                let cookie_header = jar_cookie_header(&jar);
                if !cookie_header.is_empty() {
                    request = request.header(reqwest::header::COOKIE, cookie_header);
                }
                match request.send().await {
                    Ok(transfer_response) => {
                        capture_set_cookies(transfer_response.headers(), &mut jar);
                        let _ = transfer_response.bytes().await;
                    }
                    Err(err) => {
                        log_warn(format!("Cookie 转移请求失败（{}）：{}", url, err));
                    }
                }
            }
        }

        let mut access_token = jar
            .get("steamLoginSecure")
            .and_then(|value| decode_login_secure(value, steam_id));

        if access_token.is_none() {
            access_token = extract_transfer_parameter_token(&root);
        }

        if access_token.is_none() {
            // 回退：直接调用 IAuthenticationService/GenerateAccessTokenForApp（部分会话可能可用）。
            match web_generate_access_token(client, refresh_token, steam_id).await {
                Ok(token) if !token.trim().is_empty() => access_token = Some(token),
                Ok(_) => {}
                Err(err) => {
                    log_warn(format!("GenerateAccessTokenForApp 回退失败：{}", err));
                }
            }
        }

        let Some(access_token) = access_token.filter(|token| !token.trim().is_empty()) else {
            return Err(t("Cm_Error_AccessTokenEmpty"));
        };

        let steam_login_secure = percent_encode(&format!("{}||{}", steam_id, access_token));
        let cookie_header = format!(
            "steamLoginSecure={}; sessionid={}; clientsessionid={}",
            steam_login_secure, session_id, client_session_id
        );

        Ok(Self { cookie_header, session_id, access_token })
    }
}

async fn web_generate_access_token(
    client: &reqwest::Client,
    refresh_token: &str,
    steam_id: &str,
) -> Result<String, SteamCredentialsAuthException> {
    let steam_id_number: u64 = steam_id.trim().parse().map_err(|e| {
        SteamCredentialsAuthException::new(format!("invalid steam id '{}': {}", steam_id, e))
    })?;

    let mut writer = SteamProtoWriter::new();
    writer.write_string(1, refresh_token);
    writer.write_fixed64(2, steam_id_number);
    writer.write_int32(3, 0);
    let request = writer.into_bytes();

    let body = call_async(client, GENERATE_ACCESS_TOKEN_METHOD, request, false).await?;

    let mut reader = SteamProtoReader::new(&body);
    while let Some((field, wire_type)) = reader.try_read_tag().map_err(proto_error)? {
        if field == 1 {
            return reader.read_string(wire_type).map_err(proto_error);
        }
        reader.skip(wire_type).map_err(proto_error)?;
    }
    Err(SteamCredentialsAuthException::new(t("Cm_Error_AccessTokenEmpty")))
}

fn capture_set_cookies(headers: &reqwest::header::HeaderMap, jar: &mut HashMap<String, String>) {
    for value in headers.get_all(reqwest::header::SET_COOKIE).iter() {
        let Ok(text) = value.to_str() else { continue };
        let first = text.split(';').next().unwrap_or("").trim();
        if let Some((name, cookie_value)) = first.split_once('=') {
            let name = name.trim();
            if !name.is_empty() {
                jar.insert(name.to_string(), cookie_value.trim().to_string());
            }
        }
    }
}

fn jar_cookie_header(jar: &HashMap<String, String>) -> String {
    jar.iter()
        .map(|(name, value)| format!("{}={}", name, value))
        .collect::<Vec<_>>()
        .join("; ")
}

fn decode_login_secure(value: &str, _steam_id: &str) -> Option<String> {
    let decoded = percent_decode(value);
    let token = if let Some((_, token)) = decoded.split_once("||") {
        token
    } else if let Some((_, token)) = decoded.split_once('|') {
        token
    } else {
        return None;
    };
    let token = token.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

fn extract_transfer_parameter_token(root: &Value) -> Option<String> {
    let params = root.get("transfer_parameters")?;
    for key in ["access_token", "token_secure", "token"] {
        let Some(value) = params.get(key).and_then(Value::as_str) else {
            continue;
        };
        let value = percent_decode(value);
        let trimmed = value.trim();
        if looks_like_jwt(trimmed) {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn looks_like_jwt(value: &str) -> bool {
    let parts: Vec<&str> = value.split('.').collect();
    parts.len() == 3 && parts.iter().all(|part| !part.is_empty())
}

fn json_scalar_to_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn json_eresult(root: &Value) -> Option<i32> {
    root.get("eresult")
        .or_else(|| root.get("result"))
        .and_then(|value| {
            if let Some(number) = value.as_i64() {
                i32::try_from(number).ok()
            } else {
                value.as_str().and_then(|text| text.trim().parse::<i32>().ok())
            }
        })
}

fn json_error_message(root: &Value) -> Option<String> {
    root.get("message")
        .or_else(|| root.get("errmsg"))
        .or_else(|| root.get("error_message"))
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .map(|text| text.to_string())
}

pub fn random_hex(byte_count: usize) -> String {
    let mut bytes = vec![0u8; byte_count];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (hex_nibble(bytes[index + 1]), hex_nibble(bytes[index + 2])) {
                out.push((high << 4) | low);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

// ===================== SteamTokenOnlineValidationService =====================

/// 对应 C# `SteamTokenOnlineValidationService`：
/// 先本地校验 EYA 令牌（JWT），再向 Steam 在线确认。
/// C# 通过 CM 登录验证；Rust 侧以 login.steampowered.com/jwt/finalizelogin 的 refresh token
/// 校验结果作为在线探针（令牌被撤销/过期时 Steam 会拒绝）。
#[derive(Debug, Clone)]
pub struct SteamTokenOnlineValidationService {
    http: reqwest::Client,
}

impl Default for SteamTokenOnlineValidationService {
    fn default() -> Self {
        Self::new()
    }
}

impl SteamTokenOnlineValidationService {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(AUTH_HTTP_TIMEOUT_SECONDS))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { http: client }
    }

    pub fn with_client(http: reqwest::Client) -> Self {
        Self { http }
    }

    /// 对应 C# `ValidateAsync`：本地无效直接返回 `is_valid=false` 与本地化状态；
    /// 网络级失败返回 `Err`，令牌被 Steam 拒绝返回 `Ok(is_valid=false, status)`。
    pub async fn validate_async(
        &self,
        refresh_token: &str,
    ) -> Result<SteamTokenOnlineValidationResult, String> {
        let token_info = inspect_jwt(refresh_token);
        if !token_info.is_valid {
            return Ok(SteamTokenOnlineValidationResult {
                is_valid: false,
                status: token_info.status,
            });
        }

        let Some(steam_id) = token_info.steam_id.filter(|id| !id.trim().is_empty()) else {
            return Ok(SteamTokenOnlineValidationResult {
                is_valid: false,
                status: t("Jwt_Status_MissingSteamId"),
            });
        };

        let session_id = random_hex(12);
        let response = self
            .http
            .post(FINALIZE_LOGIN_URL)
            .header(reqwest::header::USER_AGENT, USER_AGENT)
            .form(&[
                ("nonce", refresh_token),
                ("sessionid", session_id.as_str()),
                ("redir", "https://steamcommunity.com/login/home/?goto="),
            ])
            .send()
            .await
            .map_err(|e| e.to_string())?;

        let status = response.status();
        let header_eresult = response
            .headers()
            .get("x-eresult")
            .and_then(|value| value.to_str().ok())
            .and_then(|text| text.trim().parse::<i32>().ok());
        let text = response.text().await.map_err(|e| e.to_string())?;

        if status.is_server_error() {
            return Err(format!("HTTP {}", status.as_u16()));
        }

        let json: Option<Value> = serde_json::from_str(&text).ok();
        let eresult = json.as_ref().and_then(json_eresult).or(header_eresult);
        let success_flag = json
            .as_ref()
            .and_then(|root| root.get("success"))
            .and_then(Value::as_bool);
        let has_transfer = json
            .as_ref()
            .and_then(|root| root.get("transfer_info"))
            .and_then(Value::as_array)
            .is_some_and(|items| !items.is_empty());
        let returned_steam_id = json
            .as_ref()
            .and_then(|root| root.get("steamID"))
            .and_then(Value::as_str)
            .map(|id| id.trim().to_string());
        let id_matches = returned_steam_id
            .as_deref()
            .map(|returned| returned.is_empty() || returned == steam_id)
            .unwrap_or(true);

        if status.is_success()
            && success_flag != Some(false)
            && eresult.is_none_or(|code| code == ERESULT_OK)
            && (has_transfer || (returned_steam_id.is_some() && id_matches))
            && id_matches
        {
            return Ok(SteamTokenOnlineValidationResult {
                is_valid: true,
                status: t("Token_Result_Accepted"),
            });
        }

        let message = json.as_ref().and_then(json_error_message).unwrap_or_default();
        let code = eresult.unwrap_or(-1);
        let status_text = match code {
            26 => t("Cm_Error_TokenRevoked"),
            27 => t("Cm_Error_TokenExpired"),
            5 | 8 | 15 | 63 => t("Cm_Error_TokenRejected"),
            _ => {
                if !message.trim().is_empty() {
                    message
                } else {
                    t("Cm_Error_TokenRejected")
                }
            }
        };
        log_warn(format!("Steam 在线令牌校验未通过：{}", status_text));
        Ok(SteamTokenOnlineValidationResult {
            is_valid: false,
            status: status_text,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn big_from_u64(value: u64) -> BigUint {
        BigUint::from_be_bytes(&value.to_be_bytes())
    }

    #[test]
    fn biguint_basic_arithmetic() {
        let a = big_from_u64(0xFFFF_FFFF);
        let b = big_from_u64(0xFFFF_FFFF);
        assert_eq!(a.mul(&b), BigUint::from_be_bytes(&[0xff, 0xff, 0xff, 0xfe, 0x00, 0x00, 0x00, 0x01]));
        let c = BigUint::from_be_bytes(&[0x01, 0x00, 0x00, 0x00, 0x00]); // 2^32
        assert_eq!(c.rem(&big_from_u64(97)), big_from_u64((1u64 << 32) % 97));
        assert_eq!(big_from_u64(2).pow_mod(&big_from_u64(10), &big_from_u64(1000)), big_from_u64(24));
    }

    #[test]
    fn rsa_pkcs1_v15_padding_structure() {
        // 验证密文长度 = 模长，且 e=1 时能直接观察 PKCS#1 v1.5 type 2 填充结构。
        let n_hex = "c8914d30423cf3315d0cb834851144b7b14c7948c2dba3dc464af8e0acf3f6f007271402472fc0214b2bc6911cc52072fc9dce7b50efcb79e68b6dd277681bb9";
        let modulus = from_hex_even(n_hex).unwrap();
        assert_eq!(modulus.len(), 64);
        let n = BigUint::from_be_bytes(&modulus);
        let block = encrypt_password("hunter2", &modulus, &from_hex_even("010001").unwrap()).unwrap();
        let cipher = base64::engine::general_purpose::STANDARD.decode(block).unwrap();
        assert_eq!(cipher.len(), 64);
        let c = BigUint::from_be_bytes(&cipher);
        assert!(c.cmp_big(&n) == Ordering::Less);
        assert!(!c.is_zero());

        let padded = encrypt_password("hunter2", &modulus, &from_hex_even("01").unwrap()).unwrap();
        let block_bytes = base64::engine::general_purpose::STANDARD.decode(padded).unwrap();
        assert_eq!(block_bytes[0], 0x00);
        assert_eq!(block_bytes[1], 0x02);
        assert!(block_bytes[2..block_bytes.len() - 8].iter().all(|&b| b != 0));
        assert_eq!(&block_bytes[block_bytes.len() - 8..], b"\x00hunter2");
    }

    #[test]
    fn web_session_cookie_format_matches_csharp() {
        let session = SteamWebSession::from_access_token("76561198000000000", "eyJhbGciOiJIUzI1NiJ9.abc.def");
        assert!(session
            .cookie_header
            .starts_with("steamLoginSecure=76561198000000000%7C%7CeyJhbGciOiJIUzI1NiJ9.abc.def; sessionid="));
        assert!(session.cookie_header.contains("; clientsessionid="));
        assert_eq!(session.session_id.len(), 24);
    }

    #[test]
    fn decodes_login_secure_cookie() {
        let token = "76561198000000000%7C%7CeyJabc.def.ghi";
        assert_eq!(
            decode_login_secure(token, "76561198000000000").as_deref(),
            Some("eyJabc.def.ghi")
        );
    }
}
