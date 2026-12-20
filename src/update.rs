//! Port of `Services/GitHubUpdateService.cs`, `Services/UpdateInstallerService.cs`
//! and `Models/GitHubUpdateInfo.cs` DTO pieces.

use crate::i18n::t;
use crate::models::GitHubUpdateInfo;
use crate::util::log_error;
use anyhow::Result;
use chrono::Local;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

// ===================== Constants =====================

pub const REPOSITORY_URL: &str = "https://github.com/EfeSerindik/CalovoCSTools/";
pub const RELEASES_URL: &str = "https://github.com/EfeSerindik/CalovoCSTools/releases";
pub const LATEST_METADATA_URL: &str =
    "https://github.com/EfeSerindik/CalovoCSTools/releases/latest/download/latest.json";

/// Current application version taken from Cargo package metadata (matching C# assembly version
/// behavior after `NormalizeVersion`, i.e. without pre-release/build suffixes).
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const FALLBACK_VERSION: &str = "0.1.0-dev";

const GITHUB_HTTP_TIMEOUT: Duration = Duration::from_secs(20);
const INSTALLER_CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
const DOWNLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const INSTALLER_LAUNCH_ARGUMENTS: &str =
    "/CLOSEAPPLICATIONS /FORCECLOSEAPPLICATIONS /NORESTARTAPPLICATIONS";

// ===================== Proxy sites =====================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GitHubProxySite {
    pub code: &'static str,
    pub display_name: &'static str,
    pub url_prefix: Option<&'static str>,
}

impl GitHubProxySite {
    pub fn build_url(&self, url: &str) -> String {
        build_proxy_url(self.url_prefix, url)
    }
}

pub static PROXY_SITES: [GitHubProxySite; 5] = [
    GitHubProxySite { code: "direct", display_name: "Direct", url_prefix: None },
    GitHubProxySite {
        code: "gh-proxy.org",
        display_name: "gh-proxy.org",
        url_prefix: Some("https://gh-proxy.org/"),
    },
    GitHubProxySite {
        code: "v4.gh-proxy.org",
        display_name: "v4.gh-proxy.org",
        url_prefix: Some("https://v4.gh-proxy.org/"),
    },
    GitHubProxySite {
        code: "v6.gh-proxy.org",
        display_name: "v6.gh-proxy.org",
        url_prefix: Some("https://v6.gh-proxy.org/"),
    },
    GitHubProxySite {
        code: "cdn.gh-proxy.org",
        display_name: "cdn.gh-proxy.org",
        url_prefix: Some("https://cdn.gh-proxy.org/"),
    },
];

pub fn proxy_sites() -> &'static [GitHubProxySite] {
    &PROXY_SITES
}

pub fn resolve_proxy_site(code: Option<&str>) -> &'static GitHubProxySite {
    if let Some(code) = code {
        if let Some(site) = PROXY_SITES
            .iter()
            .find(|site| site.code.eq_ignore_ascii_case(code))
        {
            return site;
        }
    }
    &PROXY_SITES[0]
}

/// Prefix-based proxy URL builder. Only `github.com` URLs are rewritten; everything else,
/// or an empty prefix, is returned unchanged.
pub fn build_proxy_url(url_prefix: Option<&str>, url: &str) -> String {
    let Some(prefix) = url_prefix else {
        return url.to_string();
    };
    if prefix.trim().is_empty() {
        return url.to_string();
    }
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return url.to_string();
    };
    let is_github = parsed
        .host_str()
        .map(|host| host.eq_ignore_ascii_case("github.com"))
        .unwrap_or(false);
    if !is_github {
        return url.to_string();
    }
    format!("{}{}", prefix, url)
}

// ===================== Version helpers =====================

