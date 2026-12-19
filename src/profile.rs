// Re-export clearly so callers looking for the web session in profile/credentials both find it.
pub use crate::credentials::SteamWebSession;
use crate::i18n::{t, tf};
use crate::license::{html_decode, percent_encode};
use crate::util::{log_error, log_warn, validate_jwt};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::future::Future;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

const FILE_UPLOADER_URL: &str = "https://steamcommunity.com/actions/FileUploader";
const USER_AGENT: &str = "Mozilla/5.0";
const PROFILE_HTTP_TIMEOUT_SECONDS: u64 = 60;
const PROFILE_FETCH_TIMEOUT_SECONDS: u64 = 6;
const MAX_PROFILE_REDIRECT_HOPS: usize = 4;

/// 一键个性化要应用的内容。字段为 None/空白表示不改该项；`clear_alias_history` 在其它步骤之后执行。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteamProfileApplyRequest {
    #[serde(default)]
    pub persona_name: Option<String>,
    #[serde(default)]
    pub real_name: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub avatar_image_path: Option<String>,
    #[serde(default)]
    pub clear_alias_history: bool,
}

impl SteamProfileApplyRequest {
    pub fn new(
        persona_name: Option<String>,
        real_name: Option<String>,
        summary: Option<String>,
        avatar_image_path: Option<String>,
        clear_alias_history: bool,
    ) -> Self {
        Self { persona_name, real_name, summary, avatar_image_path, clear_alias_history }
    }
}

/// 个性化应用结果：分别记录资料表单（昵称 / 真名 / 概要）、头像、曾用名清理是否被请求、是否成功及失败原因。
/// `name_requested` 单独记录昵称是否在表单里被修改，供调用方决定是否更新本地账号记录。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteamProfileApplyResult {
    #[serde(default)]
    pub profile_requested: bool,
    #[serde(default)]
    pub profile_applied: bool,
    #[serde(default)]
    pub profile_error: Option<String>,
    #[serde(default)]
    pub name_requested: bool,
    #[serde(default)]
    pub avatar_requested: bool,
    #[serde(default)]
    pub avatar_applied: bool,
    #[serde(default)]
    pub avatar_error: Option<String>,
    #[serde(default)]
    pub alias_clear_requested: bool,
    #[serde(default)]
    pub aliases_cleared: bool,
    #[serde(default)]
    pub alias_clear_error: Option<String>,
}

impl SteamProfileApplyResult {
    /// 昵称确实被请求修改且资料表单保存成功。
    pub fn name_applied(&self) -> bool {
        self.name_requested && self.profile_applied
    }

    pub fn is_full_success(&self) -> bool {
        (!self.profile_requested || self.profile_applied)
            && (!self.avatar_requested || self.avatar_applied)
            && (!self.alias_clear_requested || self.aliases_cleared)
    }
}

/// 通过 Steam refresh token 经 web 换 access token，再走 steamcommunity 表单应用个性化资料。
/// 全程 HTTP，不依赖 CM WebSocket。
#[derive(Debug, Clone)]
pub struct SteamProfileService {
    http: reqwest::Client,
}

impl Default for SteamProfileService {
    fn default() -> Self {
        Self::new()
    }
}

