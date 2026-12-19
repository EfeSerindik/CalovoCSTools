//! Account History page (Search, Filters, Groups, Batch Actions, Import, White Import, Detail Panel).

use crate::account_history::{
    get_account_key, HistoryAccountFilter, HistoryBooleanFilter, HistoryScoreFilter,
};
use crate::i18n::{t, tf};
use crate::util::{
    format_cooldown_countdown_text, format_date_time, format_gc_vac_text, format_player_level_text,
};
use crate::winui::style::*;
use crate::winui::{CalovoWinUi, Msg};
use std::rc::Rc;
use windows_reactor::*;

pub fn view(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let header = page_header(
        &t("Nav_History"),
        &tf("History_Subtitle_Format", &[app.history.len().to_string()]),
        Some(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(6.0)
                .children((
                    Button::new()
                        .on_click(ctx.message(Msg::HistoryRefreshProfiles))
                        .is_enabled(!app.busy && !app.history.is_empty())
                        .content(icon_button("\u{E72C}", &t("Common_Refresh"))),
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .on_click(ctx.message(Msg::HistoryQueryAll))
                        .is_enabled(!app.busy && !app.history.is_empty())
                        .content(icon_button("\u{E9D9}", &t("History_QueryAll_Button"))),
                    Button::new()
                        .on_click(ctx.message(Msg::HistoryOpenImport))
                        .is_enabled(!app.busy)
                        .content(icon_button("\u{E8B5}", &t("History_Import"))),
                    Button::new()
                        .on_click(ctx.message(Msg::HistoryOpenWhiteImport))
                        .is_enabled(!app.busy)
                        .content(icon_button("\u{E77B}", &t("History_WhiteImport"))),
                ))
                .into(),
        ),
    );

    // Search & secondary toolbar
    let mut group_labels = vec![t("History_Group_Filter_All"), t("History_Group_Filter_Ungrouped")];
    for g in &app.groups {
        group_labels.push(g.name.clone());
    }
    let toolbar = card(
        StackPanel::new().spacing(10.0).children((
            Grid::new()
                .columns([GridLength::STAR, GridLength::Pixel(190.0), GridLength::Auto])
                .column_spacing(8.0)
                .children((
                    TextBox::new()
                        .placeholder_text(t("History_Search_Placeholder"))
                        .text(&app.history_ui.search)
                        .on_text_changed(ctx.callback(|v: Rc<str>| Msg::HistorySearchChanged(v.to_string())))
                        .grid_column(0),
                    ComboBox::new()
                        .items_source(group_labels)
                        .selected_index(Some(app.history_ui.group_filter_idx))
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .on_selection_changed(ctx.callback(|i: Option<usize>| Msg::HistoryGroupFilterChanged(i.unwrap_or(0))))
                        .grid_column(1),
                    Button::new()
                        .on_click(ctx.message(Msg::HistoryOpenGroups))
                        .content(icon_button("\u{E8B7}", &t("History_Groups")))
                        .grid_column(2),
                )),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((
                    Button::new()
                        .on_click(ctx.message(Msg::HistorySelectAllFiltered))
                        .content(icon_button("\u{E8FB}", &t("History_SelectAll_Button"))),
                    Button::new()
                        .on_click(ctx.message(Msg::HistoryRequestClearInvalid))
                        .is_enabled(!app.busy && !app.history.is_empty())
                        .content(icon_button("\u{E721}", &t("History_ClearInvalid_Button"))),
                    Button::new()
                        .on_click(ctx.message(Msg::HistoryRequestClearAll))
                        .is_enabled(!app.busy && !app.history.is_empty())
                        .content(icon_button("\u{E74D}", &t("History_ClearAll"))),
                )),
        )),
    );

    let filters_expander = Expander::new()
        .header(TextBlock::new().text(t("History_AdvancedFilters")))
        .horizontal_alignment(HorizontalAlignment::Stretch)
        .content(
            StackPanel::new().spacing(10.0).children((
                Grid::new()
                    .columns([GridLength::STAR, GridLength::STAR, GridLength::STAR])
                    .column_spacing(10.0)
                    .children((
                        ComboBox::new()
                            .header(t("History_Detail_Label_Vac"))
                            .items_source([
                                t("History_Filter_All"), t("History_Filter_Clean"),
                                t("History_Filter_Banned"), t("History_Filter_Unknown"),
                            ])
                            .selected_index(Some(app.history_ui.vac_idx))
                            .horizontal_alignment(HorizontalAlignment::Stretch)
                            .on_selection_changed(ctx.callback(|i: Option<usize>| Msg::HistoryVacFilter(i.unwrap_or(0))))
                            .grid_column(0),
                        ComboBox::new()
                            .header(t("History_Filter_Region"))
                            .items_source([
                                t("History_Filter_All"), t("History_Filter_China"),
                                t("History_Filter_Global"), t("History_Filter_Unknown"),
                            ])
                            .selected_index(Some(app.history_ui.china_idx))
                            .horizontal_alignment(HorizontalAlignment::Stretch)
                            .on_selection_changed(ctx.callback(|i: Option<usize>| Msg::HistoryChinaFilter(i.unwrap_or(0))))
                            .grid_column(1),
                        ComboBox::new()
                            .header(t("History_Filter_ScoreStatus"))
                            .items_source([
                                t("History_Filter_All"), t("History_Filter_HasScore"),
                                t("History_Filter_NoScore"), t("History_Filter_Unknown"),
                            ])
                            .selected_index(Some(app.history_ui.score_idx))
                            .horizontal_alignment(HorizontalAlignment::Stretch)
                            .on_selection_changed(ctx.callback(|i: Option<usize>| Msg::HistoryScoreFilter(i.unwrap_or(0))))
                            .grid_column(2),
                    )),
                Grid::new()
                    .columns([GridLength::Pixel(160.0), GridLength::Pixel(160.0), GridLength::Auto])
                    .column_spacing(10.0)
                    .children((
                        TextBox::new()
                            .header(t("History_Filter_MinPremier"))
                            .placeholder_text("0")
                            .text(&app.history_ui.min_score)
                            .on_text_changed(ctx.callback(|v: Rc<str>| Msg::HistoryMinScore(v.to_string())))
                            .grid_column(0),
                        TextBox::new()
                            .header(t("History_Filter_MaxPremier"))
                            .placeholder_text("35000")
                            .text(&app.history_ui.max_score)
                            .on_text_changed(ctx.callback(|v: Rc<str>| Msg::HistoryMaxScore(v.to_string())))
                            .grid_column(1),
                        Button::new()
                            .vertical_alignment(VerticalAlignment::Bottom)
                            .on_click(ctx.message(Msg::HistoryResetFilters))
                            .content(t("History_Filter_Reset"))
                            .grid_column(2),
                    )),
            )),
        );

    let filtered = filtered_indices(app);

    let batch_bar: View = if !app.history_ui.checked.is_empty() {
        let group_names: Vec<String> = app.groups.iter().map(|g| g.name.clone()).collect();
        let group_picker = if group_names.is_empty() {
            View::from(caption(&t("History_Batch_NoGroups")))
        } else {
            let idx = app.history_ui.group_assign_idx.min(group_names.len() - 1);
            View::from(
                ComboBox::new()
                    .items_source(group_names)
                    .selected_index(Some(idx))
                    .width(170.0)
                    .on_selection_changed(ctx.callback(|i: Option<usize>| {
                        Msg::HistoryGroupAssignIdxChanged(i.unwrap_or(0))
                    })),
            )
        };
        let assign_idx = app.history_ui.group_assign_idx.min(app.groups.len().saturating_sub(1));
        let can_assign = !app.groups.is_empty();
        compact_card(
            StackPanel::new().spacing(8.0).children((
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        TextBlock::new()
                            .text(tf("Common_Selected_Format", &[app.history_ui.checked.len().to_string()]))
                            .font_weight(FontWeight::SEMI_BOLD)
                            .vertical_alignment(VerticalAlignment::Center),
                        Button::new()
                            .on_click(ctx.message(Msg::HistoryClearSelection))
                            .content(t("History_Button_Clear")),
                        Button::new()
                            .on_click(ctx.message(Msg::HistoryQueryChecked))
                            .is_enabled(!app.busy)
                            .content(t("History_Batch_QuerySelected")),
                        Button::new()
                            .on_click(ctx.message(Msg::HistoryExportChecked))
                            .content(icon_button("\u{E8C8}", &t("History_Button_Export"))),
                        Button::new()
                            .on_click(ctx.message(Msg::HistoryRequestDeleteChecked))
                            .content(icon_button("\u{E74D}", &t("History_Button_Delete"))),
                    )),
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .children((
                        group_picker,
                        Button::new()
                            .is_enabled(can_assign)
                            .on_click(ctx.message(Msg::HistorySetGroup(assign_idx, true)))
                            .content(t("History_Batch_AddToGroup")),
                        Button::new()
                            .is_enabled(can_assign)
                            .on_click(ctx.message(Msg::HistorySetGroup(assign_idx, false)))
                            .content(t("History_Batch_RemoveFromGroup")),
                    )),
            )),
        )
        .into()
    } else {
        Border::new().height(0.0).into()
    };

    let list_view: View = if filtered.is_empty() {
        let empty_title = if app.history.is_empty() {
            t("History_Empty_None")
        } else {
            t("History_Empty_NoMatch")
        };
        empty_state("\u{E77B}", &empty_title, &t("History_Empty_Hint"))
    } else {
        let mut rows: Vec<View> = Vec::with_capacity(filtered.len());
        for idx in &filtered {
            let item = &app.history[*idx];
            let key = get_account_key(item);
            let key_lower = key.to_lowercase();
            let is_checked = app.history_ui.checked.contains(&key_lower);
            let is_selected = app.history_ui.selected_key.as_deref() == Some(key_lower.as_str());
            let title = item
                .persona_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&item.account_name);

            let mut badges: Vec<View> = Vec::new();
            if let Some(score) = item.premier_score {
                if score > 0 {
                    badges.push(badge(&format!("{score}"), ACCENT_INFO).into());
                }
            }
            if let Some(lvl) = item.cs_player_level {
                if lvl > 0 {
                    badges.push(badge(&format!("Lv.{lvl}"), ACCENT_MUTED).into());
                }
            }
            match item.gc_vac_banned {
                Some(true) => badges.push(badge("VAC BANNED", ACCENT_DANGER).into()),
                Some(false) => badges.push(badge(&t("History_Badge_Clean"), ACCENT_SUCCESS).into()),
                None => {}
            }
            if item.cs2_is_china == Some(true) {
                badges.push(badge(&t("History_Badge_China"), ACCENT_WARNING).into());
            }
            if let Some(rem) = item.remaining_cooldown_seconds() {
                if rem > 0 {
                    badges.push(
                        badge(
                            &format_cooldown_countdown_text(Some(rem), item.cooldown_reason, "Cooldown"),
                            ACCENT_WARNING,
                        )
                        .into(),
                    );
                }
            }

            let k_check = key_lower.clone();
            let k_sel = key_lower.clone();
            let k_login = key_lower.clone();
            let k_del = key_lower.clone();
            let export_line = format!("{}----{}", item.account_name, item.steam_token);

            let inner = Grid::new()
                .columns([GridLength::Auto, GridLength::Auto, GridLength::STAR, GridLength::Auto])
                .column_spacing(10.0)
                .children((
                    CheckBox::new()
                        .is_checked(Some(is_checked))
                        .on_is_checked_changed(ctx.callback(move |v: Option<bool>| Msg::HistoryToggleCheck(k_check.clone(), v.unwrap_or(false))))
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(0),
                    Border::new()
                        .grid_column(1)
                        .vertical_alignment(VerticalAlignment::Center)
                        .content(avatar_view(item.avatar_path.as_deref(), title, 42.0)),
                    StackPanel::new().spacing(3.0).grid_column(2).children((
                        Button::new()
                            .style(ButtonStyle::TextLink)
                            .padding(Thickness::uniform(0.0))
                            .on_click(ctx.message(Msg::HistorySelect(k_sel)))
                            .content(TextBlock::new().text(title).font_size(14.0).font_weight(FontWeight::SEMI_BOLD)),
                        caption(&format!("{}  •  {}  •  {}", item.account_name, item.steam_id, format_date_time(item.last_login_at))),
                        if !badges.is_empty() {
                            View::from(StackPanel::new().orientation(Orientation::Horizontal).spacing(5.0).children(badges))
                        } else {
                            View::from(Border::new().height(0.0))
                        },
                    )),
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(4.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(3)
                        .children((
                            Button::new()
                                .style(ButtonStyle::Accent)
                                .is_enabled(!app.busy)
                                .on_click(ctx.message(Msg::HistoryQuickLogin(k_login)))
                                .content(FontIcon::new().glyph("\u{E768}").font_size(13.5))
                                .tooltip(t("History_Tip_QuickLogin")),
                            Button::new()
                                .on_click(ctx.message(Msg::CopyText(export_line, t("History_Copied"))))
                                .content(FontIcon::new().glyph("\u{E8C8}").font_size(13.5))
                                .tooltip(t("History_Tip_Copy")),
                            Button::new()
                                .on_click(ctx.message(Msg::HistoryRequestDeleteOne(k_del)))
                                .content(FontIcon::new().glyph("\u{E74D}").font_size(13.5).foreground(ACCENT_DANGER))
                                .tooltip(t("History_Tip_Delete")),
                        )),
                ));

            rows.push(if is_selected { selected_card(inner).into() } else { compact_card(inner).into() });
        }
        StackPanel::new().spacing(8.0).children(rows).into()
    };

    let detail_panel = build_detail_panel(app, ctx);

    let split = Grid::new()
        .columns([GridLength::Star(1.65), GridLength::Pixel(320.0)])
        .column_spacing(16.0)
        .children((
            StackPanel::new().spacing(10.0).grid_column(0).children((batch_bar, list_view)),
            Border::new().grid_column(1).content(detail_panel),
        ));

    page_container((
        header,
        toolbar,
        filters_expander,
        caption(&tf("History_Showing_Format", &[filtered.len().to_string(), app.history.len().to_string()])),
        split,
    ))
}

