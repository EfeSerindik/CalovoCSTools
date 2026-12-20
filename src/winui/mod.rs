//! Native WinUI 3 application shell built on Microsoft `windows-reactor`.
//!
//! Architecture highlights:
//! - True native WinUI 3 visual tree with Mica backdrop, Fluent TitleBar, and NavigationView.
//! - Zero 60ms polling loop: background tasks push typed `Msg` values directly onto the UI thread.
//! - Auto-dismissing `InfoBar` uses `ComponentTimer` (zero CPU when idle).
//! - Dedicated Steam Account Creation category with DPAPI-encrypted credential vault.

pub mod about;
pub mod cached;
pub mod creator;
pub mod demo;
pub mod history;
pub mod loadout;
pub mod injection;
pub mod login;
pub mod personalization;
pub mod settings;
pub mod style;
pub mod updates;

use crate::account_history::{get_account_key, AccountHistoryService};
use crate::backend::{
    block_on, copy_to_clipboard, http_client, open_folder, open_url, parse_import_text,
    parse_white_accounts, read_from_clipboard, reveal_file,
};
use crate::credentials::{
    SteamCredentialsAuthService, SteamGuardPrompt, SteamTokenOnlineValidationService,
};
use crate::cs2::{CsLoadoutService, CsPremierScoreService};
use crate::cs2_cloud::Cs2CloudService;
use crate::csweapon::by_def;
use crate::i18n::{available_languages, initialize as init_i18n, set_language, t, tf};
use crate::injector::{inject_dll, inspect_dll, list_processes, manual_map_dll, ProcessInfo};
use crate::license::{default_servers, SteamLicenseClient};
use crate::models::{
    AccountGroup, AccountImportEntry, AppSettings, CachedSteamLoginAccount, CsLoadoutPreset,
    Cs2SettingsSource, GitHubUpdateInfo, InfoSeverity, ProfilePreset, SteamAccountHistoryItem,
};
use crate::profile::{SteamProfileApplyRequest, SteamProfileApplyResult, SteamProfileService};
use crate::settings::SettingsService;
use crate::steam_config::SteamLoginService;
use crate::steam_creator::{
    check_steam_username_availability, generate_password, generate_username, CreatedAccountsVault,
    PasswordOptions, StoredCreatedAccount, UsernameAvailability,
};
use crate::steam_path::SteamPathCoordinator;
use crate::update::{
    set_proxy_site, GitHubUpdateService, UpdateInstallerService, CURRENT_VERSION,
};
use crate::util::{generate_steam_totp, inspect_jwt, log_info};
use crate::workshop::SteamWorkshopService;
use crate::winui::style::*;
use chrono::{DateTime, Local};
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;
use windows_reactor::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Login,
    Creator,
    History,
    CachedAccounts,
    Loadout,
    Injection,
    DemoViewer,
    AccountCustomization,
    Settings,
    Updates,
    About,
}

