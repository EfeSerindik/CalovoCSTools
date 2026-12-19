//! Steam Workshop subscription cleanup.
//!
//! Rust port of `SteamWorkshopService.cs`: enumerates the account's Workshop
//! subscriptions for CS2 (`730`) and Wallpaper Engine (`431960`) through the
//! authenticated steamcommunity.com pages, then unsubscribes concurrently via
//! the community `sharedfiles/unsubscribe` endpoint.

use crate::cm::{SteamCmClient, SteamWebSession};
use crate::i18n::{t, tf};
use crate::util::validate_jwt;
use futures_util::future::join_all;
use regex::Regex;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::Semaphore;

/// Progress callback used by [`SteamWorkshopService::clear_subscriptions`].
pub type WorkshopProgress = Arc<dyn Fn(&str) + Send + Sync>;

pub struct SteamWorkshopService;

impl SteamWorkshopService {
    /// Game ids whose Workshop subscriptions are cleared: 730 = CS2,
    /// 431960 = Wallpaper Engine.
    pub const APP_IDS: [u32; 2] = [730, 431_960];
    pub const MAX_CONCURRENT_UNSUBSCRIBES: usize = 5;
    pub const MAX_REDIRECTS: usize = 3;

    pub fn new() -> Self {
        Self
    }

    /// Validate the Steam token, log on to the CM, build a web session, enumerate
    /// subscriptions and unsubscribe them over HTTP. Returns the number of
    /// successfully unsubscribed items.
    pub async fn clear_subscriptions(
        &self,
        steam_token: &str,
        progress: Option<WorkshopProgress>,
    ) -> anyhow::Result<usize> {
        report(&progress, t("Workshop_Progress_ValidatingToken"));
        let token = validate_jwt(steam_token).map_err(|status| anyhow::anyhow!(status))?;

        let cm = SteamCmClient::new();

        let result = async {
            report(&progress, t("Workshop_Progress_Connecting"));
            cm.connect_and_logon(steam_token, &token.steam_id).await?;

            report(
                &progress,
                tf("Workshop_Progress_LoggedIn_Format", &[token.steam_id.clone()]),
            );
            report(&progress, t("Workshop_Progress_GettingWebSession"));
            let session = SteamWebSession::build(&cm, steam_token, &token.steam_id).await?;

            report(&progress, t("Workshop_Progress_GettingSubscriptions"));
            let client = http_client();
            let mut items: Vec<(u32, String, String)> = Vec::new();
            for app_id in Self::APP_IDS {
                let (ids, titles) =
                    enumerate_subscriptions(client, app_id, &token.steam_id, &session.cookie_header)
                        .await?;
                for id in ids {
                    let title = titles.get(&id).cloned().unwrap_or_default();
                    items.push((app_id, id, title));
                }
            }

            if items.is_empty() {
                report(&progress, t("Workshop_Progress_NoSubscriptions"));
                return Ok(0usize);
            }

            report(
                &progress,
                tf(
                    "Workshop_Progress_FoundSubscriptions_Format",
                    &[items.len().to_string()],
                ),
            );

            let semaphore = Arc::new(Semaphore::new(Self::MAX_CONCURRENT_UNSUBSCRIBES));
            let total = items.len();
            let processed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let unsubscribed = Arc::new(std::sync::atomic::AtomicUsize::new(0));

            let futures = items.iter().map(|(app_id, id, title)| {
                let app_id = *app_id;
                let id = id.clone();
                let title = title.clone();
                let cookie_header = session.cookie_header.clone();
                let session_id = session.session_id.clone();
                let semaphore = semaphore.clone();
                let processed = processed.clone();
                let unsubscribed = unsubscribed.clone();
                let progress = progress.clone();
                async move {
                    let _permit = semaphore
                        .acquire()
                        .await
                        .map_err(|_| anyhow::anyhow!("semaphore closed"))?;
                    let (ok, status) = unsubscribe_via_web(
                        client,
                        app_id,
                        &id,
                        &cookie_header,
                        &session_id,
                    )
                    .await?;
                    let current =
                        processed.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;

                    if ok {
                        unsubscribed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        report(
                            &progress,
                            tf(
                                "Workshop_Progress_ItemUnsubscribed_Format",
                                &[
                                    current.to_string(),
                                    total.to_string(),
                                    id,
                                    title,
                                ],
                            ),
                        );
                    } else {
                        report(
                            &progress,
                            tf(
                                "Workshop_Progress_ItemFailed_Format",
                                &[
                                    current.to_string(),
                                    total.to_string(),
                                    id,
                                    title,
                                    status.to_string(),
                                ],
                            ),
                        );
                    }
                    Ok::<(), anyhow::Error>(())
                }
            });

            let results = join_all(futures).await;
            for result in results {
                result?;
            }

            let unsubscribed_count = unsubscribed.load(std::sync::atomic::Ordering::SeqCst);
            report(
                &progress,
                tf(
                    "Workshop_Progress_Done_Format",
                    &[
                        unsubscribed_count.to_string(),
                        (total - unsubscribed_count).to_string(),
                    ],
                ),
            );
            Ok(unsubscribed_count)
        }
        .await;

        cm.dispose().await;
        result
    }

