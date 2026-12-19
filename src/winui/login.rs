//! Steam Login page (Manual EYA token, Credentials + Guard, and Auto License modes).

use crate::i18n::{is_current_language, t};
use crate::util::{
    format_cooldown_countdown_text, format_gc_vac_text, format_opt_date_time,
    format_player_level_text, inspect_jwt,
};
use crate::winui::style::*;
use crate::winui::{CalovoWinUi, LoginMode, Msg};
use std::rc::Rc;
use windows_reactor::*;

pub fn view(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let is_en = is_current_language("en");
    let header = page_header(
        &t("Login_Title"),
        &tr("Login_Subtitle", "Sign in to Steam with an EYA token, account credentials, or a license key."),
        Some(
            Button::new()
                .on_click(ctx.message(Msg::OneClickQuery))
                .is_enabled(!app.busy && !app.login.querying)
                .content(icon_button("\u{E72C}", &t("Login_QueryStatus")))
                .into(),
        ),
    );

    let mode_tabs = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(6.0)
        .children((
            mode_button(app, ctx, LoginMode::Manual, &tr("Login_Mode_Manual", "EYA Token")),
            mode_button(app, ctx, LoginMode::Creds, &tr("Login_Mode_Creds", "Username & Password")),
            if is_en {
                View::from(Border::new().width(0.0).height(0.0))
            } else {
                mode_button(app, ctx, LoginMode::Auto, &tr("Login_Mode_Auto", "Auto (License)"))
            },
        ));

    let form_body: View = match app.login.mode {
        LoginMode::Manual => manual_form(app, ctx),
        LoginMode::Creds => creds_form(app, ctx),
        LoginMode::Auto => auto_form(app, ctx),
    };

    let primary_actions = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .children((
            if app.login.mode != LoginMode::Creds {
                View::from(
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .on_click(ctx.message(Msg::StartLogin))
                        .is_enabled(!app.busy)
                        .min_width(136.0)
                        .content(icon_button("\u{E768}", &t("Login_Button"))),
                )
            } else {
                View::from(
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .on_click(ctx.message(Msg::CredFetchToken))
                        .is_enabled(!app.busy)
                        .min_width(156.0)
                        .content(icon_button("\u{E8D7}", &tr("Login_Cred_Fetch", "Fetch Token"))),
                )
            },
            Button::new()
                .on_click(ctx.message(Msg::ClearWorkshop))
                .is_enabled(!app.busy)
                .content(icon_button("\u{E74D}", &t("Login_ClearWorkshop"))),
            Button::new()
                .on_click(ctx.message(Msg::ApplyLoadout))
                .is_enabled(!app.busy)
                .content(icon_button("\u{E7FC}", &t("Login_ApplyLoadout"))),
            Button::new()
                .on_click(ctx.message(Msg::ApplyPersonalization))
                .is_enabled(!app.busy)
                .content(icon_button("\u{E77B}", &t("Login_Personalize"))),
            if app.busy {
                View::from(
                    Button::new()
                        .on_click(ctx.message(Msg::CancelBusy))
                        .content(t("Common_Cancel")),
                )
            } else {
                View::from(Border::new().width(0.0).height(0.0))
            },
        ));

    let left_card = card(
        StackPanel::new()
            .spacing(14.0)
            .children((mode_tabs, form_body, primary_actions)),
    );

    let right_card = account_info_card(app);

    let columns = Grid::new()
        .columns([GridLength::Star(1.25), GridLength::Star(1.0)])
        .column_spacing(16.0)
        .children((left_card.grid_column(0), right_card.grid_column(1)));

    Border::new()
        .padding(Thickness::uniform(24.0))
        .content(StackPanel::new().spacing(16.0).children((header, columns)))
        .into()
}

fn mode_button(
    app: &CalovoWinUi,
    ctx: &mut ViewContext<CalovoWinUi>,
    mode: LoginMode,
    label: &str,
) -> View {
    let active = app.login.mode == mode;
    let btn = Button::new()
        .on_click(ctx.message(Msg::SetLoginMode(mode)))
        .content(label);
    if active {
        btn.style(ButtonStyle::Accent).into()
    } else {
        btn.into()
    }
}

