//! Steam 安装路径探测、路径编排与 Steam 进程控制。
//!
//! 对应 C# 的：
//! - `Services/SteamPathService.cs`
//! - `Services/SteamPathCoordinator.cs`
//! - `Services/SteamProcessService.cs`

use crate::i18n::{t, tf};
use crate::models::{AppSettings, SteamPaths};
use crate::settings::SettingsService;
use crate::util::{log_error, log_info, log_warn};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

// ===================== SteamPathService =====================

/// Steam 安装目录自动探测、路径规整与路径集合构造。
#[derive(Debug, Clone, Copy, Default)]
pub struct SteamPathService;

impl SteamPathService {
    pub fn new() -> Self {
        Self
    }

    /// 自动探测 Steam 安装目录：按候选源顺序返回第一个确实含 steam.exe 的目录；都找不到返回 None。
    pub fn auto_detect_install_path(&self) -> Option<String> {
        log_info("开始自动探测 Steam 安装目录。");

        for (source, candidate) in enumerate_install_path_candidates() {
            let Some(candidate) = candidate else {
                log_info(format!("  候选[{}]：(空)", source));
                continue;
            };
            if candidate.trim().is_empty() {
                log_info(format!("  候选[{}]：(空)", source));
                continue;
            }

            let directory = candidate.trim().trim_end_matches(['\\', '/']).to_string();
            let has_exe = Self::contains_steam_exe(&directory);
            log_info(format!(
                "  候选[{}]：\"{}\" 含steam.exe={}",
                source,
                directory,
                if has_exe { "True" } else { "False" }
            ));

            if has_exe {
                log_info(format!("自动探测选定 Steam 安装目录：\"{}\"", directory));
                return Some(directory);
            }
        }

        log_warn("未能自动探测到含 steam.exe 的 Steam 安装目录。");
        None
    }

    /// 目录是否是有效的 Steam 安装根目录（存在且含 steam.exe）。空路径或异常一律视为否。
    pub fn contains_steam_exe(directory: &str) -> bool {
        if directory.trim().is_empty() {
            return false;
        }
        let trimmed = directory.trim().trim_end_matches(['\\', '/']);
        if trimmed.is_empty() {
            return false;
        }
        Path::new(trimmed).join("steam.exe").is_file()
    }

    /// 把路径规整成磁盘上的真实大小写 + 反斜杠。
    pub fn normalize_install_path(path: &str) -> String {
        if path.trim().is_empty() {
            return path.to_string();
        }

        let normalized = fix_separators(path);
        let Some(root) = path_root(&normalized) else {
            return normalized;
        };

        let mut current = root.to_ascii_uppercase();
        let rest = &normalized[root.len()..];
        let separator = if normalized.contains('\\') { '\\' } else { '/' };
        for segment in rest.split(separator).filter(|s| !s.is_empty()) {
            let mut real_name = segment.to_string();
            if let Ok(entries) = std::fs::read_dir(&current) {
                for entry in entries.flatten() {
                    if let Some(name) = entry.file_name().to_str() {
                        if name.eq_ignore_ascii_case(segment) {
                            real_name = name.to_string();
                            break;
                        }
                    }
                }
            }

            if !current.ends_with(['\\', '/']) {
                current.push(separator);
            }
            current.push_str(&real_name);
        }

        current.trim_end_matches(['\\', '/']).to_string()
    }

    /// 校验并持久化手动指定的 Steam 安装目录（规整为磁盘真实大小写后写入 settings.json）。
    pub fn save_install_path(&self, path: &str) -> Result<(), String> {
        if !Self::contains_steam_exe(path) {
            log_warn(format!("用户选择的目录不含 steam.exe：\"{}\"", path));
            return Err(t("SteamPath_Dialog_InvalidContent"));
        }
        let normalized = Self::normalize_install_path(path);
        let settings_service = SettingsService::new();
        let mut settings = settings_service.load();
        settings.steam_install_path = Some(normalized.clone());
        settings_service.save(&settings);
        log_info(format!(
            "用户手动指定并持久化 Steam 安装目录：\"{}\"",
            normalized
        ));
        Ok(())
    }

