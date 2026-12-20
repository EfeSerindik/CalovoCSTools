//! CS2（AppID 730）设置的「云强推」同步，移植自 `Services/Cs2CloudService.cs` 与
//! `Services/Cs2CloudPushWorker.cs`。
//!
//! 思路：
//!   1. 从「来源账号」的 `userdata/<accountId>/730/remote` 读取 `cs2_user_*.vcfg`（云端文件的本地镜像）；
//!   2. 把待推文件落到临时目录，再拉起自身 exe 的短命辅助进程
//!      `current_exe --cs2-cloud-push <payloadDir> <maxWaitSeconds> <expectedSteamId64|->`；
//!   3. 辅助进程动态加载程序目录下的 `steam_api64.dll`，调用 Steamworks 扁平 C API 以 AppID 730
//!      init、写云、shutdown，把结果写到 `<payloadDir>/result.txt`（key=value 行）。
//!
//! 辅助进程入口：`run_worker_cli(&args) -> Option<i32>`。
//!   - `args` 可以是 `std::env::args().skip(1)`（不含程序名），也可以是 `std::env::args()`
//!     （含程序名）；函数在任意位置查找 `--cs2-cloud-push`，命中则同步执行 worker 并返回
//!     `Some(exit_code)`，否则返回 `None`。
//!   - 主程序应在 GUI 初始化之前尽早调用：
//!     `if let Some(code) = calovo::cs2_cloud::run_worker_cli(&args) { std::process::exit(code); }`
//!   - 退出码：0 = 已写出结果文件（成败看文件内容）；2 = 参数不足或 payload 目录不存在；
//!     3 = 连结果文件都没能落盘。
//!   - 辅助进程只负责执行，不做本地化：错误以 i18n 键 `errorKey` 或原始文本 `errorText` 回传，
//!     由主进程翻译展示。
//!
//! `result.txt` 格式（UTF-8 无 BOM，每行 `key=value`）：
//! ```text
//! ok=1|0
//! pushed=<i32>
//! partialFailed=<i32>
//! accountCloudDisabled=1|0
//! errorKey=<i18n key>        (可选，ok=0 时)
//! errorText=<单行错误文本>   (可选，ok=0 且无 errorKey 时)
//! ```

use crate::i18n::{t, tf};
use crate::models::{AppSettings, Cs2CfgFile, Cs2CloudPushResult, Cs2SettingsSource};
use crate::util::{log_error, log_info, log_warn};
use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant, SystemTime};

pub const CS2_APP_FOLDER: &str = "730";
/// 个人账号 SteamID64 = 该基准 + 32 位 accountId（accountId 即 userdata 目录名）。
pub const STEAM_ID64_BASE: u64 = 76561197960265728;
pub const CS2_APP_ID: u32 = 730;

/// 一次只跑一个推送辅助进程：登录后台推送与设置页「立即推送」并发时串行执行。
static PUSH_GATE: Mutex<()> = Mutex::new(());
/// 登录路径推送的代际号（last-writer-wins）：每次新登录推送自增；持锁中的旧推送轮询发现代际
/// 已更新就立即杀掉辅助进程让位。「立即推送」不参与代际抢占。
static LOGIN_PUSH_GENERATION: AtomicI64 = AtomicI64::new(0);

fn bool_str(value: bool) -> &'static str {
    if value { "True" } else { "False" }
}

fn fail_result(error: impl Into<String>) -> Cs2CloudPushResult {
    Cs2CloudPushResult {
        ok: false,
        pushed: 0,
        error: Some(error.into()),
        account_cloud_disabled: false,
        partial_failed: 0,
    }
}

fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

// ===================== 路径 / 账号辅助 =====================

/// 账号的 CS2 云文件本地镜像目录：`userdata/<accountId>/730/remote`（文件名即云端名）。
pub fn remote_dir(userdata_path: &Path, account_id: u32) -> PathBuf {
    userdata_path
        .join(account_id.to_string())
        .join(CS2_APP_FOLDER)
        .join("remote")
}

/// userdata 目录名 = SteamID64 低 32 位（accountId）；解析失败或为 0 返回 `None`。
pub fn try_account_id(steam_id64: &str) -> Option<u32> {
    let id = steam_id64.trim().parse::<u64>().ok()?;
    let account_id = (id & 0xFFFF_FFFF) as u32;
    if account_id == 0 { None } else { Some(account_id) }
}

pub fn steam_id64_from_account_id(account_id: u32) -> String {
    format!("{}", STEAM_ID64_BASE + account_id as u64)
}

/// 对齐 C# `Directory.GetFiles(dir, "cs2_user_*.vcfg")`（Windows 下大小写不敏感）。
fn is_cs2_user_cfg_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("cs2_user_") && lower.ends_with(".vcfg")
}

fn has_cs2_config(remote: &Path) -> bool {
    if !remote.is_dir() {
        return false;
    }
    let Ok(entries) = fs::read_dir(remote) else { return false };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else { continue };
        if is_cs2_user_cfg_name(&name) && entry.path().is_file() {
            return true;
        }
    }
    false
}

// ===================== Cs2CloudService =====================

/// CS2 设置「云强推」服务（无状态单例；并发控制由模块级静态量完成）。
#[derive(Debug, Clone, Copy, Default)]
pub struct Cs2CloudService;

impl Cs2CloudService {
    pub fn new() -> Self {
        Self
    }

    /// 枚举「已上云过 CS2 设置」的候选来源账号（remote 下有 `cs2_user_*.vcfg`），供设置页来源下拉。
    pub fn enumerate_sources(&self, userdata_path: impl AsRef<Path>) -> Vec<Cs2SettingsSource> {
        let mut result = Vec::new();
        let userdata = userdata_path.as_ref();
        if userdata.as_os_str().is_empty() || !userdata.is_dir() {
            return result;
        }

        let entries = match fs::read_dir(userdata) {
            Ok(entries) => entries,
            Err(ex) => {
                log_warn(format!("枚举 userdata 目录失败：{}，{}", userdata.display(), ex));
                return result;
            }
        };

        for entry in entries {
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Ok(name) = entry.file_name().into_string() else { continue };
            let Ok(account_id) = name.trim().parse::<u32>() else { continue };
            if account_id == 0 {
                continue;
            }
            if !has_cs2_config(&remote_dir(userdata, account_id)) {
                continue;
            }
            result.push(Cs2SettingsSource {
                steam_id_64: steam_id64_from_account_id(account_id),
                account_id,
            });
        }

        result.sort_by_key(|source| source.account_id);
        result
    }