/// Port of `GitHubUpdateService.NormalizeVersion` (accepts `None`/empty as `"0.0.0"`).
pub fn normalize_version(value: &str) -> String {
    if value.trim().is_empty() {
        return "0.0.0".into();
    }
    let mut normalized = value.trim();
    if let Some(stripped) = normalized.strip_prefix('v').or_else(|| normalized.strip_prefix('V')) {
        normalized = stripped;
    }
    if let Some(index) = normalized.find(['+', '-']) {
        normalized = &normalized[..index];
    }
    if normalized.trim().is_empty() {
        "0.0.0".into()
    } else {
        normalized.to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ParsedVersion {
    major: i32,
    minor: i32,
    build: i32,
    revision: Option<i32>,
}

impl ParsedVersion {
    fn compare(&self, other: &Self) -> Ordering {
        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.build.cmp(&other.build))
            .then_with(|| {
                self.revision
                    .unwrap_or(-1)
                    .cmp(&other.revision.unwrap_or(-1))
            })
    }
}

fn try_parse_version(value: &str) -> Option<ParsedVersion> {
    let normalized = normalize_version(value);
    let mut parts: Vec<&str> = normalized.split('.').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return None;
    }
    while parts.len() < 3 {
        parts.push("0");
    }
    parts.truncate(4);

    let mut numbers: Vec<i32> = Vec::with_capacity(parts.len());
    for part in parts {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let parsed = part.parse::<i64>().ok()?;
        if parsed > i32::MAX as i64 {
            return None;
        }
        numbers.push(parsed as i32);
    }

    Some(ParsedVersion {
        major: numbers[0],
        minor: numbers[1],
        build: numbers[2],
        revision: numbers.get(3).copied(),
    })
}

pub fn compare_versions(left: &str, right: &str) -> Option<Ordering> {
    let left = try_parse_version(left)?;
    let right = try_parse_version(right)?;
    Some(left.compare(&right))
}

pub fn is_newer_version(latest_version: &str, current_version: &str) -> bool {
    matches!(
        compare_versions(latest_version, current_version),
        Some(Ordering::Greater)
    )
}

// ===================== Metadata DTO =====================

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct GitHubReleaseMetadataDto {
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub artifact_name: Option<String>,
    #[serde(default)]
    pub artifact_size: Option<u64>,
    #[serde(default)]
    pub artifact_type: Option<String>,
    #[serde(default)]
    pub artifact_sha256: Option<String>,
    #[serde(default)]
    pub changelog: Option<Vec<String>>,
}

/// Port of `GitHubUpdateService.BuildArtifactUrl`.
pub fn build_artifact_url(
    site: &GitHubProxySite,
    latest_tag: &str,
    artifact_name: Option<&str>,
) -> Option<String> {
    let artifact_name = artifact_name.filter(|name| !name.trim().is_empty())?;
    let base_url = if latest_tag.eq_ignore_ascii_case("latest") {
        format!("{}/latest/download/{}", RELEASES_URL, artifact_name)
    } else {
        format!("{}/download/{}/{}", RELEASES_URL, latest_tag, artifact_name)
    };
    Some(build_proxy_url(site.url_prefix, &base_url))
}

// ===================== GitHubUpdateService =====================

// Process-wide selected proxy, mirroring `AppState.UpdateService.SetProxySite(...)`
// plus the free helper expected by the UI settings page.
static GLOBAL_PROXY_CODE: OnceLock<RwLock<String>> = OnceLock::new();

fn global_proxy_lock() -> &'static RwLock<String> {
    GLOBAL_PROXY_CODE.get_or_init(|| RwLock::new("direct".into()))
}

fn store_global_proxy_code(code: &str) {
    *global_proxy_lock()
        .write()
        .unwrap_or_else(|p| p.into_inner()) = code.to_string();
}

/// Free-function variant used by the UI to update the selected proxy site.
pub fn set_proxy_site(proxy_code: &str) {
    let code = resolve_proxy_site(Some(proxy_code)).code;
    store_global_proxy_code(code);
}

/// Currently selected proxy code (process-wide).
pub fn selected_proxy_code() -> String {
    global_proxy_lock()
        .read()
        .unwrap_or_else(|p| p.into_inner())
        .clone()
}