    /// 由已确定的安装目录构造完整路径集合（config 目录 + local.vdf）。
    pub fn build_paths(&self, install_path: &str) -> Result<SteamPaths, String> {
        let Some(local_app_data) = local_app_data_dir().filter(|s| !s.trim().is_empty()) else {
            log_error("无法获取 LocalAppData 目录。");
            return Err(t("Steam_Error_LocalAppDataNotFound"));
        };

        let normalized = install_path.trim().trim_end_matches(['\\', '/']).to_string();
        let base = Path::new(&normalized);
        let local_vdf = Path::new(&local_app_data).join("Steam").join("local.vdf");
        let config = base.join("config");
        let userdata = base.join("userdata");

        let paths = SteamPaths {
            install_path: normalized,
            local_vdf_path: local_vdf.to_string_lossy().to_string(),
            config_path: config.to_string_lossy().to_string(),
            userdata_path: userdata.to_string_lossy().to_string(),
        };

        log_info(format!(
            "使用 Steam 安装目录=\"{}\"  config 目录=\"{}\"  local.vdf=\"{}\"",
            paths.install_path, paths.config_path, paths.local_vdf_path
        ));
        Ok(paths)
    }
}

/// 顶层便捷函数：目录是否是有效的 Steam 安装根目录。
pub fn contains_steam_exe(directory: &str) -> bool {
    SteamPathService::contains_steam_exe(directory)
}

/// 顶层便捷函数：规整 Steam 安装路径。
pub fn normalize_install_path(path: &str) -> String {
    SteamPathService::normalize_install_path(path)
}

#[cfg(windows)]
fn fix_separators(path: &str) -> String {
    let trimmed = path.trim().trim_end_matches(['\\', '/']);
    match std::path::absolute(trimmed) {
        Ok(abs) => abs.to_string_lossy().trim_end_matches('\\').to_string(),
        Err(_) => trimmed.replace('/', "\\"),
    }
}

#[cfg(not(windows))]
fn fix_separators(path: &str) -> String {
    let trimmed = path.trim().trim_end_matches(['\\', '/']);
    trimmed.replace('\\', "/")
}

fn path_root(path: &str) -> Option<&str> {
    let bytes = path.as_bytes();
    // Windows 盘符路径：C:\...
    if bytes.len() >= 3 && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/') {
        return Some(&path[..3]);
    }
    // UNC：\\server\share\...
    if path.starts_with("\\\\") || path.starts_with("//") {
        let rest = &path[2..];
        let mut parts = rest.splitn(3, ['\\', '/']);
        let server = parts.next()?;
        let share = parts.next()?;
        let root_len = 2 + server.len() + 1 + share.len() + 1;
        if path.len() >= root_len {
            return Some(&path[..root_len]);
        }
        return None;
    }
    // Unix 根路径
    if path.starts_with('/') {
        return Some("/");
    }
    None
}

fn local_app_data_dir() -> Option<String> {
    #[cfg(windows)]
    {
        std::env::var("LOCALAPPDATA").ok()
    }
    #[cfg(not(windows))]
    {
        std::env::var("XDG_DATA_HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                std::env::var("HOME")
                    .ok()
                    .map(|home| format!("{}/.local/share", home))
            })
    }
}

// ---- 候选来源（注册表 / 环境变量 / 运行进程 / 协议注册） ----

#[derive(Debug, Clone, Copy)]
enum RegHive {
    CurrentUser,
    LocalMachine,
}

#[derive(Debug, Clone, Copy)]
enum RegView {
    Default,
    View64,
    View32,
}

