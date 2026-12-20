use crate::i18n::{t, tf};
use crate::util::{log_info, log_warn};
use flate2::read::ZlibDecoder;
use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::io::Read;
use std::sync::LazyLock;
use std::time::Duration;

// ===================== SteamLicenseClient =====================

const KEY_DATA_PATH: &str = "/keygetdata?key=";
const HEADER_SKIP_BYTES: usize = 8;
const MAX_UPSTREAM_MESSAGE_LENGTH: usize = 200;
const HTTP_TIMEOUT_SECONDS: u64 = 30;

/// 从上游卡密服务器解析出的账号数据（token / user / steamId）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteamAccountData {
    pub token: String,
    pub user: String,
    pub steam_id: String,
}

impl SteamAccountData {
    pub fn new(token: impl Into<String>, user: impl Into<String>, steam_id: impl Into<String>) -> Self {
        Self { token: token.into(), user: user.into(), steam_id: steam_id.into() }
    }
}

/// 卡密上游服务器。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteamUpstreamServer {
    pub name: String,
    pub base_url: String,
}

impl SteamUpstreamServer {
    pub fn new(name: impl Into<String>, base_url: impl Into<String>) -> Self {
        Self { name: name.into(), base_url: base_url.into() }
    }
}

impl fmt::Display for SteamUpstreamServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)
    }
}

/// 与 C# `SteamLicenseClient.Servers` 相同的上游服务器列表（顺序一致）。
pub static DEFAULT_UPSTREAM_SERVERS: LazyLock<Vec<SteamUpstreamServer>> = LazyLock::new(|| {
    vec![
        SteamUpstreamServer::new("Naiwei", "http://111.170.18.37:9095"),
        SteamUpstreamServer::new("Ivan / Xiaodao", "http://70.39.201.195:9099"),
        SteamUpstreamServer::new("Luffy", "http://38.76.193.80:9099"),
    ]
});

pub fn default_servers() -> &'static [SteamUpstreamServer] {
    &DEFAULT_UPSTREAM_SERVERS
}

/// 卡密换取账号数据客户端。
#[derive(Debug, Clone)]
pub struct SteamLicenseClient {
    http: reqwest::Client,
}

impl Default for SteamLicenseClient {
    fn default() -> Self {
        Self::new()
    }
}

impl SteamLicenseClient {
    /// 与 C# 默认 HttpClient 一致：30 秒超时。
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(HTTP_TIMEOUT_SECONDS))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { http: client }
    }

    /// 使用自定义 HTTP 客户端（例如复用连接池或定制代理）。
    pub fn with_client(http: reqwest::Client) -> Self {
        Self { http }
    }

    /// 上游服务器列表（同 C# `SteamLicenseClient.Servers`）。
    pub fn servers() -> &'static [SteamUpstreamServer] {
        default_servers()
    }

    /// 对应 C# `GetAccountDataAsync`。
    pub async fn get_account_data_async(
        &self,
        license_key: &str,
        server: &SteamUpstreamServer,
    ) -> Result<SteamAccountData, String> {
        let trimmed_key = license_key.trim();
        if trimmed_key.is_empty() {
            return Err(t("License_Error_EmptyKey"));
        }

        let base = server.base_url.trim_end_matches('/');
        let url = format!("{}{}{}", base, KEY_DATA_PATH, percent_encode(trimmed_key));

        let response = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| {
                log_warn(format!("卡密上游请求失败（{}）：{}", server.name, e));
                e.to_string()
            })?;

        let status = response.status();
        if status.as_u16() == 400 {
            return Err(t("License_Error_InvalidKeyOrServer"));
        }
        if status.as_u16() == 404 {
            return Err(t("License_Error_WrongKeyOrServer"));
        }
        if !status.is_success() {
            log_warn(format!("卡密上游返回 HTTP {}（{}）", status.as_u16(), server.name));
            return Err(format!("HTTP {}", status.as_u16()));
        }

        let raw = response
            .bytes()
            .await
            .map_err(|e| e.to_string())?
            .to_vec();

        let json = decompress_key_data_response(&raw)?;
        parse_account_json(&json)
    }
}

