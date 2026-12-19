//! About, Credits, and GitHub Auto-Updater page.

use crate::i18n::{t, tf};
use crate::update::{CURRENT_VERSION, RELEASES_URL, REPOSITORY_URL};
use crate::util::{format_date_time, format_file_size};
use crate::winui::style::*;
use crate::winui::{CalovoWinUi, Msg};
use windows_reactor::*;

const LOGO_PNG: &[u8] = include_bytes!("../../assets/Logo.png");

pub fn view(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let header = page_header(&t("Nav_About"), "", None);

    let hero = card(
        Grid::new()
            .columns([GridLength::Auto, GridLength::STAR])
            .column_spacing(18.0)
            .children((
                Image::new()
                    .source_data(EncodedImage::from_static(LOGO_PNG))
                    .width(72.0)
                    .height(72.0)
                    .stretch(Stretch::Uniform)
                    .grid_column(0),
                StackPanel::new()
                    .spacing(6.0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(1)
                    .children((
                        TextBlock::new()
                            .text("Calovo CS Tools")
                            .font_size(22.0)
                            .font_weight(FontWeight::SEMI_BOLD),
                        caption(&t("About_Tagline")),
                        StackPanel::new()
                            .orientation(Orientation::Horizontal)
                            .spacing(8.0)
                            .children((
                                badge(&t("About_Credits_Yasin"), ACCENT_INFO),
                                badge(&t("About_Credits_Efe"), ACCENT_SUCCESS),
                                badge(&format!("v{CURRENT_VERSION}"), ACCENT_MUTED),
                            )),
                        caption(&t("About_Credits_Thanks")),
                    )),
            )),
    );

    let update_status: View = if app.update.checking {
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(8.0)
            .children((
                ProgressRing::new().is_active(true).width(16.0).height(16.0),
                TextBlock::new().text(tr("About_Checking", "Checking for updates...")),
            ))
            .into()
    } else if let Some(err) = &app.update.error {
        InfoBar::new()
            .severity(InfoBarSeverity::Error)
            .is_open(true)
            .is_closable(false)
            .message(err)
            .into()
    } else if let Some(info) = &app.update.latest {
        let mut children: Vec<View> = Vec::new();
        if info.is_update_available {
            children.push(
                badge(&format!("Update available: v{}", info.latest_version), ACCENT_SUCCESS).into(),
            );
        } else {
            children.push(badge("Up to date", ACCENT_INFO).into());
        }
        if let Some(name) = &info.artifact_name {
            let size = format_file_size(info.artifact_size);
            children.push(caption(&format!("{name}  {size}")).into());
        }
        if let Some(ts) = app.update.checked_at {
            children.push(caption(&format!("Checked: {}", format_date_time(ts))).into());
        }
        for line in info.changelog.iter().take(8) {
            children.push(caption(&format!("• {line}")).into());
        }
        StackPanel::new().spacing(6.0).children(children).into()
    } else {
        caption("Not checked yet.").into()
    };

    let progress_row: View = if app.update.downloading {
        let total = app.update.total.unwrap_or(0);
        let bar = if total > 0 {
            ProgressBar::new()
                .minimum(0.0)
                .maximum(total as f64)
                .value(app.update.received as f64)
        } else {
            ProgressBar::new().is_indeterminate(true)
        };
        StackPanel::new()
            .spacing(6.0)
            .children((
                bar,
                Grid::new()
                    .columns([GridLength::STAR, GridLength::Auto])
                    .children((
                        caption(&tf(
                            "About_Downloading_Format",
                            &[format_file_size(Some(app.update.received))],
                        ))
                        .grid_column(0),
                        Button::new()
                            .on_click(ctx.message(Msg::CancelUpdateDownload))
                            .content(t("Common_Cancel"))
                            .grid_column(1),
                    )),
            ))
            .into()
    } else {
        Border::new().height(0.0).into()
    };

    let can_download = app
        .update
        .latest
        .as_ref()
        .is_some_and(|i| i.is_update_available && i.artifact_url.is_some())
        && !app.update.downloading;

    let update_card = card(
        StackPanel::new().spacing(12.0).children((
            section_title("Updates"),
            kv_row("Current Version", &format!("v{CURRENT_VERSION}"), None),
            update_status,
            progress_row,
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((
                    Button::new()
                        .on_click(ctx.message(Msg::CheckUpdate))
                        .is_enabled(!app.update.checking && !app.update.downloading)
                        .content(icon_button("\u{E72C}", &tr("About_CheckUpdate", "Check for Updates"))),
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .on_click(ctx.message(Msg::RequestDownloadUpdate))
                        .is_enabled(can_download)
                        .content(icon_button("\u{E896}", &tr("About_DownloadUpdate", "Download Update"))),
                )),
        )),
    );

    let repo_card = card(
        StackPanel::new().spacing(10.0).children((
            section_title("Repository"),
            TextBlock::new()
                .text(REPOSITORY_URL)
                .font_family("Consolas")
                .font_size(12.5)
                .is_text_selection_enabled(true),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((
                    Button::new()
                        .on_click(ctx.message(Msg::OpenUrl(RELEASES_URL.to_string())))
                        .content(icon_button("\u{E8A7}", "Releases")),
                    Button::new()
                        .on_click(ctx.message(Msg::OpenUrl(REPOSITORY_URL.to_string())))
                        .content(icon_button("\u{E774}", "Open GitHub")),
                )),
        )),
    );

    Border::new()
        .padding(Thickness::uniform(24.0))
        .content(
            StackPanel::new()
                .spacing(16.0)
                .children((header, hero, update_card, repo_card)),
        )
        .into()
}