#[derive(Debug)]
pub struct GitHubUpdateService {
    http: reqwest::Client,
}

impl Default for GitHubUpdateService {
    fn default() -> Self {
        Self::new()
    }
}

impl GitHubUpdateService {
    pub fn new() -> Self {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            reqwest::header::ACCEPT,
            reqwest::header::HeaderValue::from_static("application/vnd.github+json"),
        );
        let http = reqwest::Client::builder()
            .timeout(GITHUB_HTTP_TIMEOUT)
            .user_agent("Calovo-Updater")
            .default_headers(headers)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { http }
    }

    pub fn current_version() -> String {
        let raw = if CURRENT_VERSION.trim().is_empty() {
            FALLBACK_VERSION
        } else {
            CURRENT_VERSION
        };
        normalize_version(raw)
    }

    pub fn selected_proxy_code(&self) -> String {
        selected_proxy_code()
    }

    pub fn set_proxy_site(&self, proxy_code: Option<&str>) {
        let resolved = resolve_proxy_site(proxy_code).code;
        store_global_proxy_code(resolved);
    }

    pub fn get_proxy_sites(&self) -> &'static [GitHubProxySite] {
        &PROXY_SITES
    }

    pub fn resolve_site(&self, proxy_code: Option<&str>) -> &'static GitHubProxySite {
        resolve_proxy_site(proxy_code)
    }

    pub fn build_url(&self, site: &GitHubProxySite, url: &str) -> String {
        build_proxy_url(site.url_prefix, url)
    }

    pub async fn check_latest_async(&self) -> Result<GitHubUpdateInfo> {
        let selected = self.selected_proxy_code();
        let site = resolve_proxy_site(Some(&selected));
        let metadata_url = build_proxy_url(site.url_prefix, LATEST_METADATA_URL);

        let primary = self
            .http
            .get(&metadata_url)
            .send()
            .await
            .and_then(|r| r.error_for_status());
        let text = match primary {
            Ok(response) => response.text().await?,
            Err(primary_error) => {
                // The `latest.json` asset is missing (HTTP 404) or unreachable. Fall back to the
                // GitHub Releases API so a release without that file still updates correctly.
                match self.fetch_latest_release_metadata(site).await {
                    Ok(Some(metadata)) => return Ok(self.metadata_to_info(site, metadata)),
                    Ok(None) => {
                        // The repository or its releases are not public yet: this is not an error
                        // for the user, report "up to date" instead of a scary startup banner.
                        return Ok(self.no_release_info(site));
                    }
                    Err(_) => return Err(primary_error.into()),
                }
            }
        };
        let maybe_metadata: Option<GitHubReleaseMetadataDto> = serde_json::from_str(&text)?;
        let metadata = maybe_metadata.ok_or_else(|| anyhow::anyhow!(t("Update_EmptyResponse")))?;
        Ok(self.metadata_to_info(site, metadata))
    }

    /// Resolves the latest release through the GitHub Releases API and maps it to the
    /// `latest.json` metadata shape. Returns `Ok(None)` when the repository has no release
    /// or is not public (HTTP 404).
    async fn fetch_latest_release_metadata(
        &self,
        site: &GitHubProxySite,
    ) -> Result<Option<GitHubReleaseMetadataDto>> {
        #[derive(Deserialize)]
        struct ApiRelease { tag_name: Option<String>, body: Option<String>, assets: Vec<ApiAsset> }
        #[derive(Deserialize)]
        struct ApiAsset { name: Option<String>, size: Option<u64>, browser_download_url: Option<String> }

        let api_url = build_proxy_url(
            site.url_prefix,
            "https://api.github.com/repos/EfeSerindik/CalovoCSTools/releases/latest",
        );
        let response = self.http.get(&api_url).send().await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let response = response.error_for_status()?;
        let text = response.text().await?;
        let release: ApiRelease = serde_json::from_str(&text)?;
        let tag = release.tag_name.unwrap_or_default();
        let asset = release
            .assets
            .iter()
            .find(|a| {
                a.browser_download_url
                    .as_deref()
                    .is_some_and(|u| u.to_lowercase().contains("setup"))
            })
            .or_else(|| release.assets.first());
        let changelog = release
            .body
            .unwrap_or_default()
            .lines()
            .map(|l| l.trim().trim_start_matches(['-', '*', '#', ' ']).to_string())
            .filter(|l| !l.is_empty())
            .collect();
        Ok(Some(GitHubReleaseMetadataDto {
            version: Some(tag.clone()),
            tag: Some(tag),
            artifact_name: asset.and_then(|a| a.name.clone()),
            artifact_size: asset.and_then(|a| a.size),
            artifact_type: Some("exe".into()),
            artifact_sha256: None,
            changelog: Some(changelog),
        }))
    }

    fn no_release_info(&self, site: &GitHubProxySite) -> GitHubUpdateInfo {
        let current = Self::current_version();
        GitHubUpdateInfo {
            current_version: current.clone(),
            latest_version: current,
            latest_tag: "latest".into(),
            is_update_available: false,
            release_url: build_proxy_url(site.url_prefix, RELEASES_URL),
            artifact_name: None,
            artifact_url: None,
            artifact_size: None,
            artifact_type: None,
            artifact_sha256: None,
            changelog: Vec::new(),
            checked_at: Some(Local::now()),
        }
    }

    fn metadata_to_info(
        &self,
        site: &GitHubProxySite,
        metadata: GitHubReleaseMetadataDto,
    ) -> GitHubUpdateInfo {
        let latest_tag = match metadata.tag.as_deref() {
            Some(tag) if !tag.trim().is_empty() => tag.to_string(),
            _ => "latest".to_string(),
        };
        let version_source = metadata
            .version
            .as_deref()
            .or(metadata.tag.as_deref())
            .unwrap_or("");
        let latest_version = normalize_version(version_source);
        let current_version = Self::current_version();
        let changelog: Vec<String> = metadata
            .changelog
            .unwrap_or_default()
            .into_iter()
            .filter(|line| !line.trim().is_empty())
            .collect();
        let artifact_name = metadata.artifact_name;
        let artifact_url =
            build_artifact_url(site, &latest_tag, artifact_name.as_deref());
        let release_base_url = if latest_tag.eq_ignore_ascii_case("latest") {
            RELEASES_URL.to_string()
        } else {
            format!("{}/tag/{}", RELEASES_URL, latest_tag)
        };
        let release_url = build_proxy_url(site.url_prefix, &release_base_url);
        let is_update_available = is_newer_version(&latest_version, &current_version);

        GitHubUpdateInfo {
            current_version,
            latest_version,
            latest_tag,
            is_update_available,
            release_url,
            artifact_name,
            artifact_url,
            artifact_size: metadata.artifact_size,
            artifact_type: metadata.artifact_type,
            artifact_sha256: metadata.artifact_sha256,
            changelog,
            checked_at: Some(Local::now()),
        }
    }

    pub async fn probe_latency_async(&self, proxy_code: Option<&str>) -> Result<Duration> {
        let site = match proxy_code {
            Some(code) => resolve_proxy_site(Some(code)),
            None => {
                let selected = self.selected_proxy_code();
                resolve_proxy_site(Some(&selected))
            }
        };
        let probe_url = build_proxy_url(site.url_prefix, LATEST_METADATA_URL);
        let stopwatch = Instant::now();
        let response = self.http.get(&probe_url).send().await?;
        if let Err(error) = response.error_for_status_ref() {
            return Err(error.into());
        }
        let elapsed = stopwatch.elapsed();
        Ok(elapsed)
    }
}

