//! Steam Profile Personalization & Avatar editor (theme-aware WinUI 3).

use crate::i18n::t;
use crate::winui::style::*;
use crate::winui::{CalovoWinUi, Msg};
use std::rc::Rc;
use windows_reactor::*;

pub fn view(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let header = page_header(
        &t("Nav_Personalization"),
        "Customize your Steam nickname, real name, bio, and avatar. Settings save automatically.",
        Some(
            Button::new()
                .style(ButtonStyle::Accent)
                .is_enabled(!app.busy)
                .on_click(ctx.message(Msg::ApplyPersonalization))
                .content(icon_button("\u{E768}", &t("Login_Personalize")))
                .into(),
        ),
    );

    let name_len = app.personal.persona_name.chars().count();
    let profile_card = card(
        StackPanel::new().spacing(12.0).children((
            section_title("Profile Details"),
            Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .children((
                    TextBlock::new()
                        .text("Nickname")
                        .font_size(13.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(0),
                    caption(&format!("{name_len}/64"))
                        .grid_column(1),
                )),
            TextBox::new()
                .placeholder_text("Enter display nickname")
                .text(&app.personal.persona_name)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::PersonalNameChanged(v.to_string()))),
            TextBox::new()
                .header("Real Name")
                .placeholder_text("Optional real name")
                .text(&app.personal.real_name)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::PersonalRealNameChanged(v.to_string()))),
            TextBox::new()
                .header("Summary / Bio")
                .placeholder_text("Optional profile bio")
                .text(&app.personal.summary)
                .accepts_return(true)
                .text_wrapping(TextWrapping::Wrap)
                .min_height(96.0)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::PersonalSummaryChanged(v.to_string()))),
            ToggleSwitch::new()
                .header("Clear alias history on personalize")
                .on_content("Enabled")
                .off_content("Disabled")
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
            section_title("Avatar Image"),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .on_click(ctx.message(Msg::PersonalPickAvatar))
                        .content(icon_button("\u{E8B9}", "Choose Image")),
                    Button::new()
                        .on_click(ctx.message(Msg::PersonalSaveAvatar))
                        .is_enabled(app.personal.source_path.is_some())
                        .content(icon_button("\u{E74E}", "Save 512×512 JPEG")),
                    Button::new()
                        .on_click(ctx.message(Msg::PersonalClearAvatar))
                        .is_enabled(app.personal.source_path.is_some())
                        .content("Clear"),
                )),
            caption(
                &app.personal
                    .source_path
                    .as_ref()
                    .map(|p| format!("Selected: {}", p.display()))
                    .unwrap_or_else(|| "Supports PNG, JPG, BMP, and WebP. Saved as a square 512×512 JPEG.".into()),
            ),
            TextBlock::new()
                .text("Live Preview (184px / 64px / 32px)")
                .font_size(12.5)
                .font_weight(FontWeight::MEDIUM),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(16.0)
                .vertical_alignment(VerticalAlignment::Bottom)
                .children((
                    StackPanel::new().spacing(4.0).children((preview_image(148.0), caption("184×184"))),
                    StackPanel::new().spacing(4.0).children((preview_image(64.0), caption("64×64"))),
                    StackPanel::new().spacing(4.0).children((preview_image(32.0), caption("32×32"))),
                )),
        )),
    );

    let cols = Grid::new()
        .columns([GridLength::STAR, GridLength::STAR])
        .column_spacing(16.0)
        .children((profile_card.grid_column(0), avatar_card.grid_column(1)));

    Border::new()
        .padding(Thickness::uniform(24.0))
        .content(StackPanel::new().spacing(16.0).children((header, cols)))
        .into()
}