    /// 读取来源账号 remote 下的云端 CS2 设置文件（`cs2_user_*.vcfg`）作为待强推内容；
    /// 文件名即云端名，直接原样 FileWrite 即可。无来源/无配置返回空。
    pub fn read_source_cfg_files(
        &self,
        userdata_path: impl AsRef<Path>,
        source_steam_id64: Option<&str>,
    ) -> Vec<Cs2CfgFile> {
        let mut result = Vec::new();
        let Some(source) = source_steam_id64.filter(|s| !s.trim().is_empty()) else {
            return result;
        };
        let Some(account_id) = try_account_id(source) else {
            return result;
        };

        let remote = remote_dir(userdata_path.as_ref(), account_id);
        if !remote.is_dir() {
            return result;
        }

        let entries = match fs::read_dir(&remote) {
            Ok(entries) => entries,
            Err(ex) => {
                log_warn(format!("枚举来源 CS2 remote 目录失败：{}，{}", remote.display(), ex));
                return result;
            }
        };

        let mut paths: Vec<PathBuf> = Vec::new();
        for entry in entries {
            match entry {
                Ok(entry) => {
                    let Ok(name) = entry.file_name().into_string() else { continue };
                    if is_cs2_user_cfg_name(&name) && entry.path().is_file() {
                        paths.push(entry.path());
                    }
                }
                Err(ex) => {
                    log_warn(format!("枚举来源 CS2 remote 目录失败：{}，{}", remote.display(), ex));
                    break;
                }
            }
        }
        paths.sort();

        for path in paths {
            match fs::read(&path) {
                Ok(data) => {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    result.push(Cs2CfgFile { name, data });
                }
                Err(ex) => {
                    log_warn(format!("读取来源 CS2 云文件失败：{}，{}", path.display(), ex));
                }
            }
        }

        result
    }

    /// 登录时调用（放后台线程）：把来源账号配置强推到刚登录的目标账号云端。全程吞异常/panic。
    pub fn push_source_for_login(
        &self,
        userdata_path: impl AsRef<Path>,
        source_steam_id64: Option<&str>,
        target_steam_id64: &str,
        progress: Option<&dyn Fn(&str)>,
    ) {
        let userdata_path = userdata_path.as_ref().to_path_buf();
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let Some(source) = source_steam_id64.filter(|s| !s.trim().is_empty()) else {
                return;
            };
            let (Some(source_id), Some(target_id)) =
                (try_account_id(source), try_account_id(target_steam_id64))
            else {
                return;
            };
            if source_id == target_id {
                return;
            }

            let files = self.read_source_cfg_files(userdata_path.as_path(), Some(source));
            if files.is_empty() {
                return;
            }

            if let Some(cb) = progress {
                cb(&t("Cs2Cloud_Progress_Pushing"));
            }
            // 登录后 Steam 需数秒才登好，ForcePush 内部会重试等待；
            // 传入目标 SteamID：写云前核对当前登录账号确实是它，登错/登成别的账号时宁可放弃。
            let result = self.force_push(&files, 40, Some(target_steam_id64));
            if let Some(cb) = progress {
                cb(&describe_result(&result));
            }
        }));
        if let Err(payload) = caught {
            log_warn(format!(
                "CS2 云推送（登录时）失败，忽略：{}",
                panic_payload_message(payload.as_ref())
            ));
        }
    }

    /// 设置页「立即推送」：把来源账号配置强推到当前登录账号云端（假设 Steam 已在运行/登录）。
    pub fn push_source_now(
        &self,
        userdata_path: impl AsRef<Path>,
        source_steam_id64: Option<&str>,
    ) -> Cs2CloudPushResult {
        if source_steam_id64.map(|s| s.trim().is_empty()).unwrap_or(true) {
            return fail_result(t("Cs2Cloud_Error_NoSourceSelected"));
        }

        let files = self.read_source_cfg_files(userdata_path, source_steam_id64);
        if files.is_empty() {
            return fail_result(t("Cs2Cloud_Error_NoSource"));
        }

        self.force_push(&files, 4, None)
    }

    /// 把推送结果转成用户可见文案（区分成功 / 成功但账号云关闭 / 部分失败 / 失败）。
    pub fn describe_result(result: &Cs2CloudPushResult) -> String {
        describe_result(result)
    }

    /// 把给定文件强推到「当前登录账号」的 CS2(730) 云端。
    ///
    /// `max_wait_seconds` 内辅助进程以 2s 间隔重试 SteamAPI_Init（等 Steam 登录就绪）。
    /// `expected_steam_id64` 非空时，写云前核对当前登录账号确为该 SteamID，不符则继续等待，
    /// 超时也绝不写到别的账号；为 None 时推给当前登录的任意账号。
    pub fn force_push(
        &self,
        files: &[Cs2CfgFile],
        max_wait_seconds: i32,
        expected_steam_id64: Option<&str>,
    ) -> Cs2CloudPushResult {
        if files.is_empty() {
            return fail_result(t("Cs2Cloud_Error_NoSource"));
        }

        let expected = expected_steam_id64.filter(|s| !s.trim().is_empty());

        // 登录路径（带目标账号）先领代际号：持锁中的旧登录推送会在 ~1s 内察觉并让位。
        let generation = expected.map(|_| LOGIN_PUSH_GENERATION.fetch_add(1, Ordering::SeqCst) + 1);

        // 限时抢锁而非无限期排队：抢不到就明确告知用户稍后再试。
        let timeout = Duration::from_secs(max_wait_seconds.max(0) as u64);
        let Some(_guard) = try_acquire_push_gate(timeout) else {
            log_warn("另一次 CS2 云推送正在进行，本次放弃等待。");
            return fail_result(t("Cs2Cloud_Error_PushBusy"));
        };

        run_push_helper(files, max_wait_seconds, expected, generation)
    }
}

/// 模块级文案转换（等价 `Cs2CloudService.DescribeResult`）。
pub fn describe_result(result: &Cs2CloudPushResult) -> String {
    if !result.ok {
        return tf(
            "Cs2Cloud_Progress_Failed_Format",
            &[result.error.clone().unwrap_or_default()],
        );
    }

    if result.partial_failed > 0 {
        return tf(
            "Cs2Cloud_Progress_Partial_Format",
            &[
                result.pushed.to_string(),
                (result.pushed + result.partial_failed).to_string(),
            ],
        );
    }

    if result.account_cloud_disabled {
        tf("Cs2Cloud_Progress_DoneNoCloud_Format", &[result.pushed.to_string()])
    } else {
        tf("Cs2Cloud_Progress_Done_Format", &[result.pushed.to_string()])
    }
}