/// 模块级便捷函数：使用默认客户端调用 `get_account_data_async`。
pub async fn get_account_data_async(
    license_key: &str,
    server: &SteamUpstreamServer,
) -> Result<SteamAccountData, String> {
    SteamLicenseClient::new()
        .get_account_data_async(license_key, server)
        .await
}

fn decompress_key_data_response(raw: &[u8]) -> Result<String, String> {
    if raw.len() > HEADER_SKIP_BYTES + 2
        && is_zlib_header(raw[HEADER_SKIP_BYTES], raw[HEADER_SKIP_BYTES + 1])
    {
        let mut decoder = ZlibDecoder::new(&raw[HEADER_SKIP_BYTES..]);
        let mut output = Vec::new();
        decoder
            .read_to_end(&mut output)
            .map_err(|e| e.to_string())?;
        return Ok(String::from_utf8_lossy(&output).into_owned());
    }

    // 卡密无效/已用/选错服务器时，上游仍回 HTTP 200，正文是纯文本错误（如路飞「卡密无效」、奶味「获取失败」）。
    // 跳过 8 字节后按 zlib 解会抛「unsupported compression method」，把真正原因藏起来。
    let mut text = String::from_utf8_lossy(raw).trim().to_string();
    if text.is_empty() {
        return Err(t("License_Error_ResponseTooShort"));
    }

    if text.starts_with('{') || text.starts_with('[') {
        return Ok(text);
    }

    if text.chars().count() > MAX_UPSTREAM_MESSAGE_LENGTH {
        text = text.chars().take(MAX_UPSTREAM_MESSAGE_LENGTH).collect::<String>() + "…";
    }

    Err(tf("License_Error_UpstreamMessage_Format", &[text]))
}

fn is_zlib_header(cmf: u8, flg: u8) -> bool {
    (cmf & 0x0F) == 8 && (((cmf as u16) << 8) | flg as u16).is_multiple_of(31)
}

fn parse_account_json(json: &str) -> Result<SteamAccountData, String> {
    let root_value: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let root = match &root_value {
        serde_json::Value::Array(items) => {
            items.first().ok_or_else(|| t("License_Error_NoAccountData"))?
        }
        other => other,
    };

    let token = require_string(root, "token")?;
    let user = require_string(root, "user")?;
    let steam_id = require_string(root, "steamid")?;
    log_info("卡密账号数据解析成功");
    Ok(SteamAccountData { token, user, steam_id })
}

fn require_string(root: &serde_json::Value, name: &str) -> Result<String, String> {
    let value = root
        .get(name)
        .ok_or_else(|| tf("License_Error_MissingField_Format", &[name.to_string()]))?;
    let Some(text) = value.as_str() else {
        return Err(tf("License_Error_MissingField_Format", &[name.to_string()]));
    };
    if text.trim().is_empty() {
        return Err(tf("License_Error_EmptyField_Format", &[name.to_string()]));
    }
    Ok(text.to_string())
}

/// RFC 3986 组件转义，对应 C# `Uri.EscapeDataString`。
pub(crate) fn percent_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for &b in value.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

// ===================== SteamLicensePageParser =====================