impl Page {
    pub fn tag(self) -> &'static str {
        match self {
            Page::Login => "login",
            Page::Creator => "creator",
            Page::History => "history",
            Page::CachedAccounts => "cached",
            Page::Loadout => "loadout",
            Page::Injection => "injection",
            Page::DemoViewer => "demoviewer",
            Page::AccountCustomization => "accountcustomization",
            Page::Settings => "settings",
            Page::Updates => "updates",
            Page::About => "about",
        }
    }

    pub fn from_tag(tag: &str) -> Self {
        match tag {
            "creator" => Page::Creator,
            "history" => Page::History,
            "cached" => Page::CachedAccounts,
            "loadout" => Page::Loadout,
            "injection" => Page::Injection,
            "demoviewer" => Page::DemoViewer,
            "accountcustomization" | "personalization" => Page::AccountCustomization,
            "settings" => Page::Settings,
            "updates" => Page::Updates,
            "about" => Page::About,
            _ => Page::Login,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginMode {
    Manual,
    Creds,
    Auto,
}

pub struct LoginState {
    pub mode: LoginMode,
    pub account_name: String,
    pub eya_token: String,
    pub cred_account: String,
    pub cred_password: String,
    pub license_key: String,
    pub server_idx: usize,
    pub resolved_user: String,
    pub resolved_steam_id: String,
    pub resolved_token: String,
    pub querying: bool,
}

pub struct CreatorState {
    pub email: String,
    pub country_idx: usize,
    pub verification_code: String,
    pub verified: bool,
    pub username: String,
    pub password: String,
    pub show_password: bool,
    pub pw_opts: PasswordOptions,
    pub notes: String,
    pub show_webview: bool,
    pub checking_avail: bool,
    pub availability: Option<UsernameAvailability>,
    pub vault_accounts: Vec<StoredCreatedAccount>,
    pub vault_search: String,
    pub revealed_ids: HashSet<String>,
    pub reveal_all: bool,
}

pub struct HistoryUiState {
    pub search: String,
    pub group_filter_idx: usize,
    pub vac_idx: usize,
    pub china_idx: usize,
    pub score_idx: usize,
    pub min_score: String,
    pub max_score: String,
    pub checked: HashSet<String>,
    pub selected_key: Option<String>,
    pub note_draft: String,
    pub show_import: bool,
    pub import_entries: Vec<AccountImportEntry>,
    pub show_white_import: bool,
    pub white_text: String,
    pub show_groups: bool,
    pub new_group_name: String,
    pub group_assign_idx: usize,
}

pub struct CachedUiState {
    pub search: String,
    pub checked: HashSet<String>,
    pub selected_key: Option<String>,
    pub refreshing: bool,
}

pub struct LoadoutUiState {
    pub current_ct: bool,
    pub working: CsLoadoutPreset,
    pub picked_def: Option<u32>,
}

pub struct AccountCustomizationState {
    pub persona_name: String,
    pub real_name: String,
    pub summary: String,
    pub clear_alias: bool,
    /// Currently previewed avatar image (may be a freshly picked file not saved yet).
    pub source_path: Option<PathBuf>,
    /// Normalized 512x512 JPEG that is uploaded when customization is applied.
    pub saved_avatar_path: PathBuf,
    pub preset_name: String,
    pub last_result: Option<Result<SteamProfileApplyResult, String>>,
}

pub struct SettingsUiState {
    pub cs2_sources: Vec<Cs2SettingsSource>,
    pub cs2_search: String,
    pub cs2_sources_loading: bool,
    pub latency_testing: bool,
    pub cs2_pushing: bool,
}

pub struct UpdateState {
    pub latest: Option<GitHubUpdateInfo>,
    pub checking: bool,
    pub error: Option<String>,
    pub checked_at: Option<DateTime<Local>>,
    pub downloading: bool,
    pub received: u64,
    pub total: Option<u64>,
    pub cancel_flag: Option<Arc<AtomicBool>>,
}

#[derive(Debug, Clone)]
pub enum ConfirmAction {
    DeleteCreatorAccount(String),
    DeleteHistoryKeys(Vec<String>),
    ClearAllHistory,
    DeleteCachedKeys(Vec<String>),
    ClearAllCached,
    DeleteGroup(String),
    DownloadUpdate,
}

pub struct InjectionState {
    pub processes: Vec<ProcessInfo>,
    pub loading: bool,
    pub selected_pid: Option<u32>,
    pub dll_path: Option<PathBuf>,
    pub dll_arch: Option<String>,
    pub dll_import_count: usize,
    pub injecting: bool,
    pub method_idx: usize,
    pub last_result: Option<Result<String, String>>,
}

pub struct GuardDialogState {
    pub title: String,
    pub message: String,
    pub code: String,
    pub responder: Option<oneshot::Sender<Option<String>>>,
}

pub struct BannerState {
    pub text: String,
    pub severity: InfoSeverity,
}

type GuardRequestSlot =
    Arc<Mutex<Option<(SteamGuardPrompt, oneshot::Sender<Option<String>>)>>>;

pub struct CalovoWinUi {
    pub page: Page,
    pub settings_service: SettingsService,
    pub vault: CreatedAccountsVault,
    pub settings: AppSettings,
    pub history: Vec<SteamAccountHistoryItem>,
    pub cached_accounts: Vec<CachedSteamLoginAccount>,
    pub groups: Vec<AccountGroup>,
    pub license_servers: Vec<(String, String)>,
    pub busy: bool,
    pub cancel_flag: Arc<AtomicBool>,
    pub banner: Option<BannerState>,
    pub banner_timer: Option<ComponentTimer>,
    pub confirm: Option<(String, String, ConfirmAction)>,
    pub guard: Option<GuardDialogState>,
    pub guard_request: GuardRequestSlot,
    pub guard_timer: Option<ComponentTimer>,
    pub injection: InjectionState,
    pub login: LoginState,
    pub creator: CreatorState,
    pub history_ui: HistoryUiState,
    pub cached_ui: CachedUiState,
    pub loadout_ui: LoadoutUiState,
    pub customization: AccountCustomizationState,
    pub settings_ui: SettingsUiState,
    pub cooldown_tick: Option<ComponentTimer>,
    pub update: UpdateState,
    pub demo: demo::DemoState,
    pub icon_path: String,
}

impl CalovoWinUi {
    pub fn effective_login_token(&self) -> &str {
        match self.login.mode {
            LoginMode::Auto => &self.login.resolved_token,
            _ => &self.login.eya_token,
        }
    }

    pub fn current_login_history_item(&self) -> Option<&SteamAccountHistoryItem> {
        let name = self.login.account_name.trim();
        if name.is_empty() {
            return None;
        }
        self.history
            .iter()
            .find(|i| i.account_name.eq_ignore_ascii_case(name))
    }

    fn show_banner(&mut self, text: impl Into<String>, severity: InfoSeverity, ctx: &ComponentContext<Self>) {
        let text = text.into();
        self.banner = Some(BannerState { text, severity });
        self.banner_timer = if matches!(severity, InfoSeverity::Info | InfoSeverity::Success) {
            Some(ctx.set_timeout(Duration::from_secs(6), Msg::DismissBanner))
        } else {
            None
        };
    }

    fn reload_history(&mut self) {
        self.history = AccountHistoryService::new().load().unwrap_or_default();
        self.groups = self.settings.groups.clone();
    }

    fn reload_cached(&mut self) {
        self.cached_accounts = SteamLoginService::new().get_cached_login_accounts();
    }

    fn reload_vault(&mut self) {
        self.creator.vault_accounts = self.vault.load().unwrap_or_default();
    }

    fn current_theme(&self) -> WindowTheme {
        match self.settings.theme.as_str() {
            "Light" => WindowTheme::Light,
            "Dark" => WindowTheme::Dark,
            _ => WindowTheme::System,
        }
    }

    fn save_settings(&self) {
        self.settings_service.save(&self.settings);
    }

    /// Keeps a 1-second timer alive while the selected account's cooldown is counting down.
    fn ensure_cooldown_tick(&mut self, ctx: &ComponentContext<Self>) {
        let active = match self.page {
            Page::History => self
                .history_ui
                .selected_key
                .as_deref()
                .and_then(|k| self.history.iter().find(|i| get_account_key(i).eq_ignore_ascii_case(k)))
                .and_then(|i| i.remaining_cooldown_seconds())
                .is_some_and(|s| s > 0),
            Page::Login => self
                .current_login_history_item()
                .and_then(|i| i.remaining_cooldown_seconds())
                .is_some_and(|s| s > 0),
            _ => false,
        };
        if active {
            if self.cooldown_tick.is_none() {
                self.cooldown_tick = Some(ctx.set_timeout(Duration::from_secs(1), Msg::CooldownTick));
            }
        } else {
            self.cooldown_tick = None;
        }
    }
}

#[derive(Clone)]
pub enum Msg {
    Navigate(Page),
    DismissBanner,
    CancelBusy,
    OpenUrl(String),
    OpenFolder(PathBuf),
    RevealFile(PathBuf),
    CopyText(String, String),
    Noop,

    // Confirm & Guard dialogs
    ConfirmAccept,
    ConfirmCancel,
    GuardCodeChanged(String),
    GuardSubmit,
    GuardCancel,

    // Login
    SetLoginMode(LoginMode),
    LoginAccountChanged(String),
    LoginTokenChanged(String),
    PasteEyaToken,
    ClearEyaToken,
    CredAccountChanged(String),
    CredPasswordChanged(String),
    LicenseKeyChanged(String),
    LicenseServerChanged(usize),
    ResolveLicense,
    LicenseResolved(Result<(String, String, String), String>),
    StartLogin,
    CredFetchToken,
    CredFetchDone(Result<(String, String, String), String>),
    OneClickQuery,
    QueryDone(Result<String, String>),
    ClearWorkshop,
    ApplyLoadout,
    ApplyAccountCustomization,
    CustomizationApplied(Result<SteamProfileApplyResult, String>, String, InfoSeverity),
    TaskDone(String, InfoSeverity, bool),

    // Steam Account Creation & Vault
    CreatorEmailChanged(String),
    CreatorCountryChanged(usize),
    CreatorCodeChanged(String),
    CreatorVerifiedChanged(bool),
    CreatorUsernameChanged(String),
    CreatorPasswordChanged(String),
    CreatorTogglePassword,
    CreatorPwLenChanged(usize),
    CreatorPwFlag(u8, bool),
    CreatorGenUsername,
    CreatorGenPassword,
    CreatorGenerateAll,
    CreatorNotesChanged(String),
    CreatorToggleWebView,
    CreatorStartVerification,
    CreatorCheckUsername,
    CreatorCheckDone(UsernameAvailability),
    CreatorSaveAccount,
    CreatorLoadIntoLogin,
    CreatorVaultSearch(String),
    CreatorToggleRowReveal(String),
    CreatorToggleRevealAll,
    CreatorCopyPassword(String),
    CreatorVaultUseInLogin(String),
    CreatorRequestDelete(String),

    // History
    HistorySearchChanged(String),
    HistoryGroupFilterChanged(usize),
    HistoryVacFilter(usize),
    HistoryChinaFilter(usize),
    HistoryScoreFilter(usize),
    HistoryMinScore(String),
    HistoryMaxScore(String),
    HistoryResetFilters,
    HistoryToggleCheck(String, bool),
    HistorySelectAllFiltered,
    HistoryClearSelection,
    HistorySelect(String),
    HistoryNoteChanged(String),
    HistorySaveNote,
    HistoryLoadIntoLogin(String),
    HistoryQuickLogin(String),
    HistoryQuerySingle(String),
    HistoryQueryAll,
    HistoryQueryChecked,
    HistoryRefreshProfiles,
    HistoryExportChecked,
    HistoryRequestDeleteOne(String),
    HistoryRequestDeleteChecked,
    HistoryRequestClearInvalid,
    HistoryRequestClearAll,
    HistoryOpenImport,
    HistoryCloseImport,
    HistoryConfirmImport,
    HistoryOpenWhiteImport,
    HistoryCloseWhiteImport,
    HistoryWhiteTextChanged(String),
    HistoryConfirmWhiteImport,
    HistoryOpenGroups,
    HistoryCloseGroups,
    HistoryNewGroupChanged(String),
    HistoryCreateGroup,
    HistoryRequestDeleteGroup(String),
    HistoryGroupAssignIdxChanged(usize),
    HistorySetGroup(usize, bool),

    // Cached
    CachedSearchChanged(String),
    CachedToggleCheck(String, bool),
    CachedClearSelection,
    CachedSelect(String),
    RefreshCachedProfiles,
    CachedRefreshDone(Result<usize, String>),
    RestoreCached(String),
    CachedRequestDeleteOne(String),
    RequestDeleteCheckedCached,
    RequestClearCached,

    // Loadout
    LoadoutSetTeam(bool),
    LoadoutPickWeapon(u32),
    LoadoutClearPick,
    LoadoutSlotClicked(u32),
    LoadoutResetDefault,

    // Account Customization
    CustomizationNameChanged(String),
    CustomizationRealNameChanged(String),
    CustomizationSummaryChanged(String),
    CustomizationClearAliasChanged(bool),
    CustomizationPickAvatar,
    CustomizationSaveAvatar,
    CustomizationRemoveAvatar,
    CustomizationResetFields,
    CustomizationPresetNameChanged(String),
    CustomizationSavePreset,
    CustomizationApplyPreset(usize),
    CustomizationDeletePreset(usize),

    // Live cooldown countdown tick
    CooldownTick,
    GuardPoll,

    // Settings
    SetLanguageIdx(usize),
    SetThemeIdx(usize),
    SetProxyIdx(usize),
    TestProxyLatency,
    LatencyDone(Result<String, String>),
    PickSteamPath,
    RefreshCs2Sources,
    Cs2SourcesDone(Vec<Cs2SettingsSource>),
    Cs2SearchChanged(String),
    SetCs2SyncEnabled(bool),
    SetCs2Source(String),
    PushCs2Now,

    // Update
    // DLL Injection
    InjectRefreshProcesses,
    InjectProcessesLoaded(Result<Vec<ProcessInfo>, String>),
    InjectSelectProcess(u32),
    InjectPickDll,
    InjectClearDll,
    InjectRun,
    InjectMethodChanged(usize),
    InjectDone(Result<String, String>),

    // Update
    CheckUpdate,
    UpdateCheckDone(Result<GitHubUpdateInfo, String>),
    StartupUpdateCheckDone(Result<GitHubUpdateInfo, String>),
    RequestDownloadUpdate,
    CancelUpdateDownload,
    UpdateDownloadDone(Result<PathBuf, String>),

    // Demo Viewer
    DemoPickFile,
    DemoLoadDone(Result<Arc<demo::Replay>, String>),
    DemoLoadingTick,
    DemoTogglePlay,
    DemoTick,
    DemoSeek(f64),
    DemoStepBack,
    DemoStepForward,
    DemoPrevRound,
    DemoNextRound,
    DemoRestartRound,
    DemoCycleSpeed,
    DemoSetMode(demo::DemoMode),
    DemoSetHeatKind(usize),
    DemoSetSideFilter(usize),
    DemoSetGrenadeKind(usize),
}

impl Component for CalovoWinUi {
    type Input = ();
    type Message = Msg;

    fn create(_input: &(), ctx: &ComponentContext<Self>) -> Self {
        let settings_service = SettingsService::new();
        let settings = settings_service.load();
        init_i18n(settings.language.as_deref());
        set_proxy_site(&settings.update_proxy_site);

        let vault = CreatedAccountsVault::new();
        let vault_accounts = vault.load().unwrap_or_default();
        let history = AccountHistoryService::new().load().unwrap_or_default();
        let cached_accounts = SteamLoginService::new().get_cached_login_accounts();
        let groups = settings.groups.clone();
        let license_servers = default_servers()
            .iter()
            .map(|s| (s.name.clone(), s.base_url.clone()))
            .collect();
        let pw_opts = PasswordOptions::default();
        let initial_pw = generate_password(&pw_opts);
        let initial_user = generate_username();
        let saved_avatar_path = settings_service.personalization_avatar_path();
        let loadout_working = settings.loadout.clone();

        let customization = AccountCustomizationState {
            persona_name: settings.persona_name.clone().unwrap_or_default(),
            real_name: settings.profile_real_name.clone().unwrap_or_default(),
            summary: settings.profile_summary.clone().unwrap_or_default(),
            clear_alias: settings.clear_alias_history_on_personalize,
            source_path: saved_avatar_path.exists().then(|| saved_avatar_path.clone()),
            saved_avatar_path,
            preset_name: String::new(),
            last_result: None,
        };

        log_info(format!("Calovo WinUI 3 shell started (v{CURRENT_VERSION})"));

        // Extract the window icon next to the app data so the taskbar and Alt+Tab show it.
        let icon_path = {
            let dir = crate::models::app_data_dir();
            let _ = std::fs::create_dir_all(&dir);
            let file = dir.join("app.ico");
            let bytes: &[u8] = include_bytes!("../../assets/AppIcon.ico");
            let stale = std::fs::read(&file).map(|b| b != bytes).unwrap_or(true);
            if stale {
                let _ = std::fs::write(&file, bytes);
            }
            file.to_string_lossy().into_owned()
        };

        // Kick off non-blocking startup update check. Startup errors stay silent.
        ctx.spawn_background(|_| {
            let res = block_on(GitHubUpdateService::new().check_latest_async()).map_err(|e| e.to_string());
            Msg::StartupUpdateCheckDone(res)
        });

        Self {
            page: Page::Login,
            settings_service,
            vault,
            settings,
            history,
            cached_accounts,
            groups,
            license_servers,
            busy: false,
            cancel_flag: Arc::new(AtomicBool::new(false)),
            banner: None,
            banner_timer: None,
            confirm: None,
            guard: None,
            guard_request: Arc::new(Mutex::new(None)),
            guard_timer: None,
            login: LoginState {
                mode: LoginMode::Manual,
                account_name: String::new(),
                eya_token: String::new(),
                cred_account: String::new(),
                cred_password: String::new(),
                license_key: String::new(),
                server_idx: 2.min(default_servers().len().saturating_sub(1)),
                resolved_user: String::new(),
                resolved_steam_id: String::new(),
                resolved_token: String::new(),
                querying: false,
            },
            creator: CreatorState {
                email: String::new(),
                country_idx: 0,
                verification_code: String::new(),
                verified: false,
                username: initial_user,
                password: initial_pw,
                show_password: false,
                pw_opts,
                notes: String::new(),
                show_webview: false,
                checking_avail: false,
                availability: None,
                vault_accounts,
                vault_search: String::new(),
                revealed_ids: HashSet::new(),
                reveal_all: false,
            },
            history_ui: HistoryUiState {
                search: String::new(),
                group_filter_idx: 0,
                vac_idx: 0,
                china_idx: 0,
                score_idx: 0,
                min_score: String::new(),
                max_score: String::new(),
                checked: HashSet::new(),
                selected_key: None,
                note_draft: String::new(),
                show_import: false,
                import_entries: Vec::new(),
                show_white_import: false,
                white_text: String::new(),
                show_groups: false,
                new_group_name: String::new(),
                group_assign_idx: 0,
            },
            cached_ui: CachedUiState {
                search: String::new(),
                checked: HashSet::new(),
                selected_key: None,
                refreshing: false,
            },
            loadout_ui: LoadoutUiState {
                current_ct: false,
                working: loadout_working,
                picked_def: None,
            },
            customization,
            settings_ui: SettingsUiState {
                cs2_sources: Vec::new(),
                cs2_search: String::new(),
                cs2_sources_loading: false,
                latency_testing: false,
                cs2_pushing: false,
            },
            cooldown_tick: None,
            injection: InjectionState {
                processes: Vec::new(),
                loading: false,
                selected_pid: None,
                dll_path: None,
                dll_arch: None,
                dll_import_count: 0,
                injecting: false,
                method_idx: 0,
                last_result: None,
            },
            update: UpdateState {
                latest: None,
                checking: true,
                error: None,
                checked_at: None,
                downloading: false,
                received: 0,
                total: None,
                cancel_flag: None,
            },
            demo: demo::DemoState::default(),
            icon_path,
        }
    }

    fn update(&mut self, msg: Msg, ctx: &ComponentContext<Self>) {
        match msg {
            Msg::Noop => {}
            Msg::Navigate(page) => {
                self.page = page;
                match page {
                    Page::History => self.reload_history(),
                    Page::CachedAccounts => self.reload_cached(),
                    Page::Creator => self.reload_vault(),
                    Page::Injection => {
                        if !self.injection.loading {
                            self.update(Msg::InjectRefreshProcesses, ctx);
                        }
                    }
                    Page::AccountCustomization => {
                        self.customization.last_result = None;
                    }
                    Page::Settings if self.settings_ui.cs2_sources.is_empty() && !self.settings_ui.cs2_sources_loading => {
                        self.update(Msg::RefreshCs2Sources, ctx);
                    }
                    _ => {}
                }
            }
            Msg::DismissBanner => {
                self.banner = None;
                self.banner_timer = None;
            }
            Msg::CancelBusy => {
                self.cancel_flag.store(true, Ordering::SeqCst);
                self.show_banner("Cancellation requested.", InfoSeverity::Info, ctx);
            }
            Msg::OpenUrl(url) => open_url(&url),
            Msg::OpenFolder(p) => open_folder(&p),
            Msg::RevealFile(p) => reveal_file(&p),
            Msg::CopyText(text, label) => {
                match copy_to_clipboard(&text) {
                    Ok(()) => self.show_banner(label, InfoSeverity::Success, ctx),
                    Err(e) => self.show_banner(format!("Clipboard error: {e}"), InfoSeverity::Error, ctx),
                }
            }

            // Dialogs
            Msg::ConfirmCancel => self.confirm = None,
            Msg::ConfirmAccept => {
                if let Some((_, _, action)) = self.confirm.take() {
                    self.execute_confirm(action, ctx);
                }
            }
            Msg::GuardCodeChanged(v) => {
                if let Some(g) = &mut self.guard {
                    g.code = v;
                }
            }
            Msg::GuardSubmit => {
                if let Some(mut g) = self.guard.take() {
                    if let Some(tx) = g.responder.take() {
                        let _ = tx.send(Some(g.code.trim().to_string()));
                    }
                }
            }
            Msg::GuardCancel => {
                if let Some(mut g) = self.guard.take() {
                    if let Some(tx) = g.responder.take() {
                        let _ = tx.send(None);
                    }
                }
            }

            // Login
            Msg::SetLoginMode(m) => {
                self.login.mode = m;
            }
            Msg::LoginAccountChanged(v) => self.login.account_name = v,
            Msg::LoginTokenChanged(v) => self.login.eya_token = v,
            Msg::PasteEyaToken => {
                match read_from_clipboard() {
                    Ok(t) => {
                        self.login.eya_token = t.trim().to_string();
                        self.show_banner("Pasted EYA token from clipboard.", InfoSeverity::Info, ctx);
                    }
                    Err(e) => self.show_banner(format!("Clipboard error: {e}"), InfoSeverity::Error, ctx),
                }
            }
            Msg::ClearEyaToken => self.login.eya_token.clear(),
            Msg::CredAccountChanged(v) => self.login.cred_account = v,
            Msg::CredPasswordChanged(v) => self.login.cred_password = v,
            Msg::LicenseKeyChanged(v) => self.login.license_key = v,
            Msg::LicenseServerChanged(i) => self.login.server_idx = i,
            Msg::ResolveLicense => {
                let key = self.login.license_key.trim().to_string();
                if key.is_empty() {
                    self.show_banner("Enter a license key first.", InfoSeverity::Warning, ctx);
                    return;
                }
                let server = default_servers().get(self.login.server_idx).cloned();
                let Some(server) = server else { return; };
                self.busy = true;
                ctx.spawn_background(move |_| {
                    let res = block_on(SteamLicenseClient::new().get_account_data_async(&key, &server))
                        .map(|d| (d.user, d.steam_id, d.token));
                    Msg::LicenseResolved(res)
                });
            }
            Msg::LicenseResolved(res) => {
                self.busy = false;
                match res {
                    Ok((user, steam_id, token)) => {
                        self.login.resolved_user = user.clone();
                        self.login.resolved_steam_id = steam_id;
                        self.login.resolved_token = token;
                        self.login.account_name = user;
                        self.show_banner("Account resolved from license key.", InfoSeverity::Success, ctx);
                    }
                    Err(e) => self.show_banner(e, InfoSeverity::Error, ctx),
                }
            }
            Msg::StartLogin => {
                let account = self.login.account_name.trim().to_string();
                let token = self.effective_login_token().trim().to_string();
                if account.is_empty() || token.is_empty() {
                    self.show_banner("Account name and EYA token are required.", InfoSeverity::Warning, ctx);
                    return;
                }
                self.spawn_login(account, token, ctx);
            }
            Msg::CredFetchToken => {
                let acc = self.login.cred_account.trim().to_string();
                let pass = self.login.cred_password.clone();
                if acc.is_empty() || pass.is_empty() {
                    self.show_banner("Enter both username and password.", InfoSeverity::Warning, ctx);
                    return;
                }
                self.busy = true;
                self.guard = None;
                self.guard_request.lock().unwrap().take();
                self.show_banner("Authenticating with Steam...", InfoSeverity::Info, ctx);
                let slot = self.guard_request.clone();
                ctx.spawn_background(move |_| {
                    let res = block_on(SteamCredentialsAuthService::new().get_refresh_token_async(
                        &acc,
                        &pass,
                        move |prompt: SteamGuardPrompt| {
                            let (tx, rx) = oneshot::channel::<Option<String>>();
                            if let Ok(mut guard) = slot.lock() {
                                *guard = Some((prompt, tx));
                            }
                            async move { rx.await.ok().flatten() }
                        },
                        None,
                    ));
                    match res {
                        Ok(auth) => Msg::CredFetchDone(Ok((auth.account_name, auth.steam_id, auth.refresh_token))),
                        Err(e) => Msg::CredFetchDone(Err(e.message)),
                    }
                });
                self.guard_timer = Some(ctx.set_timeout(Duration::from_millis(150), Msg::GuardPoll));
            }
            Msg::GuardPoll => {
                self.guard_timer = None;
                if self.guard.is_none() {
                    let pending = self.guard_request.lock().ok().and_then(|mut g| g.take());
                    if let Some((prompt, tx)) = pending {
                        let (title, message) = if prompt.is_mobile() {
                            (
                                "Steam Guard".to_string(),
                                "Enter the Steam Guard code from your mobile authenticator.".to_string(),
                            )
                        } else {
                            (
                                "Steam Guard".to_string(),
                                prompt
                                    .associated_message
                                    .clone()
                                    .filter(|m| !m.trim().is_empty())
                                    .unwrap_or_else(|| "Enter the Steam Guard code sent to your email.".to_string()),
                            )
                        };
                        self.guard = Some(GuardDialogState {
                            title,
                            message,
                            code: String::new(),
                            responder: Some(tx),
                        });
                    } else if self.busy {
                        self.guard_timer = Some(ctx.set_timeout(Duration::from_millis(150), Msg::GuardPoll));
                    }
                }
            }
            Msg::CredFetchDone(res) => {
                self.busy = false;
                self.guard_timer = None;
                self.guard_request.lock().unwrap().take();
                self.guard = None;
                match res {
                    Ok((acc, steam_id, token)) => {
                        self.login.account_name = acc.clone();
                        self.login.eya_token = token.clone();
                        self.login.mode = LoginMode::Manual;
                        let expires = inspect_jwt(&token).expires_at;
                        ctx.spawn_background(move |_| {
                            let _ = block_on(AccountHistoryService::new().save_login_async(
                                &acc, &steam_id, &token, expires, None, None, None,
                            ));
                            Msg::TaskDone("EYA token fetched and saved to history.".into(), InfoSeverity::Success, true)
                        });
                    }
                    Err(e) => self.show_banner(format!("Login failed: {e}"), InfoSeverity::Error, ctx),
                }
            }
            Msg::OneClickQuery => {
                let acc = self.login.account_name.trim().to_string();
                let tok = self.effective_login_token().trim().to_string();
                if tok.is_empty() {
                    self.show_banner("Load an account with an EYA token first.", InfoSeverity::Warning, ctx);
                    return;
                }
                self.login.querying = true;
                self.busy = true;
                self.spawn_account_query(acc, tok, ctx);
            }
            Msg::QueryDone(res) => {
                self.login.querying = false;
                self.busy = false;
                self.reload_history();
                match res {
                    Ok(msg) => self.show_banner(msg, InfoSeverity::Success, ctx),
                    Err(e) => self.show_banner(e, InfoSeverity::Error, ctx),
                }
            }
            Msg::ClearWorkshop => {
                let tok = self.effective_login_token().trim().to_string();
                if tok.is_empty() {
                    self.show_banner("Load an EYA token first.", InfoSeverity::Warning, ctx);
                    return;
                }
                self.busy = true;
                self.show_banner("Clearing Workshop subscriptions...", InfoSeverity::Info, ctx);
                ctx.spawn_background(move |_| {
                    match block_on(SteamWorkshopService::new().clear_subscriptions(&tok, None)) {
                        Ok(n) => Msg::TaskDone(format!("Cleared {n} Workshop subscription(s)."), InfoSeverity::Success, false),
                        Err(e) => Msg::TaskDone(format!("Workshop cleanup failed: {e}"), InfoSeverity::Error, false),
                    }
                });
            }
            Msg::ApplyLoadout => {
                let tok = self.effective_login_token().trim().to_string();
                if tok.is_empty() {
                    self.show_banner("Load an EYA token first on the Login page.", InfoSeverity::Warning, ctx);
                    return;
                }
                let jwt = inspect_jwt(&tok);
                let Some(steam_id) = jwt.steam_id else {
                    self.show_banner("Token does not contain a valid SteamID64.", InfoSeverity::Error, ctx);
                    return;
                };
                let preset = self.loadout_ui.working.clone();
                self.busy = true;
                self.show_banner("Applying CS2 loadout preset...", InfoSeverity::Info, ctx);
                ctx.spawn_background(move |_| {
                    match block_on(CsLoadoutService::new().apply_preset(&preset, &tok, &steam_id)) {
                        Ok(r) => Msg::TaskDone(
                            format!("Loadout applied: {}/{} slots confirmed.", r.confirmed, r.requested),
                            if r.failures.is_empty() { InfoSeverity::Success } else { InfoSeverity::Warning },
                            false,
                        ),
                        Err(e) => Msg::TaskDone(format!("Apply loadout failed: {e}"), InfoSeverity::Error, false),
                    }
                });
            }
            Msg::ApplyAccountCustomization => {
                let tok = self.effective_login_token().trim().to_string();
                if tok.is_empty() {
                    self.show_banner(
                        tr("Personal_NoToken", "Load an EYA token on the Login page before applying customization."),
                        InfoSeverity::Warning,
                        ctx,
                    );
                    return;
                }
                let req = SteamProfileApplyRequest {
                    persona_name: (!self.customization.persona_name.trim().is_empty())
                        .then(|| self.customization.persona_name.trim().to_string()),
                    real_name: (!self.customization.real_name.trim().is_empty())
                        .then(|| self.customization.real_name.trim().to_string()),
                    summary: (!self.customization.summary.trim().is_empty())
                        .then(|| self.customization.summary.trim().to_string()),
                    avatar_image_path: self
                        .customization
                        .saved_avatar_path
                        .exists()
                        .then(|| self.customization.saved_avatar_path.display().to_string()),
                    clear_alias_history: self.customization.clear_alias,
                };
                if req.persona_name.is_none()
                    && req.real_name.is_none()
                    && req.summary.is_none()
                    && req.avatar_image_path.is_none()
                    && !req.clear_alias_history
                {
                    self.show_banner(
                        tr(
                            "Personal_ValidationEmpty",
                            "Nothing to apply yet. Enter a nickname, real name, bio or choose an avatar.",
                        ),
                        InfoSeverity::Warning,
                        ctx,
                    );
                    return;
                }
                self.busy = true;
                self.customization.last_result = None;
                let account = self
                    .current_login_history_item()
                    .map(|i| i.account_name.clone())
                    .unwrap_or_else(|| "current account".into());
                self.show_banner(
                    tf(
                        "Personal_Applying_Format",
                        &[account],
                    ),
                    InfoSeverity::Info,
                    ctx,
                );
                ctx.spawn_background(move |_| {
                    match block_on(SteamProfileService::new().apply_async(&tok, &req, None)) {
                        Ok(res) => {
                            let sev = if res.is_full_success() {
                                InfoSeverity::Success
                            } else {
                                InfoSeverity::Warning
                            };
                            let text = if res.is_full_success() {
                                t("Personal_ApplySuccess").to_string()
                            } else {
                                t("Personal_ApplyPartial").to_string()
                            };
                            Msg::CustomizationApplied(Ok(res), text, sev)
                        }
                        Err(e) => Msg::CustomizationApplied(
                            Err(e.clone()),
                            tf("Personal_ApplyFailed_Format", &[e]),
                            InfoSeverity::Error,
                        ),
                    }
                });
            }
            Msg::CustomizationApplied(result, text, sev) => {
                self.busy = false;
                if let Ok(res) = &result {
                    if res.name_applied() {
                        if let Some(item) = self.current_login_history_item().cloned() {
                            let _ = AccountHistoryService::new().update_profile_locally(
                                &item.steam_id,
                                Some(self.customization.persona_name.trim()),
                                res.avatar_applied
                                    .then(|| self.customization.saved_avatar_path.display().to_string())
                                    .as_deref(),
                            );
                        }
                        self.reload_history();
                    }
                }
                self.customization.last_result = Some(result);
                self.show_banner(text, sev, ctx);
            }
            Msg::TaskDone(text, sev, reload_hist) => {
                self.busy = false;
                if reload_hist {
                    self.reload_history();
                }
                self.show_banner(text, sev, ctx);
            }

            // Steam Account Creation & Vault
            Msg::CreatorEmailChanged(v) => self.creator.email = v,
            Msg::CreatorCountryChanged(i) => self.creator.country_idx = i,
            Msg::CreatorCodeChanged(v) => self.creator.verification_code = v,
            Msg::CreatorVerifiedChanged(v) => self.creator.verified = v,
            Msg::CreatorUsernameChanged(v) => {
                self.creator.username = v;
                self.creator.availability = None;
            }
            Msg::CreatorPasswordChanged(v) => self.creator.password = v,
            Msg::CreatorTogglePassword => self.creator.show_password = !self.creator.show_password,
            Msg::CreatorPwLenChanged(len) => {
                self.creator.pw_opts.length = len.clamp(12, 32);
            }
            Msg::CreatorPwFlag(idx, val) => match idx {
                0 => self.creator.pw_opts.uppercase = val,
                1 => self.creator.pw_opts.lowercase = val,
                2 => self.creator.pw_opts.digits = val,
                3 => self.creator.pw_opts.symbols = val,
                _ => {}
            },
            Msg::CreatorGenUsername => {
                self.creator.username = generate_username();
                self.creator.availability = None;
            }
            Msg::CreatorGenPassword => {
                self.creator.password = generate_password(&self.creator.pw_opts);
            }
            Msg::CreatorGenerateAll => {
                self.creator.username = generate_username();
                self.creator.password = generate_password(&self.creator.pw_opts);
                self.creator.availability = None;
                self.show_banner("Generated new random username and secure password.", InfoSeverity::Info, ctx);
            }
            Msg::CreatorNotesChanged(v) => self.creator.notes = v,
            Msg::CreatorToggleWebView => self.creator.show_webview = !self.creator.show_webview,
            Msg::CreatorStartVerification => {
                if let Err(e) = crate::steam_creator::validate_email(&self.creator.email) {
                    self.show_banner(e, InfoSeverity::Warning, ctx);
                    return;
                }
                self.creator.show_webview = true;
                open_url(crate::steam_creator::STEAM_JOIN_URL);
                self.show_banner(
                    "Steam signup opened in your browser. Complete verification, then enter the code above.",
                    InfoSeverity::Info,
                    ctx,
                );
            }
            Msg::CreatorCheckUsername => {
                let u = self.creator.username.trim().to_string();
                self.creator.checking_avail = true;
                ctx.spawn_background(move |_| {
                    let res = block_on(check_steam_username_availability(http_client(), &u));
                    Msg::CreatorCheckDone(res)
                });
            }
            Msg::CreatorCheckDone(res) => {
                self.creator.checking_avail = false;
                self.creator.availability = Some(res);
            }
            Msg::CreatorSaveAccount => {
                let countries = [
                    "US", "TR", "DE", "GB", "FR", "RU", "PL", "UA", "BR", "CA", "CN", "JP", "KR",
                ];
                let country = countries.get(self.creator.country_idx).copied().unwrap_or("US");
                match self.vault.add_account(
                    &self.creator.username,
                    &self.creator.email,
                    &self.creator.password,
                    &self.creator.verification_code,
                    country,
                    &self.creator.notes,
                    self.creator.verified,
                ) {
                    Ok(_) => {
                        self.reload_vault();
                        self.show_banner("Account saved securely (DPAPI encrypted).", InfoSeverity::Success, ctx);
                    }
                    Err(e) => self.show_banner(e, InfoSeverity::Warning, ctx),
                }
            }
            Msg::CreatorLoadIntoLogin => {
                self.login.mode = LoginMode::Creds;
                self.login.cred_account = self.creator.username.trim().to_string();
                self.login.cred_password = self.creator.password.clone();
                self.page = Page::Login;
                self.show_banner("Credentials loaded into Login.", InfoSeverity::Info, ctx);
            }
            Msg::CreatorVaultSearch(v) => self.creator.vault_search = v,
            Msg::CreatorToggleRowReveal(id) => {
                if !self.creator.revealed_ids.remove(&id) {
                    self.creator.revealed_ids.insert(id);
                }
            }
            Msg::CreatorToggleRevealAll => {
                self.creator.reveal_all = !self.creator.reveal_all;
                if !self.creator.reveal_all {
                    self.creator.revealed_ids.clear();
                }
            }
            Msg::CreatorCopyPassword(id) => {
                if let Some(a) = self.creator.vault_accounts.iter().find(|x| x.id == id) {
                    match a.decrypt_password() {
                        Ok(pw) => self.update(Msg::CopyText(pw, "Password copied to clipboard.".to_string()), ctx),
                        Err(e) => self.show_banner(e, InfoSeverity::Error, ctx),
                    }
                }
            }
            Msg::CreatorVaultUseInLogin(id) => {
                if let Some(a) = self.creator.vault_accounts.iter().find(|x| x.id == id) {
                    let pw = a.decrypt_password().unwrap_or_default();
                    self.login.mode = LoginMode::Creds;
                    self.login.cred_account = a.username.clone();
                    self.login.cred_password = pw;
                    self.page = Page::Login;
                    self.show_banner("Vault credentials loaded into Login.", InfoSeverity::Info, ctx);
                }
            }
            Msg::CreatorRequestDelete(id) => {
                self.confirm = Some((
                    t("Dialog_DeleteCreator_Title"),
                    t("Dialog_DeleteCreator_Body"),
                    ConfirmAction::DeleteCreatorAccount(id),
                ));
            }

            // History
            Msg::HistorySearchChanged(v) => self.history_ui.search = v,
            Msg::HistoryGroupFilterChanged(i) => self.history_ui.group_filter_idx = i,
            Msg::HistoryVacFilter(i) => self.history_ui.vac_idx = i,
            Msg::HistoryChinaFilter(i) => self.history_ui.china_idx = i,
            Msg::HistoryScoreFilter(i) => self.history_ui.score_idx = i,
            Msg::HistoryMinScore(v) => self.history_ui.min_score = v,
            Msg::HistoryMaxScore(v) => self.history_ui.max_score = v,
            Msg::HistoryResetFilters => {
                self.history_ui.vac_idx = 0;
                self.history_ui.china_idx = 0;
                self.history_ui.score_idx = 0;
                self.history_ui.min_score.clear();
                self.history_ui.max_score.clear();
                self.history_ui.group_filter_idx = 0;
            }
            Msg::HistoryToggleCheck(k, checked) => {
                if checked {
                    self.history_ui.checked.insert(k);
                } else {
                    self.history_ui.checked.remove(&k);
                }
            }
            Msg::HistorySelectAllFiltered => {
                let idxs = history::filtered_indices(self);
                for i in idxs {
                    let k = get_account_key(&self.history[i]).to_lowercase();
                    self.history_ui.checked.insert(k);
                }
            }
            Msg::HistoryClearSelection => self.history_ui.checked.clear(),
            Msg::HistorySelect(k) => {
                self.history_ui.note_draft = self
                    .history
                    .iter()
                    .find(|i| get_account_key(i).eq_ignore_ascii_case(&k))
                    .and_then(|i| i.note.clone())
                    .unwrap_or_default();
                self.history_ui.selected_key = Some(k);
            }
            Msg::HistoryNoteChanged(v) => self.history_ui.note_draft = v,
            Msg::HistorySaveNote => {
                if let Some(sel) = self.history_ui.selected_key.as_deref() {
                    if let Some(item) = self.history.iter().find(|i| get_account_key(i).eq_ignore_ascii_case(sel)) {
                        let note = self.history_ui.note_draft.trim();
                        match AccountHistoryService::new().set_note(item, if note.is_empty() { None } else { Some(note) }) {
                            Ok(()) => {
                                self.reload_history();
                                self.show_banner("Note saved.", InfoSeverity::Success, ctx);
                            }
                            Err(e) => self.show_banner(e.to_string(), InfoSeverity::Error, ctx),
                        }
                    }
                }
            }
            Msg::HistoryLoadIntoLogin(k) => {
                if let Some(item) = self.history.iter().find(|i| get_account_key(i).eq_ignore_ascii_case(&k)) {
                    self.login.mode = LoginMode::Manual;
                    self.login.account_name = item.account_name.clone();
                    self.login.eya_token = item.eya_token.clone();
                    self.page = Page::Login;
                    self.show_banner(format!("Loaded '{}' into Login.", item.account_name), InfoSeverity::Info, ctx);
                }
            }
            Msg::HistoryQuickLogin(k) => {
                if let Some(item) = self.history.iter().find(|i| get_account_key(i).eq_ignore_ascii_case(&k)) {
                    let acc = item.account_name.clone();
                    let tok = item.eya_token.clone();
                    self.spawn_login(acc, tok, ctx);
                }
            }
            Msg::HistoryQuerySingle(k) => {
                if let Some(item) = self.history.iter().find(|i| get_account_key(i).eq_ignore_ascii_case(&k)) {
                    let acc = item.account_name.clone();
                    let tok = item.eya_token.clone();
                    self.busy = true;
                    self.spawn_account_query(acc, tok, ctx);
                }
            }
            Msg::HistoryQueryAll => {
                let items: Vec<(String, String)> = self
                    .history
                    .iter()
                    .map(|i| (i.account_name.clone(), i.eya_token.clone()))
                    .collect();
                self.spawn_batch_query(items, ctx);
            }
            Msg::HistoryQueryChecked => {
                let keys = self.history_ui.checked.clone();
                let items: Vec<(String, String)> = self
                    .history
                    .iter()
                    .filter(|i| keys.contains(&get_account_key(i).to_lowercase()))
                    .map(|i| (i.account_name.clone(), i.eya_token.clone()))
                    .collect();
                self.spawn_batch_query(items, ctx);
            }
            Msg::HistoryRefreshProfiles => {
                let ids: Vec<String> = self
                    .history
                    .iter()
                    .filter(|i| !i.steam_id.is_empty())
                    .map(|i| i.steam_id.clone())
                    .collect();
                self.busy = true;
                self.show_banner("Refreshing Steam profiles...", InfoSeverity::Info, ctx);
                ctx.spawn_background(move |_| {
                    match block_on(AccountHistoryService::new().refresh_profiles_async(&ids)) {
                        Ok(n) => Msg::TaskDone(format!("Refreshed {n} profile(s)."), InfoSeverity::Success, true),
                        Err(e) => Msg::TaskDone(format!("Refresh failed: {e}"), InfoSeverity::Error, false),
                    }
                });
            }
            Msg::HistoryExportChecked => {
                let keys = &self.history_ui.checked;
                let lines: Vec<String> = self
                    .history
                    .iter()
                    .filter(|i| keys.contains(&get_account_key(i).to_lowercase()))
                    .map(|i| format!("{}----{}", i.account_name, i.eya_token))
                    .collect();
                if !lines.is_empty() {
                    self.update(Msg::CopyText(lines.join("\n"), "Selected accounts copied to clipboard.".to_string()), ctx);
                }
            }
            Msg::HistoryRequestDeleteOne(k) => {
                self.confirm = Some((
                    t("Dialog_DeleteHistory_Title"),
                    t("Dialog_DeleteHistory_Body"),
                    ConfirmAction::DeleteHistoryKeys(vec![k]),
                ));
            }
            Msg::HistoryRequestDeleteChecked => {
                let keys: Vec<String> = self.history_ui.checked.iter().cloned().collect();
                self.confirm = Some((
                    t("Dialog_DeleteHistoryMany_Title"),
                    tf("Dialog_DeleteHistoryMany_Body_Format", &[keys.len().to_string()]),
                    ConfirmAction::DeleteHistoryKeys(keys),
                ));
            }
            Msg::HistoryRequestClearInvalid => {
                let items: Vec<(String, String)> = self
                    .history
                    .iter()
                    .map(|i| (get_account_key(i).to_lowercase(), i.eya_token.clone()))
                    .collect();
                self.busy = true;
                self.show_banner("Checking token validity online...", InfoSeverity::Info, ctx);
                ctx.spawn_background(move |_| {
                    let svc = SteamTokenOnlineValidationService::new();
                    let mut invalid = Vec::new();
                    for (k, tok) in items {
                        if let Ok(r) = block_on(svc.validate_async(&tok)) {
                            if !r.is_valid {
                                invalid.push(k);
                            }
                        }
                    }
                    if invalid.is_empty() {
                        return Msg::TaskDone("All checked tokens are valid.".into(), InfoSeverity::Success, false);
                    }
                    let hist = AccountHistoryService::new();
                    if let Ok(all) = hist.load() {
                        let to_del: Vec<_> = all
                            .into_iter()
                            .filter(|i| invalid.contains(&get_account_key(i).to_lowercase()))
                            .collect();
                        let _ = hist.delete_accounts(&to_del);
                    }
                    Msg::TaskDone(format!("Removed {} invalid account(s).", invalid.len()), InfoSeverity::Success, true)
                });
            }
            Msg::HistoryRequestClearAll => {
                self.confirm = Some((
                    t("Dialog_ClearHistory_Title"),
                    t("Dialog_ClearHistory_Body"),
                    ConfirmAction::ClearAllHistory,
                ));
            }
            Msg::HistoryOpenImport => {
                let text = read_from_clipboard().unwrap_or_default();
                let pairs = parse_import_text(&text);
                let mut entries = Vec::new();
                for (acc, tok) in pairs {
                    let jwt = inspect_jwt(&tok);
                    let exists = self.history.iter().any(|i| i.account_name.eq_ignore_ascii_case(&acc));
                    entries.push(AccountImportEntry {
                        account_name: acc,
                        eya_token: tok,
                        steam_id: jwt.steam_id.unwrap_or_default(),
                        token_expires_at: jwt.expires_at,
                        token_is_valid: jwt.is_valid,
                        token_status: jwt.status,
                        already_exists: exists,
                    });
                }
                self.history_ui.import_entries = entries;
                self.history_ui.show_import = true;
            }
            Msg::HistoryCloseImport => self.history_ui.show_import = false,
            Msg::HistoryConfirmImport => {
                let entries = std::mem::take(&mut self.history_ui.import_entries);
                self.history_ui.show_import = false;
                if entries.is_empty() {
                    self.show_banner("No valid entries in clipboard.", InfoSeverity::Warning, ctx);
                    return;
                }
                match AccountHistoryService::new().import_accounts(&entries) {
                    Ok((added, updated)) => {
                        self.reload_history();
                        self.show_banner(format!("Imported {added} new, updated {updated} account(s)."), InfoSeverity::Success, ctx);
                    }
                    Err(e) => self.show_banner(e.to_string(), InfoSeverity::Error, ctx),
                }
            }
            Msg::HistoryOpenWhiteImport => self.history_ui.show_white_import = true,
            Msg::HistoryCloseWhiteImport => self.history_ui.show_white_import = false,
            Msg::HistoryWhiteTextChanged(v) => self.history_ui.white_text = v,
            Msg::HistoryConfirmWhiteImport => {
                let rows = parse_white_accounts(&self.history_ui.white_text);
                self.history_ui.show_white_import = false;
                if rows.is_empty() {
                    self.show_banner("No valid user----pass rows found.", InfoSeverity::Warning, ctx);
                    return;
                }
                self.busy = true;
                self.show_banner(format!("Importing {} white account(s)...", rows.len()), InfoSeverity::Info, ctx);
                ctx.spawn_background(move |_| {
                    let auth_svc = SteamCredentialsAuthService::new();
                    let hist_svc = AccountHistoryService::new();
                    let mut ok_count = 0usize;
                    for row in rows {
                        let secret = row.shared_secret.clone();
                        let res = block_on(auth_svc.get_refresh_token_async(
                            &row.account_name,
                            &row.password,
                            move |_p| {
                                let s = secret.clone();
                                async move { generate_steam_totp(s.as_deref(), None) }
                            },
                            None,
                        ));
                        if let Ok(auth) = res {
                            let exp = inspect_jwt(&auth.refresh_token).expires_at;
                            let _ = block_on(hist_svc.save_login_async(
                                &auth.account_name,
                                &auth.steam_id,
                                &auth.refresh_token,
                                exp,
                                None,
                                None,
                                None,
                            ));
                            ok_count += 1;
                        }
                    }
                    Msg::TaskDone(format!("Imported {ok_count} white account(s)."), InfoSeverity::Success, true)
                });
            }
            Msg::HistoryOpenGroups => self.history_ui.show_groups = true,
            Msg::HistoryCloseGroups => self.history_ui.show_groups = false,
            Msg::HistoryNewGroupChanged(v) => self.history_ui.new_group_name = v,
            Msg::HistoryCreateGroup => {
                let name = self.history_ui.new_group_name.trim().to_string();
                if !name.is_empty() {
                    self.settings.groups.push(AccountGroup::new(name));
                    self.groups = self.settings.groups.clone();
                    self.save_settings();
                    self.history_ui.new_group_name.clear();
                }
            }
            Msg::HistoryRequestDeleteGroup(id) => {
                self.confirm = Some((
                    t("Dialog_DeleteGroup_Title"),
                    t("Dialog_DeleteGroup_Body"),
                    ConfirmAction::DeleteGroup(id),
                ));
            }
            Msg::HistoryGroupAssignIdxChanged(idx) => self.history_ui.group_assign_idx = idx,
            Msg::HistorySetGroup(idx, is_member) => {
                let Some(group) = self.groups.get(idx).cloned() else {
                    self.show_banner("Create a group first.", InfoSeverity::Warning, ctx);
                    return;
                };
                let checked = self.history_ui.checked.clone();
                let targets: Vec<SteamAccountHistoryItem> = self
                    .history
                    .iter()
                    .filter(|i| checked.contains(&get_account_key(i).to_lowercase()))
                    .cloned()
                    .collect();
                if targets.is_empty() {
                    self.show_banner("Select at least one account.", InfoSeverity::Warning, ctx);
                    return;
                }
                match AccountHistoryService::new().set_group_membership(&targets, &group.id, is_member) {
                    Ok(n) => {
                        self.reload_history();
                        self.show_banner(format!("Updated {} account(s) in group '{}'.", n, group.name), InfoSeverity::Success, ctx);
                    }
                    Err(e) => self.show_banner(format!("Group update failed: {e}"), InfoSeverity::Error, ctx),
                }
            }

            // Cached
            Msg::CachedSearchChanged(v) => self.cached_ui.search = v,
            Msg::CachedToggleCheck(k, c) => {
                if c {
                    self.cached_ui.checked.insert(k);
                } else {
                    self.cached_ui.checked.remove(&k);
                }
            }
            Msg::CachedClearSelection => self.cached_ui.checked.clear(),
            Msg::CachedSelect(k) => self.cached_ui.selected_key = Some(k),
            Msg::RefreshCachedProfiles => {
                self.cached_ui.refreshing = true;
                let accounts = self.cached_accounts.clone();
                ctx.spawn_background(move |_| {
                    let n = block_on(SteamLoginService::new().refresh_cached_login_profiles_async(&accounts));
                    Msg::CachedRefreshDone(Ok(n))
                });
            }
            Msg::CachedRefreshDone(res) => {
                self.cached_ui.refreshing = false;
                self.reload_cached();
                match res {
                    Ok(n) => self.show_banner(format!("Refreshed {n} cached profile(s)."), InfoSeverity::Success, ctx),
                    Err(e) => self.show_banner(e, InfoSeverity::Error, ctx),
                }
            }
            Msg::RestoreCached(k) => {
                if let Some(acct) = self.cached_accounts.iter().find(|a| a.cache_key_matches(&k)).cloned() {
                    self.busy = true;
                    self.show_banner("Restoring cached Steam login...", InfoSeverity::Info, ctx);
                    ctx.spawn_background(move |_| {
                        match SteamLoginService::new().restore_cached_login(&acct, None) {
                            Ok(_) => Msg::TaskDone("Cached login restored and Steam launched.".into(), InfoSeverity::Success, false),
                            Err(e) => Msg::TaskDone(format!("Restore failed: {e}"), InfoSeverity::Error, false),
                        }
                    });
                }
            }
            Msg::CachedRequestDeleteOne(k) => {
                self.confirm = Some((
                    t("Dialog_DeleteCached_Title"),
                    t("Dialog_DeleteCached_Body"),
                    ConfirmAction::DeleteCachedKeys(vec![k]),
                ));
            }
            Msg::RequestDeleteCheckedCached => {
                let keys: Vec<String> = self.cached_ui.checked.iter().cloned().collect();
                self.confirm = Some((
                    t("Dialog_DeleteCachedMany_Title"),
                    tf("Dialog_DeleteCachedMany_Body_Format", &[keys.len().to_string()]),
                    ConfirmAction::DeleteCachedKeys(keys),
                ));
            }
            Msg::RequestClearCached => {
                self.confirm = Some((
                    t("Dialog_ClearCached_Title"),
                    t("Dialog_ClearCached_Body"),
                    ConfirmAction::ClearAllCached,
                ));
            }

            // Loadout
            Msg::LoadoutSetTeam(ct) => {
                self.loadout_ui.current_ct = ct;
                self.loadout_ui.picked_def = None;
            }
            Msg::LoadoutPickWeapon(def) => {
                self.loadout_ui.picked_def = if self.loadout_ui.picked_def == Some(def) {
                    None
                } else {
                    Some(def)
                };
            }
            Msg::LoadoutClearPick => self.loadout_ui.picked_def = None,
            Msg::LoadoutSlotClicked(slot) => {
                let ct = self.loadout_ui.current_ct;
                if let Some(def) = self.loadout_ui.picked_def {
                    if let Some(w) = by_def(def) {
                        if w.group().slots().contains(&slot) {
                            let map = self.loadout_ui.working.slots_for_mut(ct);
                            map.retain(|_, v| *v != def);
                            map.insert(slot, def);
                            self.settings.loadout = self.loadout_ui.working.clone();
                            self.save_settings();
                            self.loadout_ui.picked_def = None;
                        }
                    }
                } else {
                    self.loadout_ui.working.slots_for_mut(ct).remove(&slot);
                    self.settings.loadout = self.loadout_ui.working.clone();
                    self.save_settings();
                }
            }
            Msg::LoadoutResetDefault => {
                self.loadout_ui.working = CsLoadoutPreset::builtin_default();
                self.loadout_ui.picked_def = None;
                self.settings.loadout = self.loadout_ui.working.clone();
                self.save_settings();
                self.show_banner("CS2 loadout reset to built-in default.", InfoSeverity::Info, ctx);
            }

            // Account Customization
            Msg::CustomizationNameChanged(v) => {
                let clipped: String = v.chars().take(64).collect();
                self.customization.persona_name = clipped.clone();
                self.settings.persona_name = Some(clipped);
                self.save_settings();
            }
            Msg::CustomizationRealNameChanged(v) => {
                let clipped: String = v.chars().take(128).collect();
                self.customization.real_name = clipped.clone();
                self.settings.profile_real_name = Some(clipped);
                self.save_settings();
            }
            Msg::CustomizationSummaryChanged(v) => {
                let clipped: String = v.chars().take(2000).collect();
                self.customization.summary = clipped.clone();
                self.settings.profile_summary = Some(clipped);
                self.save_settings();
            }
            Msg::CustomizationClearAliasChanged(v) => {
                self.customization.clear_alias = v;
                self.settings.clear_alias_history_on_personalize = v;
                self.save_settings();
            }
            Msg::CustomizationPickAvatar => {
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter(t("Personal_Avatar_FileType"), &["png", "jpg", "jpeg", "bmp", "webp"])
                    .pick_file()
                {
                    self.customization.source_path = Some(p);
                    self.customization.last_result = None;
                }
            }
            Msg::CustomizationSaveAvatar => {
                if let Some(src) = self.customization.source_path.clone() {
                    let dst = self.customization.saved_avatar_path.clone();
                    match save_avatar_512(&src, &dst) {
                        Ok(()) => {
                            self.customization.source_path = Some(dst);
                            self.customization.last_result = None;
                            self.show_banner(
                                tr("Personal_AvatarSavedToast", "Avatar saved as 512×512 JPEG."),
                                InfoSeverity::Success,
                                ctx,
                            );
                        }
                        Err(e) => {
                            self.customization.last_result = Some(Err(e.clone()));
                            self.show_banner(
                                tf("Personal_AvatarSaveFailed_Format", &[e]),
                                InfoSeverity::Error,
                                ctx,
                            );
                        }
                    }
                }
            }
            Msg::CustomizationRemoveAvatar => {
                let _ = std::fs::remove_file(&self.customization.saved_avatar_path);
                self.customization.source_path = None;
                self.customization.last_result = None;
                self.show_banner(
                    tr("Personal_AvatarRemovedToast", "Profile avatar removed from the customization preset."),
                    InfoSeverity::Info,
                    ctx,
                );
            }
            Msg::CustomizationResetFields => {
                self.customization.persona_name.clear();
                self.customization.real_name.clear();
                self.customization.summary.clear();
                self.customization.clear_alias = false;
                self.settings.persona_name = None;
                self.settings.profile_real_name = None;
                self.settings.profile_summary = None;
                self.settings.clear_alias_history_on_personalize = false;
                self.save_settings();
                self.customization.last_result = None;
                self.show_banner(
                    tr("Personal_ResetDone", "Customization fields reset."),
                    InfoSeverity::Info,
                    ctx,
                );
            }
            Msg::CustomizationPresetNameChanged(v) => {
                self.customization.preset_name = v.chars().take(48).collect();
            }
            Msg::CustomizationSavePreset => {
                let name = self.customization.preset_name.trim().to_string();
                let preset = ProfilePreset {
                    name: if name.is_empty() {
                        format!("Preset {}", self.settings.customization_presets.len() + 1)
                    } else {
                        name
                    },
                    persona_name: self.customization.persona_name.clone(),
                    real_name: self.customization.real_name.clone(),
                    summary: self.customization.summary.clone(),
                };
                if let Some(existing) = self
                    .settings
                    .customization_presets
                    .iter_mut()
                    .find(|p| p.name.eq_ignore_ascii_case(&preset.name))
                {
                    *existing = preset;
                } else {
                    self.settings.customization_presets.push(preset);
                }
                self.customization.preset_name.clear();
                self.save_settings();
                self.show_banner(
                    tr("Personal_PresetSavedToast", "Customization preset saved."),
                    InfoSeverity::Success,
                    ctx,
                );
            }
            Msg::CustomizationApplyPreset(idx) => {
                if let Some(preset) = self.settings.customization_presets.get(idx).cloned() {
                    self.customization.persona_name = preset.persona_name.clone();
                    self.customization.real_name = preset.real_name.clone();
                    self.customization.summary = preset.summary.clone();
                    self.settings.persona_name = Some(preset.persona_name);
                    self.settings.profile_real_name = Some(preset.real_name);
                    self.settings.profile_summary = Some(preset.summary);
                    self.save_settings();
                    self.customization.last_result = None;
                    self.show_banner(
                        tf("Personal_PresetLoadedToast_Format", &[preset.name]),
                        InfoSeverity::Info,
                        ctx,
                    );
                }
            }
            Msg::CustomizationDeletePreset(idx) => {
                if idx < self.settings.customization_presets.len() {
                    self.settings.customization_presets.remove(idx);
                    self.save_settings();
                }
            }

            Msg::CooldownTick => {
                self.cooldown_tick = None;
            }

            // Settings
            Msg::SetLanguageIdx(idx) => {
                let langs = available_languages();
                if let Some((code, _)) = langs.get(idx) {
                    if set_language(code) {
                        self.settings.language = Some(code.clone());
                        self.save_settings();
                    }
                }
            }
            Msg::SetThemeIdx(idx) => {
                let code = match idx {
                    1 => "Light",
                    2 => "Dark",
                    _ => "Default",
                };
                self.settings.theme = code.to_string();
                self.save_settings();
            }
            Msg::SetProxyIdx(idx) => {
                let codes = ["direct", "gh-proxy.org", "v4.gh-proxy.org", "v6.gh-proxy.org", "cdn.gh-proxy.org"];
                if let Some(&code) = codes.get(idx) {
                    self.settings.update_proxy_site = code.to_string();
                    set_proxy_site(code);
                    self.save_settings();
                }
            }
            Msg::TestProxyLatency => {
                self.settings_ui.latency_testing = true;
                let code = self.settings.update_proxy_site.clone();
                ctx.spawn_background(move |_| {
                    let svc = GitHubUpdateService::new();
                    let site = svc.resolve_site(Some(&code));
                    let res = block_on(svc.probe_latency_async(Some(&code)))
                        .map(|ms| format!("{} latency: {} ms", site.code, ms.as_millis()))
                        .map_err(|e| format!("Latency probe failed: {e}"));
                    Msg::LatencyDone(res)
                });
            }
            Msg::LatencyDone(res) => {
                self.settings_ui.latency_testing = false;
                match res {
                    Ok(m) => self.show_banner(m, InfoSeverity::Success, ctx),
                    Err(e) => self.show_banner(e, InfoSeverity::Error, ctx),
                }
            }
            Msg::PickSteamPath => {
                if SteamPathCoordinator::pick_and_persist_manually() {
                    self.settings = self.settings_service.load();
                    self.show_banner("Steam installation path updated.", InfoSeverity::Success, ctx);
                }
            }
            Msg::RefreshCs2Sources => {
                self.settings_ui.cs2_sources_loading = true;
                ctx.spawn_background(|_| {
                    let sources = match SteamPathCoordinator::resolve_paths_or_throw() {
                        Ok(paths) => Cs2CloudService::new().enumerate_sources(&paths.userdata_path),
                        Err(_) => Vec::new(),
                    };
                    Msg::Cs2SourcesDone(sources)
                });
            }
            Msg::Cs2SourcesDone(sources) => {
                self.settings_ui.cs2_sources_loading = false;
                self.settings_ui.cs2_sources = sources;
            }
            Msg::Cs2SearchChanged(v) => self.settings_ui.cs2_search = v,
            Msg::SetCs2SyncEnabled(v) => {
                self.settings.cs2_sync_on_login = v;
                self.save_settings();
            }
            Msg::SetCs2Source(id) => {
                self.settings.cs2_sync_source_steam_id = Some(id);
                self.settings.cs2_sync_on_login = true;
                self.save_settings();
            }
            Msg::PushCs2Now => {
                let Some(src) = self.settings.cs2_sync_source_steam_id.clone() else { return; };
                self.settings_ui.cs2_pushing = true;
                ctx.spawn_background(move |_| match SteamPathCoordinator::resolve_paths_or_throw() {
                    Ok(paths) => {
                        let r = Cs2CloudService::new().push_source_now(&paths.userdata_path, Some(&src));
                        let sev = if r.ok { InfoSeverity::Success } else { InfoSeverity::Error };
                        Msg::TaskDone(crate::cs2_cloud::describe_result(&r), sev, false)
                    }
                    Err(e) => Msg::TaskDone(e, InfoSeverity::Error, false),
                });
            }

            // Update
            // DLL Injection
            Msg::InjectRefreshProcesses => {
                if self.injection.loading {
                    return;
                }
                self.injection.loading = true;
                ctx.spawn_background(|_| Msg::InjectProcessesLoaded(list_processes()));
            }
            Msg::InjectProcessesLoaded(res) => {
                self.injection.loading = false;
                match res {
                    Ok(mut processes) => {
                        processes.retain(|p| crate::injector::is_cs2_process_name(&p.name));
                        processes.sort_by_key(|a| a.pid);
                        if let Some(pid) = self.injection.selected_pid {
                            if !processes.iter().any(|p| p.pid == pid) {
                                self.injection.selected_pid = None;
                            }
                        }
                        if self.injection.selected_pid.is_none() {
                            self.injection.selected_pid = processes.first().map(|p| p.pid);
                        }
                        self.injection.processes = processes;
                    }
                    Err(e) => self.injection.last_result = Some(Err(e)),
                }
            }
            Msg::InjectSelectProcess(pid) => {
                if self.injection.processes.iter().any(|p| p.pid == pid) {
                    self.injection.selected_pid = Some(pid);
                    self.injection.last_result = None;
                }
            }
            Msg::InjectPickDll => {
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter("DLL", &["dll"])
                    .pick_file()
                {
                    match inspect_dll(&p) {
                        Ok(info) => {
                            self.injection.dll_path = Some(info.path);
                            self.injection.dll_arch = Some(info.machine_name);
                            self.injection.dll_import_count = info.imports.len();
                            self.injection.last_result = None;
                        }
                        Err(e) => self.injection.last_result = Some(Err(e)),
                    }
                }
            }
            Msg::InjectClearDll => {
                self.injection.dll_path = None;
                self.injection.dll_arch = None;
                self.injection.dll_import_count = 0;
                self.injection.last_result = None;
            }
            Msg::InjectMethodChanged(idx) => {
                self.injection.method_idx = idx;
            }
            Msg::InjectRun => {
                let Some(pid) = self.injection.selected_pid else { return; };
                let Some(dll) = self.injection.dll_path.clone() else { return; };
                if self.injection.injecting {
                    return;
                }
                let Some(target_process) = self
                    .injection
                    .processes
                    .iter()
                    .find(|p| p.pid == pid && crate::injector::is_cs2_process_name(&p.name))
                else {
                    self.injection.last_result = Some(Err(
                        "Select a running Counter-Strike 2 (cs2.exe) process, then try again."
                            .to_string(),
                    ));
                    return;
                };
                let target = format!("{} (PID {})", target_process.name, pid);
                let method_idx = self.injection.method_idx;
                self.injection.injecting = true;
                self.injection.last_result = None;
                ctx.spawn_background(move |_| {
                    let res = match if method_idx == 1 {
                        manual_map_dll(pid, &dll)
                    } else {
                        inject_dll(pid, &dll)
                    } {
                        Ok(report) => {
                            let name = report
                                .dll
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_else(|| report.dll.display().to_string());
                            let mut text = format!(
                                "Injected '{name}' into {target} (module base 0x{:X}).",
                                report.module_base
                            );
                            for warning in &report.warnings {
                                text.push_str("\n• ");
                                text.push_str(warning);
                            }
                            Ok(text)
                        }
                        Err(e) => Err(e),
                    };
                    Msg::InjectDone(res)
                });
            }
            Msg::InjectDone(res) => {
                self.injection.injecting = false;
                self.injection.last_result = Some(res);
            }

            Msg::CheckUpdate => {
                self.update.checking = true;
                self.update.error = None;
                ctx.spawn_background(|_| {
                    let res = block_on(GitHubUpdateService::new().check_latest_async()).map_err(|e| e.to_string());
                    Msg::UpdateCheckDone(res)
                });
            }
            Msg::UpdateCheckDone(res) => {
                self.update.checking = false;
                self.update.checked_at = Some(Local::now());
                match res {
                    Ok(info) => {
                        self.update.error = None;
                        self.update.latest = Some(info);
                    }
                    Err(e) => self.update.error = Some(e),
                }
            }
            Msg::RequestDownloadUpdate => {
                let ready = self.update.latest.as_ref().is_some_and(|i| i.is_update_available && i.artifact_url.is_some());
                if ready {
                    if let Some(info) = &self.update.latest {
                        self.confirm = Some((
                            t("Updates_ConfirmTitle"),
                            tf("Updates_ConfirmBody_Format", std::slice::from_ref(&info.latest_version)),
                            ConfirmAction::DownloadUpdate,
                        ));
                    }
                } else if !self.update.checking && !self.update.downloading {
                    self.update.checking = true;
                    self.update.error = None;
                    ctx.spawn_background(|_| {
                        let res = block_on(GitHubUpdateService::new().check_latest_async()).map_err(|e| e.to_string());
                        Msg::UpdateCheckDone(res)
                    });
                }
            }
            Msg::CancelUpdateDownload => {
                if let Some(flag) = &self.update.cancel_flag {
                    flag.store(true, Ordering::SeqCst);
                }
                self.update.downloading = false;
            }
            Msg::UpdateDownloadDone(res) => {
                self.update.downloading = false;
                self.update.cancel_flag = None;
                match res {
                    Ok(path) => {
                        let _ = UpdateInstallerService::new().launch_installer(&path);
                        self.show_banner("Update installer launched.", InfoSeverity::Success, ctx);
                    }
                    Err(e) => self.show_banner(format!("Update failed: {e}"), InfoSeverity::Error, ctx),
                }
            }
            Msg::StartupUpdateCheckDone(res) => {
                // A failed startup check (offline, missing release) is not a user-facing error.
                self.update.checking = false;
                self.update.checked_at = Some(Local::now());
                if let Ok(info) = res {
                    self.update.error = None;
                    self.update.latest = Some(info);
                }
            }

            // Demo Viewer
            Msg::DemoPickFile => {
                if self.demo.loading {
                    return;
                }
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("CS2 Demo", &["dem"])
                    .pick_file()
                {
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "demo.dem".into());
                    self.demo_begin_loading(name, Some(path.clone()));
                    let progress = self.demo.progress.clone();
                    ctx.spawn_background(move |_| {
                        let res = demo::parse_demo_file(&path, &progress);
                        Msg::DemoLoadDone(res)
                    });
                    self.demo.loading_timer = Some(ctx.set_timeout(Duration::from_millis(120), Msg::DemoLoadingTick));
                }
            }
            Msg::DemoLoadDone(res) => {
                self.demo.loading = false;
                match res {
                    Ok(replay) => {
                        let name = self.demo.file_name.clone();
                        self.demo.load_replay(replay, name);
                    }
                    Err(e) => self.demo.fail(e),
                }
            }
            Msg::DemoLoadingTick => {
                self.demo.loading_timer = None;
                if self.demo.is_loading() {
                    self.demo.loading_timer = Some(ctx.set_timeout(Duration::from_millis(120), Msg::DemoLoadingTick));
                }
            }
            Msg::DemoTogglePlay => {
                if self.demo.mode != demo::DemoMode::Replay || self.demo.replay.is_none() {
                    return;
                }
                if self.demo.playing {
                    self.demo.playing = false;
                    self.demo.tick_timer = None;
                } else {
                    if let Some(round) = self.demo.current_round() {
                        let (t_min, t_max) = demo::round_t_range(round);
                        if self.demo.t >= t_max - 0.02 {
                            self.demo.t = t_min;
                        }
                    }
                    self.demo.playing = true;
                    self.demo.tick_timer = Some(ctx.set_timeout(Duration::from_millis(50), Msg::DemoTick));
                }
            }
            Msg::DemoTick => {
                self.demo.tick_timer = None;
                if !self.demo.playing {
                    return;
                }
                if demo::tick(self) {
                    self.demo.tick_timer = Some(ctx.set_timeout(Duration::from_millis(50), Msg::DemoTick));
                } else {
                    self.demo.tick_timer = None;
                }
            }
            Msg::DemoSeek(t) => {
                if let Some(round) = self.demo.current_round() {
                    let (t_min, t_max) = demo::round_t_range(round);
                    self.demo.t = t.clamp(t_min, t_max);
                }
            }
            Msg::DemoStepBack => {
                if let Some(round) = self.demo.current_round() {
                    let (t_min, _) = demo::round_t_range(round);
                    self.demo.t = (self.demo.t - 5.0).max(t_min);
                }
            }
            Msg::DemoStepForward => {
                if let Some(round) = self.demo.current_round() {
                    let (_, t_max) = demo::round_t_range(round);
                    self.demo.t = (self.demo.t + 5.0).min(t_max);
                }
            }
            Msg::DemoPrevRound => {
                if self.demo.round_idx > 0 {
                    self.demo.round_idx -= 1;
                    self.demo.playing = false;
                    self.demo.tick_timer = None;
                    if let Some(round) = self.demo.current_round() {
                        self.demo.t = demo::round_t_range(round).0;
                    }
                }
            }
            Msg::DemoNextRound => {
                let len = self.demo.replay.as_ref().map(|r| r.rounds.len()).unwrap_or(0);
                if self.demo.round_idx + 1 < len {
                    self.demo.round_idx += 1;
                    self.demo.playing = false;
                    self.demo.tick_timer = None;
                    if let Some(round) = self.demo.current_round() {
                        self.demo.t = demo::round_t_range(round).0;
                    }
                }
            }
            Msg::DemoRestartRound => {
                self.demo.playing = false;
                self.demo.tick_timer = None;
                if let Some(round) = self.demo.current_round() {
                    self.demo.t = demo::round_t_range(round).0;
                }
            }
            Msg::DemoCycleSpeed => {
                self.demo.speed = match self.demo.speed {
                    s if s < 1.5 => 2.0,
                    s if s < 3.0 => 4.0,
                    s if s < 6.0 => 8.0,
                    _ => 1.0,
                };
            }
            Msg::DemoSetMode(mode) => {
                self.demo.mode = mode;
                if mode != demo::DemoMode::Replay {
                    self.demo.playing = false;
                    self.demo.tick_timer = None;
                }
                if mode == demo::DemoMode::Heatmap {
                    demo::refresh_heat(self);
                }
            }
            Msg::DemoSetHeatKind(kind) => {
                self.demo.heat_kind = kind.min(2);
                demo::refresh_heat(self);
            }
            Msg::DemoSetSideFilter(side) => {
                self.demo.side_filter = side.min(2);
                demo::refresh_heat(self);
            }
            Msg::DemoSetGrenadeKind(kind) => {
                self.demo.grenade_kind = kind.min(4);
            }

        }
        self.ensure_cooldown_tick(ctx);
    }

    fn view(&self, _input: &(), ctx: &mut ViewContext<Self>) -> View {
        let title_bar = TitleBar::new()
            .title("Calovo CS Tools")
            .icon(Icon::image_data(EncodedImage::from_static(include_bytes!(
                "../../assets/Logo.png"
            ))))
            .is_back_button_visible(false);

        let nav_items = (
            NavigationViewItem::new()
                .tag(Page::Login.tag())
                .content(t("Nav_Login"))
                .icon(Icon::font("\u{E77B}"))
                .is_selected(self.page == Page::Login),
            NavigationViewItem::new()
                .tag(Page::Creator.tag())
                .content(t("Nav_AccountCreator"))
                .icon(Icon::font("\u{E8FA}"))
                .is_selected(self.page == Page::Creator),
            NavigationViewItem::new()
                .tag(Page::History.tag())
                .content(t("Nav_History"))
                .icon(Icon::font("\u{E81C}"))
                .is_selected(self.page == Page::History),
            NavigationViewItem::new()
                .tag(Page::CachedAccounts.tag())
                .content(t("Nav_CachedAccounts"))
                .icon(Icon::font("\u{E8C7}"))
                .is_selected(self.page == Page::CachedAccounts),
            NavigationViewItem::new()
                .tag(Page::Loadout.tag())
                .content(t("Nav_Loadout"))
                .icon(Icon::font("\u{E7FC}"))
                .is_selected(self.page == Page::Loadout),
            NavigationViewItem::new()
                .tag(Page::DemoViewer.tag())
                .content(tr("Nav_DemoViewer", "Demo Viewer"))
                .icon(Icon::font("\u{E714}"))
                .is_selected(self.page == Page::DemoViewer),
            NavigationViewItem::new()
                .tag(Page::AccountCustomization.tag())
                .content(tr("Nav_AccountCustomization", &t("Nav_Personalization")))
                .icon(Icon::font("\u{E790}"))
                .is_selected(self.page == Page::AccountCustomization),
            NavigationViewItem::new()
                .tag(Page::Injection.tag())
                .content(tr("Nav_Injection", "Injection"))
                .icon(Icon::font("\u{E8E5}"))
                .is_selected(self.page == Page::Injection),
        );

        let update_badge = self.update.latest.as_ref().is_some_and(|i| i.is_update_available);
        let footer_items = (
            NavigationViewItem::new()
                .tag(Page::Settings.tag())
                .content(t("Nav_Settings"))
                .icon(Icon::font("\u{E713}"))
                .is_selected(self.page == Page::Settings),
            NavigationViewItem::new()
                .tag(Page::Updates.tag())
                .content(if update_badge {
                    format!("{} •", t("Nav_Updates"))
                } else {
                    t("Nav_Updates")
                })
                .icon(Icon::font("\u{E896}"))
                .is_selected(self.page == Page::Updates),
            NavigationViewItem::new()
                .tag(Page::About.tag())
                .content(t("Nav_About"))
                .icon(Icon::font("\u{E946}"))
                .is_selected(self.page == Page::About),
        );

        let page_body: View = match self.page {
            Page::Login => login::view(self, ctx),
            Page::Creator => creator::view(self, ctx),
            Page::History => history::view(self, ctx),
            Page::CachedAccounts => cached::view(self, ctx),
            Page::Loadout => loadout::view(self, ctx),
            Page::DemoViewer => demo::view(self, ctx),
            Page::AccountCustomization => personalization::view(self, ctx),
            Page::Injection => injection::view(self, ctx),
            Page::Settings => settings::view(self, ctx),
            Page::Updates => updates::view(self, ctx),
            Page::About => about::view(self, ctx),
        };

        let banner_view: View = if let Some(b) = &self.banner {
            Border::new()
                .padding(Thickness::new(28.0, 12.0, 28.0, 0.0))
                .content(
                    InfoBar::new()
                        .severity(to_infobar_severity(b.severity))
                        .is_open(true)
                        .is_closable(true)
                        .on_closed(ctx.message(Msg::DismissBanner))
                        .message(&b.text),
                )
                .into()
        } else {
            Border::new().height(0.0).into()
        };

        let busy_bar: View = if self.busy {
            Border::new()
                .padding(Thickness::new(28.0, 8.0, 28.0, 0.0))
                .content(ProgressBar::new().is_indeterminate(true))
                .into()
        } else {
            Border::new().height(0.0).into()
        };

        let content_area = Grid::new()
            .rows([GridLength::Auto, GridLength::Auto, GridLength::STAR])
            .children((
                Border::new().grid_row(0).content(banner_view),
                Border::new().grid_row(1).content(busy_bar),
                ScrollViewer::new()
                    .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
                    .horizontal_scroll_bar_visibility(ScrollBarVisibility::Disabled)
                    .grid_row(2)
                    .content(
                        Border::new()
                            .opacity_transition(PAGE_FADE)
                            .content(page_body),
                    ),
            ));

        let nav = NavigationView::new()
            .pane_display_mode(NavigationViewPaneDisplayMode::Left)
            .open_pane_length(228.0)
            .is_back_button_visible(NavigationViewBackButtonVisible::Collapsed)
            .is_settings_visible(false)
            .menu_items(nav_items)
            .footer_menu_items(footer_items)
            .on_selected_tag_changed(ctx.callback(|tag: Option<Rc<str>>| {
                Msg::Navigate(Page::from_tag(tag.as_deref().unwrap_or("")))
            }))
            .content(content_area);

        let mut root: View = Grid::new()
            .rows([GridLength::Auto, GridLength::STAR])
            .children((title_bar.grid_row(0), nav.grid_row(1)))
            .into();
        if let Some(dialog) = build_dialogs(self, ctx) {
            root = root.content_dialog(dialog);
        }

        ctx.window_title("Calovo CS Tools");
        ctx.window_visuals(
            WindowVisuals::new()
                .backdrop(SystemBackdrop::Mica)
                .icon(self.icon_path.as_str())
                .theme(self.current_theme())
                .client_size(1320.0, 860.0)
                .constraints(WindowConstraints {
                    min_width: Some(1024.0),
                    min_height: Some(680.0),
                    max_width: None,
                    max_height: None,
                }),
        );
        root
    }
}

impl CalovoWinUi {
    fn spawn_login(&mut self, account: String, token: String, ctx: &ComponentContext<Self>) {
        self.busy = true;
        self.show_banner(format!("Signing in as '{account}'..."), InfoSeverity::Info, ctx);
        ctx.spawn_background(move |_| {
            match SteamLoginService::new().login(&account, &token, None) {
                Ok(res) => {
                    let _ = block_on(AccountHistoryService::new().save_login_async(
                        &res.account_name,
                        &res.steam_id,
                        &token,
                        Some(res.expires_at),
                        None,
                        None,
                        None,
                    ));
                    Msg::TaskDone(format!("Logged in as '{}' and launched Steam.", res.account_name), InfoSeverity::Success, true)
                }
                Err(e) => Msg::TaskDone(format!("Login failed: {e}"), InfoSeverity::Error, false),
            }
        });
    }

    fn spawn_account_query(&self, account: String, token: String, ctx: &ComponentContext<Self>) {
        ctx.spawn_background(move |_| {
            let jwt = inspect_jwt(&token);
            let Some(steam_id) = jwt.steam_id.clone() else {
                return Msg::QueryDone(Err("Token is missing a valid SteamID64.".into()));
            };
            let online = block_on(SteamTokenOnlineValidationService::new().validate_async(&token))
                .unwrap_or_default();
            match block_on(CsPremierScoreService::new().query(&token, &steam_id)) {
                Ok(score) => {
                    let _ = AccountHistoryService::new().save_cs_account_status(
                        &account,
                        &steam_id,
                        &token,
                        jwt.expires_at,
                        &score,
                        &online,
                        None,
                        None,
                        None,
                    );
                    Msg::QueryDone(Ok(format!("Updated CS2 status for '{account}'.")))
                }
                Err(e) => Msg::QueryDone(Err(format!("Query failed: {e}"))),
            }
        });
    }

    fn spawn_batch_query(&mut self, items: Vec<(String, String)>, ctx: &ComponentContext<Self>) {
        if items.is_empty() {
            return;
        }
        self.busy = true;
        self.show_banner(format!("Querying {} account(s)...", items.len()), InfoSeverity::Info, ctx);
        ctx.spawn_background(move |_| {
            let score_svc = CsPremierScoreService::new();
            let val_svc = SteamTokenOnlineValidationService::new();
            let hist_svc = AccountHistoryService::new();
            let mut ok = 0usize;
            for (acc, tok) in items {
                let jwt = inspect_jwt(&tok);
                let Some(sid) = jwt.steam_id.clone() else { continue; };
                let online = block_on(val_svc.validate_async(&tok)).unwrap_or_default();
                if let Ok(score) = block_on(score_svc.query(&tok, &sid)) {
                    let _ = hist_svc.save_cs_account_status(&acc, &sid, &tok, jwt.expires_at, &score, &online, None, None, None);
                    ok += 1;
                }
            }
            Msg::TaskDone(format!("Queried {ok} account(s)."), InfoSeverity::Success, true)
        });
    }

    fn execute_confirm(&mut self, action: ConfirmAction, ctx: &ComponentContext<Self>) {
        match action {
            ConfirmAction::DeleteCreatorAccount(id) => {
                let _ = self.vault.delete(&id);
                self.creator.revealed_ids.remove(&id);
                self.reload_vault();
                self.show_banner("Account removed from encrypted vault.", InfoSeverity::Info, ctx);
            }
            ConfirmAction::DeleteHistoryKeys(keys) => {
                let lower: HashSet<String> = keys.into_iter().map(|k| k.to_lowercase()).collect();
                let to_del: Vec<_> = self
                    .history
                    .iter()
                    .filter(|i| lower.contains(&get_account_key(i).to_lowercase()))
                    .cloned()
                    .collect();
                let _ = AccountHistoryService::new().delete_accounts(&to_del);
                self.history_ui.checked.clear();
                self.reload_history();
                self.show_banner(format!("Deleted {} account(s).", to_del.len()), InfoSeverity::Info, ctx);
            }
            ConfirmAction::ClearAllHistory => {
                let _ = AccountHistoryService::new().clear_all();
                self.history_ui.checked.clear();
                self.history_ui.selected_key = None;
                self.reload_history();
                self.show_banner("History cleared.", InfoSeverity::Info, ctx);
            }
            ConfirmAction::DeleteCachedKeys(keys) => {
                let to_del: Vec<_> = self
                    .cached_accounts
                    .iter()
                    .filter(|a| keys.iter().any(|k| a.cache_key_matches(k)))
                    .cloned()
                    .collect();
                SteamLoginService::new().delete_cached_login_accounts(&to_del);
                self.cached_ui.checked.clear();
                self.reload_cached();
                self.show_banner("Cached account(s) removed.", InfoSeverity::Info, ctx);
            }
            ConfirmAction::ClearAllCached => {
                SteamLoginService::new().clear_cached_login_accounts();
                self.cached_ui.checked.clear();
                self.cached_ui.selected_key = None;
                self.reload_cached();
                self.show_banner("Cached accounts cleared.", InfoSeverity::Info, ctx);
            }
            ConfirmAction::DeleteGroup(id) => {
                self.settings.groups.retain(|g| g.id != id);
                let _ = AccountHistoryService::new().remove_group_from_all_accounts(&id);
                self.groups = self.settings.groups.clone();
                self.save_settings();
                self.reload_history();
                self.show_banner("Group deleted.", InfoSeverity::Info, ctx);
            }
            ConfirmAction::DownloadUpdate => {
                if let Some(info) = self.update.latest.clone() {
                    let cancel = Arc::new(AtomicBool::new(false));
                    self.update.downloading = true;
                    self.update.cancel_flag = Some(cancel);
                    ctx.spawn_background(move |_| {
                        let res = block_on(UpdateInstallerService::new().download_installer_async(&info, None, None))
                            .map(PathBuf::from)
                            .map_err(|e| e.to_string());
                        Msg::UpdateDownloadDone(res)
                    });
                }
            }
        }
    }
}

fn build_dialogs(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> Option<ContentDialog> {
    if let Some((title, body, _)) = &app.confirm {
        return Some(
            ContentDialog::new()
                .is_open(true)
                .title(title)
                .content(TextBlock::new().text(body).text_wrapping(TextWrapping::Wrap))
                .primary_button_text(if matches!(app.confirm.as_ref().map(|c| &c.2), Some(ConfirmAction::DownloadUpdate)) {
                    t("Updates_ConfirmPrimary")
                } else {
                    t("Dialog_Confirm")
                })
                .close_button_text(t("Common_Cancel"))
                .on_closed(ctx.callback(|r: ContentDialogResult| {
                    if r == ContentDialogResult::Primary { Msg::ConfirmAccept } else { Msg::ConfirmCancel }
                })),
        );
    }

    if let Some(g) = &app.guard {
        return Some(
            ContentDialog::new()
                .is_open(true)
                .title(&g.title)
                .content(
                    StackPanel::new().spacing(10.0).children((
                        TextBlock::new().text(&g.message).text_wrapping(TextWrapping::Wrap),
                        TextBox::new()
                            .placeholder_text(t("Shell_GuardPlaceholder"))
                            .text(&g.code)
                            .on_text_changed(ctx.callback(|v: Rc<str>| Msg::GuardCodeChanged(v.to_string()))),
                    )),
                )
                .primary_button_text(t("Common_Submit"))
                .close_button_text(t("Common_Cancel"))
                .on_closed(ctx.callback(|r: ContentDialogResult| {
                    if r == ContentDialogResult::Primary { Msg::GuardSubmit } else { Msg::GuardCancel }
                })),
        );
    }

    if app.history_ui.show_import {
        let mut rows: Vec<View> = Vec::new();
        for e in app.history_ui.import_entries.iter().take(20) {
            rows.push(
                caption(&format!(
                    "{}  •  {}  •  {}",
                    e.account_name,
                    if e.token_is_valid { t("History_Import_Valid") } else { t("History_Import_Invalid") },
                    if e.already_exists { t("History_Import_Exists") } else { t("History_Import_New") }
                ))
                .into(),
            );
        }
        return Some(
            ContentDialog::new()
                .is_open(true)
                .title(tf("History_Import_Title_Format", &[app.history_ui.import_entries.len().to_string()]))
                .content(
                    ScrollViewer::new()
                        .max_height(280.0)
                        .content(StackPanel::new().spacing(4.0).children(if rows.is_empty() {
                            vec![View::from(caption(&t("History_Import_Empty")))]
                        } else {
                            rows
                        })),
                )
                .primary_button_text(t("History_Button_Import"))
                .close_button_text(t("Common_Cancel"))
                .on_closed(ctx.callback(|r: ContentDialogResult| {
                    if r == ContentDialogResult::Primary { Msg::HistoryConfirmImport } else { Msg::HistoryCloseImport }
                })),
        );
    }

    if app.history_ui.show_white_import {
        return Some(
            ContentDialog::new()
                .is_open(true)
                .title(t("History_WhiteImport_Title"))
                .content(
                    StackPanel::new().spacing(8.0).children((
                        caption(&t("History_WhiteImport_Hint")),
                        TextBox::new()
                            .placeholder_text(t("History_WhiteImport_Placeholder"))
                            .text(&app.history_ui.white_text)
                            .accepts_return(true)
                            .text_wrapping(TextWrapping::Wrap)
                            .min_height(140.0)
                            .on_text_changed(ctx.callback(|v: Rc<str>| Msg::HistoryWhiteTextChanged(v.to_string()))),
                    )),
                )
                .primary_button_text(t("History_Button_Import"))
                .close_button_text(t("Common_Cancel"))
                .on_closed(ctx.callback(|r: ContentDialogResult| {
                    if r == ContentDialogResult::Primary { Msg::HistoryConfirmWhiteImport } else { Msg::HistoryCloseWhiteImport }
                })),
        );
    }

    if app.history_ui.show_groups {
        let mut items: Vec<View> = Vec::new();
        for g in &app.groups {
            let gid = g.id.clone();
            items.push(
                Grid::new()
                    .columns([GridLength::STAR, GridLength::Auto])
                    .children((
                        TextBlock::new()
                            .text(&g.name)
                            .vertical_alignment(VerticalAlignment::Center)
                            .grid_column(0),
                        Button::new()
                            .on_click(ctx.message(Msg::HistoryRequestDeleteGroup(gid)))
                            .content(FontIcon::new().glyph("\u{E74D}").font_size(13.0).foreground(ACCENT_DANGER))
                            .grid_column(1),
                    ))
                    .into(),
            );
        }
        return Some(
            ContentDialog::new()
                .is_open(true)
                .title(t("History_Groups_Title"))
                .content(
                    StackPanel::new().spacing(10.0).children((
                        Grid::new()
                            .columns([GridLength::STAR, GridLength::Auto])
                            .column_spacing(8.0)
                            .children((
                                TextBox::new()
                                    .placeholder_text(t("History_Groups_NewPlaceholder"))
                                    .text(&app.history_ui.new_group_name)
                                    .on_text_changed(ctx.callback(|v: Rc<str>| Msg::HistoryNewGroupChanged(v.to_string())))
                                    .grid_column(0),
                                Button::new()
                                    .style(ButtonStyle::Accent)
                                    .on_click(ctx.message(Msg::HistoryCreateGroup))
                                    .content(t("History_Groups_Add"))
                                    .grid_column(1),
                            )),
                        StackPanel::new().spacing(6.0).children(items),
                    )),
                )
                .close_button_text(t("Common_Close"))
                .on_closed(ctx.callback(|_: ContentDialogResult| Msg::HistoryCloseGroups)),
        );
    }

    None
}

/// Center-crops an image to a square, resizes it to 512x512 and writes it as a
/// JPEG atomically (temp file + rename) to `dst`.
fn save_avatar_512(src: &std::path::Path, dst: &std::path::Path) -> Result<(), String> {
    let img = image::open(src).map_err(|e| format!("Could not open image: {e}"))?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err("Image has no pixels.".to_string());
    }
    let side = w.min(h);
    let cropped = img.crop_imm((w - side) / 2, (h - side) / 2, side, side);
    let resized = cropped.resize_exact(512, 512, image::imageops::FilterType::Lanczos3);
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Could not create avatar folder: {e}"))?;
    }
    let tmp = dst.with_extension("jpg.tmp");
    let write_result = (|| -> Result<(), String> {
        let mut out = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        resized
            .to_rgb8()
            .write_to(&mut out, image::ImageFormat::Jpeg)
            .map_err(|e| e.to_string())?;
        out.sync_all().map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = write_result {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("Could not write avatar: {e}"));
    }
    if std::fs::rename(&tmp, dst).is_err() {
        let _ = std::fs::remove_file(dst);
        if let Err(e) = std::fs::rename(&tmp, dst) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("Could not replace avatar: {e}"));
        }
    }
    Ok(())
}

/// Launches the native WinUI 3 application.
pub fn run() -> Result<(), String> {
    App::run_component::<CalovoWinUi>(()).map_err(|e| e.to_string())
}
