//! Dedicated Steam Account Creation & DPAPI-encrypted Credential Vault page.

use crate::steam_creator::{evaluate_password_strength, UsernameAvailability, STEAM_JOIN_URL};
use crate::util::format_date_time;
use crate::winui::style::*;
use crate::winui::{CalovoWinUi, Msg};
use std::rc::Rc;
use windows_reactor::*;

const COUNTRIES: &[&str] = &[
    "United States (US)",
    "Türkiye (TR)",
    "Germany (DE)",
    "United Kingdom (GB)",
    "France (FR)",
    "Russia (RU)",
    "Poland (PL)",
    "Ukraine (UA)",
    "Brazil (BR)",
    "Canada (CA)",
    "China (CN)",
    "Japan (JP)",
    "South Korea (KR)",
];

pub fn view(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let header = page_header(
        "Steam Account Creation",
        "Generate secure credentials, complete official Steam email & human verification, and store accounts encrypted with Windows DPAPI.",
        Some(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((
                    Button::new()
                        .on_click(ctx.message(Msg::CreatorToggleWebView))
                        .content(icon_button(
                            "\u{E774}",
                            if app.creator.show_webview { "Hide Signup Guide" } else { "Open Signup Guide" },
                        )),
                    Button::new()
                        .on_click(ctx.message(Msg::OpenUrl(STEAM_JOIN_URL.to_string())))
                        .content(icon_button("\u{E8A7}", "Open in Browser")),
                ))
                .into(),
        ),
    );

    let wizard_card = build_wizard_card(app, ctx);
    let webview_card: View = if app.creator.show_webview {
        card(
            StackPanel::new().spacing(10.0).children((
                InfoBar::new()
                    .severity(InfoBarSeverity::Informational)
                    .is_open(true)
                    .is_closable(false)
                    .title("Official Steam Registration")
                    .message("Complete Steam's CAPTCHA and email verification in the official page. Calovo never bypasses anti-bot verification."),
                StackPanel::new().spacing(8.0).children((
                    caption("1. Open the official Steam signup page in your browser.\n2. Enter the email address from step 1 and complete the CAPTCHA.\n3. Enter the verification code Steam sends to your email in step 2 above.\n4. Save the generated username and password to the encrypted vault below."),
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .on_click(ctx.message(Msg::OpenUrl(STEAM_JOIN_URL.to_string())))
                        .content(icon_button("\u{E8A7}", "Open Steam Signup Page")),
                )),
            )),
        )
        .into()
    } else {
        Border::new().height(0.0).into()
    };

    let vault_card = build_vault_card(app, ctx);

    Border::new()
        .padding(Thickness::uniform(24.0))
        .content(
            StackPanel::new()
                .spacing(16.0)
                .children((header, wizard_card, webview_card, vault_card)),
        )
        .into()
}