impl SteamProfileService {
    /// 与 C# 一致的强约束 client：手动挂 Cookie 头、关闭自动重定向、60 秒超时。
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(PROFILE_HTTP_TIMEOUT_SECONDS))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { http: client }
    }

    /// 使用自定义 HTTP 客户端（应关闭自动重定向并自行管理 Cookie）。
    pub fn with_client(http: reqwest::Client) -> Self {
        Self { http }
    }

    /// 对应 C# `ApplyAsync`。
    pub async fn apply_async(
        &self,
        steam_token: &str,
        request: &SteamProfileApplyRequest,
        progress: Option<&(dyn Fn(&str) + Send + Sync)>,
    ) -> Result<SteamProfileApplyResult, String> {
        let trimmed_name = null_if_blank(request.persona_name.as_deref());
        let trimmed_real_name = null_if_blank(request.real_name.as_deref());
        // TextBox 内部用 \r 作换行符；Steam 概要按 \n 存，提交前统一。
        let trimmed_summary = null_if_blank(request.summary.as_deref())
            .map(|s| s.replace("\r\n", "\n").replace('\r', "\n"));
        let has_profile_fields = trimmed_name.is_some()
            || trimmed_real_name.is_some()
            || trimmed_summary.is_some();
        let has_avatar = request
            .avatar_image_path
            .as_deref()
            .is_some_and(|path| !path.trim().is_empty() && Path::new(path).exists());

        if !has_profile_fields && !has_avatar && !request.clear_alias_history {
            return Err(t("Profile_Error_NothingToApply"));
        }

        report_progress(progress, &t("Profile_Progress_ValidatingToken"));
        let token = validate_jwt(steam_token)?;

        // C# 先连 CM 再用 CM 已登录会话换 web access token；Rust 侧直接走
        // login.steampowered.com/jwt/finalizelogin + settoken 转移 Cookie（见 SteamWebSession::build）。
        report_progress(progress, &t("Profile_Progress_Connecting"));
        report_progress(progress, &t("Profile_Progress_GettingWebSession"));
        let session = SteamWebSession::build_with_client(&self.http, steam_token, &token.steam_id).await?;

        let mut profile_applied = false;
        let mut profile_error = None;
        if has_profile_fields {
            report_progress(progress, &t("Profile_Progress_SavingProfile"));
            let (ok, err) = run_step(
                "profile",
                save_profile_async(
                    &self.http,
                    &token.steam_id,
                    trimmed_name.as_deref(),
                    trimmed_real_name.as_deref(),
                    trimmed_summary.as_deref(),
                    &session,
                ),
            )
            .await;
            profile_applied = ok;
            profile_error = err;
        }

        let mut avatar_applied = false;
        let mut avatar_error = None;
        if has_avatar {
            report_progress(progress, &t("Profile_Progress_UploadingAvatar"));
            let avatar_path = request.avatar_image_path.as_deref().unwrap_or("");
            let (ok, err) = run_step(
                "avatar",
                upload_avatar_async(&self.http, &token.steam_id, avatar_path, &session),
            )
            .await;
            avatar_applied = ok;
            avatar_error = err;
        }

        // 曾用名清理放最后：改名成功后旧昵称刚被计入历史，此时清掉才能把它一并抹去。
        let mut aliases_cleared = false;
        let mut alias_clear_error = None;
        if request.clear_alias_history {
            report_progress(progress, &t("Profile_Progress_ClearingAliases"));
            let (ok, err) = run_step(
                "alias",
                clear_alias_history_async(&self.http, &token.steam_id, &session),
            )
            .await;
            aliases_cleared = ok;
            alias_clear_error = err;
        }

        Ok(SteamProfileApplyResult {
            profile_requested: has_profile_fields,
            profile_applied,
            profile_error,
            name_requested: trimmed_name.is_some(),
            avatar_requested: has_avatar,
            avatar_applied,
            avatar_error,
            alias_clear_requested: request.clear_alias_history,
            aliases_cleared,
            alias_clear_error,
        })
    }

    /// 供历史记录/资料预览使用：抓取 Steam 社区 XML 资料（昵称 + 头像 URL）。
    pub async fn fetch_profile_async(steam_id: &str) -> Option<SteamProfileData> {
        fetch_steam_profile_async(steam_id).await
    }

    /// 供历史记录/资料预览使用：下载头像字节并通过图片魔数校验。
    pub async fn fetch_avatar_bytes_async(avatar_url: &str) -> Option<Vec<u8>> {
        fetch_avatar_bytes_async(avatar_url).await
    }

    pub fn looks_like_image(bytes: &[u8]) -> bool {
        looks_like_image(bytes)
    }
}

fn report_progress(progress: Option<&(dyn Fn(&str) + Send + Sync)>, message: &str) {
    if let Some(callback) = progress {
        callback(message);
    }
}