/// 登录时是否/向谁推送的来源判定（对齐 `SteamLoginService.TryPushCs2Cloud` +
/// `PushSourceForLogin` 的前置条件）：登录同步开启、已配置来源、来源与目标账号都有效且不是同一账号时，
/// 返回应使用的来源 SteamID64。
pub fn resolve_source_for_target(settings: &AppSettings, target_steam_id64: &str) -> Option<String> {
    if !settings.cs2_sync_on_login {
        return None;
    }
    let source = settings.cs2_sync_source_steam_id.as_deref()?.trim();
    if source.is_empty() {
        return None;
    }
    let source_id = try_account_id(source)?;
    let target_id = try_account_id(target_steam_id64)?;
    if source_id == target_id {
        return None;
    }
    Some(source.to_string())
}

// ===================== 锁 / 代际 =====================

fn try_acquire_push_gate(timeout: Duration) -> Option<MutexGuard<'static, ()>> {
    let deadline = Instant::now() + timeout;
    loop {
        match PUSH_GATE.try_lock() {
            Ok(guard) => return Some(guard),
            Err(TryLockError::Poisoned(poisoned)) => return Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => {
                let now = Instant::now();
                if now >= deadline {
                    return None;
                }
                let remaining = deadline - now;
                std::thread::sleep(remaining.min(Duration::from_millis(20)));
            }
        }
    }
}

fn is_superseded(generation: Option<i64>) -> bool {
    match generation {
        Some(gen) => LOGIN_PUSH_GENERATION.load(Ordering::SeqCst) != gen,
        None => false,
    }
}

// ===================== 调度辅助进程 =====================

fn run_push_helper(
    files: &[Cs2CfgFile],
    max_wait_seconds: i32,
    expected_steam_id64: Option<&str>,
    generation: Option<i64>,
) -> Cs2CloudPushResult {
    if is_superseded(generation) {
        log_info("CS2 云推送已被更新的登录取代（未启动辅助进程）。");
        return fail_result(t("Cs2Cloud_Error_Superseded"));
    }

    let exe_path = match std::env::current_exe() {
        Ok(path) if path.is_file() => path,
        _ => {
            log_warn("拿不到当前进程 exe 路径，无法启动 CS2 云推送辅助进程。");
            return fail_result(t("Cs2Cloud_Error_HelperLaunchFailed"));
        }
    };

    // GUI 在推送期间被关闭时 payload 目录会孤儿化，这里顺手清扫历史残留（1 小时阈值）。
    sweep_stale_payload_dirs();

    let payload_dir = std::env::temp_dir()
        .join("Calovo")
        .join(format!("cs2push-{}", uuid::Uuid::new_v4().simple()));

    let outcome: Result<Cs2CloudPushResult, String> = (|| {
        fs::create_dir_all(&payload_dir).map_err(|e| e.to_string())?;
        for file in files {
            // Name 来自来源目录枚举、理应是纯文件名；再过一遍 file_name 防路径拼接意外。
            let name = Path::new(&file.name)
                .file_name()
                .ok_or_else(|| format!("invalid payload file name: {}", file.name))?;
            fs::write(payload_dir.join(name), &file.data).map_err(|e| e.to_string())?;
        }

        let expected_token = expected_steam_id64
            .map(|s| s.trim())
            .unwrap_or(Cs2CloudPushWorker::NO_EXPECTED_STEAM_ID_TOKEN);

        let mut command = Command::new(&exe_path);
        // steam_appid.txt 兜底按工作目录解析，故辅助进程工作目录固定为 exe 目录。
        if let Some(dir) = exe_path.parent() {
            command.current_dir(dir);
        }
        command
            .arg(Cs2CloudPushWorker::COMMAND_LINE_SWITCH)
            .arg(&payload_dir)
            .arg(max_wait_seconds.to_string())
            .arg(expected_token);

        log_info(format!(
            "启动 CS2 云推送辅助进程：{} 个文件，maxWait={}s。",
            files.len(),
            max_wait_seconds
        ));
        let mut helper = command.spawn().map_err(|e| e.to_string())?;

        // 1s 步长轮询等待（这里用更细的轮询步长以便及时察觉退出/抢占）；
        // 辅助进程自带 maxWaitSeconds 的重试等待，这里再给退出与写结果留 30s 余量。
        let wait_secs = (max_wait_seconds.max(0) as u64).saturating_add(30);
        let deadline = Instant::now().checked_add(Duration::from_secs(wait_secs));
        loop {
            match helper.try_wait() {
                Ok(Some(_status)) => break,
                Ok(None) => {}
                Err(e) => return Err(e.to_string()),
            }

            if is_superseded(generation) {
                log_info("已有更新的登录推送到来，终止本次 CS2 云推送辅助进程让位。");
                try_kill_helper(&mut helper);
                return Ok(fail_result(t("Cs2Cloud_Error_Superseded")));
            }

            if deadline.map(|d| Instant::now() >= d).unwrap_or(true) {
                log_warn("CS2 云推送辅助进程超时未退出，强制结束。");
                try_kill_helper(&mut helper);
                return Ok(fail_result(t("Cs2Cloud_Error_HelperTimeout")));
            }

            std::thread::sleep(Duration::from_millis(50));
        }

        Ok(read_helper_result(&payload_dir.join(Cs2CloudPushWorker::RESULT_FILE_NAME)))
    })();

    let result = match outcome {
        Ok(result) => result,
        Err(message) => {
            log_error(format!("调度 CS2 云推送辅助进程失败。{}", message));
            fail_result(message)
        }
    };

    if let Err(ex) = fs::remove_dir_all(&payload_dir) {
        log_warn(format!(
            "清理 CS2 云推送临时目录失败：{}，{}",
            payload_dir.display(),
            ex
        ));
    }

    result
}

