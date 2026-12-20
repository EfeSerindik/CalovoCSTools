//! DLL Injection page: select a running Counter-Strike 2 (`cs2.exe`) process
//! and a validated `.dll` file, then inject it with LoadLibraryExW (the DLL's
//! own directory first on the dependency path).
//!
//! Injection is restricted exclusively to `cs2.exe` and uses only the standard
//! LoadLibraryExW remote-thread stub. Calovo does not bypass Trusted Mode, VAC
//! or any anti-cheat protection.

use crate::i18n::tf;
use crate::winui::style::*;
use crate::winui::{CalovoWinUi, Msg};
use windows_reactor::*;

/// Counter-Strike 2 emblem extracted from the official CS2 mark, in two
/// monochrome variants so it stays legible on light and dark Fluent surfaces.
const CS2_LOGO_LIGHT_SVG: &[u8] = include_bytes!("../../assets/cs2_logo.svg");
const CS2_LOGO_DARK_SVG: &[u8] = include_bytes!("../../assets/cs2_logo_dark.svg");

/// Resolves whether the interface is effectively dark, following the Theme
/// setting and, for "Default", the Windows apps theme.
fn is_dark_theme(app: &CalovoWinUi) -> bool {
    match app.settings.theme.as_str() {
        "Dark" => true,
        "Light" => false,
        _ => system_prefers_dark(),
    }
}

#[cfg(windows)]
fn system_prefers_dark() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize")
        .and_then(|key| key.get_value::<u32, _>("AppsUseLightTheme"))
        .map(|light| light == 0)
        .unwrap_or(false)
}

#[cfg(not(windows))]
fn system_prefers_dark() -> bool {
    false
}

/// Empty state shown when no Counter-Strike 2 process is running: the CS2 logo
/// (monochrome, matching the active Light/Dark surface) sits above the
/// localized status message.
fn cs2_not_running_state(dark_theme: bool, title: &str, subtitle: &str) -> View {
    let logo = if dark_theme {
        CS2_LOGO_DARK_SVG
    } else {
        CS2_LOGO_LIGHT_SVG
    };
    Border::new()
        .padding(Thickness::uniform(28.0))
        .horizontal_alignment(HorizontalAlignment::Center)
        .content(
            StackPanel::new()
                .spacing(10.0)
                .horizontal_alignment(HorizontalAlignment::Center)
                .children((
                    Image::new()
                        .source_svg(EncodedImage::from_static(logo))
                        .width(232.0)
                        .height(101.0)
                        .stretch(Stretch::Uniform)
                        .horizontal_alignment(HorizontalAlignment::Center),
                    TextBlock::new()
                        .text(title)
                        .font_size(16.0)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .horizontal_alignment(HorizontalAlignment::Center),
                    TextBlock::new()
                        .text(subtitle)
                        .font_size(12.5)
                        .opacity(0.68)
                        .text_alignment(TextAlignment::Center)
                        .text_wrapping(TextWrapping::Wrap)
                        .max_width(420.0)
                        .horizontal_alignment(HorizontalAlignment::Center),
                )),
        )
        .into()
}

pub fn view(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let header = page_header(
        &tr("Inject_Title", "DLL Injection"),
        &tr(
            "Inject_Subtitle",
            "Load a validated .dll into Counter-Strike 2 (cs2.exe) with LoadLibraryW from a remote thread. PE architecture/import checks run before anything is injected.",
        ),
        Some(
            Button::new()
                .on_click(ctx.message(Msg::InjectRefreshProcesses))
                .is_enabled(!app.injection.loading)
                .content(icon_button("\u{E72C}", &tr("Inject_Refresh", "Refresh Processes")))
                .into(),
        ),
    );

    page_container((
        header,
        build_process_card(app, ctx),
        build_dll_card(app, ctx),
        build_action_card(app, ctx),
    ))
}