fn null_if_blank(value: Option<&str>) -> Option<String> {
    let trimmed = value?.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// 单步异常隔离：网络级错误折叠为该步骤的失败原因，让调用方拿到部分结果并回写已成功的项。
async fn run_step<F>(step_name: &str, step: F) -> (bool, Option<String>)
where
    F: Future<Output = Result<(bool, Option<String>), String>>,
{
    match step.await {
        Ok(result) => result,
        Err(err) => {
            log_error(format!("个性化步骤执行失败（{}）：{}", step_name, err));
            (false, Some(err))
        }
    }
}

// ---- 昵称 / 真名 / 概要（profile 表单）----

async fn save_profile_async(
    http: &reqwest::Client,
    steam_id: &str,
    persona_name: Option<&str>,
    real_name: Option<&str>,
    summary: Option<&str>,
    session: &SteamWebSession,
) -> Result<(bool, Option<String>), String> {
    // 先读当前资料：web 保存走整张 profile 表单，用户留空的字段以现值回填，避免被清空。
    let current = try_get_current_profile_async(http, steam_id, session).await;

    // 用户没改昵称且现值也读不到时中止：昵称是必填字段，空 personaName 会让 Steam 整体拒绝这张表单
    // （万一被接受反而会清空昵称）。
    let effective_persona_name = persona_name
        .map(|s| s.to_string())
        .or_else(|| (!current.persona_name.is_empty()).then(|| current.persona_name.clone()));
    let Some(effective_persona_name) = effective_persona_name else {
        return Ok((false, Some(t("Profile_Error_CurrentProfileUnavailable"))));
    };

    let real_name_value = real_name
        .map(|s| s.to_string())
        .unwrap_or_else(|| current.real_name.clone());
    let summary_value = summary
        .map(|s| s.to_string())
        .unwrap_or_else(|| current.summary.clone());

    let form = [
        ("sessionID", session.session_id.as_str()),
        ("type", "profileSave"),
        ("personaName", effective_persona_name.as_str()),
        ("real_name", real_name_value.as_str()),
        ("customURL", current.custom_url.as_str()),
        ("summary", summary_value.as_str()),
        ("hide_profile_awards", "0"),
        ("json", "1"),
    ];
    let url = format!("https://steamcommunity.com/profiles/{}/edit/", steam_id);
    let response = http
        .post(&url)
        .header(reqwest::header::COOKIE, &session.cookie_header)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .form(&form)
        .send()
        .await
        .map_err(|e| e.to_string())?;

    let status = response.status();
    // 3xx：会话不被接受时会被导向登录页等；按会话失效处理，绝不跟随到外部域名。
    if status.is_redirection() {
        return Ok((false, Some(t("Profile_Error_ProfileSessionRejected"))));
    }
    if !status.is_success() {
        return Ok((
            false,
            Some(tf("Profile_Error_ProfileHttp_Format", &[status.as_u16().to_string()])),
        ));
    }

    let response_text = response.text().await.map_err(|e| e.to_string())?;
    Ok(parse_profile_save_response(&response_text))
}

async fn try_get_current_profile_async(
    http: &reqwest::Client,
    steam_id: &str,
    session: &SteamWebSession,
) -> ProfileFields {
    match get_following_redirects_async(
        http,
        format!("https://steamcommunity.com/profiles/{}/edit/info", steam_id),
        &session.cookie_header,
    )
    .await
    {
        Ok(html) => {
            let fields = parse_profile_fields(&html);
            if fields.is_empty() {
                // 正常账号昵称必非空：全空说明页面结构变了或没拿到编辑页，记录下来便于诊断。
                log_warn("Steam 资料编辑页未解析到任何现值（页面结构可能已变更），保存将不保留未填写的字段。");
            }
            fields
        }
        Err(err) => {
            // 读不到当前资料时不阻断保存，但记录——此时用户留空的字段可能被清空。
            log_error(format!("读取当前 Steam 资料失败，保存资料将不保留未填写的字段。{}", err));
            ProfileFields::default()
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct ProfileFields {
    persona_name: String,
    real_name: String,
    summary: String,
    custom_url: String,
}

impl ProfileFields {
    fn is_empty(&self) -> bool {
        self.persona_name.is_empty()
            && self.real_name.is_empty()
            && self.summary.is_empty()
            && self.custom_url.is_empty()
    }
}

static PROFILE_EDIT_CONFIG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"data-profile-edit-config="([^"]*)""#).expect("valid ProfileEditConfigRegex")
});
static LEGACY_PERSONA_NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"id="personaName"[^>]*?\bvalue="([^"]*)""#).expect("valid LegacyPersonaNameRegex")
});
static REAL_NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"id="real_name"[^>]*?\bvalue="([^"]*)""#).expect("valid RealNameRegex")
});
static CUSTOM_URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"id="customURL"[^>]*?\bvalue="([^"]*)""#).expect("valid CustomUrlRegex")
});
static SUMMARY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)id="summary"[^>]*?>(.*?)</textarea>"#).expect("valid SummaryRegex")
});

fn parse_profile_fields(html: &str) -> ProfileFields {
    // 现代资料编辑页是 React 应用：现值在 data-profile-edit-config 属性的 HTML 转义 JSON 里
    // （strPersonaName / strRealName / strSummary / strCustomURL）。旧版表单字段仅作兜底。
    if let Some(fields) = try_parse_profile_edit_config(html) {
        if !fields.is_empty() {
            return fields;
        }
    }

    fn extract(regex: &Regex, html: &str) -> String {
        regex
            .captures(html)
            .and_then(|caps| caps.get(1))
            .map(|m| html_decode(m.as_str()))
            .unwrap_or_default()
    }

    ProfileFields {
        persona_name: extract(&LEGACY_PERSONA_NAME_RE, html),
        real_name: extract(&REAL_NAME_RE, html),
        summary: extract(&SUMMARY_RE, html),
        custom_url: extract(&CUSTOM_URL_RE, html),
    }
}

fn try_parse_profile_edit_config(html: &str) -> Option<ProfileFields> {
    let caps = PROFILE_EDIT_CONFIG_RE.captures(html)?;
    let json = html_decode(caps.get(1)?.as_str());
    let root: serde_json::Value = serde_json::from_str(&json).ok()?;
    let get = |name: &str| -> String {
        root.get(name)
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_default()
    };
    Some(ProfileFields {
        persona_name: get("strPersonaName"),
        real_name: get("strRealName"),
        summary: get("strSummary"),
        custom_url: get("strCustomURL"),
    })
}

fn json_success_flag(root: &serde_json::Value, nonzero: bool) -> bool {
    match root.get("success") {
        Some(serde_json::Value::Bool(flag)) => *flag,
        Some(serde_json::Value::Number(number)) => {
            if let Some(value) = number.as_i64() {
                if i32::try_from(value).is_ok() {
                    return if nonzero { value != 0 } else { value == 1 };
                }
            }
            false
        }
        _ => false,
    }
}

fn parse_profile_save_response(response_text: &str) -> (bool, Option<String>) {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(response_text) else {
        // 非 JSON（多半是被重定向到登录页的 HTML）→ 视为失败。
        return (false, Some(t("Profile_Error_ProfileRejected")));
    };
    if json_success_flag(&root, false) {
        return (true, None);
    }
    let message = root.get("errmsg").and_then(|v| v.as_str()).unwrap_or("");
    let error = if message.trim().is_empty() {
        t("Profile_Error_ProfileRejected")
    } else {
        message.to_string()
    };
    (false, Some(error))
}

// ---- 头像（FileUploader）----

async fn upload_avatar_async(
    http: &reqwest::Client,
    steam_id: &str,
    image_path: &str,
    session: &SteamWebSession,
) -> Result<(bool, Option<String>), String> {
    let bytes = tokio::fs::read(image_path)
        .await
        .map_err(|e| format!("{}: {}", image_path, e))?;

    let file_part = reqwest::multipart::Part::bytes(bytes)
        .file_name("avatar.jpg")
        .mime_str("image/jpeg")
        .map_err(|e| e.to_string())?;
    let form = reqwest::multipart::Form::new()
        .part("avatar", file_part)
        .text("type", "player_avatar_image")
        .text("sId", steam_id.to_string())
        .text("sessionid", session.session_id.clone())
        .text("doSub", "1")
        .text("json", "1");

    let referer = format!("https://steamcommunity.com/profiles/{}/edit/avatar", steam_id);
    let response = http
        .post(FILE_UPLOADER_URL)
        .header(reqwest::header::COOKIE, &session.cookie_header)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .header(reqwest::header::REFERER, referer)
        .multipart(form)
        .send()
        .await
        .map_err(|e| e.to_string())?;

    let status = response.status();
    if status.is_redirection() {
        return Ok((false, Some(t("Profile_Error_AvatarSessionRejected"))));
    }
    if !status.is_success() {
        return Ok((
            false,
            Some(tf("Profile_Error_AvatarHttp_Format", &[status.as_u16().to_string()])),
        ));
    }

    let response_text = response.text().await.map_err(|e| e.to_string())?;
    Ok(parse_upload_response(&response_text))
}

fn parse_upload_response(response_text: &str) -> (bool, Option<String>) {
    let Ok(root) = serde_json::from_str::<serde_json::Value>(response_text) else {
        return (false, Some(t("Profile_Error_AvatarBadResponse")));
    };
    if json_success_flag(&root, true) {
        return (true, None);
    }
    let message = root.get("message").and_then(|v| v.as_str()).unwrap_or("");
    let error = if message.trim().is_empty() {
        t("Profile_Error_AvatarRejected")
    } else {
        message.to_string()
    };
    (false, Some(error))
}

// ---- 曾用名（ajaxclearaliashistory）----

async fn clear_alias_history_async(
    http: &reqwest::Client,
    steam_id: &str,
    session: &SteamWebSession,
) -> Result<(bool, Option<String>), String> {
    let url = format!("https://steamcommunity.com/profiles/{}/ajaxclearaliashistory/", steam_id);
    let form = [("sessionid", session.session_id.as_str())];
    let response = http
        .post(&url)
        .header(reqwest::header::COOKIE, &session.cookie_header)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .form(&form)
        .send()
        .await
        .map_err(|e| e.to_string())?;

    let status = response.status();
    if status.is_redirection() {
        return Ok((false, Some(t("Profile_Error_AliasSessionRejected"))));
    }
    if !status.is_success() {
        return Ok((
            false,
            Some(tf("Profile_Error_AliasHttp_Format", &[status.as_u16().to_string()])),
        ));
    }

    let response_text = response.text().await.map_err(|e| e.to_string())?;
    // 响应为 {"success": <EResult>}，1 = OK；非 JSON（多半是登录页 HTML）视为失败。
    let Ok(root) = serde_json::from_str::<serde_json::Value>(&response_text) else {
        return Ok((false, Some(t("Profile_Error_AliasRejected"))));
    };
    if json_success_flag(&root, false) {
        Ok((true, None))
    } else {
        Ok((false, Some(t("Profile_Error_AliasRejected"))))
    }
}

// ---- 共用：手动跟随 steamcommunity 内部重定向 ----

async fn get_following_redirects_async(
    http: &reqwest::Client,
    uri: String,
    cookie_header: &str,
) -> Result<String, String> {
    let mut current = reqwest::Url::parse(&uri).map_err(|e| e.to_string())?;
    for _hop in 0..MAX_PROFILE_REDIRECT_HOPS {
        let response = http
            .get(current.clone())
            .header(reqwest::header::COOKIE, cookie_header)
            .header(reqwest::header::USER_AGENT, USER_AGENT)
            .send()
            .await
            .map_err(|e| e.to_string())?;

        let status = response.status();
        if !status.is_redirection() {
            if !status.is_success() {
                return Err(format!("HTTP {}", status.as_u16()));
            }
            return response.text().await.map_err(|e| e.to_string());
        }

        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let Some(location) = location else {
            return Err("redirect without location".into());
        };

        let target = current.join(&location).map_err(|e| e.to_string())?;
        if !is_trusted_steam_community_url(&target) {
            return Err("redirected to external host".into());
        }
        current = target;
    }
    Err("too many redirects".into())
}

fn is_trusted_steam_community_url(url: &reqwest::Url) -> bool {
    if url.scheme() != "https" {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    host.eq_ignore_ascii_case("steamcommunity.com") || host.to_ascii_lowercase().ends_with(".steamcommunity.com")
}

// ---- 资料预览 / 抓取（历史记录用）----

/// Steam 社区 XML 资料摘要。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteamProfileData {
    #[serde(default)]
    pub persona_name: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
}

fn profile_fetch_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(PROFILE_FETCH_TIMEOUT_SECONDS))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// 对应 C# `AccountHistoryService.TryGetSteamProfileAsync`：
/// 抓取 `https://steamcommunity.com/profiles/{steamId}?xml=1&nc=<ticks>` 并解析昵称（steamID）与头像 URL。
pub async fn fetch_steam_profile_async(steam_id: &str) -> Option<SteamProfileData> {
    let id = steam_id.trim();
    if id.is_empty() {
        return None;
    }

    let now = chrono::Utc::now();
    let ticks = (now.timestamp() + 62_135_596_800) * 10_000_000 + (now.timestamp_subsec_nanos() as i64) / 100;
    let url = format!(
        "https://steamcommunity.com/profiles/{}?xml=1&nc={}",
        percent_encode(id),
        ticks
    );

    let client = profile_fetch_client();
    let response = match client.get(&url).send().await {
        Ok(resp) => resp,
        Err(err) => {
            if err.is_timeout() {
                log_warn(format!("抓取 Steam 资料超时（{}）。", id));
            } else {
                log_warn(format!("抓取 Steam 资料失败（{}）：{}", id, err));
            }
            return None;
        }
    };
    if !response.status().is_success() {
        log_warn(format!("抓取 Steam 资料失败（{}）：HTTP {}", id, response.status().as_u16()));
        return None;
    }
    let xml = match response.text().await {
        Ok(text) => text,
        Err(err) => {
            log_warn(format!("抓取 Steam 资料失败（{}）：{}", id, err));
            return None;
        }
    };

    // 不存在/被封禁的账号返回 200 + HTML 错误页，非 XML。
    if !xml.contains("<profile") {
        log_warn(format!("Steam 资料响应非 XML（{}），已跳过。", id));
        return None;
    }

    let persona_name = extract_xml_tag(&xml, "steamID");
    let avatar_url = extract_xml_tag(&xml, "avatarFull").or_else(|| extract_xml_tag(&xml, "avatarMedium"));
    Some(SteamProfileData { persona_name, avatar_url })
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{}>", tag);
    let close = format!("</{}>", tag);
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    let raw = xml[start..end].trim();
    let raw = raw
        .strip_prefix("<![CDATA[")
        .and_then(|inner| inner.strip_suffix("]]>"))
        .unwrap_or(raw);
    Some(html_decode(raw.trim()))
}