// ===================== Cancellation token =====================

#[derive(Clone)]
pub struct CancellationToken {
    inner: Arc<CancelInner>,
}

struct CancelInner {
    tx: watch::Sender<bool>,
}

impl std::fmt::Debug for CancellationToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CancellationToken")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

impl Default for CancellationToken {
    fn default() -> Self {
        let (tx, _rx) = watch::channel(false);
        Self { inner: Arc::new(CancelInner { tx }) }
    }
}

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.inner.tx.send_replace(true);
    }

    pub fn is_cancelled(&self) -> bool {
        *self.inner.tx.borrow()
    }

    pub async fn cancelled(&self) {
        let mut rx = self.inner.tx.subscribe();
        if *rx.borrow() {
            return;
        }
        while rx.changed().await.is_ok() {
            if *rx.borrow() {
                return;
            }
        }
    }
}

async fn wait_cancel(cancel: Option<&CancellationToken>) {
    match cancel {
        Some(token) => token.cancelled().await,
        None => std::future::pending::<()>().await,
    }
}

// ===================== UpdateInstallerService =====================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpdateDownloadProgress {
    pub bytes_received: u64,
    pub total_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    Cancelled,
    Timeout,
    Message(String),
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UpdateError::Cancelled => write!(f, "{}", crate::i18n::t("Update_Error_Cancelled")),
            UpdateError::Timeout => write!(f, "{}", crate::i18n::t("Update_Error_Timeout")),
            UpdateError::Message(message) => write!(f, "{}", message),
        }
    }
}

