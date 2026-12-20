//! Updates page with update status and a single Update button that asks for confirmation.

use crate::i18n::{t, tf};
use crate::update::{CURRENT_VERSION, RELEASES_URL};
use crate::util::{format_date_time, format_file_size};
use crate::winui::style::*;
use crate::winui::{CalovoWinUi, Msg};
use windows_reactor::*;

pub fn view(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let header = page_header(&t("Updates_Title"), &t("Updates_Subtitle"), None);

    let has_update = app
        .update
        .latest
        .as_ref()
        .is_some_and(|i| i.is_update_available);
    let can_download = has_update
        && app
            .update
            .latest
            .as_ref()
            .is_some_and(|i| i.artifact_url.is_some());

    let status_view: View = if app.update.checking {
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(8.0)
            .children((
                ProgressRing::new().is_active(true).width(16.0).height(16.0),
                TextBlock::new().text(t("Updates_Checking")),
            ))
            .into()
    } else if let Some(err) = &app.update.error {
        InfoBar::new()
            .severity(InfoBarSeverity::Error)
            .is_open(true)
            .is_closable(false)
            .message(tf("Updates_Error_Format", std::slice::from_ref(err)))
            .into()
    } else if let Some(info) = &app.update.latest {
        if info.is_update_available {
            StackPanel::new().spacing(6.0).children((
                badge(
                    &tf("Updates_Available_Format", std::slice::from_ref(&info.latest_version)),
                    ACCENT_SUCCESS,
                ),
                if let Some(name) = &info.artifact_name {
                    caption(&format!("{name}  {}", format_file_size(info.artifact_size)))
                } else {
                    caption(&t("Updates_NoUpdateInfo"))
                },
            ))
            .into()
        } else {
            StackPanel::new().spacing(6.0).children((
                badge(&t("Updates_UpToDate"), ACCENT_INFO),
                caption(&t("Updates_UpToDate_Desc")),
            ))
            .into()
        }
    } else {
        caption(&t("Updates_NoUpdateInfo")).into()
    };

    let latest_value = app
        .update
        .latest
        .as_ref()
        .map(|i| format!("v{}", i.latest_version))
        .unwrap_or_else(|| "—".to_string());
    let checked_value = app
        .update
        .checked_at
        .map(format_date_time)
        .unwrap_or_else(|| "—".to_string());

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
        StackPanel::new().spacing(8.0).children((
            TextBlock::new().text(t("Updates_Downloading")),
            bar,
            Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .children((
                    caption(&tf(
                        "Updates_Progress_Format",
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

    let notes: Vec<View> = app
        .update
        .latest
        .as_ref()
        .map(|info| {
            info.changelog
                .iter()
                .take(8)
                .map(|line| caption(&format!("• {line}")).into())
                .collect()
        })
        .unwrap_or_default();
    let notes_card: View = if notes.is_empty() {
        Border::new().height(0.0).into()
    } else {
        card(
            StackPanel::new()
                .spacing(6.0)
                .children((section_title(&t("Updates_ReleaseNotes")), StackPanel::new().spacing(4.0).children(notes))),
        )
        .into()
    };

    let button_enabled = !app.update.checking && !app.update.downloading && (can_download || !has_update);
    let button_row = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(8.0)
        .children((
            Button::new()
                .style(ButtonStyle::Accent)
                .min_width(140.0)
                .is_enabled(button_enabled)
                .on_click(ctx.message(Msg::RequestDownloadUpdate))
                .content(icon_button("\u{E896}", &t("Updates_Button"))),
            if app.update.latest.is_none() && !app.update.checking && app.update.error.is_none() {
                View::from(caption(&t("Updates_CheckAgainHint")))
            } else if has_update && !can_download {
                View::from(caption(&t("Updates_NoUpdateInfo")))
            } else {
                View::from(Border::new().width(0.0).height(0.0))
            },
        ));

    let main_card = card(
        StackPanel::new().spacing(12.0).children((
            section_title(&t("Updates_Status")),
            kv_row(&t("Updates_CurrentVersion"), &format!("v{CURRENT_VERSION}"), None),
            kv_row(&t("Updates_LatestVersion"), &latest_value, None),
            caption(&tf("Updates_CheckedAt_Format", &[checked_value])),
            Border::new().height(1.0).background(ThemeBrush::CardStroke),
            status_view,
            progress_row,
            button_row,
        )),
    );

    let repo_button = Button::new()
        .on_click(ctx.message(Msg::OpenUrl(RELEASES_URL.to_string())))
        .content(icon_button("\u{E8A7}", &t("About_OpenReleases")));

    page_container((
        header,
        main_card,
        notes_card,
        Border::new()
            .horizontal_alignment(HorizontalAlignment::Left)
            .content(repo_button),
    ))
}