// 与 C# 一致的 HTML 正则。Rust regex 不支持反向引用（\k<tag>），
// CellRegex 的闭合标签改为 (?:</td|</th>)，其余结构保持一致。
static NON_CONTENT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<!--.*?-->|<(?:script|style)\b(?:[^"'<>]|"[^"]*"|'[^']*')*>.*?</(?:script|style)\s*>"#)
        .expect("valid NonContentRegex")
});
static TABLE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<table\b(?P<attributes>(?:[^"'<>]|"[^"]*"|'[^']*')*)>(?P<body>.*?)</table\s*>"#)
        .expect("valid TableRegex")
});
static ROW_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<tr\b(?:[^"'<>]|"[^"]*"|'[^']*')*>(?P<body>.*?)</tr\s*>"#)
        .expect("valid RowRegex")
});
static OPEN_ROW_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<tr\b(?:[^"'<>]|"[^"]*"|'[^']*')*>"#).expect("valid OpenRowRegex")
});
static CELL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<(?P<tag>td|th)\b(?P<attributes>(?:[^"'<>]|"[^"]*"|'[^']*')*)>(?P<body>.*?)</(?:td|th)\s*>"#)
        .expect("valid CellRegex")
});
static ANCHOR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<a\b(?P<attributes>(?:[^"'<>]|"[^"]*"|'[^']*')*)>"#)
        .expect("valid AnchorRegex")
});
static ATTRIBUTE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:^|\s)(?P<name>[^\s=/>]+)\s*=\s*(?:"(?P<double>[^"]*)"|'(?P<single>[^']*)'|(?P<unquoted>[^\s"'=<>`]+))"#)
        .expect("valid AttributeRegex")
});
static DIV_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<div\b(?P<attributes>(?:[^"'<>]|"[^"]*"|'[^']*')*)>(?P<body>.*?)</div\s*>"#)
        .expect("valid DivRegex")
});
static TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<(?:[^"'<>]|"[^"]*"|'[^']*')*>"#).expect("valid TagRegex")
});
static WHITESPACE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").expect("valid WhitespaceRegex"));

/// Steam 授权页面解析器，对应 C# `SteamLicensePageParser`。
pub struct SteamLicensePageParser;

#[derive(Debug, Clone, Copy)]
struct Cell<'a> {
    tag: &'a str,
    attributes: &'a str,
    body: &'a str,
}

impl SteamLicensePageParser {
    /// 只在 Steam 授权表的条目名称列里识别 PW Grant。登录/错误页、结构不完整或
    /// 尚有下一页但本页未找到许可时返回 None（未知），不能把它们误判为「无国服许可」。
    ///
    /// 对应 C# `HasSteamChinaPwGrant(string? html)`；空/空白字符串等价于 null → None。
    pub fn has_steam_china_pw_grant(html: &str) -> Option<bool> {
        let html = if html.trim().is_empty() { None } else { Some(html) };
        Self::has_steam_china_pw_grant_opt(html)
    }

    /// 对应 C# 可空入参版本。
    pub fn has_steam_china_pw_grant_opt(html: Option<&str>) -> Option<bool> {
        let html = html.filter(|h| !h.trim().is_empty())?;

        let content = NON_CONTENT_RE.replace_all(html, "");
        let mut recognized = false;
        let mut incomplete = false;

        for table in TABLE_RE.captures_iter(&content) {
            let attributes = capture_str(&table, "attributes");
            if !has_class(attributes, "account_table") {
                continue;
            }

            let body = capture_str(&table, "body");
            let rows: Vec<Captures<'_>> = ROW_RE.captures_iter(body).collect();
            let has_license_header = rows.iter().any(|row| {
                let row_body = capture_str(row, "body");
                let cells = collect_cells(row_body);
                is_license_header(&cells)
            });
            if !has_license_header {
                continue;
            }

            // 已知结构：account_table，三列表头/行（日期、条目、获取方式）。
            // 证据：SteamDB BrowserExtension 的 account_licenses.js、Playnite 的
            // SteamLicenseService.cs，以及 winnow 的 SteamLicensesPageParser.cs。
            recognized = true;
            if OPEN_ROW_RE.find_iter(body).count() != rows.len() {
                incomplete = true;
            }

            for row in &rows {
                let row_body = capture_str(row, "body");
                let cells = collect_cells(row_body);
                if is_license_header(&cells) {
                    continue;
                }

                if cells.len() != 3
                    || cells.iter().any(|cell| !cell.tag.eq_ignore_ascii_case("td"))
                    || !has_class(cells[0].attributes, "license_date_col")
                    || !has_class(cells[2].attributes, "license_acquisition_col")
                {
                    incomplete = true;
                    continue;
                }

                let name = read_license_name(cells[1].body);
                if name.is_empty() {
                    incomplete = true;
                } else if name == "Steam China PW Grant" {
                    return Some(true);
                }
            }
        }

        if !recognized || incomplete {
            return None;
        }

        for anchor in ANCHOR_RE.captures_iter(&content) {
            if has_class(capture_str(&anchor, "attributes"), "license_paginator_next") {
                return None;
            }
        }

        Some(false)
    }
}

