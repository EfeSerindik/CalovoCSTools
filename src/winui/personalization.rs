//! Account Customization page: build a Steam profile preset (nickname, real
//! name, bio, avatar, name-history cleanup) and apply it to the account that is
//! currently loaded on the Login page.

use crate::i18n::{t, tf};
use crate::profile::SteamProfileApplyResult;
use crate::winui::style::*;
use crate::winui::{CalovoWinUi, Msg};
use std::path::Path;
use std::rc::Rc;
use windows_reactor::*;

const NICKNAME_MAX: usize = 64;
const REAL_NAME_MAX: usize = 128;
const SUMMARY_MAX: usize = 2000;

pub fn view(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let state = &app.customization;
    let has_token = !app.effective_login_token().trim().is_empty();
    let has_changes = !state.persona_name.trim().is_empty()
        || !state.real_name.trim().is_empty()
        || !state.summary.trim().is_empty()
        || state.saved_avatar_path.exists()
        || state.clear_alias;

    let header = page_header(
        &tr("Nav_AccountCustomization", &t("Nav_Personalization")),
        &tr(
            "Personal_Subtitle",
            "Customize your Steam nickname, real name, bio and avatar, then apply them to the account loaded on the Login page. Changes save automatically.",
        ),
        Some(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((
                    Button::new()
                        .on_click(ctx.message(Msg::CustomizationResetFields))
                        .is_enabled(!app.busy)
                        .content(icon_button("\u{E777}", &tr("Personal_Reset", "Reset fields"))),
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .is_enabled(!app.busy && has_changes)
                        .on_click(ctx.message(Msg::ApplyAccountCustomization))
                        .content(icon_button(
                            "\u{E768}",
                            &tr("Personal_ApplyButton", "Apply to account"),
                        )),
                ))
                .into(),
        ),
    );

    let target_card = build_target_card(app, has_token, has_changes);
    let mut children: Vec<View> = vec![header, target_card.into()];

    if let Some(result) = &state.last_result {
        children.push(build_result_card(result).into());
    }

    let profile_card = build_profile_card(app, ctx);
    let avatar_card = build_avatar_card(app, ctx);
    let columns = Grid::new()
        .columns([GridLength::Star(1.1), GridLength::Star(1.0)])
        .column_spacing(16.0)
        .children((profile_card.grid_column(0), avatar_card.grid_column(1)));
    children.push(columns.into());

    children.push(build_presets_card(app, ctx).into());

    page_container(children)
}

fn build_target_card(app: &CalovoWinUi, has_token: bool, has_changes: bool) -> Border {
    let target = app.current_login_history_item();
    let state = &app.customization;

    let source_path = state
        .source_path
        .as_deref()
        .unwrap_or(&state.saved_avatar_path);
    let preview = cached_image(source_path);
    let avatar: View = if let Some(encoded) = preview {
        Border::new()
            .width(58.0)
            .height(58.0)
            .corner_radius(CornerRadius::uniform(29.0))
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(Thickness::uniform(1.0))
            .content(
                Image::new()
                    .source_data(encoded)
                    .width(58.0)
                    .height(58.0)
                    .stretch(Stretch::UniformToFill),
            )
            .into()
    } else {
        avatar_view(None, &state.persona_name, 58.0)
    };

    let (name, detail) = match target {
        Some(item) => {
            let display = item
                .persona_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&item.account_name);
            (
                display.to_string(),
                format!(
                    "{}  •  SteamID64 {}",
                    item.account_name,
                    if item.steam_id.trim().is_empty() {
                        "—"
                    } else {
                        item.steam_id.trim()
                    }
                ),
            )
        }
        None => (
            "No account loaded".to_string(),
            "Load an EYA token on the Login page to apply changes.".to_string(),
        ),
    };

    let status_badge: View = if !has_token {
        badge("Login token required", ACCENT_WARNING).into()
    } else if !has_changes {
        badge("No changes yet", ACCENT_MUTED).into()
    } else {
        badge("Ready to apply", ACCENT_SUCCESS).into()
    };

    card(
        Grid::new()
            .columns([GridLength::Auto, GridLength::STAR, GridLength::Auto])
            .column_spacing(12.0)
            .children((
                Border::new().grid_column(0).content(avatar),
                StackPanel::new().spacing(2.0).vertical_alignment(VerticalAlignment::Center).grid_column(1).children((
                    caption("Target account (from Login page)"),
                    TextBlock::new()
                        .text(name)
                        .font_size(15.0)
                        .font_weight(FontWeight::SEMI_BOLD),
                    caption(&detail),
                )),
                Border::new()
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(2)
                    .content(status_badge),
            )),
    )
}

