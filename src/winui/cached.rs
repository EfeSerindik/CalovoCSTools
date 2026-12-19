//! Cached Steam passwordless login accounts page.

use crate::i18n::t;
use crate::util::format_date_time;
use crate::winui::style::*;
use crate::winui::{CalovoWinUi, Msg};
use std::rc::Rc;
use windows_reactor::*;

pub fn view(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let header = page_header(
        &t("Nav_CachedAccounts"),
        &format!("{} cached account(s) detected on this machine.", app.cached_accounts.len()),
        Some(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((
                    Button::new()
                        .on_click(ctx.message(Msg::RefreshCachedProfiles))
                        .is_enabled(!app.cached_ui.refreshing && !app.busy)
                        .content(StackPanel::new().orientation(Orientation::Horizontal).spacing(6.0).children((
                            if app.cached_ui.refreshing {
                                View::from(ProgressRing::new().is_active(true).width(14.0).height(14.0))
                            } else {
                                View::from(FontIcon::new().glyph("\u{E72C}").font_size(13.5))
                            },
                            View::from(TextBlock::new().text(t("Common_Refresh"))),
                        ))),
                    Button::new()
                        .on_click(ctx.message(Msg::RequestClearCached))
                        .is_enabled(!app.cached_accounts.is_empty() && !app.busy)
                        .content(icon_button("\u{E74D}", &tr("Common_ClearAll", "Clear All"))),
                ))
                .into(),
        ),
    );

    let search = TextBox::new()
        .placeholder_text(tr("Cached_Search", "Search cached account, persona, or SteamID64..."))
        .text(&app.cached_ui.search)
        .on_text_changed(ctx.callback(|v: Rc<str>| Msg::CachedSearchChanged(v.to_string())));

    let query = app.cached_ui.search.trim().to_lowercase();
    let filtered: Vec<_> = app
        .cached_accounts
        .iter()
        .filter(|a| {
            if query.is_empty() {
                return true;
            }
            a.account_name.to_lowercase().contains(&query)
                || a.steam_id.to_lowercase().contains(&query)
                || a.persona_name.as_deref().unwrap_or("").to_lowercase().contains(&query)
        })
        .collect();

    let batch_bar: View = if !app.cached_ui.checked.is_empty() {
        compact_card(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(10.0)
                .children((
                    TextBlock::new()
                        .text(format!("{} selected", app.cached_ui.checked.len()))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .vertical_alignment(VerticalAlignment::Center),
                    Button::new()
                        .on_click(ctx.message(Msg::CachedClearSelection))
                        .content("Clear Selection"),
                    Button::new()
                        .on_click(ctx.message(Msg::RequestDeleteCheckedCached))
                        .content(icon_button("\u{E74D}", "Delete Selected")),
                )),
        )
        .into()
    } else {
        Border::new().height(0.0).into()
    };

    let list_view: View = if filtered.is_empty() {
        empty_state(
            "\u{E81C}",
            if app.cached_accounts.is_empty() {
                "No cached accounts found"
            } else {
                "No matching cached accounts"
            },
            "Accounts that have logged into Steam without an EYA token appear here for fast restore.",
        )
    } else {
        let mut rows: Vec<View> = Vec::with_capacity(filtered.len());
        for acct in &filtered {
            let key = acct.cache_key();
            let is_checked = app.cached_ui.checked.contains(&key);
            let is_selected = app.cached_ui.selected_key.as_deref() == Some(key.as_str());
            let title = acct
                .persona_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&acct.account_name);

            let key_check = key.clone();
            let key_sel = key.clone();
            let key_restore = key.clone();
            let key_del = key.clone();

            let inner = Grid::new()
                .columns([GridLength::Auto, GridLength::Auto, GridLength::STAR, GridLength::Auto])
                .column_spacing(10.0)
                .children((
                    CheckBox::new()
                        .is_checked(Some(is_checked))
                        .on_is_checked_changed(ctx.callback(move |v: Option<bool>| Msg::CachedToggleCheck(key_check.clone(), v.unwrap_or(false))))
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(0),
                    Border::new()
                        .grid_column(1)
                        .vertical_alignment(VerticalAlignment::Center)
                        .content(avatar_view(acct.avatar_path.as_deref(), title, 40.0)),
                    StackPanel::new()
                        .spacing(2.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(2)
                        .children((
                            Button::new()
                                .style(ButtonStyle::TextLink)
                                .padding(Thickness::uniform(0.0))
                                .on_click(ctx.message(Msg::CachedSelect(key_sel)))
                                .content(TextBlock::new().text(title).font_size(14.0).font_weight(FontWeight::SEMI_BOLD)),
                            caption(&format!("{}  •  {}", acct.account_name, if acct.steam_id.is_empty() { "—" } else { &acct.steam_id })),
                            caption(&format!("Cached: {}", format_date_time(acct.cached_at))),
                        )),
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .spacing(6.0)
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(3)
                        .children((
                            // Fixed bug from old UI: label now correctly says Restore instead of Refresh.
                            Button::new()
                                .style(ButtonStyle::Accent)
                                .on_click(ctx.message(Msg::RestoreCached(key_restore)))
                                .is_enabled(!app.busy)
                                .content(icon_button("\u{E777}", &tr("Cached_Restore_Short", "Restore"))),
                            Button::new()
                                .on_click(ctx.message(Msg::CachedRequestDeleteOne(key_del)))
                                .content(FontIcon::new().glyph("\u{E74D}").font_size(14.0).foreground(ACCENT_DANGER))
                                .tooltip("Delete cached account"),
                        )),
                ));

            let card_view = if is_selected { selected_card(inner) } else { compact_card(inner) };
            rows.push(card_view.into());
        }
        StackPanel::new().spacing(8.0).children(rows).into()
    };

    let detail_panel: View = if let Some(sel_key) = app.cached_ui.selected_key.as_deref() {
        if let Some(acct) = app.cached_accounts.iter().find(|a| a.cache_key_matches(sel_key)) {
            let name = acct.persona_name.as_deref().unwrap_or(&acct.account_name);
            let k_restore = acct.cache_key();
            card(
                StackPanel::new().spacing(12.0).children((
                    Border::new()
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .content(avatar_view(acct.avatar_path.as_deref(), name, 84.0)),
                    TextBlock::new()
                        .text(name)
                        .font_size(18.0)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .horizontal_alignment(HorizontalAlignment::Center),
                    Border::new().height(1.0).background(ThemeBrush::CardStroke),
                    kv_row("Account", &acct.account_name, None),
                    kv_row("SteamID64", &acct.steam_id, None),
                    kv_row("Cached At", &format_date_time(acct.cached_at), None),
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .horizontal_alignment(HorizontalAlignment::Stretch)
                        .is_enabled(!app.busy)
                        .on_click(ctx.message(Msg::RestoreCached(k_restore)))
                        .content(icon_button("\u{E777}", &tr("Cached_Restore_Button", "Restore Login"))),
                )),
            )
            .into()
        } else {
            Border::new().height(0.0).into()
        }
    } else {
        card(caption("Select a cached account to inspect details.")).into()
    };

    let split = Grid::new()
        .columns([GridLength::Star(1.6), GridLength::Pixel(320.0)])
        .column_spacing(16.0)
        .children((
            StackPanel::new().spacing(10.0).grid_column(0).children((batch_bar, list_view)),
            Border::new().grid_column(1).content(detail_panel),
        ));

    Border::new()
        .padding(Thickness::uniform(24.0))
        .content(
            StackPanel::new()
                .spacing(16.0)
                .children((header, search, split)),
        )
        .into()
}