fn enumerate_install_path_candidates() -> Vec<(&'static str, Option<String>)> {
    let mut candidates: Vec<(&'static str, Option<String>)> = Vec::new();

    candidates.push((
        "HKCU SteamPath",
        read_registry_string(
            RegHive::CurrentUser,
            RegView::Default,
            r"Software\Valve\Steam",
            "SteamPath",
        ),
    ));

    let steam_exe = read_registry_string(
        RegHive::CurrentUser,
        RegView::Default,
        r"Software\Valve\Steam",
        "SteamExe",
    );
    let steam_exe_dir = steam_exe
        .filter(|s| !s.trim().is_empty())
        .and_then(|s| Path::new(&s).parent().map(|p| p.to_string_lossy().to_string()));
    candidates.push(("HKCU SteamExe", steam_exe_dir));

    candidates.push((
        "ProgramFiles(x86)",
        get_default_install_path("ProgramFiles(x86)"),
    ));
    candidates.push(("ProgramFiles", get_default_install_path("ProgramFiles")));

    candidates.push((
        "HKLM64 InstallPath",
        read_registry_string(
            RegHive::LocalMachine,
            RegView::View64,
            r"SOFTWARE\WOW6432Node\Valve\Steam",
            "InstallPath",
        ),
    ));
    candidates.push((
        "HKLM32 InstallPath",
        read_registry_string(
            RegHive::LocalMachine,
            RegView::View32,
            r"SOFTWARE\Valve\Steam",
            "InstallPath",
        ),
    ));

    candidates.push(("运行进程", get_install_path_from_running_process()));

    candidates.push((
        "steam协议(HKCU)",
        get_install_path_from_protocol_registry(RegHive::CurrentUser),
    ));
    candidates.push((
        "steam协议(HKLM)",
        get_install_path_from_protocol_registry(RegHive::LocalMachine),
    ));

    candidates
}

fn get_default_install_path(environment_variable: &str) -> Option<String> {
    let root = std::env::var(environment_variable).ok()?;
    if root.trim().is_empty() {
        return None;
    }
    Some(Path::new(&root).join("Steam").to_string_lossy().to_string())
}

fn get_install_path_from_running_process() -> Option<String> {
    for process_name in ["steam", "steamwebhelper"] {
        for pid in find_pids_by_name(process_name) {
            if let Some(file_name) = process_image_path(pid) {
                if !file_name.trim().is_empty() {
                    if let Some(parent) = Path::new(&file_name).parent() {
                        return Some(parent.to_string_lossy().to_string());
                    }
                }
            }
        }
    }
    None
}

fn get_install_path_from_protocol_registry(hive: RegHive) -> Option<String> {
    let command = read_registry_string(
        hive,
        RegView::Default,
        r"Software\Classes\steam\Shell\Open\Command",
        "",
    )?;
    if command.trim().is_empty() {
        return None;
    }
    let exe_path = extract_executable_path(&command)?;
    if exe_path.trim().is_empty() {
        return None;
    }
    Path::new(&exe_path)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
}

fn extract_executable_path(command: &str) -> Option<String> {
    let command = command.trim();
    if let Some(rest) = command.strip_prefix('"') {
        let end = rest.find('"')?;
        if end == 0 {
            return None;
        }
        return Some(rest[..end].to_string());
    }

    let lower = command.to_ascii_lowercase();
    let exe_index = lower.find(".exe")?;
    Some(command[..exe_index + 4].to_string())
}

#[cfg(windows)]
fn read_registry_string(
    hive: RegHive,
    view: RegView,
    key_path: &str,
    value_name: &str,
) -> Option<String> {
    use winreg::enums::{
        HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    };
    use winreg::RegKey;

    let root = match hive {
        RegHive::CurrentUser => RegKey::predef(HKEY_CURRENT_USER),
        RegHive::LocalMachine => RegKey::predef(HKEY_LOCAL_MACHINE),
    };
    let key = match view {
        RegView::Default => root.open_subkey(key_path).ok()?,
        RegView::View64 => root
            .open_subkey_with_flags(key_path, KEY_READ | KEY_WOW64_64KEY)
            .ok()?,
        RegView::View32 => root
            .open_subkey_with_flags(key_path, KEY_READ | KEY_WOW64_32KEY)
            .ok()?,
    };
    key.get_value::<String, _>(value_name).ok()
}

#[cfg(not(windows))]
fn read_registry_string(
    _hive: RegHive,
    _view: RegView,
    _key_path: &str,
    _value_name: &str,
) -> Option<String> {
    None
}

// ===================== SteamPathCoordinator =====================

static MANUAL_PICK_GATE: Mutex<()> = Mutex::new(());
static ASYNC_PROMPT_GATE: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

/// Steam 安装路径的解析、持久化与失败兜底的总编排。
pub struct SteamPathCoordinator;

impl SteamPathCoordinator {
    /// 非 UI：返回可用的 Steam 安装目录——持久化值优先，失效/为空则自动探测并写回 settings；都拿不到返回 None。
    pub fn try_resolve_install_path() -> Option<String> {
        let settings_service = SettingsService::new();
        let settings = settings_service.load();
        let persisted = settings.steam_install_path.clone().unwrap_or_default();
        if SteamPathService::contains_steam_exe(&persisted) {
            return Some(Self::persist_canonical(
                settings,
                SteamPathService::normalize_install_path(&persisted),
            ));
        }

        if !persisted.trim().is_empty() {
            log_warn(format!(
                "已持久化的 Steam 安装目录失效（找不到 steam.exe），重新自动探测：\"{}\"",
                persisted
            ));
        }

        let service = SteamPathService::new();
        let detected = service.auto_detect_install_path()?;
        Some(Self::persist_canonical(
            settings,
            SteamPathService::normalize_install_path(&detected),
        ))
    }

    fn persist_canonical(mut settings: AppSettings, canonical_path: String) -> String {
        if settings.steam_install_path.as_deref() != Some(canonical_path.as_str()) {
            settings.steam_install_path = Some(canonical_path.clone());
            SettingsService::new().save(&settings);
            log_info(format!("持久化 Steam 安装目录：\"{}\"", canonical_path));
        }
        canonical_path
    }

    /// 非 UI：解析为完整 SteamPaths；解析不到则返回错误。
    pub fn resolve_paths_or_throw() -> Result<SteamPaths, String> {
        let install_path =
            Self::try_resolve_install_path().ok_or_else(|| t("SteamPath_Error_NotResolved"))?;
        SteamPathService::new().build_paths(&install_path)
    }

    /// 同步版本：确保已解析出可用的 Steam 安装目录（必要时弹出文件夹选择器）。
    pub fn ensure_resolved() -> bool {
        if Self::try_resolve_install_path().is_some() {
            return true;
        }

        let _guard = MANUAL_PICK_GATE.lock().unwrap_or_else(|e| e.into_inner());
        if Self::try_resolve_install_path().is_some() {
            return true;
        }

        Self::prompt_for_manual_path()
    }

    /// 异步版本：确保已解析出可用的 Steam 安装目录。
    pub async fn ensure_resolved_async() -> bool {
        if tokio::task::spawn_blocking(Self::try_resolve_install_path)
            .await
            .ok()
            .flatten()
            .is_some()
        {
            return true;
        }

        let gate = ASYNC_PROMPT_GATE.get_or_init(|| tokio::sync::Mutex::new(()));
        let _guard = gate.lock().await;
        if tokio::task::spawn_blocking(Self::try_resolve_install_path)
            .await
            .ok()
            .flatten()
            .is_some()
        {
            return true;
        }

        tokio::task::spawn_blocking(Self::prompt_for_manual_path)
            .await
            .unwrap_or(false)
    }

    /// 当前持久化的 Steam 安装目录（供设置页显示，规整为磁盘真实大小写）；未设置返回 None。
    pub fn get_persisted_install_path() -> Option<String> {
        let path = SettingsService::new()
            .load()
            .steam_install_path
            .unwrap_or_default();
        if path.trim().is_empty() {
            None
        } else {
            Some(SteamPathService::normalize_install_path(&path))
        }
    }

    /// 设置页「更改 Steam 路径」：打开文件夹选择器，校验含 steam.exe 后持久化。
    pub fn pick_and_persist_manually() -> bool {
        let Some(folder) = pick_folder() else {
            return false;
        };
        let folder_str = folder.to_string_lossy().to_string();
        if !SteamPathService::contains_steam_exe(&folder_str) {
            log_warn(format!(
                "用户选择的目录不含 steam.exe：\"{}\"",
                folder_str
            ));
            log_warn(t("SteamPath_Dialog_InvalidContent"));
            return false;
        }

        let normalized = SteamPathService::normalize_install_path(&folder_str);
        let settings_service = SettingsService::new();
        let mut settings = settings_service.load();
        settings.steam_install_path = Some(normalized.clone());
        settings_service.save(&settings);
        log_info(format!(
            "用户在设置页手动更改 Steam 安装目录：\"{}\"",
            normalized
        ));
        true
    }

    /// 异步版本的手动选择路径。
    pub async fn pick_and_persist_manually_async() -> bool {
        tokio::task::spawn_blocking(Self::pick_and_persist_manually)
            .await
            .unwrap_or(false)
    }

    fn prompt_for_manual_path() -> bool {
        let mut content = t("SteamPath_Dialog_Content");
        loop {
            let result = rfd::MessageDialog::new()
                .set_title(t("SteamPath_Dialog_Title"))
                .set_description(&content)
                .set_buttons(rfd::MessageButtons::OkCancel)
                .show();
            if result != rfd::MessageDialogResult::Ok {
                log_info("用户取消了手动选择 Steam 安装目录。");
                return false;
            }

            let Some(folder) = pick_folder() else {
                continue;
            };
            let folder_str = folder.to_string_lossy().to_string();
            if SteamPathService::contains_steam_exe(&folder_str) {
                let normalized = SteamPathService::normalize_install_path(&folder_str);
                let settings_service = SettingsService::new();
                let mut settings = settings_service.load();
                settings.steam_install_path = Some(normalized.clone());
                settings_service.save(&settings);
                log_info(format!(
                    "用户手动指定并持久化 Steam 安装目录：\"{}\"",
                    normalized
                ));
                return true;
            }

            log_warn(format!(
                "用户选择的目录不含 steam.exe：\"{}\"",
                folder_str
            ));
            content = t("SteamPath_Dialog_InvalidContent");
        }
    }
}

fn pick_folder() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title(t("SteamPath_Dialog_Pick"))
        .pick_folder()
}