fn build_profile_card(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> Border {
    let st = &app.customization;
    let name_len = st.persona_name.chars().count();
    let real_len = st.real_name.chars().count();
    let summary_len = st.summary.chars().count();

    let counter_row = |label: &str, count: usize, max: usize| -> Grid {
        Grid::new()
            .columns([GridLength::STAR, GridLength::Auto])
            .children((
                TextBlock::new()
                    .text(label)
                    .font_size(13.0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(0),
                caption(&format!("{count}/{max}")).grid_column(1),
            ))
    };

    let avatar_note: View = if st.source_path.as_ref().is_some_and(|p| p != &st.saved_avatar_path) {
        InfoBar::new()
            .severity(InfoBarSeverity::Warning)
            .is_open(true)
            .is_closable(false)
            .title(tr("Personal_AvatarNotSavedTitle", "Avatar not saved yet"))
            .message(tr(
                "Personal_AvatarNotSaved",
                "The selected image has not been converted yet. Click Save 512×512 JPEG in the avatar card so it is included when you apply.",
            ))
            .into()
    } else {
        Border::new().height(0.0).into()
    };

    card(
        StackPanel::new().spacing(12.0).children((
            section_title(&t("Personal_ProfileDetails")),
            caption(&tr(
                "Personal_EmptyHint",
                "Leave a field empty to keep the current value on Steam. Everything is stored locally until you apply.",
            )),
            counter_row(&t("Personal_Nickname"), name_len, NICKNAME_MAX),
            TextBox::new()
                .placeholder_text(t("Personal_Nickname_Placeholder"))
                .text(&st.persona_name)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::CustomizationNameChanged(v.to_string()))),
            counter_row(&t("Personal_RealName"), real_len, REAL_NAME_MAX),
            TextBox::new()
                .placeholder_text(t("Personal_RealName_Placeholder"))
                .text(&st.real_name)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::CustomizationRealNameChanged(v.to_string()))),
            counter_row(&t("Personal_Summary"), summary_len, SUMMARY_MAX),
            TextBox::new()
                .placeholder_text(t("Personal_Summary_Placeholder"))
                .text(&st.summary)
                .accepts_return(true)
                .text_wrapping(TextWrapping::Wrap)
                .min_height(110.0)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::CustomizationSummaryChanged(v.to_string()))),
            ToggleSwitch::new()
                .header(t("Personal_ClearAlias"))
                .on_content(t("Common_Enabled"))
                .off_content(t("Common_Disabled"))
                .is_on(st.clear_alias)
                .on_toggled(ctx.callback(|v: bool| Msg::CustomizationClearAliasChanged(v))),
            caption(&t("Personalization_Alias_Desc")),
            avatar_note,
        )),
    )
}