/// 删除 `%TEMP%\Calovo` 下创建时间超过 1 小时的 `cs2push-*` 残留目录。全程 best-effort。
fn sweep_stale_payload_dirs() {
    let root = std::env::temp_dir().join("Calovo");
    if !root.is_dir() {
        return;
    }
    let entries = match fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(ex) => {
            log_warn(format!("枚举 CS2 推送临时目录失败：{}", ex));
            return;
        }
    };
    for entry in entries {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if !name.starts_with("cs2push-") {
            continue;
        }
        let created = match fs::metadata(&path).and_then(|m| m.created().or_else(|_| m.modified())) {
            Ok(time) => time,
            Err(_) => continue,
        };
        let is_stale = match SystemTime::now().duration_since(created) {
            Ok(age) => age > Duration::from_secs(3600),
            Err(_) => false,
        };
        if !is_stale {
            continue;
        }
        match fs::remove_dir_all(&path) {
            Ok(()) => log_info(format!("已清扫残留 CS2 推送临时目录：{}", path.display())),
            Err(ex) => log_warn(format!(
                "清扫残留 CS2 推送临时目录失败：{}，{}",
                path.display(),
                ex
            )),
        }
    }
}

fn try_kill_helper(child: &mut Child) {
    if let Err(ex) = child.kill() {
        // 可能恰好在 kill 前自行退出：已退出不算失败。
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        log_warn(format!("结束 CS2 云推送辅助进程失败：{}", ex));
        return;
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(ex) => {
                log_warn(format!("结束 CS2 云推送辅助进程失败：{}", ex));
                break;
            }
        }
    }
}

// ===================== 结果文件解析 =====================

/// 解析辅助进程写回的 key=value 结果文件；`errorKey` 在此翻译成本地化文案。
fn read_helper_result(result_path: &Path) -> Cs2CloudPushResult {
    if !result_path.is_file() {
        log_warn("CS2 云推送辅助进程已退出但未留下结果文件（可能崩溃或被安全软件拦截）。");
        return fail_result(t("Cs2Cloud_Error_HelperNoResult"));
    }
    match fs::read(result_path) {
        Ok(bytes) => parse_helper_result_text(&String::from_utf8_lossy(&bytes)),
        Err(ex) => {
            if ex.kind() == ErrorKind::NotFound {
                log_warn("CS2 云推送辅助进程已退出但未留下结果文件（可能崩溃或被安全软件拦截）。");
            } else {
                log_warn(format!("读取 CS2 云推送结果文件失败：{}", ex));
            }
            fail_result(t("Cs2Cloud_Error_HelperNoResult"))
        }
    }
}

fn parse_helper_result_text(text: &str) -> Cs2CloudPushResult {
    let mut values: HashMap<String, String> = HashMap::new();
    for raw_line in text.split(['\r', '\n']) {
        let line = raw_line.trim_start_matches('\u{feff}'); // 容错 BOM
        if let Some(separator) = line.find('=') {
            if separator > 0 {
                values.insert(line[..separator].to_string(), line[separator + 1..].to_string());
            }
        }
    }

    let ok = values.get("ok").map(|v| v == "1").unwrap_or(false);
    let pushed = values
        .get("pushed")
        .and_then(|v| v.trim().parse::<i32>().ok())
        .unwrap_or(0);
    let partial_failed = values
        .get("partialFailed")
        .and_then(|v| v.trim().parse::<i32>().ok())
        .unwrap_or(0);
    let account_cloud_disabled = values
        .get("accountCloudDisabled")
        .map(|v| v == "1")
        .unwrap_or(false);

    let error = if !ok {
        let error_key = values
            .get("errorKey")
            .map(|s| s.as_str())
            .filter(|s| !s.trim().is_empty());
        if let Some(key) = error_key {
            Some(t(key))
        } else if let Some(text) = values.get("errorText").filter(|s| !s.is_empty()) {
            Some(text.clone())
        } else {
            Some(t("Cs2Cloud_Error_HelperNoResult"))
        }
    } else {
        None
    };

    Cs2CloudPushResult {
        ok,
        pushed,
        error,
        account_cloud_disabled,
        partial_failed,
    }
}

// ===================== 辅助进程 Worker =====================

/// 检查 `args`（可不含程序名，也可含程序名）中任意位置是否有 `--cs2-cloud-push`：
/// 命中则以该参数起的切片作为 worker 参数执行并返回 `Some(exit_code)`，否则返回 `None`。
///
/// 主程序应在 GUI 初始化之前尽早调用：
/// `if let Some(code) = calovo::cs2_cloud::run_worker_cli(&args) { std::process::exit(code); }`
pub fn run_worker_cli(args: &[String]) -> Option<i32> {
    let pos = args
        .iter()
        .position(|arg| arg == Cs2CloudPushWorker::COMMAND_LINE_SWITCH)?;
    Some(Cs2CloudPushWorker::run(&args[pos..]))
}

/// 便捷版本：直接读取当前进程参数（含程序名，内部任意位置查找开关）。
pub fn run_worker_cli_from_env() -> Option<i32> {
    let args: Vec<String> = std::env::args_os()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    run_worker_cli(&args)
}

/// 「CS2 设置云强推」辅助进程（`exe --cs2-cloud-push <payloadDir> <maxWaitSeconds> <expectedSteamId64|->`）。
///
/// Steam 会把「以 730 身份 SteamAPI_Init 的进程」当作 CS2 游戏进程，直到该进程退出前都显示
/// 「正在运行」；故 init/写云/shutdown 全部放进本短命进程，推完立即退出。
pub struct Cs2CloudPushWorker;

impl Cs2CloudPushWorker {
    pub const COMMAND_LINE_SWITCH: &'static str = "--cs2-cloud-push";
    pub const RESULT_FILE_NAME: &'static str = "result.txt";
    pub const NO_EXPECTED_STEAM_ID_TOKEN: &'static str = "-";
    pub const CS2_APP_ID: u32 = CS2_APP_ID;

