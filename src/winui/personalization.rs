//! Steam Profile Personalization & Avatar editor (theme-aware WinUI 3).

use crate::i18n::{t, tf};
use crate::winui::style::*;
use crate::winui::{CalovoWinUi, Msg};
use std::rc::Rc;
use windows_reactor::*;

pub fn view(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let header = page_header(
        &t("Nav_Personalization"),
        &t("Personal_Subtitle"),
        Some(
            Button::new()
                .style(ButtonStyle::Accent)
                .is_enabled(!app.busy)
                .on_click(ctx.message(Msg::ApplyPersonalization))
                .content(icon_button("\u{E768}", &t("Login_Btn_Personalize")))
                .into(),
        ),
    );

    let name_len = app.personal.persona_name.chars().count();
    let profile_card = card(
        StackPanel::new().spacing(12.0).children((
            section_title(&t("Personal_ProfileDetails")),
            Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .children((
                    TextBlock::new()
                        .text(t("Personal_Nickname"))
                        .font_size(13.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(0),
                    caption(&format!("{name_len}/64"))
                        .grid_column(1),
                )),
            TextBox::new()
                .placeholder_text(t("Personal_Nickname_Placeholder"))
                .text(&app.personal.persona_name)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::PersonalNameChanged(v.to_string()))),
            TextBox::new()
                .header(t("Personal_RealName"))
                .placeholder_text(t("Personal_RealName_Placeholder"))
                .text(&app.personal.real_name)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::PersonalRealNameChanged(v.to_string()))),
            TextBox::new()
                .header(t("Personal_Summary"))
                .placeholder_text(t("Personal_Summary_Placeholder"))
                .text(&app.personal.summary)
                .accepts_return(true)
                .text_wrapping(TextWrapping::Wrap)
                .min_height(96.0)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::PersonalSummaryChanged(v.to_string()))),
            ToggleSwitch::new()
                .header(t("Personal_ClearAlias"))
                .on_content(t("Common_Enabled"))
                .off_content(t("Common_Disabled"))
                .is_on(app.personal.clear_alias)
                .on_toggled(ctx.callback(|v: bool| Msg::PersonalClearAliasChanged(v))),
        )),
    );

    let preview_path = app
        .personal
        .source_path
        .as_deref()
        .unwrap_or(&app.personal.saved_avatar_path);
    let avatar_preview = cached_image(preview_path);
    let preview_image = |size: f64| -> View {
        if let Some(encoded) = &avatar_preview {
            Border::new()
                .width(size)
                .height(size)
                .corner_radius(CornerRadius::uniform(6.0))
                .border_brush(ThemeBrush::CardStroke)
                .border_thickness(Thickness::uniform(1.0))
                .content(
                    Image::new()
                        .source_data(encoded.clone())
                        .width(size)
                        .height(size)
                        .stretch(Stretch::UniformToFill),
                )
                .into()
        } else {
            Border::new()
                .width(size)
                .height(size)
                .corner_radius(CornerRadius::uniform(6.0))
                .background(ThemeBrush::SolidBackground)
                .border_brush(ThemeBrush::CardStroke)
                .border_thickness(Thickness::uniform(1.0))
                .content(
                    FontIcon::new()
                        .glyph("\u{E77B}")
                        .font_size((size * 0.4).max(14.0))
                        .opacity(0.4)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .vertical_alignment(VerticalAlignment::Center),
                )
                .into()
        }
    };

    let avatar_card = card(
        StackPanel::new().spacing(12.0).children((
            section_title(&t("Personal_AvatarImage")),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .on_click(ctx.message(Msg::PersonalPickAvatar))
                        .content(icon_button("\u{E8B9}", &t("Personal_ChooseImage"))),
                    Button::new()
                        .on_click(ctx.message(Msg::PersonalSaveAvatar))
                        .is_enabled(app.personal.source_path.is_some())
                        .content(icon_button("\u{E74E}", &t("Personal_SaveAvatar"))),
                    Button::new()
                        .on_click(ctx.message(Msg::PersonalClearAvatar))
                        .is_enabled(app.personal.source_path.is_some())
                        .content(t("Common_Clear")),
                )),
            caption(
                &app.personal
                    .source_path
                    .as_ref()
                    .map(|p| tf("Personal_Selected_Format", &[p.display().to_string()]))
                    .unwrap_or_else(|| t("Personal_AvatarHint")),
            ),
            TextBlock::new()
                .text(t("Personal_LivePreview"))
                .font_size(12.5)
                .font_weight(FontWeight::MEDIUM),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(16.0)
                .vertical_alignment(VerticalAlignment::Bottom)
                .children((
                    StackPanel::new().spacing(4.0).children((preview_image(148.0), caption(&tf("Personal_PreviewLabel_Format", &["148".into(), "148".into()])))),
                    StackPanel::new().spacing(4.0).children((preview_image(64.0), caption(&tf("Personal_PreviewLabel_Format", &["64".into(), "64".into()])))),
                    StackPanel::new().spacing(4.0).children((preview_image(32.0), caption(&tf("Personal_PreviewLabel_Format", &["32".into(), "32".into()])))),
                )),
        )),
    );

    let cols = Grid::new()
        .columns([GridLength::STAR, GridLength::STAR])
        .column_spacing(16.0)
        .children((profile_card.grid_column(0), avatar_card.grid_column(1)));

    page_container((header, cols))
}
