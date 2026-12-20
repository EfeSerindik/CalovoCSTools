//! Application Settings page (Language, Theme, Update source, Paths, and CS2 Cloud Sync).

use crate::i18n::{available_languages, current_code, t, tf};
use crate::models::app_data_dir;
use crate::winui::style::*;
use crate::winui::{CalovoWinUi, Msg};
use std::rc::Rc;
use windows_reactor::*;

const PROXY_CODES: &[&str] = &[
    "direct",
    "gh-proxy.org",
    "v4.gh-proxy.org",
    "v6.gh-proxy.org",
    "cdn.gh-proxy.org",
];

const PROXY_LABEL_KEYS: &[&str] = &[
    "Settings_UpdateProxy_Direct",
    "Settings_UpdateProxy_GhProxyOrg",
    "Settings_UpdateProxy_GhProxyOrgV4",
    "Settings_UpdateProxy_GhProxyOrgV6",
    "Settings_UpdateProxy_GhProxyOrgCdn",
];

const THEME_LABEL_KEYS: &[&str] = &[
    "Settings_Theme_System",
    "Settings_Theme_Light",
    "Settings_Theme_Dark",
];

pub fn view(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let header = page_header(&t("Nav_Settings"), &t("Settings_Subtitle_Full"), None);

    // Language
    let langs = available_languages();
    let cur_lang = current_code();
    let lang_names: Vec<String> = langs.iter().map(|(_, name)| name.clone()).collect();
    let lang_idx = langs.iter().position(|(code, _)| code.eq_ignore_ascii_case(&cur_lang)).unwrap_or(0);
    let lang_card = card(
        Grid::new()
            .columns([GridLength::STAR, GridLength::Pixel(240.0)])
            .column_spacing(12.0)
            .children((
                StackPanel::new().spacing(2.0).grid_column(0).children((
                    section_title(&t("Settings_Language_Section")),
                    caption(&t("Settings_Language_Desc")),
                )),
                ComboBox::new()
                    .items_source(lang_names)
                    .selected_index(Some(lang_idx))
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .vertical_alignment(VerticalAlignment::Center)
                    .on_selection_changed(ctx.callback(move |idx: Option<usize>| Msg::SetLanguageIdx(idx.unwrap_or(0))))
                    .grid_column(1),
            )),
    );

    // Theme
    let cur_theme_idx = ["Default", "Light", "Dark"]
        .iter()
        .position(|c| *c == app.settings.theme)
        .unwrap_or(0);
    let theme_card = card(
        Grid::new()
            .columns([GridLength::STAR, GridLength::Pixel(240.0)])
            .column_spacing(12.0)
            .children((
                StackPanel::new().spacing(2.0).grid_column(0).children((
                    section_title(&t("Settings_Theme_Section")),
                    caption(&t("Settings_Theme_Desc")),
                )),
                ComboBox::new()
                    .items_source(THEME_LABEL_KEYS.iter().map(|k| t(k)))
                    .selected_index(Some(cur_theme_idx))
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .vertical_alignment(VerticalAlignment::Center)
                    .on_selection_changed(ctx.callback(|idx: Option<usize>| Msg::SetThemeIdx(idx.unwrap_or(0))))
                    .grid_column(1),
            )),
    );

    // Update Proxy
    let cur_proxy_idx = PROXY_CODES.iter().position(|c| *c == app.settings.update_proxy_site).unwrap_or(0);
    let proxy_card = card(
        Grid::new()
            .columns([GridLength::STAR, GridLength::Pixel(220.0), GridLength::Auto])
            .column_spacing(10.0)
            .children((
                StackPanel::new().spacing(2.0).grid_column(0).children((
                    section_title(&t("Settings_UpdateProxy_Section")),
                    caption(&t("Settings_UpdateProxy_Desc")),
                )),
                ComboBox::new()
                    .items_source(PROXY_LABEL_KEYS.iter().map(|k| t(k)))
                    .selected_index(Some(cur_proxy_idx))
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .vertical_alignment(VerticalAlignment::Center)
                    .on_selection_changed(ctx.callback(|idx: Option<usize>| Msg::SetProxyIdx(idx.unwrap_or(0))))
                    .grid_column(1),
                Button::new()
                    .is_enabled(!app.settings_ui.latency_testing)
                    .vertical_alignment(VerticalAlignment::Center)
                    .on_click(ctx.message(Msg::TestProxyLatency))
                    .content(StackPanel::new().orientation(Orientation::Horizontal).spacing(6.0).children((
                        if app.settings_ui.latency_testing {
                            View::from(ProgressRing::new().is_active(true).width(14.0).height(14.0))
                        } else {
                            View::from(FontIcon::new().glyph("\u{E9D9}").font_size(13.5))
                        },
                        View::from(TextBlock::new().text(t("Settings_UpdateProxy_LatencyButton"))),
                    )))
                    .grid_column(2),
            )),
    );

    // Paths card
    let data_dir = app_data_dir();
    let steam_path = app
        .settings
        .steam_install_path
        .clone()
        .unwrap_or_else(|| t("Settings_SteamPath_NotSet"));
    let paths_card = card(
        StackPanel::new().spacing(12.0).children((
            section_title(&t("Settings_Folders_Section")),
            Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .column_spacing(10.0)
                .children((
                    StackPanel::new().spacing(2.0).grid_column(0).children((
                        TextBlock::new().text(t("Settings_AppDataFolder")).font_weight(FontWeight::MEDIUM),
                        TextBlock::new().text(data_dir.display().to_string()).font_family("Consolas").font_size(12.0).opacity(0.75).is_text_selection_enabled(true),
                    )),
                    Button::new()
                        .on_click(ctx.message(Msg::OpenFolder(data_dir)))
                        .vertical_alignment(VerticalAlignment::Center)
                        .content(icon_button("\u{E838}", &t("Settings_Btn_OpenDataFolder")))
                        .grid_column(1),
                )),
            Border::new().height(1.0).background(ThemeBrush::CardStroke),
            Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .column_spacing(10.0)
                .children((
                    StackPanel::new().spacing(2.0).grid_column(0).children((
                        TextBlock::new().text(t("Settings_SteamPath_Label")).font_weight(FontWeight::MEDIUM),
                        TextBlock::new().text(steam_path).font_family("Consolas").font_size(12.0).opacity(0.75).is_text_selection_enabled(true),
                    )),
                    Button::new()
                        .on_click(ctx.message(Msg::PickSteamPath))
                        .vertical_alignment(VerticalAlignment::Center)
                        .content(icon_button("\u{E8B7}", &t("Settings_Btn_ChangeSteamPath")))
                        .grid_column(1),
                )),
        )),
    );

    // CS2 Cloud Sync
    let search = app.settings_ui.cs2_search.trim().to_lowercase();
    let matching_sources: Vec<_> = app
        .settings_ui
        .cs2_sources
        .iter()
        .filter(|s| {
            if search.is_empty() {
                true
            } else {
                s.steam_id_64.to_lowercase().contains(&search)
                    || s.account_id.to_string().contains(&search)
            }
        })
        .take(6)
        .collect();

    let mut source_btns: Vec<View> = Vec::new();
    for s in matching_sources {
        let id = s.steam_id_64.clone();
        let selected = app.settings.cs2_sync_source_steam_id.as_deref() == Some(id.as_str());
        let btn = Button::new()
            .on_click(ctx.message(Msg::SetCs2Source(id.clone())))
            .content(tf("Settings_Cs2Sync_SourceItem_Format", &[id, s.account_id.to_string()]));
        source_btns.push(if selected { btn.style(ButtonStyle::Accent).into() } else { btn.into() });
    }

    let sync_card = card(
        StackPanel::new().spacing(12.0).children((
            section_title(&t("Settings_Cs2Sync_Section")),
            ToggleSwitch::new()
                .header(t("Settings_Cs2Sync_Toggle"))
                .on_content(t("Common_Enabled"))
                .off_content(t("Common_Disabled"))
                .is_on(app.settings.cs2_sync_on_login)
                .on_toggled(ctx.callback(|v: bool| Msg::SetCs2SyncEnabled(v))),
            TextBox::new()
                .header(t("Settings_Cs2Sync_Source"))
                .placeholder_text(t("Settings_Cs2Sync_Source_Placeholder"))
                .text(&app.settings_ui.cs2_search)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::Cs2SearchChanged(v.to_string()))),
            if let Some(sel) = &app.settings.cs2_sync_source_steam_id {
                View::from(badge(&tf("Settings_Cs2Sync_SelectedSource_Format", std::slice::from_ref(sel)), ACCENT_SUCCESS))
            } else {
                View::from(caption(&t("Settings_Cs2Sync_NoSource")))
            },
            if app.settings_ui.cs2_sources_loading {
                View::from(
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(8.0)
                        .children((
                            ProgressRing::new().is_active(true).width(14.0).height(14.0),
                            caption(&t("Settings_Cs2Sync_Scanning")),
                        )),
                )
            } else if !source_btns.is_empty() {
                View::from(
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(6.0)
                        .children(source_btns),
                )
            } else {
                View::from(caption(&t("Settings_Cs2Sync_NoSources")))
            },
            caption(&t("Settings_Cs2Sync_Desc")),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((
                    Button::new()
                        .on_click(ctx.message(Msg::RefreshCs2Sources))
                        .is_enabled(!app.settings_ui.cs2_sources_loading)
                        .content(icon_button("\u{E72C}", &t("Settings_Cs2Sync_Refresh"))),
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .on_click(ctx.message(Msg::PushCs2Now))
                        .is_enabled(!app.settings_ui.cs2_pushing && app.settings.cs2_sync_source_steam_id.is_some())
                        .content(StackPanel::new().orientation(Orientation::Horizontal).spacing(6.0).children((
                            if app.settings_ui.cs2_pushing {
                                View::from(ProgressRing::new().is_active(true).width(14.0).height(14.0))
                            } else {
                                View::from(FontIcon::new().glyph("\u{E898}").font_size(13.5))
                            },
                            View::from(TextBlock::new().text(t("Settings_Cs2Sync_PushNow"))),
                        ))),
                )),
        )),
    );

    page_container((header, lang_card, theme_card, proxy_card, paths_card, sync_card))
}