fn build_process_card(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> Border {
    let st = &app.injection;

    let loading_view: View = if st.loading {
        ProgressRing::new()
            .is_active(true)
            .width(16.0)
            .height(16.0)
            .into()
    } else {
        Border::new().width(0.0).height(0.0).into()
    };

    let top = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .vertical_alignment(VerticalAlignment::Center)
        .children((
            section_title(&tr("Inject_Step_Target", "1. Target process")),
            loading_view,
        ));

    let list_view: View = if st.processes.is_empty() {
        if st.loading {
            empty_state(
                "\u{E7B8}",
                &tr("Inject_Loading_Title", "Looking for Counter-Strike 2..."),
                &tr(
                    "Inject_Loading_Body",
                    "Scanning running processes for cs2.exe.",
                ),
            )
        } else {
            cs2_not_running_state(
                is_dark_theme(app),
                &tr("Inject_NoProcesses_Title", "CS2 is not running"),
                &tr(
                    "Inject_NoProcesses_Body",
                    "Start Counter-Strike 2, then click Refresh Processes. Calovo only targets cs2.exe.",
                ),
            )
        }
    } else {
        let mut rows: Vec<View> = Vec::with_capacity(st.processes.len());
        for p in &st.processes {
            let selected = st.selected_pid == Some(p.pid);
            let pid = p.pid;
            let badge_view: View = if selected {
                badge(&tr("Inject_Selected", "Selected"), ACCENT_SUCCESS).into()
            } else {
                badge("CS2", ACCENT_WARNING).into()
            };
            let inner = Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .column_spacing(10.0)
                .children((
                    StackPanel::new().spacing(2.0).grid_column(0).children((
                        Button::new()
                            .style(ButtonStyle::TextLink)
                            .padding(Thickness::uniform(0.0))
                            .on_click(ctx.message(Msg::InjectSelectProcess(pid)))
                            .content(
                                TextBlock::new()
                                    .text(&p.name)
                                    .font_size(13.5)
                                    .font_weight(FontWeight::SEMI_BOLD),
                            ),
                        caption(&format!("PID {}", p.pid)),
                    )),
                    Border::new()
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(1)
                        .content(badge_view),
                ));
            rows.push(if selected {
                selected_card(inner).into()
            } else {
                compact_card(inner).into()
            });
        }
        ScrollViewer::new()
            .max_height(300.0)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .content(StackPanel::new().spacing(6.0).children(rows))
            .into()
    };

    card(
        StackPanel::new().spacing(10.0).children((
            top,
            caption(&tr(
                "Inject_ProcessHint",
                "Only Counter-Strike 2 (cs2.exe) is listed. If several CS2 processes are running, select the one you want to inject into.",
            )),
            list_view,
        )),
    )
}

fn build_dll_card(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> Border {
    let st = &app.injection;
    let has_dll = st.dll_path.is_some();
    let path_text = st
        .dll_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| tr("Inject_NoDllSelected", "No DLL selected."));

    let info_line: View = if let Some(arch) = &st.dll_arch {
        caption(&tf(
            "Inject_DllInfo_Format",
            &[arch.clone(), st.dll_import_count.to_string()],
        ))
        .into()
    } else {
        Border::new().height(0.0).into()
    };

    let dll_row = Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .column_spacing(10.0)
        .children((
            StackPanel::new().spacing(4.0).grid_column(0).children((
                section_title(&tr("Inject_Step_Dll", "2. Select DLL file")),
                TextBlock::new()
                    .text(&path_text)
                    .font_size(12.5)
                    .font_family("Consolas")
                    .text_wrapping(TextWrapping::Wrap)
                    .is_text_selection_enabled(has_dll)
                    .opacity(if has_dll { 1.0 } else { 0.7 }),
                info_line,
            )),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(6.0)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(1)
                .children((
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .on_click(ctx.message(Msg::InjectPickDll))
                        .content(icon_button("\u{E8E5}", &tr("Inject_ChooseDll", "Choose DLL"))),
                    Button::new()
                        .on_click(ctx.message(Msg::InjectClearDll))
                        .is_enabled(has_dll)
                        .content(icon_button("\u{E74D}", &tr("Inject_Clear", "Clear"))),
                )),
        ));

    card(
        StackPanel::new().spacing(8.0).children((
            dll_row,
            caption(&tr(
                "Inject_DllHint",
                "Only real .dll PE images are accepted. Calovo verifies the PE header, machine type and import table, checks for dependency conflicts with modules already loaded in CS2, and loads the DLL with LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR so its own dependencies resolve from the DLL folder instead of the game's copies.",
            )),
        )),
    )
}

fn build_action_card(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> Border {
    let st = &app.injection;
    let target_name = st
        .selected_pid
        .and_then(|pid| st.processes.iter().find(|p| p.pid == pid))
        .map(|p| format!("{} (PID {})", p.name, p.pid))
        .unwrap_or_else(|| tr("Inject_NoTarget", "No CS2 process selected"));
    let dll_name = st
        .dll_path
        .as_ref()
        .map(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| p.display().to_string())
        })
        .unwrap_or_else(|| tr("Inject_NoDll", "No DLL selected"));
    let ready = st.selected_pid.is_some() && st.dll_path.is_some() && !st.injecting;

    let trusted_mode_notice = InfoBar::new()
        .severity(InfoBarSeverity::Informational)
        .is_open(true)
        .is_closable(false)
        .title(tr(
            "Inject_TrustedMode_Title",
            "Counter-Strike 2 Trusted Mode",
        ))
        .message(tr(
            "Inject_TrustedMode_Body",
            "CS2 runs in Valve's Trusted Mode, which blocks third-party DLLs. Calovo uses only the standard LoadLibraryW remote-thread method and does not bypass Trusted Mode, VAC or any anti-cheat protection.",
        ));

    let action_row = StackPanel::new().spacing(6.0).children((
        section_title(&tr("Inject_Step_Run", "3. Inject")),
        Grid::new()
            .columns([GridLength::STAR, GridLength::Auto])
            .column_spacing(12.0)
            .children((
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(0)
                    .children((
                        caption(&tr("Inject_Method", "Injection method")),
                        ComboBox::new()
                            .items_source(["LoadLibrary (standard)", "Manual Map"])
                            .selected_index(Some(st.method_idx))
                            .width(200.0)
                            .on_selection_changed(ctx.callback(|idx: Option<usize>| Msg::InjectMethodChanged(idx.unwrap_or(0)))),
                    )),
                Button::new()
                    .style(ButtonStyle::Accent)
                    .is_enabled(ready)
                    .on_click(ctx.message(Msg::InjectRun))
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(1)
                    .content(icon_button("\u{E8E5}", &tr("Inject_Run", "Inject DLL"))),
            )),
        kv_row(&tr("Inject_Target", "Target"), &target_name, None),
        kv_row(&tr("Inject_DllLabel", "DLL"), &dll_name, None),
    ));

    let injecting_view: View = if st.injecting {
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(8.0)
            .children((
                ProgressRing::new().is_active(true).width(16.0).height(16.0),
                caption(&tr("Inject_Injecting", "Injecting DLL...")),
            ))
            .into()
    } else {
        Border::new().height(0.0).into()
    };

    let status_view: View = match &st.last_result {
        None => Border::new().height(0.0).into(),
        Some(Ok(msg)) => {
            let mut children: Vec<View> = vec![InfoBar::new()
                .severity(InfoBarSeverity::Success)
                .is_open(true)
                .is_closable(false)
                .title(tr("Inject_Complete", "Injection complete"))
                .into()];
            children.push(
                TextBlock::new()
                    .text(msg)
                    .font_size(12.5)
                    .text_wrapping(TextWrapping::Wrap)
                    .is_text_selection_enabled(true)
                    .into(),
            );
            card(StackPanel::new().spacing(6.0).children(children)).into()
        }
        Some(Err(err)) => {
            let mut children: Vec<View> = vec![InfoBar::new()
                .severity(InfoBarSeverity::Error)
                .is_open(true)
                .is_closable(false)
                .title(tr("Inject_Failed", "Injection failed"))
                .into()];
            children.push(
                TextBlock::new()
                    .text(err)
                    .font_size(12.5)
                    .text_wrapping(TextWrapping::Wrap)
                    .is_text_selection_enabled(true)
                    .into(),
            );
            card(StackPanel::new().spacing(6.0).children(children)).into()
        }
    };

    let mut children: Vec<View> = vec![action_row.into(), trusted_mode_notice.into()];
    children.push(injecting_view);
    children.push(status_view);
    children.push(
        caption(&tr(
            "Inject_Footer",
            "The DLL is loaded with LoadLibraryW in a remote thread. Only inject DLLs you trust into CS2 processes you own or are authorized to modify.",
        ))
        .into(),
    );

    card(StackPanel::new().spacing(10.0).children(children))
}