// ===================== SteamProcessService =====================

fn report(progress: Option<&dyn Fn(&str)>, message: &str) {
    if let Some(progress) = progress {
        progress(message);
    }
}

fn steam_exe_path(paths: &SteamPaths) -> (PathBuf, String) {
    let exe = Path::new(&paths.install_path).join("steam.exe");
    let exe_str = exe.to_string_lossy().to_string();
    (exe, exe_str)
}

/// 若 Steam 正在运行，先优雅关闭（steam.exe -shutdown），超时后强制结束进程。
pub fn ensure_steam_stopped(
    paths: &SteamPaths,
    progress: Option<&dyn Fn(&str)>,
) -> Result<(), String> {
    if !is_steam_running() {
        log_info("Steam 未在运行，无需关闭。");
        return Ok(());
    }

    log_info("检测到 Steam 正在运行，尝试关闭...");
    report(progress, &t("Steam_Progress_StoppingSteam"));

    let (steam_exe, steam_exe_str) = steam_exe_path(paths);
    if steam_exe.is_file() {
        match Command::new(&steam_exe).arg("-shutdown").spawn() {
            Ok(mut shutdown) => {
                let deadline = Instant::now() + Duration::from_secs(3);
                loop {
                    match shutdown.try_wait() {
                        Ok(Some(_)) => break,
                        Ok(None) => {
                            if Instant::now() >= deadline {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(100));
                        }
                        Err(_) => break,
                    }
                }
            }
            Err(ex) => {
                log_warn(format!("调用 steam.exe -shutdown 失败：{}", ex));
            }
        }
    } else {
        log_warn(format!(
            "关闭 Steam 时找不到 steam.exe：\"{}\"",
            steam_exe_str
        ));
    }

    for _ in 0..10 {
        if !is_steam_running() {
            log_info("Steam 已退出。");
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(1));
    }

    log_warn("Steam 未在 10 秒内退出，强制结束相关进程。");
    report(progress, &t("Steam_Progress_KillingSteam"));
    kill_processes("steam");
    kill_processes("steamwebhelper");

    for _ in 0..5 {
        if !is_steam_running() {
            log_info("已强制结束 Steam 相关进程。");
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(1));
    }

    log_error("强制结束后 Steam 进程仍在运行，中止上号流程。");
    Err(t("Steam_Error_CannotStopSteam"))
}