/// 模块级便捷函数，等价于 `SteamLicensePageParser::has_steam_china_pw_grant`。
pub fn has_steam_china_pw_grant(html: &str) -> Option<bool> {
    SteamLicensePageParser::has_steam_china_pw_grant(html)
}

fn capture_str<'h>(caps: &Captures<'h>, name: &str) -> &'h str {
    caps.name(name).map(|m| m.as_str()).unwrap_or("")
}

fn collect_cells(body: &str) -> Vec<Cell<'_>> {
    CELL_RE
        .captures_iter(body)
        .map(|caps| Cell {
            tag: caps.name("tag").map(|m| m.as_str()).unwrap_or(""),
            attributes: caps.name("attributes").map(|m| m.as_str()).unwrap_or(""),
            body: caps.name("body").map(|m| m.as_str()).unwrap_or(""),
        })
        .collect()
}

fn is_license_header(cells: &[Cell<'_>]) -> bool {
    cells.len() == 3
        && cells.iter().all(|cell| cell.tag.eq_ignore_ascii_case("th"))
        && has_class(cells[0].attributes, "license_date_col")
        && has_class(cells[2].attributes, "license_acquisition_col")
}

fn has_class(attributes: &str, expected: &str) -> bool {
    for attribute in ATTRIBUTE_RE.captures_iter(attributes) {
        let name = attribute.name("name").map(|m| m.as_str()).unwrap_or("");
        if !name.eq_ignore_ascii_case("class") {
            continue;
        }

        let value = attribute
            .name("double")
            .or_else(|| attribute.name("single"))
            .or_else(|| attribute.name("unquoted"))
            .map(|m| m.as_str())
            .unwrap_or("");
        let decoded = html_decode(value);
        return decoded.split_whitespace().any(|part| part == expected);
    }
    false
}

fn read_license_name(html: &str) -> String {
    let without_controls = DIV_RE.replace_all(html, |caps: &Captures| {
        let attributes = caps.name("attributes").map(|m| m.as_str()).unwrap_or("");
        if has_class(attributes, "free_license_remove_link") {
            String::new()
        } else {
            caps.get(0).map(|m| m.as_str().to_string()).unwrap_or_default()
        }
    });
    let text = html_decode(&TAG_RE.replace_all(&without_controls, ""));
    WHITESPACE_RE.replace_all(&text, " ").trim().to_string()
}

/// 简易 HTML 实体解码（对应 `WebUtility.HtmlDecode` 的常见实体与数值实体）。
pub(crate) fn html_decode(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '&' {
            if let Some((decoded, next)) = decode_entity_at(&chars, i) {
                out.push_str(&decoded);
                i = next;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn decode_entity_at(chars: &[char], start: usize) -> Option<(String, usize)> {
    // 实体最长限制，避免把普通 & 当成实体扫描。
    let limit = (start + 32).min(chars.len());
    let mut end = None;
    for (idx, &ch) in chars.iter().enumerate().take(limit).skip(start + 1) {
        if ch == ';' {
            end = Some(idx);
            break;
        }
        if ch == '&' || ch.is_whitespace() {
            break;
        }
    }
    let end = end?;
    let entity: String = chars[start + 1..end].iter().collect();
    if entity.is_empty() {
        return None;
    }

    let decoded = if let Some(rest) = entity.strip_prefix("#x").or_else(|| entity.strip_prefix("#X")) {
        u32::from_str_radix(rest, 16).ok().and_then(char::from_u32).map(|c| c.to_string())
    } else if let Some(rest) = entity.strip_prefix('#') {
        rest.parse::<u32>().ok().and_then(char::from_u32).map(|c| c.to_string())
    } else {
        named_entity(&entity)
    }?;

    Some((decoded, end + 1))
}

fn named_entity(entity: &str) -> Option<String> {
    let value = match entity {
        "amp" | "AMP" => "&",
        "lt" | "LT" => "<",
        "gt" | "GT" => ">",
        "quot" | "QUOT" => "\"",
        "apos" => "'",
        "nbsp" => "\u{00A0}",
        "copy" | "COPY" => "©",
        "reg" | "REG" => "®",
        "trade" => "™",
        "hellip" => "…",
        "mdash" => "—",
        "ndash" => "–",
        "lsquo" => "‘",
        "rsquo" => "’",
        "ldquo" => "“",
        "rdquo" => "”",
        "laquo" => "«",
        "raquo" => "»",
        "bull" => "•",
        "middot" => "·",
        "times" => "×",
        "divide" => "÷",
        "deg" => "°",
        "plusmn" => "±",
        "sup1" => "¹",
        "sup2" => "²",
        "sup3" => "³",
        "frac14" => "¼",
        "frac12" => "½",
        "frac34" => "¾",
        "micro" => "µ",
        "para" => "¶",
        "sect" => "§",
        "euro" => "€",
        "pound" => "£",
        "yen" => "¥",
        "cent" => "¢",
        "iexcl" => "¡",
        "iquest" => "¿",
        "szlig" => "ß",
        "agrave" => "à",
        "aacute" => "á",
        "acirc" => "â",
        "atilde" => "ã",
        "auml" => "ä",
        "aring" => "å",
        "aelig" => "æ",
        "ccedil" => "ç",
        "egrave" => "è",
        "eacute" => "é",
        "ecirc" => "ê",
        "euml" => "ë",
        "igrave" => "ì",
        "iacute" => "í",
        "icirc" => "î",
        "iuml" => "ï",
        "ntilde" => "ñ",
        "ograve" => "ò",
        "oacute" => "ó",
        "ocirc" => "ô",
        "otilde" => "õ",
        "ouml" => "ö",
        "oslash" => "ø",
        "ugrave" => "ù",
        "uacute" => "ú",
        "ucirc" => "û",
        "uuml" => "ü",
        "yacute" => "ý",
        "yuml" => "ÿ",
        _ => return None,
    };
    Some(value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn license_server_list_matches_csharp() {
        let servers = default_servers();
        assert_eq!(servers.len(), 3);
        assert_eq!(servers[0].name, "Naiwei");
        assert_eq!(servers[0].base_url, "http://111.170.18.37:9095");
        assert_eq!(servers[1].name, "Ivan / Xiaodao");
        assert_eq!(servers[1].base_url, "http://70.39.201.195:9099");
        assert_eq!(servers[2].name, "Luffy");
        assert_eq!(servers[2].base_url, "http://38.76.193.80:9099");
    }

    #[test]
    fn parser_detects_pw_grant() {
        let html = r#"
        <table class="account_table">
          <tr><th class="license_date_col">Date</th><th>Item</th><th class="license_acquisition_col">Acquired</th></tr>
          <tr><td class="license_date_col">1 Jan</td><td>Steam China PW Grant</td><td class="license_acquisition_col">Retail</td></tr>
        </table>"#;
        assert_eq!(SteamLicensePageParser::has_steam_china_pw_grant(html), Some(true));

        let other = r#"
        <table class="account_table">
          <tr><th class="license_date_col">Date</th><th>Item</th><th class="license_acquisition_col">Acquired</th></tr>
          <tr><td class="license_date_col">1 Jan</td><td>Some Game</td><td class="license_acquisition_col">Steam Store</td></tr>
        </table>"#;
        assert_eq!(SteamLicensePageParser::has_steam_china_pw_grant(other), Some(false));
        assert_eq!(SteamLicensePageParser::has_steam_china_pw_grant(""), None);
        assert_eq!(SteamLicensePageParser::has_steam_china_pw_grant("<html>login</html>"), None);
    }

    #[test]
    fn parser_handles_remove_link_and_html_entities() {
        let html = r##"
        <table class="account_table">
          <tr><th class="license_date_col">Date</th><th>Item</th><th class="license_acquisition_col">Acquired</th></tr>
          <tr><td class="license_date_col">1 Jan</td><td>Steam China PW Grant<div class="free_license_remove_link"><a href="#">Remove</a></div></td><td class="license_acquisition_col">Retail</td></tr>
        </table>"##;
        assert_eq!(SteamLicensePageParser::has_steam_china_pw_grant(html), Some(true));
    }
}
