//! VACnet honest read-only diagnostics & compatibility reference page.

use crate::i18n::t;
use crate::util::format_opt_date_time;
use crate::vacnet::{format_cooldown_remaining, CheckStatus};
use crate::winui::style::*;
use crate::winui::{CalovoWinUi, Msg};
use windows_reactor::*;

const OFFICIAL_LINKS: &[(&str, &str)] = &[
    ("Steam VAC FAQ", "https://help.steampowered.com/en/faqs/view/647C-5CC1-7EA9-3C29"),
    ("Valve Cooldowns FAQ", "https://help.steampowered.com/en/faqs/view/7580-7BDB-1C9A-AC67"),
    ("FACEIT Anti-Cheat", "https://support.faceit.com/hc/en-us/sections/360004380900-Anti-Cheat"),
    ("FACEIT CS2 FAQ", "https://support.faceit.com/hc/en-us/articles/10256862127516"),
    ("xplay.gg FAQ", "https://xplay.gg/faq"),
    ("VAC Wiki", "https://developer.valvesoftware.com/wiki/Valve_Anti-Cheat"),
];

pub fn view(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let header = page_header(
        &t("Vacnet_Title"),
        "Read-only local & network diagnostics for Steam / CS2 VAC verification.",
        Some(
            Button::new()
                .style(ButtonStyle::Accent)
                .is_enabled(!app.vacnet.running)
                .on_click(ctx.message(Msg::RunVacnetDiagnostics))
                .content(StackPanel::new().orientation(Orientation::Horizontal).spacing(6.0).children((
                    if app.vacnet.running {
                        View::from(ProgressRing::new().is_active(true).width(14.0).height(14.0))
                    } else {
                        View::from(FontIcon::new().glyph("\u{E9D9}").font_size(13.5))
                    },
                    View::from(TextBlock::new().text("Run Diagnostics")),
                )))
                .into(),
        ),
    );

    let disclaimer = InfoBar::new()
        .severity(InfoBarSeverity::Warning)
        .is_open(true)
        .is_closable(false)
        .title(t("Vacnet_Disclaimer_Title"))
        .message(t("Vacnet_Disclaimer_Body"));

    // Active cooldown banner from tracked history
    let cooldowns: Vec<String> = app
        .history
        .iter()
        .filter_map(|h| {
            let rem = h.remaining_cooldown_seconds()?;
            if rem == 0 {
                return None;
            }
            let name = h.persona_name.as_deref().unwrap_or(&h.account_name);
            Some(format!("{name}: {}", format_cooldown_remaining(rem)))
        })
        .collect();
    let cooldown_banner: View = if !cooldowns.is_empty() {
        InfoBar::new()
            .severity(InfoBarSeverity::Error)
            .is_open(true)
            .is_closable(false)
            .title("Active CS2 Cooldowns Detected")
            .message(cooldowns.join("  •  "))
            .into()
    } else {
        Border::new().height(0.0).into()
    };

    let results_card = if let Some(report) = &app.vacnet.report {
        let mut items: Vec<View> = Vec::with_capacity(report.checks.len() + 1);
        for c in &report.checks {
            let (label, color) = match c.status {
                CheckStatus::Pass => ("PASS", ACCENT_SUCCESS),
                CheckStatus::Warn => ("WARN", ACCENT_WARNING),
                CheckStatus::Fail => ("FAIL", ACCENT_DANGER),
                CheckStatus::Info => ("INFO", ACCENT_INFO),
            };
            items.push(
                compact_card(
                    Grid::new()
                        .columns([GridLength::Pixel(64.0), GridLength::STAR])
                        .column_spacing(10.0)
                        .children((
                            Border::new().grid_column(0).content(badge(label, color)),
                            StackPanel::new().spacing(2.0).grid_column(1).children((
                                TextBlock::new().text(&c.title).font_size(13.5).font_weight(FontWeight::SEMI_BOLD),
                                caption(&c.detail),
                            )),
                        )),
                )
                .into(),
            );
        }
        if let Some(exe) = &report.cs2_exe {
            let p = exe.clone();
            items.push(
                Button::new()
                    .on_click(ctx.message(Msg::RevealFile(p)))
                    .content(icon_button("\u{E838}", &t("Vacnet_OpenCs2Folder")))
                    .into(),
            );
        }
        card(
            StackPanel::new().spacing(10.0).children((
                Grid::new()
                    .columns([GridLength::STAR, GridLength::Auto])
                    .children((
                        section_title("Diagnostic Results").grid_column(0),
                        caption(&format!("Checked {}", format_opt_date_time(report.checked_at))).grid_column(1),
                    )),
                StackPanel::new().spacing(6.0).children(items),
            )),
        )
    } else {
        card(
            StackPanel::new().spacing(8.0).children((
                section_title("Diagnostic Results"),
                caption("Click 'Run Diagnostics' above to inspect your Steam install, CS2 executable, launch options (-insecure), network reachability, system clock skew, and tracked account flags."),
            )),
        )
    };

    let compat = card(
        StackPanel::new().spacing(12.0).children((
            section_title(t("Vacnet_Cooldown_Section").as_str()),
            Grid::new()
                .columns([GridLength::STAR, GridLength::STAR, GridLength::STAR])
                .column_spacing(12.0)
                .children((
                    compact_card(StackPanel::new().spacing(4.0).children((
                        badge("Official Valve", ACCENT_DANGER),
                        caption("Server-side VAC / VAC Live cooldowns block official matchmaking."),
                    ))).grid_column(0),
                    compact_card(StackPanel::new().spacing(4.0).children((
                        badge("FACEIT", ACCENT_INFO),
                        caption(&t("Vacnet_Cooldown_Faceit_Body")),
                    ))).grid_column(1),
                    compact_card(StackPanel::new().spacing(4.0).children((
                        badge("xplay.gg", ACCENT_SUCCESS),
                        caption(&t("Vacnet_Compat_Xplay_Body")),
                    ))).grid_column(2),
                )),
        )),
    );

    let mut link_buttons: Vec<View> = Vec::new();
    for (title, url) in OFFICIAL_LINKS {
        link_buttons.push(
            Button::new()
                .on_click(ctx.message(Msg::OpenUrl((*url).to_string())))
                .content(icon_button("\u{E8A7}", title))
                .into(),
        );
    }

    let sources = card(
        StackPanel::new().spacing(10.0).children((
            section_title("Official Sources & Troubleshooting"),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children(link_buttons.drain(..3).collect::<Vec<_>>()),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children(link_buttons),
        )),
    );

    Border::new()
        .padding(Thickness::uniform(24.0))
        .content(
            StackPanel::new()
                .spacing(16.0)
                .children((header, disclaimer, cooldown_banner, results_card, compat, sources)),
        )
        .into()
}