/// 以 `-login <accountName>` 启动 Steam。
pub fn launch_steam_with_login(paths: &SteamPaths, account_name: &str) -> Result<(), String> {
    spawn_steam(paths, &["-login".to_string(), account_name.to_string()]).map(|_| ())
}

/// 以自定义参数启动 Steam，返回新进程 PID。
pub fn launch_steam(paths: &SteamPaths, args: &[&str]) -> Result<u32, String> {
    let owned: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    spawn_steam(paths, &owned)
}

fn spawn_steam(paths: &SteamPaths, args: &[String]) -> Result<u32, String> {
    let (steam_exe, steam_exe_str) = steam_exe_path(paths);
    if !steam_exe.is_file() {
        log_error(format!("启动失败：找不到 steam.exe：\"{}\"", steam_exe_str));
        return Err(tf("Steam_Error_SteamExeNotFound_Format", &[steam_exe_str]));
    }

    log_info(format!(
        "启动 Steam：\"{}\" {}",
        steam_exe_str,
        args.join(" ")
    ));
    match Command::new(&steam_exe)
        .current_dir(&paths.install_path)
        .args(args)
        .spawn()
    {
        Ok(process) => {
            let pid = process.id();
            log_info(format!("已启动 Steam 进程，PID={}。", pid));
            Ok(pid)
        }
        Err(ex) => {
            log_error(format!(
                "启动 Steam 抛出异常：\"{}\"：{}",
                steam_exe_str, ex
            ));
            Err(tf("Steam_Error_LaunchFailed_Format", &[ex.to_string()]))
        }
    }
}