    /// 辅助进程主体。`args` 布局对齐 C#：`[switch, payloadDir, maxWaitSeconds, expectedSteamId64|-]`。
    /// 返回进程退出码：0=已写出结果文件（成败看文件内容），非 0=连结果都没能落盘。
    pub fn run(args: &[String]) -> i32 {
        if args.len() < 4 || !Path::new(&args[1]).is_dir() {
            log_warn("[cs2push] 辅助进程参数不足或 payload 目录不存在，直接退出。");
            return 2;
        }

        let payload_dir = PathBuf::from(&args[1]);
        let max_wait_seconds = args[2].trim().parse::<i32>().unwrap_or(4);
        let expected_steam_id = if args[3] == Self::NO_EXPECTED_STEAM_ID_TOKEN {
            None
        } else {
            args[3].trim().parse::<u64>().ok()
        };

        log_info(format!(
            "[cs2push] 辅助进程启动：maxWait={}s expected={}",
            max_wait_seconds, args[3]
        ));

        let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || -> Result<WorkerOutcome, String> {
                let files = load_payload(&payload_dir)?;
                if files.is_empty() {
                    Ok(WorkerOutcome::fail("Cs2Cloud_Error_NoSource"))
                } else {
                    Ok(push_with_retry(&files, max_wait_seconds, expected_steam_id))
                }
            },
        )) {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(message)) => {
                log_error(format!("[cs2push] 推送异常。{}", message));
                WorkerOutcome::fail_text(message)
            }
            Err(payload) => {
                let message = panic_payload_message(payload.as_ref());
                log_error(format!("[cs2push] 推送异常。{}", message));
                WorkerOutcome::fail_text(message)
            }
        };

        let written = try_write_result(&payload_dir, &outcome);
        log_info(format!(
            "[cs2push] 辅助进程结束：ok={} pushed={} 结果文件={}",
            bool_str(outcome.ok),
            outcome.pushed,
            if written { "已写出" } else { "写出失败" }
        ));
        if written { 0 } else { 3 }
    }
}

#[derive(Debug, Clone)]
struct WorkerOutcome {
    ok: bool,
    pushed: i32,
    partial_failed: i32,
    account_cloud_disabled: bool,
    error_key: Option<String>,
    error_text: Option<String>,
}

impl WorkerOutcome {
    fn fail(error_key: &str) -> Self {
        Self {
            ok: false,
            pushed: 0,
            partial_failed: 0,
            account_cloud_disabled: false,
            error_key: Some(error_key.to_string()),
            error_text: None,
        }
    }

    fn fail_text(error_text: impl Into<String>) -> Self {
        Self {
            ok: false,
            pushed: 0,
            partial_failed: 0,
            account_cloud_disabled: false,
            error_key: None,
            error_text: Some(error_text.into()),
        }
    }
}

fn load_payload(payload_dir: &Path) -> Result<Vec<Cs2CfgFile>, String> {
    let mut result = Vec::new();
    let entries = fs::read_dir(payload_dir).map_err(|e| e.to_string())?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case(Cs2CloudPushWorker::RESULT_FILE_NAME) {
            continue;
        }
        let data = fs::read(&path).map_err(|e| e.to_string())?;
        result.push(Cs2CfgFile { name, data });
    }
    result.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(result)
}

/// `max_wait_seconds` 内以 2s 间隔重试（等 Steam 启动登录就绪 / 登到目标账号）。
fn push_with_retry(
    files: &[Cs2CfgFile],
    max_wait_seconds: i32,
    expected_steam_id: Option<u64>,
) -> WorkerOutcome {
    ensure_app_id_context();

    let attempts = std::cmp::max(1, max_wait_seconds / 2);
    let mut last_retry_outcome = WorkerOutcome::fail("Cs2Cloud_Error_InitFailed");
    for attempt in 0..attempts {
        let (retry, outcome) = try_push_once(files, expected_steam_id);
        if !retry {
            return outcome;
        }

        // 保留最后一次重试原因（init 失败 / 账号不符），超时后据此告知用户。
        last_retry_outcome = outcome;
        if attempt < attempts - 1 {
            std::thread::sleep(Duration::from_secs(2));
        }
    }
    last_retry_outcome
}

/// 让本进程以 CS2 身份初始化 Steamworks：设置 SteamAppId/SteamGameId 环境变量，
/// 并在 exe 目录写一份 `steam_appid.txt` 兜底。
fn ensure_app_id_context() {
    let app_id = Cs2CloudPushWorker::CS2_APP_ID.to_string();
    std::env::set_var("SteamAppId", &app_id);
    std::env::set_var("SteamGameId", &app_id);

    let base_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|p| p.to_path_buf()));
    let Some(base_dir) = base_dir else {
        log_warn("[cs2push] 写 steam_appid.txt 失败：无法确定程序目录。");
        return;
    };
    let path = base_dir.join("steam_appid.txt");
    if !path.exists() {
        if let Err(ex) = fs::write(&path, app_id.as_bytes()) {
            log_warn(format!("[cs2push] 写 steam_appid.txt 失败：{}", ex));
        }
    }
}

fn try_write_result(payload_dir: &Path, outcome: &WorkerOutcome) -> bool {
    let mut builder = String::new();
    builder.push_str(&format!("ok={}\n", if outcome.ok { '1' } else { '0' }));
    builder.push_str(&format!("pushed={}\n", outcome.pushed));
    builder.push_str(&format!("partialFailed={}\n", outcome.partial_failed));
    builder.push_str(&format!(
        "accountCloudDisabled={}\n",
        if outcome.account_cloud_disabled { '1' } else { '0' }
    ));
    if let Some(key) = outcome.error_key.as_deref().filter(|s| !s.is_empty()) {
        builder.push_str(&format!("errorKey={}\n", key));
    }
    if let Some(text) = outcome.error_text.as_deref().filter(|s| !s.is_empty()) {
        builder.push_str(&format!("errorText={}\n", single_line(text)));
    }

    // 不带 BOM：带 BOM 时首行会被主进程解析成「﻿ok」而丢失 ok 键。
    if let Err(ex) = fs::write(payload_dir.join(Cs2CloudPushWorker::RESULT_FILE_NAME), builder.as_bytes()) {
        log_warn(format!("[cs2push] 写结果文件失败：{}", ex));
        return false;
    }
    true
}

/// 结果文件按行解析，多行异常消息压成单行。
fn single_line(text: &str) -> String {
    text.replace(['\r', '\n'], " ")
}

/// 从 SteamErrMsg（char[1024]，ASCII、null 结尾）解出错误文字，用于日志诊断。
#[cfg_attr(not(windows), allow(dead_code))]
fn decode_err_msg(buffer: &[u8]) -> String {
    let length = buffer.iter().position(|&b| b == 0).unwrap_or(buffer.len());
    if length == 0 {
        return String::new();
    }
    // 对齐 Encoding.ASCII：非 ASCII 字节替换为 '?'。
    buffer[..length]
        .iter()
        .map(|&b| if b < 0x80 { b as char } else { '?' })
        .collect()
}