/// 对应 C# `TryDownloadAvatarAsync` 的下载与图片校验部分；落盘由调用方负责。
pub async fn fetch_avatar_bytes_async(avatar_url: &str) -> Option<Vec<u8>> {
    let url = reqwest::Url::parse(avatar_url).ok()?;
    let client = profile_fetch_client();
    let response = client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let bytes = response.bytes().await.ok()?.to_vec();
    if bytes.is_empty() || !looks_like_image(&bytes) {
        // 拦下捕获门户/劫持网络返回的 200+HTML「头像」：这类坏文件落盘后 UI 解码必失败。
        return None;
    }
    Some(bytes)
}

/// JPEG(FF D8 FF) / PNG(89 50 4E 47) / GIF(47 49 46)——头像 CDN 只会返回这三类图片。
pub fn looks_like_image(bytes: &[u8]) -> bool {
    bytes.len() >= 4
        && ((bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF)
            || (bytes[0] == 0x89 && bytes[1] == 0x50 && bytes[2] == 0x4E && bytes[3] == 0x47)
            || (bytes[0] == 0x47 && bytes[1] == 0x49 && bytes[2] == 0x46))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_react_profile_edit_config() {
        let json = r#"{"strPersonaName":"Alice &amp; Bob","strRealName":"Alice","strSummary":"Hello\nWorld","strCustomURL":"alice"}"#;
        let escaped = json.replace('"', "&quot;");
        let html = format!(r#"<div data-profile-edit-config="{}"></div>"#, escaped);
        let fields = parse_profile_fields(&html);
        assert_eq!(fields.persona_name, "Alice & Bob");
        assert_eq!(fields.real_name, "Alice");
        assert_eq!(fields.summary, "Hello\nWorld");
        assert_eq!(fields.custom_url, "alice");
    }

    #[test]
    fn parses_legacy_profile_fields() {
        let html = r#"
            <input id="personaName" value="Alice">
            <input id="real_name" value="Alice R">
            <input id="customURL" value="alice">
            <textarea id="summary">Hello</textarea>"#;
        let fields = parse_profile_fields(html);
        assert_eq!(fields.persona_name, "Alice");
        assert_eq!(fields.real_name, "Alice R");
        assert_eq!(fields.summary, "Hello");
        assert_eq!(fields.custom_url, "alice");
    }

    #[test]
    fn parses_save_and_upload_responses() {
        assert_eq!(parse_profile_save_response(r#"{"success":1}"#), (true, None));
        assert_eq!(parse_profile_save_response(r#"{"success":true}"#), (true, None));
        assert_eq!(
            parse_profile_save_response(r#"{"success":0,"errmsg":"bad"}"#),
            (false, Some("bad".to_string()))
        );
        assert_eq!(
            parse_profile_save_response("<html>login</html>"),
            (false, Some(t("Profile_Error_ProfileRejected")))
        );
        assert_eq!(parse_upload_response(r#"{"success":2}"#), (true, None));
        assert_eq!(
            parse_upload_response("not json"),
            (false, Some(t("Profile_Error_AvatarBadResponse")))
        );
    }

    #[test]
    fn full_success_logic_matches_csharp() {
        let result = SteamProfileApplyResult {
            profile_requested: true,
            profile_applied: true,
            name_requested: true,
            avatar_requested: true,
            avatar_applied: true,
            alias_clear_requested: false,
            ..Default::default()
        };
        assert!(result.name_applied());
        assert!(result.is_full_success());
    }
}