fn build_avatar_card(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> Border {
    let st = &app.customization;
    let preview_path = st
        .source_path
        .as_deref()
        .filter(|p| p.exists())
        .unwrap_or(&st.saved_avatar_path);
    let avatar_preview = cached_image(preview_path);
    let preview_image = |size: f64| -> View {
        if let Some(encoded) = &avatar_preview {
            Border::new()
                .width(size)
                .height(size)
                .corner_radius(CornerRadius::uniform(8.0))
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
                .corner_radius(CornerRadius::uniform(8.0))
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

    let has_source = st.source_path.as_deref().is_some_and(Path::exists);
    let has_saved = st.source_path.is_some() || st.saved_avatar_path.exists();
    let previews = StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(16.0)
        .vertical_alignment(VerticalAlignment::Bottom)
        .children((
            StackPanel::new()
                .spacing(4.0)
                .children((preview_image(148.0), caption(&tf("Personal_PreviewLabel_Format", &["148".into(), "148".into()])))),
            StackPanel::new()
                .spacing(4.0)
                .children((preview_image(64.0), caption(&tf("Personal_PreviewLabel_Format", &["64".into(), "64".into()])))),
            StackPanel::new()
                .spacing(4.0)
                .children((preview_image(32.0), caption(&tf("Personal_PreviewLabel_Format", &["32".into(), "32".into()])))),
        ));

    let hint = st
        .source_path
        .as_ref()
        .map(|p| tf("Personal_Selected_Format", &[p.display().to_string()]))
        .unwrap_or_else(|| t("Personal_AvatarHint"));

    card(
        StackPanel::new().spacing(12.0).children((
            section_title(&t("Personal_AvatarImage")),
            caption(&t("Personal_AvatarHint")),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .on_click(ctx.message(Msg::CustomizationPickAvatar))
                        .content(icon_button("\u{E8B9}", &t("Personal_ChooseImage"))),
                    Button::new()
                        .on_click(ctx.message(Msg::CustomizationSaveAvatar))
                        .is_enabled(has_source)
                        .content(icon_button("\u{E74E}", &t("Personal_SaveAvatar"))),
                    Button::new()
                        .on_click(ctx.message(Msg::CustomizationRemoveAvatar))
                        .is_enabled(has_saved)
                        .content(icon_button("\u{E74D}", &tr("Personal_RemoveAvatar", "Remove"))),
                )),
            caption(&hint),
            TextBlock::new()
                .text(t("Personal_LivePreview"))
                .font_size(12.5)
                .font_weight(FontWeight::MEDIUM),
            previews,
            caption(&tr(
                "Personal_ResizeHint",
                "Images are center-cropped to a square and resized with Lanczos filtering to 512×512 JPEG for Steam.",
            )),
        )),
    )
}

fn build_presets_card(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> Border {
    let presets = &app.settings.customization_presets;
    let mut rows: Vec<View> = Vec::new();
    for (idx, preset) in presets.iter().enumerate() {
        let mut parts: Vec<String> = Vec::new();
        if !preset.persona_name.trim().is_empty() {
            parts.push(format!("nick: {}", preset.persona_name.trim()));
        }
        if !preset.real_name.trim().is_empty() {
            parts.push(format!("name: {}", preset.real_name.trim()));
        }
        if !preset.summary.trim().is_empty() {
            let chars = preset.summary.chars().count();
            parts.push(format!("bio: {chars} chars"));
        }
        let summary = if parts.is_empty() {
            "Empty preset".to_string()
        } else {
            parts.join("  •  ")
        };
        let inner = Grid::new()
            .columns([GridLength::STAR, GridLength::Auto, GridLength::Auto])
            .column_spacing(8.0)
            .children((
                StackPanel::new().spacing(1.0).vertical_alignment(VerticalAlignment::Center).grid_column(0).children((
                    TextBlock::new()
                        .text(&preset.name)
                        .font_size(13.0)
                        .font_weight(FontWeight::SEMI_BOLD),
                    caption(&summary),
                )),
                Button::new()
                    .on_click(ctx.message(Msg::CustomizationApplyPreset(idx)))
                    .content(icon_button("\u{E8E5}", &tr("Personal_PresetLoad", "Load")))
                    .grid_column(1),
                Button::new()
                    .on_click(ctx.message(Msg::CustomizationDeletePreset(idx)))
                    .content(FontIcon::new().glyph("\u{E74D}").font_size(13.0).foreground(ACCENT_DANGER))
                    .grid_column(2),
            ));
        rows.push(compact_card(inner).into());
    }
    if rows.is_empty() {
        rows.push(
            caption(&tr(
                "Personal_NoPresets",
                "No saved presets yet. Type a name and save the current fields to reuse them later.",
            ))
            .into(),
        );
    }

    let save_row = Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .column_spacing(8.0)
        .children((
            TextBox::new()
                .placeholder_text(tr("Personal_PresetNamePlaceholder", "Preset name (e.g. Main account)"))
                .text(&app.customization.preset_name)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::CustomizationPresetNameChanged(v.to_string())))
                .grid_column(0),
            Button::new()
                .style(ButtonStyle::Accent)
                .vertical_alignment(VerticalAlignment::Bottom)
                .on_click(ctx.message(Msg::CustomizationSavePreset))
                .content(icon_button("\u{E74E}", &tr("Personal_SavePreset", "Save preset")))
                .grid_column(1),
        ));

    card(
        StackPanel::new().spacing(10.0).children((
            section_title(&tr("Personal_Presets", "Profile Presets")),
            caption(&tr(
                "Personal_PresetsHint",
                "Save the current nickname, real name and bio as a preset, then load it whenever you switch accounts. Presets are stored locally in settings.json.",
            )),
            save_row,
            StackPanel::new().spacing(6.0).children(rows),
        )),
    )
}

fn build_result_card(result: &Result<SteamProfileApplyResult, String>) -> Border {
    match result {
        Err(error) => card(
            StackPanel::new().spacing(6.0).children((
                section_title(&tr("Personal_LastResult", "Last apply result")),
                InfoBar::new()
                    .severity(InfoBarSeverity::Error)
                    .is_open(true)
                    .is_closable(false)
                    .title(tr("Personal_ApplyFailedTitle", "Customization failed"))
                    .message(error.as_str()),
            )),
        ),
        Ok(res) => {
            let full = res.is_full_success();
            let mut rows: Vec<View> = Vec::new();
            let mut step_row = |label: &str, requested: bool, ok: bool, error: Option<&String>| {
                let (text, color) = if !requested {
                    ("Not requested".to_string(), ACCENT_MUTED)
                } else if ok {
                    ("Applied".to_string(), ACCENT_SUCCESS)
                } else {
                    (
                        error
                            .cloned()
                            .unwrap_or_else(|| "Failed".to_string()),
                        ACCENT_DANGER,
                    )
                };
                rows.push(kv_row(label, &text, Some(color)).into());
            };
            step_row(
                "Profile (nickname / name / bio)",
                res.profile_requested,
                res.profile_applied,
                res.profile_error.as_ref(),
            );
            step_row(
                "Avatar upload",
                res.avatar_requested,
                res.avatar_applied,
                res.avatar_error.as_ref(),
            );
            step_row(
                "Clear name history",
                res.alias_clear_requested,
                res.aliases_cleared,
                res.alias_clear_error.as_ref(),
            );
            card(
                StackPanel::new().spacing(8.0).children((
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(8.0)
                        .children((
                            section_title(&tr("Personal_LastResult", "Last apply result")),
                            badge(
                                if full { "All changes applied" } else { "Partially applied" },
                                if full { ACCENT_SUCCESS } else { ACCENT_WARNING },
                            ),
                        )),
                    StackPanel::new().spacing(5.0).children(rows),
                )),
            )
        }
    }
}