// ===================== Windows：动态加载 steam_api64.dll =====================
//
// 只从「应用目录（当前 exe 所在目录）+ System32」解析 steam_api64.dll，绝不回退到当前工作目录 / PATH，
// 避免 CWD/PATH 同名 DLL 劫持。运行期用 LoadLibraryW/GetProcAddress 解析，不依赖链接期导入库。

#[cfg(windows)]
mod steamworks {
    use std::ffi::{c_char, c_void, OsString};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};

    #[link(name = "kernel32")]
    #[allow(non_snake_case)]
    extern "system" {
        fn LoadLibraryW(lpLibFileName: *const u16) -> *mut c_void;
        fn GetProcAddress(hModule: *mut c_void, lpProcName: *const u8) -> *mut c_void;
        fn FreeLibrary(hLibModule: *mut c_void) -> i32;
        fn GetSystemDirectoryW(lpBuffer: *mut u16, uSize: u32) -> u32;
    }

    pub type InitFlatFn = unsafe extern "system" fn(*mut u8) -> i32;
    pub type ShutdownFn = unsafe extern "system" fn();
    pub type RemoteStorageAccessorFn = unsafe extern "system" fn() -> *mut c_void;
    pub type SteamUserAccessorFn = unsafe extern "system" fn() -> *mut c_void;
    pub type GetSteamIdFn = unsafe extern "system" fn(*mut c_void) -> u64;
    pub type FileWriteFn =
        unsafe extern "system" fn(*mut c_void, *const c_char, *const u8, i32) -> u8;
    pub type SetCloudEnabledForAppFn = unsafe extern "system" fn(*mut c_void, u8);
    pub type IsCloudEnabledFn = unsafe extern "system" fn(*mut c_void) -> u8;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum LoadError {
        DllMissing,
        DllVersion,
    }

    /// 已解析的 steamworks 扁平 C API；Drop 时 FreeLibrary。
    pub struct SteamApiLibrary {
        module: *mut c_void,
        pub init_flat: InitFlatFn,
        pub shutdown: ShutdownFn,
        pub remote_storage_v016: RemoteStorageAccessorFn,
        pub file_write: FileWriteFn,
        pub set_cloud_enabled_for_app: SetCloudEnabledForAppFn,
        pub is_cloud_enabled_for_app: IsCloudEnabledFn,
        pub is_cloud_enabled_for_account: IsCloudEnabledFn,
        /// 可选：缺失时跳过登录账号核对（等价 C# 捕获 EntryPointNotFoundException）。
        pub steam_user_v023: Option<SteamUserAccessorFn>,
        pub get_steam_id: Option<GetSteamIdFn>,
    }

    impl Drop for SteamApiLibrary {
        fn drop(&mut self) {
            unsafe {
                FreeLibrary(self.module);
            }
        }
    }

    macro_rules! req {
        ($module:expr, $name:literal, $ty:ty) => {{
            let proc_addr = unsafe { GetProcAddress($module, concat!($name, "\0").as_ptr()) };
            if proc_addr.is_null() {
                return None;
            }
            unsafe { std::mem::transmute::<*mut c_void, $ty>(proc_addr) }
        }};
    }

    macro_rules! opt {
        ($module:expr, $name:literal, $ty:ty) => {{
            let proc_addr = unsafe { GetProcAddress($module, concat!($name, "\0").as_ptr()) };
            if proc_addr.is_null() {
                None
            } else {
                Some(unsafe { std::mem::transmute::<*mut c_void, $ty>(proc_addr) })
            }
        }};
    }

    pub fn load_steam_api() -> Result<SteamApiLibrary, LoadError> {
        let module = open_steam_api_module();
        if module.is_null() {
            return Err(LoadError::DllMissing);
        }

        let loaded = (|| -> Option<SteamApiLibrary> {
            Some(SteamApiLibrary {
                module,
                init_flat: req!(module, "SteamAPI_InitFlat", InitFlatFn),
                shutdown: req!(module, "SteamAPI_Shutdown", ShutdownFn),
                remote_storage_v016: req!(
                    module,
                    "SteamAPI_SteamRemoteStorage_v016",
                    RemoteStorageAccessorFn
                ),
                file_write: req!(module, "SteamAPI_ISteamRemoteStorage_FileWrite", FileWriteFn),
                set_cloud_enabled_for_app: req!(
                    module,
                    "SteamAPI_ISteamRemoteStorage_SetCloudEnabledForApp",
                    SetCloudEnabledForAppFn
                ),
                is_cloud_enabled_for_app: req!(
                    module,
                    "SteamAPI_ISteamRemoteStorage_IsCloudEnabledForApp",
                    IsCloudEnabledFn
                ),
                is_cloud_enabled_for_account: req!(
                    module,
                    "SteamAPI_ISteamRemoteStorage_IsCloudEnabledForAccount",
                    IsCloudEnabledFn
                ),
                steam_user_v023: opt!(module, "SteamAPI_SteamUser_v023", SteamUserAccessorFn),
                get_steam_id: opt!(module, "SteamAPI_ISteamUser_GetSteamID", GetSteamIdFn),
            })
        })();

        match loaded {
            Some(lib) => Ok(lib),
            None => {
                unsafe {
                    FreeLibrary(module);
                }
                Err(LoadError::DllVersion)
            }
        }
    }

    fn open_steam_api_module() -> *mut c_void {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let handle = load_library(&dir.join("steam_api64.dll"));
                if !handle.is_null() {
                    return handle;
                }
            }
        }
        if let Some(dir) = system32_dir() {
            let handle = load_library(&dir.join("steam_api64.dll"));
            if !handle.is_null() {
                return handle;
            }
        }
        std::ptr::null_mut()
    }

    fn load_library(path: &Path) -> *mut c_void {
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        unsafe { LoadLibraryW(wide.as_ptr()) }
    }

    fn system32_dir() -> Option<PathBuf> {
        let mut buf = vec![0u16; 32_768];
        let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
        if len == 0 || len as usize >= buf.len() {
            return None;
        }
        let os = OsString::from_wide(&buf[..len as usize]);
        Some(PathBuf::from(os))
    }
}

#[cfg(windows)]
struct ShutdownGuard<'a> {
    lib: &'a steamworks::SteamApiLibrary,
    inited: bool,
}

#[cfg(windows)]
impl Drop for ShutdownGuard<'_> {
    fn drop(&mut self) {
        if self.inited {
            unsafe {
                (self.lib.shutdown)();
            }
        }
    }
}