impl std::error::Error for UpdateError {}

#[derive(Debug)]
pub struct UpdateInstallerService {
    http: reqwest::Client,
}

impl Default for UpdateInstallerService {
    fn default() -> Self {
        Self::new()
    }
}

impl UpdateInstallerService {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(INSTALLER_CONNECT_TIMEOUT)
            .user_agent("Calovo-Installer")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { http }
    }

    /// Convenience wrapper without progress callback or cancellation.
    pub async fn download_installer(&self, update: &GitHubUpdateInfo) -> Result<String> {
        self.download_installer_async(update, None, None).await
    }

    /// Downloads and verifies the installer.
    ///
    /// Special failure cases are returned as [`UpdateError`] variants (`Cancelled`, `Timeout`,
    /// `Message`) inside the anyhow error; use `err.downcast_ref::<UpdateError>()` to distinguish.
    pub async fn download_installer_async(
        &self,
        update: &GitHubUpdateInfo,
        progress: Option<&(dyn Fn(UpdateDownloadProgress) + Send + Sync)>,
        cancel: Option<&CancellationToken>,
    ) -> Result<String> {
        if update
            .artifact_url
            .as_deref()
            .is_none_or(|url| url.trim().is_empty())
        {
            return Err(UpdateError::Message(crate::i18n::t("Update_Error_EmptyUrl")).into());
        }

        let file_name = resolve_installer_file_name(update);
        if !file_name.to_lowercase().ends_with(".exe") {
            return Err(UpdateError::Message(crate::i18n::t("Update_Error_NotInstaller")).into());
        }

        // Validate that the advertised version is actually newer than the running one.
        if !is_newer_version(&update.latest_version, &GitHubUpdateService::current_version()) {
            return Err(UpdateError::Message("No newer version available.".into()).into());
        }

        let temp_root = std::env::temp_dir()
            .join("Calovo")
            .join("updates")
            .join(&update.latest_version);
        tokio::fs::create_dir_all(&temp_root).await?;

        let target_path = temp_root.join(&file_name);
        let download_path = with_os_suffix(&target_path, ".downloading");

        let result = self
            .download_to_path(update, &download_path, &target_path, progress, cancel)
            .await;
        match result {
            Ok(()) => Ok(target_path.to_string_lossy().into_owned()),
            Err(error) => {
                try_delete_partial(&download_path).await;
                Err(error)
            }
        }
    }

    /// Channel-based progress variant: sends `UpdateDownloadProgress` values through `progress`.
    pub async fn download_installer_to_channel(
        &self,
        update: &GitHubUpdateInfo,
        progress: Option<tokio::sync::mpsc::UnboundedSender<UpdateDownloadProgress>>,
        cancel: Option<&CancellationToken>,
    ) -> Result<String> {
        let sender = progress;
        let callback = |value: UpdateDownloadProgress| {
            if let Some(tx) = &sender {
                let _ = tx.send(value);
            }
        };
        self.download_installer_async(update, Some(&callback), cancel)
            .await
    }

    async fn download_to_path(
        &self,
        update: &GitHubUpdateInfo,
        download_path: &Path,
        target_path: &Path,
        progress: Option<&(dyn Fn(UpdateDownloadProgress) + Send + Sync)>,
        cancel: Option<&CancellationToken>,
    ) -> Result<()> {
        if cancel.is_some_and(|token| token.is_cancelled()) {
            return Err(UpdateError::Cancelled.into());
        }

        let url = update.artifact_url.as_deref().unwrap_or("");
        let request = self.http.get(url);

        let response = tokio::select! {
            _ = wait_cancel(cancel) => return Err(UpdateError::Cancelled.into()),
            _ = tokio::time::sleep(DOWNLOAD_IDLE_TIMEOUT) => return Err(UpdateError::Timeout.into()),
            result = request.send() => result?,
        };
        let mut response = response.error_for_status()?;
        let total_bytes = response.content_length();

        let mut file = tokio::fs::File::create(download_path).await?;
        let mut received: u64 = 0;

        loop {
            let next_chunk = tokio::select! {
                _ = wait_cancel(cancel) => return Err(UpdateError::Cancelled.into()),
                _ = tokio::time::sleep(DOWNLOAD_IDLE_TIMEOUT) => return Err(UpdateError::Timeout.into()),
                result = response.chunk() => result?,
            };
            let Some(chunk) = next_chunk else { break };

            let write_result = tokio::select! {
                _ = wait_cancel(cancel) => return Err(UpdateError::Cancelled.into()),
                result = file.write_all(&chunk) => result,
            };
            write_result?;

            received += chunk.len() as u64;
            if let Some(callback) = progress {
                callback(UpdateDownloadProgress { bytes_received: received, total_bytes });
            }
        }

        let flush_result = tokio::select! {
            _ = wait_cancel(cancel) => return Err(UpdateError::Cancelled.into()),
            result = file.flush() => result,
        };
        flush_result?;
        drop(file);

        if let Some(expected_hash) = update
            .artifact_sha256
            .as_deref()
            .filter(|hash| !hash.trim().is_empty())
        {
            let path_for_hash = download_path.to_path_buf();
            let actual_hash =
                tokio::task::spawn_blocking(move || compute_sha256(&path_for_hash)).await??;
            if !actual_hash.eq_ignore_ascii_case(expected_hash) {
                return Err(
                    UpdateError::Message(crate::i18n::t("Update_Error_ChecksumFail")).into()
                );
            }
        }

        if target_path.exists() {
            tokio::fs::remove_file(target_path).await?;
        }
        tokio::fs::rename(download_path, target_path).await?;
        Ok(())
    }

    pub fn launch_installer(&self, installer_path: impl AsRef<Path>) -> bool {
        let path = installer_path.as_ref();
        if !path.is_file() {
            return false;
        }
        let workdir = path.parent().filter(|p| !p.as_os_str().is_empty());
        launch_installer_process(path, workdir)
    }

    pub fn force_close_other_instances(&self, process_name: &str, current_process_id: u32) {
        #[cfg(windows)]
        {
            close_other_windows_processes(process_name, current_process_id);
        }
        #[cfg(not(windows))]
        {
            let _ = (process_name, current_process_id);
        }
    }
}