/// Steam（或 steamwebhelper）是否正在运行。
pub fn is_steam_running() -> bool {
    !find_pids_by_name("steam").is_empty() || !find_pids_by_name("steamwebhelper").is_empty()
}

fn kill_processes(process_name: &str) {
    for pid in find_pids_by_name(process_name) {
        if let Err(ex) = terminate_pid(pid) {
            log_warn(format!(
                "结束进程 {}（PID={}）失败：{}",
                process_name, pid, ex
            ));
        }
    }
}

/// Steam 进程服务（与顶层函数等价的方法封装）。
#[derive(Debug, Clone, Copy, Default)]
pub struct SteamProcessService;

impl SteamProcessService {
    pub fn new() -> Self {
        Self
    }

    pub fn ensure_steam_stopped(
        &self,
        paths: &SteamPaths,
        progress: Option<&dyn Fn(&str)>,
    ) -> Result<(), String> {
        ensure_steam_stopped(paths, progress)
    }

    pub fn launch_steam_with_login(
        &self,
        paths: &SteamPaths,
        account_name: &str,
    ) -> Result<(), String> {
        launch_steam_with_login(paths, account_name)
    }

    pub fn launch_steam(&self, paths: &SteamPaths, args: &[&str]) -> Result<u32, String> {
        launch_steam(paths, args)
    }

    pub fn is_steam_running(&self) -> bool {
        is_steam_running()
    }
}

// ---- Windows 进程枚举 / 结束（Toolhelp32 + QueryFullProcessImageNameW） ----