#[cfg(windows)]
fn write_file(
    lib: &steamworks::SteamApiLibrary,
    remote_storage: *mut std::ffi::c_void,
    file: &Cs2CfgFile,
) -> bool {
    use std::ffi::CString;
    let Ok(c_name) = CString::new(file.name.as_str()) else {
        return false;
    };
    let Ok(len) = i32::try_from(file.data.len()) else {
        return false;
    };
    unsafe { (lib.file_write)(remote_storage, c_name.as_ptr(), file.data.as_ptr(), len) != 0 }
}

/// 核对当前登录 Steam 账号的 SteamID64 是否等于期望目标。拿不到用户接口（导出缺失/返回空）时
/// 返回 true 放行，退化为「推给当前登录账号」。
#[cfg(windows)]
fn is_logged_in_as(lib: &steamworks::SteamApiLibrary, expected_steam_id64: u64) -> bool {
    let (Some(user_v023), Some(get_steam_id)) = (lib.steam_user_v023, lib.get_steam_id) else {
        log_warn("[cs2push] steam_api64.dll 无 ISteamUser v023 导出，跳过登录账号核对。");
        return true;
    };

    let user = unsafe { user_v023() };
    if user.is_null() {
        log_warn("[cs2push] 拿不到 ISteamUser 接口，跳过登录账号核对。");
        return true;
    }

    let actual = unsafe { get_steam_id(user) };
    if actual == expected_steam_id64 {
        return true;
    }

    log_warn(format!(
        "[cs2push] 当前登录账号（{}）与目标账号（{}）不符，暂不写云、继续等待。",
        actual, expected_steam_id64
    ));
    false
}

/// 单次尝试。返回 `(retry, outcome)`：`retry=true` 表示「值得等 Steam 登好/登到目标账号再试」
/// （SteamAPI_Init 失败，或当前登录账号还不是目标账号）；其余情况都 `retry=false`。
#[cfg(windows)]
fn try_push_once(files: &[Cs2CfgFile], expected_steam_id: Option<u64>) -> (bool, WorkerOutcome) {
    let lib = match steamworks::load_steam_api() {
        Ok(lib) => lib,
        Err(steamworks::LoadError::DllMissing) => {
            return (false, WorkerOutcome::fail("Cs2Cloud_Error_DllMissing"))
        }
        Err(steamworks::LoadError::DllVersion) => {
            return (false, WorkerOutcome::fail("Cs2Cloud_Error_DllVersion"))
        }
    };

    // 声明顺序保证 Drop 时先 Shutdown 再 FreeLibrary（含 panic 展开路径）。
    let mut guard = ShutdownGuard { lib: &lib, inited: false };

    let mut err_msg = [0u8; 1024]; // SteamErrMsg = char[1024]
    let init_result = unsafe { (lib.init_flat)(err_msg.as_mut_ptr()) };
    guard.inited = init_result == 0; // 0 = k_ESteamAPIInitResult_OK
    if init_result != 0 {
        log_warn(format!(
            "[cs2push] SteamAPI_InitFlat 失败（result={}）：{}",
            init_result,
            decode_err_msg(&err_msg)
        ));
        return (true, WorkerOutcome::fail("Cs2Cloud_Error_InitFailed"));
    }

    if let Some(expected) = expected_steam_id {
        if !is_logged_in_as(&lib, expected) {
            return (true, WorkerOutcome::fail("Cs2Cloud_Error_WrongAccount"));
        }
    }

    let remote_storage = unsafe { (lib.remote_storage_v016)() };
    if remote_storage.is_null() {
        return (false, WorkerOutcome::fail("Cs2Cloud_Error_NoInterface"));
    }

    // 应用级云（注册表 Apps\730\Cloud）：主动开启并回读确认；账号级总开关关着时应用级无效。
    unsafe { (lib.set_cloud_enabled_for_app)(remote_storage, 1) };
    if unsafe { (lib.is_cloud_enabled_for_app)(remote_storage) } == 0 {
        log_warn("[cs2push] 已请求开启 CS2 应用级云，但回读仍为关闭（通常是账号级总开关未开导致应用级无效）。");
    }

    // 账号级云是服务器端账户设置，SDK 无法代开；只能检测并如实回报，由 UI 提示用户去开。
    let account_cloud_disabled =
        unsafe { (lib.is_cloud_enabled_for_account)(remote_storage) } == 0;
    if account_cloud_disabled {
        log_warn("[cs2push] 当前账号未开启账号级 Steam 云（Steam 设置→云→启用 Steam 云），FileWrite 只写本地、不会上云。");
    }

    let mut pushed: i32 = 0;
    for file in files {
        if write_file(&lib, remote_storage, file) {
            pushed += 1;
        } else {
            log_warn(format!("[cs2push] CS2 云 FileWrite 失败：{}", file.name));
        }
    }

    log_info(format!(
        "[cs2push] CS2 云强推：成功写入 {}/{} 个文件（账号云禁用={}）。",
        pushed,
        files.len(),
        bool_str(account_cloud_disabled)
    ));
    if pushed == 0 {
        return (false, WorkerOutcome::fail("Cs2Cloud_Error_WriteFailed"));
    }

    // 部分文件写入失败：仍算已推送但明确告知用户不完整。
    (
        false,
        WorkerOutcome {
            ok: true,
            pushed,
            partial_failed: (files.len() as i64 - pushed as i64).max(0) as i32,
            account_cloud_disabled,
            error_key: None,
            error_text: None,
        },
    )
}