fn with_os_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

async fn try_delete_partial(path: &Path) {
    if path.exists() {
        if let Err(error) = tokio::fs::remove_file(path).await {
            log_error(format!("清理未完成的更新下载临时文件失败。：{}", error));
        }
    }
}

/// Removes leftover update artifacts from previous runs.
/// Keeps the directory for the currently running version so an in-progress
/// update is not destroyed, and deletes any partial `.downloading` files.
pub fn cleanup_update_artifacts() {
    let root = std::env::temp_dir().join("Calovo").join("updates");
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    let current = GitHubUpdateService::current_version();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            if name != current {
                let _ = std::fs::remove_dir_all(&path);
            }
        } else if name.ends_with(".downloading") {
            let _ = std::fs::remove_file(&path);
        }
    }
}

fn compute_sha256(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn windows_file_name(value: &str) -> String {
    value
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_string()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let high = (bytes[i + 1] as char).to_digit(16);
            let low = (bytes[i + 2] as char).to_digit(16);
            if let (Some(high), Some(low)) = (high, low) {
                out.push(((high << 4) | low) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn resolve_installer_file_name(update: &GitHubUpdateInfo) -> String {
    if let Some(artifact_name) = update
        .artifact_name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
    {
        return windows_file_name(artifact_name);
    }

    if let Some(artifact_url) = update
        .artifact_url
        .as_deref()
        .filter(|url| !url.trim().is_empty())
    {
        if let Ok(parsed) = reqwest::Url::parse(artifact_url) {
            let decoded_path = percent_decode(parsed.path());
            let file_name = windows_file_name(&decoded_path);
            if !file_name.trim().is_empty() {
                return file_name;
            }
        }
    }

    "Calovo-Installer.exe".into()
}

// ===================== Process launching / closing =====================

#[cfg(windows)]
fn launch_installer_process(path: &Path, workdir: Option<&Path>) -> bool {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> *mut c_void;
    }

    fn wide(value: &std::ffi::OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }

    let verb = wide(std::ffi::OsStr::new("open"));
    let file = wide(path.as_os_str());
    let params = wide(std::ffi::OsStr::new(INSTALLER_LAUNCH_ARGUMENTS));
    let directory = workdir.map(|dir| wide(dir.as_os_str()));
    let directory_ptr = directory
        .as_ref()
        .map_or(std::ptr::null(), |value| value.as_ptr());

    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            directory_ptr,
            1, // SW_SHOWNORMAL
        )
    };
    // ShellExecuteW returns a value > 32 on success.
    result as isize > 32
}

#[cfg(not(windows))]
fn launch_installer_process(path: &Path, workdir: Option<&Path>) -> bool {
    let mut command = std::process::Command::new(path);
    command.args([
        "/CLOSEAPPLICATIONS",
        "/FORCECLOSEAPPLICATIONS",
        "/NORESTARTAPPLICATIONS",
    ]);
    if let Some(dir) = workdir {
        command.current_dir(dir);
    }
    command.spawn().is_ok()
}

#[cfg(windows)]
fn strip_exe_suffix(name: &str) -> &str {
    let bytes = name.as_bytes();
    if bytes.len() > 4 && bytes[bytes.len() - 4..].eq_ignore_ascii_case(b".exe") {
        &name[..name.len() - 4]
    } else {
        name
    }
}

#[cfg(windows)]
fn close_other_windows_processes(process_name: &str, current_process_id: u32) {
    use std::ffi::c_void;
    use std::os::windows::process::CommandExt;

    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut c_void;
        fn Process32FirstW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let target_name = strip_exe_suffix(process_name);
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot.is_null() || snapshot as isize == -1 {
        return;
    }

    let mut pids: Vec<u32> = Vec::new();
    let mut entry: ProcessEntry32W = unsafe { std::mem::zeroed() };
    entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
    let mut has_entry = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
    while has_entry {
        let end = entry
            .sz_exe_file
            .iter()
            .position(|&ch| ch == 0)
            .unwrap_or(entry.sz_exe_file.len());
        let exe_name = String::from_utf16_lossy(&entry.sz_exe_file[..end]);
        if strip_exe_suffix(&exe_name).eq_ignore_ascii_case(target_name)
            && entry.th32_process_id != current_process_id
            && entry.th32_process_id != 0
        {
            pids.push(entry.th32_process_id);
        }
        entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
        has_entry = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
    }
    unsafe {
        CloseHandle(snapshot);
    }

    for pid in pids {
        // Best effort, kills the entire process tree like Process.Kill(entireProcessTree: true).
        let _ = std::process::Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}