fn manual_form(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    StackPanel::new()
        .spacing(12.0)
        .children((
            TextBox::new()
                .header(t("Login_AccountName_Label"))
                .placeholder_text(tr("Login_AccountName_Placeholder", "Enter Steam account name"))
                .text(&app.login.account_name)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::LoginAccountChanged(v.to_string()))),
            StackPanel::new().spacing(6.0).children((
                Grid::new()
                    .columns([GridLength::STAR, GridLength::Auto, GridLength::Auto])
                    .column_spacing(6.0)
                    .children((
                        TextBlock::new()
                            .text(t("Login_EyaToken_Label"))
                            .font_size(13.0)
                            .vertical_alignment(VerticalAlignment::Center)
                            .grid_column(0),
                        Button::new()
                            .on_click(ctx.message(Msg::PasteEyaToken))
                            .content(tr("Common_Paste", "Paste"))
                            .grid_column(1),
                        Button::new()
                            .on_click(ctx.message(Msg::ClearEyaToken))
                            .content(tr("Common_Clear", "Clear"))
                            .grid_column(2),
                    )),
                TextBox::new()
                    .placeholder_text(tr("Login_EyaToken_Placeholder", "eyAidHlwIjogIkpXVCIs ..."))
                    .text(&app.login.eya_token)
                    .accepts_return(true)
                    .text_wrapping(TextWrapping::Wrap)
                    .min_height(132.0)
                    .on_text_changed(ctx.callback(|v: Rc<str>| Msg::LoginTokenChanged(v.to_string()))),
            )),
            caption(&tr(
                "Login_Eya_Hint",
                "Steam must be completely closed before logging in. Paste an EYA refresh token or load one from Account History.",
            )),
        ))
        .into()
}

fn creds_form(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    StackPanel::new()
        .spacing(12.0)
        .children((
            TextBox::new()
                .header(t("Login_AccountName_Label"))
                .placeholder_text(tr("Login_AccountName_Placeholder", "Steam username"))
                .text(&app.login.cred_account)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::CredAccountChanged(v.to_string()))),
            PasswordBox::new()
                .header(tr("Login_Password_Label", "Password"))
                .placeholder_text(tr("Login_Password_Placeholder", "Enter Steam password"))
                .password(&app.login.cred_password)
                .password_reveal_mode(PasswordRevealMode::Peek)
                .on_password_changed(ctx.callback(|v: Rc<str>| Msg::CredPasswordChanged(v.to_string()))),
            caption(&tr(
                "Login_Cred_Hint",
                "Authenticates over HTTPS via Steam's official IAuthenticationService. If Steam Guard is enabled, a dialog will prompt you for the code.",
            )),
        ))
        .into()
}

fn auto_form(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let server_names: Vec<String> = app
        .license_servers
        .iter()
        .map(|(n, _)| n.clone())
        .collect();
    StackPanel::new()
        .spacing(12.0)
        .children((
            ComboBox::new()
                .header(tr("Login_Auto_Server", "Upstream Server"))
                .items_source(server_names)
                .selected_index(Some(app.login.server_idx.min(app.license_servers.len().saturating_sub(1))))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .on_selection_changed(ctx.callback(|idx: Option<usize>| Msg::LicenseServerChanged(idx.unwrap_or(0)))),
            TextBox::new()
                .header(tr("Login_Auto_Key", "License Key"))
                .placeholder_text(tr("Login_Auto_Key_Placeholder", "Enter license key"))
                .text(&app.login.license_key)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::LicenseKeyChanged(v.to_string()))),
            Button::new()
                .on_click(ctx.message(Msg::ResolveLicense))
                .is_enabled(!app.busy)
                .content(icon_button("\u{E721}", &tr("Login_Auto_Resolve", "Resolve Account"))),
            if !app.login.resolved_user.is_empty() {
                View::from(compact_card(
                    StackPanel::new().spacing(4.0).children((
                        kv_row(&t("Login_AccountName_Label"), &app.login.resolved_user, None),
                        kv_row("SteamID64", &app.login.resolved_steam_id, None),
                    )),
                ))
            } else {
                View::from(caption(&tr(
                    "Login_Auto_Hint",
                    "Resolves your account credentials and switches to login.",
                )))
            },
        ))
        .into()
}