    /// Alias for [`clear_subscriptions`](Self::clear_subscriptions).
    pub async fn clear_subscriptions_async(
        &self,
        steam_token: &str,
        progress: Option<WorkshopProgress>,
    ) -> anyhow::Result<usize> {
        self.clear_subscriptions(steam_token, progress).await
    }
}

impl Default for SteamWorkshopService {
    fn default() -> Self {
        Self::new()
    }
}

fn report(progress: &Option<WorkshopProgress>, message: String) {
    if let Some(progress) = progress {
        progress(&message);
    }
}

fn http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        // Mirrors the C# HttpClient handler: automatic decompression, no cookie
        // container, no automatic redirects (manual redirect following below).
        reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .gzip(true)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

async fn enumerate_subscriptions(
    client: &reqwest::Client,
    app_id: u32,
    steam_id: &str,
    cookie_header: &str,
) -> anyhow::Result<(Vec<String>, std::collections::HashMap<String, String>)> {
    let mut ids: Vec<String> = Vec::new();
    let mut titles: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut page = 1u32;

    loop {
        let url = format!(
            "https://steamcommunity.com/profiles/{}/myworkshopfiles/?appid={}&browsefilter=mysubscriptions&numperpage=30&p={}&l=english",
            steam_id, app_id, page
        );

        let response = send_following_redirects(client, &url, cookie_header).await?;
        let response = response.error_for_status()?;
        let html = response.text().await?;

        for caps in subscription_id_regex().captures_iter(&html) {
            if let Some(id) = caps.get(1) {
                let id = id.as_str().to_string();
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }

        for caps in subscription_title_regex().captures_iter(&html) {
            let (Some(id), Some(title)) = (caps.get(1), caps.get(2)) else {
                continue;
            };
            let title = title.as_str().trim();
            titles.insert(id.as_str().to_string(), crate::cs2::html_decode(title));
        }

        let total = match total_entries_regex().captures(&html) {
            Some(caps) => caps
                .get(1)
                .map(|m| m.as_str().replace(',', ""))
                .unwrap_or_default()
                .parse::<usize>()
                .map_err(|e| anyhow::anyhow!(e))?,
            None => ids.len(),
        };

        if ids.len() >= total || !html.contains("workshopItemPreviewHolder") {
            break;
        }

        page += 1;
        tokio::time::sleep(Duration::from_millis(400)).await;
    }

    Ok((ids, titles))
}

async fn unsubscribe_via_web(
    client: &reqwest::Client,
    app_id: u32,
    file_id: &str,
    cookie_header: &str,
    session_id: &str,
) -> anyhow::Result<(bool, u16)> {
    let body = format!(
        "appid={}&id={}&sessionid={}",
        app_id, file_id, session_id
    );
    let response = client
        .post("https://steamcommunity.com/sharedfiles/unsubscribe")
        .header("Cookie", cookie_header)
        .header("User-Agent", "Mozilla/5.0")
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await?;

    let status = response.status();
    Ok((status.is_success(), status.as_u16()))
}

async fn send_following_redirects(
    client: &reqwest::Client,
    request_url: &str,
    cookie_header: &str,
) -> anyhow::Result<reqwest::Response> {
    let mut current = reqwest::Url::parse(request_url)?;
    let mut hop = 0usize;

    loop {
        let response = client
            .get(current.as_str())
            .header("Cookie", cookie_header)
            .header("User-Agent", "Mozilla/5.0")
            .send()
            .await?;

        let status = response.status();
        if !(300..400).contains(&status.as_u16()) {
            return Ok(response);
        }

        let location = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|value| value.to_str().ok())
            .map(|value| value.to_string());
        drop(response);

        let Some(location) = location else {
            return Err(anyhow::anyhow!(t("Workshop_Error_RedirectNoLocation")));
        };

        let target = current
            .join(&location)
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;

        if hop >= SteamWorkshopService::MAX_REDIRECTS {
            return Err(anyhow::anyhow!(t("Workshop_Error_TooManyRedirects")));
        }

        if !is_trusted_steam_community_uri(&target) {
            return Err(anyhow::anyhow!(t("Workshop_Error_RedirectedExternal")));
        }

        current = target;
        hop += 1;
    }
}

fn is_trusted_steam_community_uri(uri: &reqwest::Url) -> bool {
    if uri.scheme() != "https" {
        return false;
    }
    let Some(host) = uri.host_str() else {
        return false;
    };
    host.eq_ignore_ascii_case("steamcommunity.com")
        || host
            .to_ascii_lowercase()
            .ends_with(".steamcommunity.com")
}

fn subscription_id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"filedetails/\?id=(\d+)"[^>]*><div class="workshopItemPreviewHolder"#).unwrap()
    })
}

fn subscription_title_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"filedetails/\?id=(\d+)"[^>]*><div class="workshopItemTitle">([^<]*)<"#)
            .unwrap()
    })
}

fn total_entries_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"of ([\d,]+) entries").unwrap())
}