fn build_wizard_card(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> Border {
    let strength = evaluate_password_strength(&app.creator.password);
    let strength_color = match strength.score {
        4 => ACCENT_SUCCESS,
        3 => Color::rgb(46, 160, 67),
        2 => ACCENT_WARNING,
        1 => Color::rgb(217, 119, 6),
        _ => ACCENT_DANGER,
    };

    let avail_badge: View = match &app.creator.availability {
        None if app.creator.checking_avail => {
            ProgressRing::new().is_active(true).width(16.0).height(16.0).into()
        }
        None => Border::new().width(0.0).height(0.0).into(),
        Some(UsernameAvailability::Available) => badge("Available", ACCENT_SUCCESS).into(),
        Some(UsernameAvailability::Taken { .. }) => badge("Taken", ACCENT_DANGER).into(),
        Some(UsernameAvailability::Error(msg)) => {
            TextBlock::new()
                .text(msg)
                .font_size(11.5)
                .foreground(ACCENT_WARNING)
                .text_wrapping(TextWrapping::Wrap)
                .into()
        }
    };

    let suggestions_row: View = match &app.creator.availability {
        Some(UsernameAvailability::Taken { suggestions }) if !suggestions.is_empty() => {
            let mut items = Vec::new();
            items.push(View::from(caption("Suggestions:")));
            for s in suggestions.iter().take(3) {
                let s_owned = s.clone();
                items.push(
                    Button::new()
                        .on_click(ctx.message(Msg::CreatorUsernameChanged(s_owned)))
                        .content(s.to_string())
                        .into(),
                );
            }
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(6.0)
                .children(items)
                .into()
        }
        _ => Border::new().height(0.0).into(),
    };

    let step1_email = Grid::new()
        .columns([GridLength::Star(1.6), GridLength::Star(1.0)])
        .column_spacing(12.0)
        .children((
            TextBox::new()
                .header("1. Email Address")
                .placeholder_text("name@example.com")
                .text(&app.creator.email)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::CreatorEmailChanged(v.to_string())))
                .grid_column(0),
            ComboBox::new()
                .header("Country / Region")
                .items_source(COUNTRIES.iter().copied())
                .selected_index(Some(app.creator.country_idx))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .on_selection_changed(ctx.callback(|i: Option<usize>| Msg::CreatorCountryChanged(i.unwrap_or(0))))
                .grid_column(1),
        ));

    let step2_verify = Grid::new()
        .columns([GridLength::STAR, GridLength::Auto, GridLength::Auto])
        .column_spacing(8.0)
        .children((
            TextBox::new()
                .header("2. Steam Verification Code / Confirmation Token")
                .placeholder_text("Enter verification code received by email")
                .text(&app.creator.verification_code)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::CreatorCodeChanged(v.to_string())))
                .grid_column(0),
            Button::new()
                .on_click(ctx.message(Msg::CreatorStartVerification))
                .vertical_alignment(VerticalAlignment::Bottom)
                .content(icon_button("\u{E715}", "Verify Email"))
                .grid_column(1),
            ToggleSwitch::new()
                .header("Status")
                .on_content("Verified")
                .off_content("Pending")
                .is_on(app.creator.verified)
                .on_toggled(ctx.callback(|v: bool| Msg::CreatorVerifiedChanged(v)))
                .vertical_alignment(VerticalAlignment::Bottom)
                .grid_column(2),
        ));

    let username_input = Grid::new()
        .columns([GridLength::STAR, GridLength::Auto, GridLength::Auto])
        .column_spacing(8.0)
        .children((
            TextBox::new()
                .header("3. Steam Username (auto-generated or custom)")
                .placeholder_text("e.g. shadow_falcon4291")
                .text(&app.creator.username)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::CreatorUsernameChanged(v.to_string())))
                .grid_column(0),
            Button::new()
                .on_click(ctx.message(Msg::CreatorGenUsername))
                .vertical_alignment(VerticalAlignment::Bottom)
                .content(icon_button("\u{E72C}", "Random"))
                .grid_column(1),
            Button::new()
                .on_click(ctx.message(Msg::CreatorCheckUsername))
                .is_enabled(!app.creator.checking_avail)
                .vertical_alignment(VerticalAlignment::Bottom)
                .content(icon_button("\u{E721}", "Check"))
                .grid_column(2),
        ));

    let password_control: View = if app.creator.show_password {
        TextBox::new()
            .header("4. Secure Password (revealed)")
            .text(&app.creator.password)
            .on_text_changed(ctx.callback(|v: Rc<str>| Msg::CreatorPasswordChanged(v.to_string())))
            .grid_column(0)
            .into()
    } else {
        PasswordBox::new()
            .header("4. Secure Password (hidden by default)")
            .password(&app.creator.password)
            .password_reveal_mode(PasswordRevealMode::Hidden)
            .on_password_changed(ctx.callback(|v: Rc<str>| Msg::CreatorPasswordChanged(v.to_string())))
            .grid_column(0)
            .into()
    };

    let password_row = Grid::new()
        .columns([GridLength::STAR, GridLength::Auto, GridLength::Auto, GridLength::Auto])
        .column_spacing(8.0)
        .children((
            password_control,
            Button::new()
                .on_click(ctx.message(Msg::CreatorTogglePassword))
                .vertical_alignment(VerticalAlignment::Bottom)
                .content(FontIcon::new().glyph(if app.creator.show_password { "\u{ED1A}" } else { "\u{E7B3}" }).font_size(14.5))
                .grid_column(1)
                .tooltip(if app.creator.show_password { "Hide password" } else { "Reveal password" }),
            Button::new()
                .on_click(ctx.message(Msg::CreatorGenPassword))
                .vertical_alignment(VerticalAlignment::Bottom)
                .content(icon_button("\u{E72C}", "Generate"))
                .grid_column(2),
            Button::new()
                .on_click(ctx.message(Msg::CopyText(app.creator.password.clone(), "Password copied to clipboard")))
                .vertical_alignment(VerticalAlignment::Bottom)
                .content(icon_button("\u{E8C8}", "Copy"))
                .grid_column(3),
        ));

    let strength_row = Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .column_spacing(12.0)
        .children((
            ProgressBar::new()
                .minimum(0.0)
                .maximum(4.0)
                .value(strength.score as f64)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(0),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(6.0)
                .grid_column(1)
                .children((
                    badge(strength.label, strength_color),
                    caption(&format!("{:.0} bits", strength.entropy_bits)),
                )),
        ));

    let pw_options = Expander::new()
        .header(TextBlock::new().text(format!("Password Generator Options ({} chars)", app.creator.pw_opts.length)))
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .content(
            StackPanel::new().spacing(10.0).children((
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(12.0)
                    .children((
                        TextBlock::new()
                            .text(format!("Length: {}", app.creator.pw_opts.length))
                            .vertical_alignment(VerticalAlignment::Center),
                        Slider::new()
                            .minimum(12.0)
                            .maximum(32.0)
                            .value(app.creator.pw_opts.length as f64)
                            .width(220.0)
                            .on_value_changed(ctx.callback(|v: f64| Msg::CreatorPwLenChanged(v.round() as usize))),
                    )),
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(16.0)
                    .children((
                        CheckBox::new()
                            .content("Uppercase (A-Z)")
                            .is_checked(Some(app.creator.pw_opts.uppercase))
                            .on_is_checked_changed(ctx.callback(|v: Option<bool>| Msg::CreatorPwFlag(0, v.unwrap_or(false)))),
                        CheckBox::new()
                            .content("Lowercase (a-z)")
                            .is_checked(Some(app.creator.pw_opts.lowercase))
                            .on_is_checked_changed(ctx.callback(|v: Option<bool>| Msg::CreatorPwFlag(1, v.unwrap_or(false)))),
                        CheckBox::new()
                            .content("Numbers (0-9)")
                            .is_checked(Some(app.creator.pw_opts.digits))
                            .on_is_checked_changed(ctx.callback(|v: Option<bool>| Msg::CreatorPwFlag(2, v.unwrap_or(false)))),
                        CheckBox::new()
                            .content("Symbols (!@#$)")
                            .is_checked(Some(app.creator.pw_opts.symbols))
                            .on_is_checked_changed(ctx.callback(|v: Option<bool>| Msg::CreatorPwFlag(3, v.unwrap_or(false)))),
                    )),
            )),
        );

    let notes_input = TextBox::new()
        .header("Notes (optional)")
        .placeholder_text("Tag, region, purpose, recovery hints...")
        .text(&app.creator.notes)
        .on_text_changed(ctx.callback(|v: Rc<str>| Msg::CreatorNotesChanged(v.to_string())));

    let footer_actions = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .children((
            Button::new()
                .style(ButtonStyle::Accent)
                .on_click(ctx.message(Msg::CreatorSaveAccount))
                .content(icon_button("\u{E74E}", "Save Account Securely")),
            Button::new()
                .on_click(ctx.message(Msg::CreatorGenerateAll))
                .content(icon_button("\u{E72C}", "Regenerate Username & Password")),
            Button::new()
                .on_click(ctx.message(Msg::CreatorLoadIntoLogin))
                .content(icon_button("\u{E768}", "Use in Login")),
        ));

    card(
        StackPanel::new().spacing(14.0).children((
            section_title("Create & Save New Account"),
            step1_email,
            step2_verify,
            username_input,
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(10.0)
                .children((avail_badge, suggestions_row)),
            password_row,
            strength_row,
            pw_options,
            notes_input,
            footer_actions,
        )),
    )
}