fn account_info_card(app: &CalovoWinUi) -> Border {
    let raw_token = app.effective_login_token();
    let jwt = if raw_token.trim().is_empty() {
        None
    } else {
        Some(inspect_jwt(raw_token))
    };

    let matched = app.current_login_history_item();
    let display_name = matched
        .and_then(|i| i.persona_name.as_deref())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(if app.login.account_name.trim().is_empty() {
            "No Account Loaded"
        } else {
            app.login.account_name.trim()
        });
    let steam_id = matched
        .map(|i| i.steam_id.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| jwt.as_ref().and_then(|j| j.steam_id.as_deref()))
        .unwrap_or("—");
    let expiry = jwt
        .as_ref()
        .and_then(|j| j.expires_at)
        .map(|dt| format_opt_date_time(Some(dt)))
        .unwrap_or_else(|| "—".to_string());

    let (status_label, status_color) = match &jwt {
        None => ("Not Verified".to_string(), ACCENT_MUTED),
        Some(j) if j.is_valid => (j.status.clone(), ACCENT_SUCCESS),
        Some(j) => (j.status.clone(), ACCENT_DANGER),
    };

    let premier = matched
        .and_then(|i| i.premier_score)
        .map(|s| {
            let wins = matched.and_then(|i| i.premier_wins).unwrap_or(0);
            format!("{s} ({wins} wins)")
        })
        .unwrap_or_else(|| "—".into());
    let level = matched
        .map(|i| format_player_level_text(i.cs_player_level, "—"))
        .unwrap_or_else(|| "—".into());
    let cooldown = matched
        .and_then(|i| i.remaining_cooldown_seconds())
        .map(|s| format_cooldown_countdown_text(Some(s), None, "—"))
        .unwrap_or_else(|| "—".into());
    let vac_text = matched
        .map(|i| format_gc_vac_text(i.gc_vac_banned.map(|b| if b { 1 } else { 0 }), "—"))
        .unwrap_or_else(|| "—".into());
    let vac_color = match matched.and_then(|i| i.gc_vac_banned) {
        Some(true) => Some(ACCENT_DANGER),
        Some(false) => Some(ACCENT_SUCCESS),
        None => None,
    };
    let china_text = match matched.and_then(|i| i.cs2_is_china) {
        Some(true) => "CS2 China (PW)",
        Some(false) => "Global",
        None => "—",
    };

    let header_row = Grid::new()
        .columns([GridLength::Auto, GridLength::STAR])
        .column_spacing(12.0)
        .children((
            Border::new()
                .grid_column(0)
                .content(avatar_view(matched.and_then(|i| i.avatar_path.as_deref()), display_name, 56.0)),
            StackPanel::new()
                .spacing(4.0)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(1)
                .children((
                    TextBlock::new()
                        .text(display_name)
                        .font_size(16.0)
                        .font_weight(FontWeight::SEMI_BOLD),
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(8.0)
                        .children((
                            badge(&status_label, status_color),
                            if app.login.querying {
                                View::from(ProgressRing::new().is_active(true).width(16.0).height(16.0))
                            } else {
                                View::from(Border::new().width(0.0).height(0.0))
                            },
                        )),
                )),
        ));

    card(
        StackPanel::new()
            .spacing(12.0)
            .children((
                section_title(&t("Login_AccountInfo_Title")),
                header_row,
                Border::new().height(1.0).background(ThemeBrush::CardStroke),
                kv_row(&t("Login_AccountName_Label"), if app.login.account_name.is_empty() { "—" } else { &app.login.account_name }, None),
                kv_row("SteamID64", steam_id, None),
                kv_row(&tr("Login_Expiry", "Token Expires"), &expiry, None),
                kv_row(&tr("History_Premier", "Premier Rating"), &premier, None),
                kv_row(&tr("History_Level", "CS Level"), &level, None),
                kv_row(&tr("History_Cooldown", "Cooldown"), &cooldown, None),
                kv_row("VAC Status", &vac_text, vac_color),
                kv_row("Region", china_text, None),
            )),
    )
}
