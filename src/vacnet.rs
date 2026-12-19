//! Honest VAC / VACnet compatibility diagnostics.
//!
//! VACnet is Valve's server-side machine-learning system that flags suspicious
//! gameplay for review; VAC / VAC Live enforces bans on Valve servers. There is
//! no legitimate client-side bypass, and this module never modifies the game,
//! Steam configuration, or any anti-cheat component. It only runs read-only
//! local checks and HTTPS reachability probes to help troubleshoot the
//! officially documented causes of VAC verification and connection failures.

use crate::i18n::{t, tf};
use crate::util::{vdf_get_object, vdf_get_string, vdf_parse};
use chrono::{DateTime, Local};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// URL used for the Steam reachability and clock probe (official Web API).
pub const STEAM_PROBE_URL: &str = "https://api.steampowered.com/ISteamWebAPIUtil/GetServerInfo/v1/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckStatus {
    Pass,
    Warn,
    Fail,
    Info,
}

#[derive(Debug, Clone)]
pub struct VacnetCheck {
    pub title: String,
    pub status: CheckStatus,
    pub detail: String,
}

#[derive(Debug, Clone, Default)]
pub struct VacnetReport {
    pub checks: Vec<VacnetCheck>,
    pub checked_at: Option<DateTime<Local>>,
    pub cs2_exe: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct TrackedAccountVac {
    pub label: String,
    pub gc_vac_banned: Option<bool>,
    /// Remaining cooldown seconds cached from the last status refresh.
    pub cooldown_remaining_seconds: Option<u32>,
}

/// Formats remaining cooldown time compactly (e.g. `20h`, `7h 30m`, `45m`).
pub fn format_cooldown_remaining(seconds: u32) -> String {
    let total_minutes = (seconds.saturating_add(59)) / 60;
    let hours = total_minutes / 60;
    let minutes = total_minutes % 60;
    match (hours, minutes) {
        (0, m) => format!("{}m", m.max(1)),
        (h, 0) => format!("{}h", h),
        (h, m) => format!("{}h {}m", h, m),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchOptionsScan {
    pub configs_scanned: usize,
    /// `(account label, launch options string)` for profiles containing `-insecure`.
    pub insecure: Vec<(String, String)>,
}

/// Returns `true` when a launch-options string contains the `-insecure` flag.
/// `-insecure` is the Source/CS2 launch option that disables VAC on Valve servers.
pub fn has_insecure_flag(options: &str) -> bool {
    options
        .split_whitespace()
        .any(|token| token.trim_matches('"').eq_ignore_ascii_case("-insecure"))
}

/// Walks a parsed VDF document and returns non-empty `LaunchOptions` values.
fn collect_launch_options(obj: &crate::util::VdfObject, out: &mut Vec<String>) {
    for (key, value) in obj {
        if key.eq_ignore_ascii_case("LaunchOptions") {
            if let Some(s) = value.as_str() {
                if !s.trim().is_empty() {
                    out.push(s.to_string());
                }
            }
        } else if let Some(child) = value.as_object() {
            collect_launch_options(child, out);
        }
    }
}

/// Parses localconfig.vdf text and returns the `LaunchOptions` values that
/// contain `-insecure`.
pub fn parse_launch_options_insecure(vdf_text: &str) -> Vec<String> {
    let Ok(doc) = vdf_parse(vdf_text) else {
        return Vec::new();
    };
    let mut options = Vec::new();
    collect_launch_options(&doc, &mut options);
    options.retain(|v| has_insecure_flag(v));
    options
}

/// Scans `userdata/<account>/config/localconfig.vdf` files for `-insecure`.
pub fn scan_userdata_launch_options(userdata_dir: &Path) -> LaunchOptionsScan {
    let mut scan = LaunchOptionsScan::default();
    let Ok(entries) = std::fs::read_dir(userdata_dir) else {
        return scan;
    };
    let mut configs: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_dir() {
                return None;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            Some((name, path.join("config").join("localconfig.vdf")))
        })
        .collect();
    configs.sort_by(|a, b| a.0.cmp(&b.0));

    for (account_id, config_path) in configs {
        if !config_path.is_file() {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&config_path) else {
            continue;
        };
        scan.configs_scanned += 1;
        for value in parse_launch_options_insecure(&text) {
            scan.insecure.push((format!("account {}", account_id), value));
        }
    }
    scan
}

/// Extracts Steam library folders from `libraryfolders.vdf` text.
pub fn parse_library_paths(vdf_text: &str) -> Vec<PathBuf> {
    let Ok(doc) = vdf_parse(vdf_text) else {
        return Vec::new();
    };
    let Some(libraries) = vdf_get_object(&doc, "libraryfolders") else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for (key, value) in libraries {
        if let Some(obj) = value.as_object() {
            if let Some(path) = vdf_get_string(obj, "path") {
                let trimmed = path.trim();
                if !trimmed.is_empty() {
                    paths.push(PathBuf::from(trimmed));
                }
            }
        } else if key.chars().all(|c| c.is_ascii_digit()) {
            // Legacy libraryfolders.vdf layout: "<index>" "<path>"
            if let Some(path) = value.as_str() {
                let trimmed = path.trim();
                if !trimmed.is_empty() {
                    paths.push(PathBuf::from(trimmed));
                }
            }
        }
    }
    paths
}

fn cs2_candidates_in_common(common_dir: &Path) -> Vec<PathBuf> {
    const SUBPATHS: &[&str] = &[
        "game/bin/win64/cs2.exe",
        "game/csgo/bin/win64/cs2.exe",
        "bin/win64/cs2.exe",
        "game/bin/cs2.exe",
        "cs2.exe",
    ];
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(common_dir) else {
        return found;
    };
    let mut game_dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    game_dirs.sort();
    for game_dir in game_dirs {
        for sub in SUBPATHS {
            let candidate = game_dir.join(sub);
            if candidate.is_file() {
                found.push(candidate);
            }
        }
    }
    found
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy())
}

/// Locates `cs2.exe` under the Steam install folder and any extra library
/// folders referenced by `steamapps/libraryfolders.vdf`.
pub fn find_cs2_executable(steam_install: &Path, extra_libraries: &[PathBuf]) -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = vec![steam_install.to_path_buf()];
    let mut library_files = vec![steam_install.join("steamapps").join("libraryfolders.vdf")];
    if let Ok(entries) = std::fs::read_dir(steam_install.join("steamapps")) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case("libraryfolders.vdf"))
            {
                if !library_files.contains(&path) {
                    library_files.push(path);
                }
            }
        }
    }
    for lib_file in library_files {
        if let Ok(text) = std::fs::read_to_string(&lib_file) {
            for path in parse_library_paths(&text) {
                if !roots.iter().any(|r| same_path(r, &path)) {
                    roots.push(path);
                }
            }
        }
    }
    for extra in extra_libraries {
        if !roots.iter().any(|r| same_path(r, extra)) {
            roots.push(extra.clone());
        }
    }

    for root in roots {
        let steamapps = root.join("steamapps");
        // Prefer the exact CS2 install folders first (fast path).
        for folder in ["Counter-Strike Global Offensive", "CS2"] {
            let common = steamapps.join("common").join(folder);
            for sub in [
                "game/bin/win64/cs2.exe",
                "game/csgo/bin/win64/cs2.exe",
                "bin/win64/cs2.exe",
                "game/bin/cs2.exe",
                "cs2.exe",
            ] {
                let candidate = common.join(sub);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        // Then scan every installed game folder (covers custom folder names).
        if let Some(found) = cs2_candidates_in_common(&steamapps.join("common")).into_iter().next() {
            return Some(found);
        }
    }
    None
}

fn check(title_key: &str, status: CheckStatus, detail: String) -> VacnetCheck {
    VacnetCheck {
        title: t(title_key),
        status,
        detail,
    }
}

/// Runs read-only diagnostics. Network probing uses official Steam endpoints
/// only; no game files or Steam configuration are modified.
pub async fn run_diagnostics(
    steam_install: Option<PathBuf>,
    userdata_dir: Option<PathBuf>,
    tracked: Vec<TrackedAccountVac>,
) -> VacnetReport {
    let mut checks = Vec::new();
    let mut cs2_exe = None;

    // 1. Steam client process
    if crate::steam_path::is_steam_running() {
        checks.push(check(
            "Vacnet_Check_SteamRunning_Title",
            CheckStatus::Pass,
            t("Vacnet_Check_SteamRunning_Pass"),
        ));
    } else {
        checks.push(check(
            "Vacnet_Check_SteamRunning_Title",
            CheckStatus::Fail,
            t("Vacnet_Check_SteamRunning_Fail"),
        ));
    }

    // 2. Steam installation
    let valid_steam = steam_install.filter(|p| p.join("steam.exe").is_file());
    match &valid_steam {
        Some(path) => checks.push(check(
            "Vacnet_Check_SteamPath_Title",
            CheckStatus::Pass,
            tf(
                "Vacnet_Check_SteamPath_Pass_Format",
                &[path.to_string_lossy().to_string()],
            ),
        )),
        None => checks.push(check(
            "Vacnet_Check_SteamPath_Title",
            CheckStatus::Fail,
            t("Vacnet_Check_SteamPath_Fail"),
        )),
    }

    // 3. CS2 installation
    let found_cs2 = valid_steam
        .as_deref()
        .and_then(|install| find_cs2_executable(install, &[]));
    match &found_cs2 {
        Some(path) => {
            cs2_exe = Some(path.clone());
            checks.push(check(
                "Vacnet_Check_Cs2_Title",
                CheckStatus::Pass,
                tf(
                    "Vacnet_Check_Cs2_Pass_Format",
                    &[path.to_string_lossy().to_string()],
                ),
            ));
        }
        None => checks.push(check(
            "Vacnet_Check_Cs2_Title",
            CheckStatus::Fail,
            t("Vacnet_Check_Cs2_Fail"),
        )),
    }

    // 4. Launch options scan (-insecure)
    match &userdata_dir {
        Some(dir) if dir.is_dir() => {
            let scan = scan_userdata_launch_options(dir);
            if scan.configs_scanned == 0 {
                checks.push(check(
                    "Vacnet_Check_LaunchOptions_Title",
                    CheckStatus::Warn,
                    t("Vacnet_Check_LaunchOptions_NoConfig"),
                ));
            } else if scan.insecure.is_empty() {
                checks.push(check(
                    "Vacnet_Check_LaunchOptions_Title",
                    CheckStatus::Pass,
                    t("Vacnet_Check_LaunchOptions_Clean"),
                ));
            } else {
                let list = scan
                    .insecure
                    .iter()
                    .map(|(account, options)| format!("{} ({})", account, options.trim()))
                    .collect::<Vec<_>>()
                    .join("; ");
                checks.push(check(
                    "Vacnet_Check_LaunchOptions_Title",
                    CheckStatus::Warn,
                    tf("Vacnet_Check_LaunchOptions_Insecure_Format", &[list]),
                ));
            }
        }
        _ => checks.push(check(
            "Vacnet_Check_LaunchOptions_Title",
            CheckStatus::Warn,
            t("Vacnet_Check_LaunchOptions_NoConfig"),
        )),
    }

    // 5. Steam network reachability (+ server clock from HTTP Date header)
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .user_agent(concat!("Calovo-CS-Tools/", env!("CARGO_PKG_VERSION")))
        .build();
    let clock_check: Option<VacnetCheck> = match client {
        Ok(client) => {
            let started = Instant::now();
            match client.get(STEAM_PROBE_URL).send().await {
                Ok(resp) => {
                    let elapsed_ms = started.elapsed().as_millis();
                    let status = resp.status().as_u16();
                    let date_header = resp
                        .headers()
                        .get(reqwest::header::DATE)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    let conn_status = if resp.status().is_success() {
                        CheckStatus::Pass
                    } else {
                        CheckStatus::Warn
                    };
                    checks.push(check(
                        "Vacnet_Check_SteamConnection_Title",
                        conn_status,
                        tf(
                            "Vacnet_Check_SteamConnection_Pass_Format",
                            &[status.to_string(), elapsed_ms.to_string()],
                        ),
                    ));
                    Some(match date_header.as_deref().and_then(|d| {
                        DateTime::parse_from_rfc2822(d)
                            .ok()
                            .map(|dt| dt.with_timezone(&chrono::Utc))
                    }) {
                        Some(server_time) => {
                            let diff = (chrono::Utc::now() - server_time).num_seconds().abs();
                            if diff > 300 {
                                let minutes = ((diff + 30) / 60).to_string();
                                check(
                                    "Vacnet_Check_Clock_Title",
                                    CheckStatus::Warn,
                                    tf("Vacnet_Check_Clock_Warn_Format", &[minutes]),
                                )
                            } else {
                                check(
                                    "Vacnet_Check_Clock_Title",
                                    CheckStatus::Pass,
                                    tf("Vacnet_Check_Clock_Pass_Format", &[diff.to_string()]),
                                )
                            }
                        }
                        None => check(
                            "Vacnet_Check_Clock_Title",
                            CheckStatus::Info,
                            t("Vacnet_Check_Clock_Skip"),
                        ),
                    })
                }
                Err(err) => {
                    checks.push(check(
                        "Vacnet_Check_SteamConnection_Title",
                        CheckStatus::Fail,
                        tf(
                            "Vacnet_Check_SteamConnection_Fail_Format",
                            &[err.to_string()],
                        ),
                    ));
                    Some(check(
                        "Vacnet_Check_Clock_Title",
                        CheckStatus::Info,
                        t("Vacnet_Check_Clock_Skip"),
                    ))
                }
            }
        }
        Err(err) => {
            checks.push(check(
                "Vacnet_Check_SteamConnection_Title",
                CheckStatus::Fail,
                tf(
                    "Vacnet_Check_SteamConnection_Fail_Format",
                    &[err.to_string()],
                ),
            ));
            Some(check(
                "Vacnet_Check_Clock_Title",
                CheckStatus::Info,
                t("Vacnet_Check_Clock_Skip"),
            ))
        }
    };
    if let Some(clock) = clock_check {
        checks.push(clock);
    }

    // 6. Tracked accounts' local VAC flags
    let total = tracked.len();
    if total == 0 {
        checks.push(check(
            "Vacnet_Check_Accounts_Title",
            CheckStatus::Info,
            t("Vacnet_Check_Accounts_NoAccounts"),
        ));
    } else {
        let flagged: Vec<&str> = tracked
            .iter()
            .filter(|a| a.gc_vac_banned == Some(true))
            .map(|a| a.label.as_str())
            .collect();
        let unknown = tracked
            .iter()
            .filter(|a| a.gc_vac_banned.is_none())
            .count();
        if !flagged.is_empty() {
            checks.push(check(
                "Vacnet_Check_Accounts_Title",
                CheckStatus::Warn,
                tf(
                    "Vacnet_Check_Accounts_Flagged_Format",
                    &[
                        flagged.len().to_string(),
                        total.to_string(),
                        flagged.join(", "),
                    ],
                ),
            ));
        } else if unknown > 0 {
            checks.push(check(
                "Vacnet_Check_Accounts_Title",
                CheckStatus::Info,
                tf(
                    "Vacnet_Check_Accounts_Unknown_Format",
                    &[total.to_string(), unknown.to_string()],
                ),
            ));
        } else {
            checks.push(check(
                "Vacnet_Check_Accounts_Title",
                CheckStatus::Pass,
                tf(
                    "Vacnet_Check_Accounts_NoneFlagged_Format",
                    &[total.to_string()],
                ),
            ));
        }
    }

    // 7. Tracked accounts' cached VACnet / competitive cooldowns
    if total > 0 {
        let active: Vec<String> = tracked
            .iter()
            .filter_map(|a| {
                let remaining = a.cooldown_remaining_seconds?;
                if remaining == 0 {
                    None
                } else {
                    Some(format!("{} ({})", a.label, format_cooldown_remaining(remaining)))
                }
            })
            .collect();
        let has_cooldown_data = tracked.iter().any(|a| a.cooldown_remaining_seconds.is_some());
        if !active.is_empty() {
            checks.push(check(
                "Vacnet_Check_Cooldown_Title",
                CheckStatus::Warn,
                tf("Vacnet_Check_Cooldown_Active_Format", &[active.join(", ")]),
            ));
        } else if has_cooldown_data {
            checks.push(check(
                "Vacnet_Check_Cooldown_Title",
                CheckStatus::Pass,
                tf(
                    "Vacnet_Check_Cooldown_Clear_Format",
                    &[total.to_string()],
                ),
            ));
        } else {
            checks.push(check(
                "Vacnet_Check_Cooldown_Title",
                CheckStatus::Info,
                t("Vacnet_Check_Cooldown_Unknown"),
            ));
        }
    }

    VacnetReport {
        checks,
        checked_at: Some(Local::now()),
        cs2_exe,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("calovo-vacnet-{}-{}", tag, uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn insecure_flag_matches_whole_tokens_only() {
        assert!(has_insecure_flag("-insecure"));
        assert!(has_insecure_flag("-console -INSECURE -novid"));
        assert!(!has_insecure_flag("-insecurefoo"));
        assert!(!has_insecure_flag("-console -novid"));
        assert!(!has_insecure_flag(""));
    }

    #[test]
    fn parses_launch_options_from_localconfig() {
        let vdf = r#"
"UserLocalConfigStore"
{
    "Software"
    {
        "Valve"
        {
            "Steam"
            {
                "apps"
                {
                    "730"
                    {
                        "LaunchOptions" "-insecure -console"
                    }
                    "240"
                    {
                        "LaunchOptions" "-dx11"
                    }
                }
            }
        }
    }
}
"#;
        let found = parse_launch_options_insecure(vdf);
        assert_eq!(found, vec!["-insecure -console".to_string()]);
        assert!(parse_launch_options_insecure("\"Broken\" { \"LaunchOptions\" \"-insecure\"").is_empty());
    }

    #[test]
    fn parses_library_folders_vdf() {
        let vdf = r#"
"libraryfolders"
{
    "0"
    {
        "path" "C:\\Program Files (x86)\\Steam"
    }
    "1"
    {
        "path" "D:\\SteamLibrary"
    }
}
"#;
        let libs = parse_library_paths(vdf);
        assert_eq!(
            libs,
            vec![
                PathBuf::from(r"C:\Program Files (x86)\Steam"),
                PathBuf::from(r"D:\SteamLibrary")
            ]
        );
    }

    #[test]
    fn scans_userdata_and_finds_insecure_profile() {
        let root = temp_dir("scan");
        let make_config = |account: &str, launch: &str| {
            let cfg_dir = root.join(account).join("config");
            std::fs::create_dir_all(&cfg_dir).expect("cfg dir");
            std::fs::write(
                cfg_dir.join("localconfig.vdf"),
                format!(
                    "\"UserLocalConfigStore\" {{ \"Software\" {{ \"Valve\" {{ \"Steam\" {{ \"apps\" {{ \"730\" {{ \"LaunchOptions\" \"{}\" }} }} }} }} }} }}",
                    launch
                ),
            )
            .expect("write config");
        };
        make_config("10001", "-insecure");
        make_config("10002", "-novid");
        std::fs::create_dir_all(root.join("not-an-account")).expect("extra dir");

        let scan = scan_userdata_launch_options(&root);
        assert_eq!(scan.configs_scanned, 2);
        assert_eq!(
            scan.insecure,
            vec![("account 10001".to_string(), "-insecure".to_string())]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn formats_remaining_cooldown_compactly() {
        assert_eq!(format_cooldown_remaining(0), "1m");
        assert_eq!(format_cooldown_remaining(60), "1m");
        assert_eq!(format_cooldown_remaining(45 * 60), "45m");
        assert_eq!(format_cooldown_remaining(20 * 3600), "20h");
        assert_eq!(format_cooldown_remaining(20 * 3600 + 59), "20h 1m");
        assert_eq!(format_cooldown_remaining(7 * 24 * 3600), "168h");
    }

    #[test]
    fn finds_cs2_executable_in_library_folder() {
        let root = temp_dir("cs2");
        let install = root.join("Steam");
        std::fs::create_dir_all(install.join("steamapps")).expect("steamapps");
        let library = root.join("Library");
        let exe = library
            .join("steamapps")
            .join("common")
            .join("Counter-Strike Global Offensive")
            .join("game")
            .join("bin")
            .join("win64")
            .join("cs2.exe");
        std::fs::create_dir_all(exe.parent().expect("parent")).expect("cs2 dir");
        std::fs::write(&exe, b"stub").expect("write cs2 stub");
        std::fs::write(
            install.join("steamapps").join("libraryfolders.vdf"),
            format!(
                "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} \"1\" {{ \"path\" \"{}\" }} }}",
                install.to_string_lossy().replace('\\', "\\\\"),
                library.to_string_lossy().replace('\\', "\\\\")
            ),
        )
        .expect("write libraryfolders");

        assert_eq!(find_cs2_executable(&install, &[]), Some(exe));
        let _ = std::fs::remove_dir_all(&root);
    }
}