#[cfg(windows)]
mod win_process {
    use std::ffi::c_void;

    type Handle = *mut c_void;

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const PROCESS_TERMINATE: u32 = 0x0001;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
    const ERROR_NO_MORE_FILES: i32 = 18;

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
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> Handle;
        fn Process32FirstW(h_snapshot: Handle, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snapshot: Handle, lppe: *mut ProcessEntry32W) -> i32;
        fn CloseHandle(h_object: Handle) -> i32;
        fn OpenProcess(
            dw_desired_access: u32,
            b_inherit_handle: i32,
            dw_process_id: u32,
        ) -> Handle;
        fn QueryFullProcessImageNameW(
            h_process: Handle,
            dw_flags: u32,
            lp_exe_name: *mut u16,
            lpdw_size: *mut u32,
        ) -> i32;
        fn TerminateProcess(h_process: Handle, u_exit_code: u32) -> i32;
        fn WaitForSingleObject(h_handle: Handle, dw_milliseconds: u32) -> u32;
        fn GetLastError() -> u32;
    }

    fn last_error() -> u32 {
        unsafe { GetLastError() }
    }

    fn wide_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }

    fn matches_process_name(exe_name: &str, target: &str) -> bool {
        exe_name.eq_ignore_ascii_case(target)
            || exe_name.eq_ignore_ascii_case(&format!("{}.exe", target))
    }

    pub fn find_pids_by_name(target: &str) -> Vec<u32> {
        let mut pids = Vec::new();
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot.is_null() || snapshot == INVALID_HANDLE_VALUE {
                return pids;
            }

            let mut entry: ProcessEntry32W = std::mem::zeroed();
            entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
            let mut ok = Process32FirstW(snapshot, &mut entry) != 0;
            while ok {
                let exe_name = wide_to_string(&entry.sz_exe_file);
                if matches_process_name(&exe_name, target) {
                    pids.push(entry.th32_process_id);
                }
                ok = Process32NextW(snapshot, &mut entry) != 0;
            }
            let _ = ERROR_NO_MORE_FILES;
            CloseHandle(snapshot);
        }
        pids
    }

    pub fn process_image_path(pid: u32) -> Option<String> {
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return None;
            }
            let mut buf = vec![0u16; 32768];
            let mut size = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut size);
            CloseHandle(handle);
            if ok != 0 && size > 0 {
                Some(String::from_utf16_lossy(&buf[..size as usize]))
            } else {
                None
            }
        }
    }

    pub fn terminate_pid(pid: u32) -> Result<(), String> {
        unsafe {
            let handle = OpenProcess(
                PROCESS_TERMINATE | SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            );
            if handle.is_null() {
                return Err(format!("OpenProcess 失败（错误码 {}）", last_error()));
            }

            let terminated = TerminateProcess(handle, 1) != 0;
            if !terminated {
                let error = last_error();
                CloseHandle(handle);
                return Err(format!("TerminateProcess 失败（错误码 {}）", error));
            }
            let _ = WaitForSingleObject(handle, 3000);
            CloseHandle(handle);
            Ok(())
        }
    }
}

#[cfg(windows)]
fn find_pids_by_name(process_name: &str) -> Vec<u32> {
    win_process::find_pids_by_name(process_name)
}

#[cfg(not(windows))]
fn find_pids_by_name(_process_name: &str) -> Vec<u32> {
    Vec::new()
}

#[cfg(windows)]
fn process_image_path(pid: u32) -> Option<String> {
    win_process::process_image_path(pid)
}

#[cfg(not(windows))]
fn process_image_path(_pid: u32) -> Option<String> {
    None
}

#[cfg(windows)]
fn terminate_pid(pid: u32) -> Result<(), String> {
    win_process::terminate_pid(pid)
}

#[cfg(not(windows))]
fn terminate_pid(_pid: u32) -> Result<(), String> {
    Err("仅支持 Windows".to_string())
}