fn cooldown_row(item: &crate::models::SteamAccountHistoryItem) -> Grid {
    let remaining = item.remaining_cooldown_seconds();
    let active = remaining.is_some_and(|s| s > 0);
    let text = match remaining {
        Some(s) => format_cooldown_countdown_text(Some(s), item.cooldown_reason, "—"),
        None => "—".to_string(),
    };
    kv_row(
        "VAC Live Cooldown",
        &text,
        if active { Some(ACCENT_WARNING) } else { None },
    )
}

fn build_detail_panel(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let Some(sel_key) = app.history_ui.selected_key.as_deref() else {
        return card(caption(&t("History_Detail_SelectHint"))).into();
    };
    let Some(item) = app.history.iter().find(|i| get_account_key(i).eq_ignore_ascii_case(sel_key)) else {
        return card(caption(&t("History_Detail_SelectHint"))).into();
    };

    let name = item.persona_name.as_deref().unwrap_or(&item.account_name);
    let k_load = get_account_key(item).to_lowercase();
    let k_query = k_load.clone();

    card(
        StackPanel::new().spacing(10.0).children((
            Border::new()
                .horizontal_alignment(HorizontalAlignment::Center)
                .content(avatar_view(item.avatar_path.as_deref(), name, 76.0)),
            TextBlock::new()
                .text(name)
                .font_size(17.0)
                .font_weight(FontWeight::SEMI_BOLD)
                .horizontal_alignment(HorizontalAlignment::Center),
            Border::new().height(1.0).background(ThemeBrush::CardStroke),
            kv_row(&t("History_Detail_Label_Account"), &item.account_name, None),
            kv_row(&t("History_Detail_Label_SteamId"), &item.steam_id, None),
            kv_row(&t("History_Detail_Label_LastLogin"), &format_date_time(item.last_login_at), None),
            kv_row(&t("History_Detail_Label_CsLevel"), &format_player_level_text(item.cs_player_level, "—"), None),
            kv_row(&t("History_Detail_Label_Vac"), &format_gc_vac_text(item.gc_vac_banned.map(|b| if b { 1 } else { 0 }), "—"), match item.gc_vac_banned {
                Some(true) => Some(ACCENT_DANGER),
                Some(false) => Some(ACCENT_SUCCESS),
                None => None,
            }),
            cooldown_row(item),
            TextBox::new()
                .header(t("History_Detail_Label_Note"))
                .placeholder_text(t("History_Detail_NotePlaceholder"))
                .text(&app.history_ui.note_draft)
                .accepts_return(true)
                .text_wrapping(TextWrapping::Wrap)
                .min_height(76.0)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::HistoryNoteChanged(v.to_string()))),
            Button::new()
                .on_click(ctx.message(Msg::HistorySaveNote))
                .horizontal_alignment(HorizontalAlignment::Stretch)
                .content(icon_button("\u{E74E}", &t("History_Detail_SaveNote"))),
            Grid::new()
                .columns([GridLength::STAR, GridLength::STAR])
                .column_spacing(8.0)
                .children((
                    Button::new()
                        .on_click(ctx.message(Msg::HistoryQuerySingle(k_query)))
                        .is_enabled(!app.busy)
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .content(t("History_Detail_Query"))
                        .grid_column(0),
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .on_click(ctx.message(Msg::HistoryLoadIntoLogin(k_load)))
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .content(t("History_Detail_LoadLogin"))
                        .grid_column(1),
                )),
        )),
    )
    .into()
}

