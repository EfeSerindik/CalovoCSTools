//! Shared backend runtime, pooled HTTP client, and helper utilities for the WinUI 3 shell.

use std::future::Future;
use std::sync::OnceLock;
use std::time::Duration;

/// Single shared Tokio runtime for all async Steam/Web/GC operations.
pub fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .thread_name("calovo-async")
            .build()
            .expect("create Tokio runtime")
    })
}

/// Executes an async future on the shared Tokio runtime from a background worker thread.
pub fn block_on<F: Future>(future: F) -> F::Output {
    runtime().block_on(future)
}

/// Single pooled `reqwest::Client` reused across lightweight Steam/Web calls.
pub fn http_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .user_agent("Calovo-CS-Tools/0.1 (Windows)")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

/// Opens an external HTTP(S) URL or local folder safely on Windows.
pub fn open_url(url: &str) {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return;
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", trimmed])
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(trimmed).spawn();
    }
}

/// Opens a folder in Windows File Explorer.
pub fn open_folder(path: &std::path::Path) {
    let _ = std::fs::create_dir_all(path);
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    }
}

/// Reveals a specific file in Windows File Explorer.
pub fn reveal_file(path: &std::path::Path) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn();
    }
}

/// Copies UTF-8 text to the system clipboard.
pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    cb.set_text(text.to_string()).map_err(|e| e.to_string())
}

/// Reads UTF-8 text from the system clipboard.
pub fn read_from_clipboard() -> Result<String, String> {
    let mut cb = arboard::Clipboard::new().map_err(|e| e.to_string())?;
    cb.get_text().map_err(|e| e.to_string())
}

/// Parses `account----token` or whitespace-separated import text.
pub fn parse_import_text(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((a, b)) = trimmed.split_once("----") {
            let acc = a.trim();
            let tok = b.trim();
            if !acc.is_empty() && !tok.is_empty() {
                out.push((acc.to_string(), tok.to_string()));
            }
        } else {
            let parts: Vec<&str> = trimmed.split_whitespace().collect();
            if parts.len() >= 2 {
                out.push((parts[0].to_string(), parts[1].to_string()));
            }
        }
    }
    out
}

/// Parsed white-account credential row: `user----pass[----shared_secret][----email----email_pass]`.
#[derive(Debug, Clone)]
pub struct WhiteAccountRow {
    pub account_name: String,
    pub password: String,
    pub shared_secret: Option<String>,
}

pub fn parse_white_accounts(text: &str) -> Vec<WhiteAccountRow> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let parts: Vec<&str> = trimmed.split("----").map(str::trim).collect();
        if parts.len() >= 2 && !parts[0].is_empty() && !parts[1].is_empty() {
            let shared_secret = parts
                .get(2)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            out.push(WhiteAccountRow {
                account_name: parts[0].to_string(),
                password: parts[1].to_string(),
                shared_secret,
            });
        }
    }
    out
}