fn build_vault_card(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> Border {
    let query = app.creator.vault_search.trim().to_lowercase();
    let filtered: Vec<_> = app
        .creator
        .vault_accounts
        .iter()
        .filter(|a| {
            if query.is_empty() {
                return true;
            }
            a.username.to_lowercase().contains(&query)
                || a.email.to_lowercase().contains(&query)
                || a.notes.to_lowercase().contains(&query)
        })
        .collect();

    let header_row = Grid::new()
        .columns([GridLength::STAR, GridLength::Pixel(260.0), GridLength::Auto])
        .column_spacing(10.0)
        .children((
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(0)
                .children((
                    section_title(&format!("Saved Account Credentials ({})", app.creator.vault_accounts.len())),
                    badge("DPAPI Encrypted", ACCENT_INFO),
                )),
            TextBox::new()
                .placeholder_text("Search username, email, notes...")
                .text(&app.creator.vault_search)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::CreatorVaultSearch(v.to_string())))
                .grid_column(1),
            Button::new()
                .on_click(ctx.message(Msg::CreatorToggleRevealAll))
                .content(icon_button(
                    if app.creator.reveal_all { "\u{ED1A}" } else { "\u{E7B3}" },
                    if app.creator.reveal_all { "Hide All" } else { "Reveal All" },
                ))
                .grid_column(2),
        ));

    let list_view: View = if filtered.is_empty() {
        empty_state(
            "\u{E72E}",
            if app.creator.vault_accounts.is_empty() {
                "No saved created accounts yet"
            } else {
                "No matching accounts"
            },
            "Accounts saved from the creator above are encrypted with your Windows user key (DPAPI). Passwords remain hidden by default.",
        )
    } else {
        let mut rows: Vec<View> = Vec::with_capacity(filtered.len());
        for acct in filtered {
            let revealed = app.creator.reveal_all || app.creator.revealed_ids.contains(&acct.id);
            let pw_display = if revealed {
                acct.decrypt_password().unwrap_or_else(|_| "(decrypt error)".into())
            } else {
                acct.masked_password().to_string()
            };
            let code_display = if revealed {
                acct.decrypt_verification_code().unwrap_or_default()
            } else {
                String::new()
            };

            let id_toggle = acct.id.clone();
            let id_copy_pw = acct.id.clone();
            let id_login = acct.id.clone();
            let id_del = acct.id.clone();
            let username_copy = acct.username.clone();
            let email_copy = acct.email.clone();

            let row_content = Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .column_spacing(12.0)
                .children((
                    StackPanel::new().spacing(4.0).grid_column(0).children((
                        StackPanel::new()
                            .orientation(Orientation::Horizontal)
                            .spacing(8.0)
                            .children((
                                TextBlock::new()
                                    .text(&acct.username)
                                    .font_size(14.5)
                                    .font_weight(FontWeight::SEMI_BOLD)
                                    .is_text_selection_enabled(true),
                                if acct.verified {
                                    badge("Verified", ACCENT_SUCCESS)
                                } else {
                                    badge("Pending", ACCENT_WARNING)
                                },
                                if !acct.country.is_empty() {
                                    badge(&acct.country, ACCENT_MUTED)
                                } else {
                                    Border::new().width(0.0).height(0.0)
                                },
                            )),
                        caption(&format!("{}  •  {}", acct.email, format_date_time(acct.created_at))),
                        StackPanel::new()
                            .orientation(Orientation::Horizontal)
                            .spacing(8.0)
                            .children((
                                TextBlock::new()
                                    .text(format!("Password: {pw_display}"))
                                    .font_size(12.5)
                                    .font_family("Consolas")
                                    .is_text_selection_enabled(revealed),
                                if !code_display.is_empty() {
                                    TextBlock::new()
                                        .text(format!("  |  Code: {code_display}"))
                                        .font_size(12.5)
                                        .font_family("Consolas")
                                } else {
                                    TextBlock::new().text("").width(0.0)
                                },
                            )),
                        if !acct.notes.is_empty() {
                            caption(&format!("Note: {}", acct.notes))
                        } else {
                            TextBlock::new().text("").height(0.0)
                        },
                    )),
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(4.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(1)
                        .children((
                            Button::new()
                                .on_click(ctx.message(Msg::CreatorToggleRowReveal(id_toggle)))
                                .content(FontIcon::new().glyph(if revealed { "\u{ED1A}" } else { "\u{E7B3}" }).font_size(14.0))
                                .tooltip(if revealed { "Hide password" } else { "Reveal password" }),
                            Button::new()
                                .on_click(ctx.message(Msg::CopyText(username_copy, "Username copied")))
                                .content(FontIcon::new().glyph("\u{E77B}").font_size(14.0))
                                .tooltip("Copy username"),
                            Button::new()
                                .on_click(ctx.message(Msg::CreatorCopyPassword(id_copy_pw)))
                                .content(FontIcon::new().glyph("\u{E8C8}").font_size(14.0))
                                .tooltip("Copy password"),
                            Button::new()
                                .on_click(ctx.message(Msg::CopyText(email_copy, "Email copied")))
                                .content(FontIcon::new().glyph("\u{E715}").font_size(14.0))
                                .tooltip("Copy email"),
                            Button::new()
                                .on_click(ctx.message(Msg::CreatorVaultUseInLogin(id_login)))
                                .content(FontIcon::new().glyph("\u{E768}").font_size(14.0))
                                .tooltip("Load into Login"),
                            Button::new()
                                .on_click(ctx.message(Msg::CreatorRequestDelete(id_del)))
                                .content(FontIcon::new().glyph("\u{E74D}").font_size(14.0).foreground(ACCENT_DANGER))
                                .tooltip("Delete account"),
                        )),
                ));

            rows.push(compact_card(row_content).into());
        }
        StackPanel::new().spacing(8.0).children(rows).into()
    };

    card(StackPanel::new().spacing(12.0).children((header_row, list_view)))
}