pub fn filtered_indices(app: &CalovoWinUi) -> Vec<usize> {
    let q = app.history_ui.search.trim().to_lowercase();
    let vac = match app.history_ui.vac_idx {
        1 => HistoryBooleanFilter::No,
        2 => HistoryBooleanFilter::Yes,
        3 => HistoryBooleanFilter::Unknown,
        _ => HistoryBooleanFilter::All,
    };
    let china = match app.history_ui.china_idx {
        1 => HistoryBooleanFilter::Yes,
        2 => HistoryBooleanFilter::No,
        3 => HistoryBooleanFilter::Unknown,
        _ => HistoryBooleanFilter::All,
    };
    let score = match app.history_ui.score_idx {
        1 => HistoryScoreFilter::HasScore,
        2 => HistoryScoreFilter::NoScore,
        3 => HistoryScoreFilter::Unknown,
        _ => HistoryScoreFilter::All,
    };
    let min_score = app.history_ui.min_score.trim().parse::<i32>().ok();
    let max_score = app.history_ui.max_score.trim().parse::<i32>().ok();
    let filter = HistoryAccountFilter::new(vac, china, score, min_score, max_score);

    app.history
        .iter()
        .enumerate()
        .filter(|(_, item)| {
            if !filter.matches(item) {
                return false;
            }
            match app.history_ui.group_filter_idx {
                0 => {}
                1 => {
                    if !item.group_ids.is_empty() {
                        return false;
                    }
                }
                idx => {
                    if let Some(g) = app.groups.get(idx - 2) {
                        if !item.group_ids.iter().any(|id| id == &g.id) {
                            return false;
                        }
                    }
                }
            }
            if q.is_empty() {
                return true;
            }
            item.account_name.to_lowercase().contains(&q)
                || item.steam_id.to_lowercase().contains(&q)
                || item.persona_name.as_deref().unwrap_or("").to_lowercase().contains(&q)
                || item.note.as_deref().unwrap_or("").to_lowercase().contains(&q)
        })
        .map(|(i, _)| i)
        .collect()
}