/// 非 Windows 平台桩：没有 steam_api64.dll。
#[cfg(not(windows))]
fn try_push_once(_files: &[Cs2CfgFile], _expected_steam_id: Option<u64>) -> (bool, WorkerOutcome) {
    log_warn("[cs2push] CS2 云推送仅支持 Windows（steam_api64.dll 不可用）。");
    (false, WorkerOutcome::fail("Cs2Cloud_Error_DllMissing"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_temp_dir(tag: &str) -> PathBuf {
        // The system temp directory is not writable in every sandboxed test
        // runner, so keep scratch data inside the build output.
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-scratch")
            .join(format!("cs2check-test-{}-{}", tag, uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn account_id_conversion_roundtrip() {
        let sid = steam_id64_from_account_id(12345);
        assert_eq!(sid, "76561197960278073");
        assert_eq!(try_account_id(&sid), Some(12345));
        assert_eq!(try_account_id("  +76561197960278073 "), Some(12345));
        assert_eq!(try_account_id("76561197960265728"), None); // low 32 bits = 0
        assert_eq!(try_account_id("not-a-number"), None);
        assert_eq!(try_account_id("4294967295"), Some(u32::MAX));
    }

    #[test]
    fn cs2_cfg_name_matching() {
        assert!(is_cs2_user_cfg_name("cs2_user_convars.vcfg"));
        assert!(is_cs2_user_cfg_name("CS2_USER_KEYS.VCFG"));
        assert!(is_cs2_user_cfg_name("cs2_user_.vcfg"));
        assert!(is_cs2_user_cfg_name("cs2_user_convars_0_slot0.vcfg"));
        assert!(!is_cs2_user_cfg_name("socache.dt"));
        assert!(!is_cs2_user_cfg_name("cs2_user_convars.txt"));
    }

    #[test]
    fn parse_result_text_cases() {
        let ok = parse_helper_result_text(
            "ok=1\npushed=2\npartialFailed=1\naccountCloudDisabled=1\n",
        );
        assert!(ok.ok);
        assert_eq!(ok.pushed, 2);
        assert_eq!(ok.partial_failed, 1);
        assert!(ok.account_cloud_disabled);
        assert!(ok.error.is_none());

        let fail = parse_helper_result_text(
            "\u{feff}ok=0\r\npushed=0\r\npartialFailed=0\r\naccountCloudDisabled=0\r\nerrorText=boom=1\r\n",
        );
        assert!(!fail.ok);
        assert_eq!(fail.error.as_deref(), Some("boom=1"));

        let keyed = parse_helper_result_text("ok=0\nerrorKey=Cs2Cloud_Error_HelperNoResult\n");
        assert_eq!(keyed.error, Some(t("Cs2Cloud_Error_HelperNoResult")));

        let empty = parse_helper_result_text("ok=0\n");
        assert!(empty.error.is_some());

        let with_bom_key = parse_helper_result_text("\u{feff}ok=1\npushed=3\n");
        assert!(with_bom_key.ok);
        assert_eq!(with_bom_key.pushed, 3);
    }

    #[test]
    fn enumerate_and_read_sources() {
        let root = make_temp_dir("sources");
        let remote = remote_dir(&root, 12345);
        fs::create_dir_all(&remote).unwrap();
        fs::write(remote.join("cs2_user_convars.vcfg"), b"convars").unwrap();
        fs::write(remote.join("cs2_user_keys.vcfg"), b"keys").unwrap();
        fs::write(remote.join("socache.dt"), b"skip").unwrap();
        fs::create_dir_all(remote_dir(&root, 777)).unwrap();
        fs::create_dir_all(root.join("not-an-id")).unwrap();

        let service = Cs2CloudService::new();
        let sources = service.enumerate_sources(&root);
        assert_eq!(sources.len(), 1);
        let sid = steam_id64_from_account_id(12345);
        assert_eq!(sources[0].steam_id_64, sid);
        assert_eq!(sources[0].account_id, 12345);

        let files = service.read_source_cfg_files(&root, Some(&sid));
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].name, "cs2_user_convars.vcfg");
        assert_eq!(files[0].data, b"convars");
        assert_eq!(files[1].name, "cs2_user_keys.vcfg");
        assert!(service.read_source_cfg_files(&root, Some("bad")).is_empty());
        assert!(service.read_source_cfg_files(&root, None).is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn push_source_now_errors() {
        let root = make_temp_dir("errors");
        let service = Cs2CloudService::new();
        let no_selected = service.push_source_now(&root, None);
        assert!(!no_selected.ok);
        assert_eq!(no_selected.error, Some(t("Cs2Cloud_Error_NoSourceSelected")));
        let no_source = service.push_source_now(&root, Some("76561197960278073"));
        assert!(!no_source.ok);
        assert_eq!(no_source.error, Some(t("Cs2Cloud_Error_NoSource")));
        let empty = service.force_push(&[], 4, None);
        assert!(!empty.ok);
        assert_eq!(empty.error, Some(t("Cs2Cloud_Error_NoSource")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_source_for_target_rules() {
        let mut settings = AppSettings::default();
        let sid = steam_id64_from_account_id(12345);
        let other = steam_id64_from_account_id(999);
        // sync disabled -> None
        settings.cs2_sync_source_steam_id = Some(sid.clone());
        assert_eq!(resolve_source_for_target(&settings, &other), None);
        settings.cs2_sync_on_login = true;
        assert_eq!(resolve_source_for_target(&settings, &other), Some(sid.clone()));
        assert_eq!(resolve_source_for_target(&settings, &sid), None); // same account
        settings.cs2_sync_source_steam_id = Some("  ".into());
        assert_eq!(resolve_source_for_target(&settings, &other), None);
    }

    #[test]
    fn worker_cli_runs_and_writes_result() {
        let payload = make_temp_dir("payload");
        fs::write(payload.join("cs2_user_convars.vcfg"), b"abc").unwrap();
        let args = vec![
            "prog".to_string(),
            Cs2CloudPushWorker::COMMAND_LINE_SWITCH.to_string(),
            payload.to_string_lossy().into_owned(),
            "0".to_string(),
            Cs2CloudPushWorker::NO_EXPECTED_STEAM_ID_TOKEN.to_string(),
        ];
        let code = run_worker_cli(&args).expect("worker switch should be detected");
        assert_eq!(code, 0);
        let text = fs::read_to_string(payload.join(Cs2CloudPushWorker::RESULT_FILE_NAME)).unwrap();
        assert!(text.contains("ok="));
        assert!(text.contains("pushed="));
        assert!(text.contains("partialFailed="));
        assert!(text.contains("accountCloudDisabled="));

        let no_switch = vec!["prog".to_string(), "other".to_string()];
        assert!(run_worker_cli(&no_switch).is_none());

        let _ = fs::remove_dir_all(&payload);
    }

    #[test]
    fn worker_missing_args_exit_2() {
        assert_eq!(
            Cs2CloudPushWorker::run(&[Cs2CloudPushWorker::COMMAND_LINE_SWITCH.to_string()]),
            2
        );
        let missing_payload = vec![
            Cs2CloudPushWorker::COMMAND_LINE_SWITCH.to_string(),
            "Z:\\definitely\\missing\\payload\\dir".to_string(),
            "4".to_string(),
            "-".to_string(),
        ];
        assert_eq!(Cs2CloudPushWorker::run(&missing_payload), 2);
    }
}
