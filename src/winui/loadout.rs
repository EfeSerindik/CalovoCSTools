//! CS2 Loadout preset editor with native crisp SVG weapon icons for BOTH slots and pool.

use crate::csweapon::{by_def, for_team_group, weapon_svg_bytes, CsLoadoutGroup};
use crate::i18n::{t, tf};
use crate::winui::style::*;
use crate::winui::{CalovoWinUi, Msg};
use windows_reactor::*;

pub fn view(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let ct = app.loadout_ui.current_ct;

    let header = page_header(
        &t("Nav_Loadout"),
        &t("Loadout_Help"),
        Some(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .is_enabled(!app.busy)
                        .on_click(ctx.message(Msg::ApplyLoadout))
                        .content(icon_button("\u{E768}", &t("Login_Btn_ApplyLoadout"))),
                ))
                .into(),
        ),
    );

    let team_row = card(
        Grid::new()
            .columns([GridLength::STAR, GridLength::Auto])
            .column_spacing(10.0)
            .children((
                StackPanel::new()
                    .orientation(Orientation::Horizontal)
                    .spacing(8.0)
                    .grid_column(0)
                    .children((
                        Button::new()
                            .style(if !ct { ButtonStyle::Accent } else { ButtonStyle::Default })
                            .on_click(ctx.message(Msg::LoadoutSetTeam(false)))
                            .content(t("Loadout_Team_T_Label")),
                        Button::new()
                            .style(if ct { ButtonStyle::Accent } else { ButtonStyle::Default })
                            .on_click(ctx.message(Msg::LoadoutSetTeam(true)))
                            .content(t("Loadout_Team_Ct_Label")),
                    )),
                Button::new()
                    .on_click(ctx.message(Msg::LoadoutResetDefault))
                    .content(icon_button("\u{E777}", &t("Loadout_ResetDefault")))
                    .grid_column(1),
            )),
    );

    let picked_banner: View = if let Some(def) = app.loadout_ui.picked_def {
        let name = by_def(def)
            .map(|w| w.localized_name())
            .unwrap_or_else(|| tf("Loadout_ItemHash_Format", &[def.to_string()]));
        InfoBar::new()
            .severity(InfoBarSeverity::Informational)
            .is_open(true)
            .is_closable(true)
            .on_closed(ctx.message(Msg::LoadoutClearPick))
            .title(t("Loadout_WeaponSelected"))
            .message(tf("Loadout_WeaponSelected_Format", &[name]))
            .into()
    } else {
        Border::new().height(0.0).into()
    };

    let pistols_col = StackPanel::new().spacing(10.0).children((
        group_column(app, ctx, ct, CsLoadoutGroup::StarterPistol),
        group_column(app, ctx, ct, CsLoadoutGroup::OtherPistol),
    ));
    let mid_col = group_column(app, ctx, ct, CsLoadoutGroup::Mid);
    let rifle_col = group_column(app, ctx, ct, CsLoadoutGroup::Rifle);

    let grid = Grid::new()
        .columns([GridLength::STAR, GridLength::STAR, GridLength::STAR])
        .column_spacing(14.0)
        .children((
            Border::new().grid_column(0).content(pistols_col),
            Border::new().grid_column(1).content(mid_col),
            Border::new().grid_column(2).content(rifle_col),
        ));

    // Unequipped weapon pool
    let equipped_defs: std::collections::HashSet<u32> = app
        .loadout_ui
        .working
        .slots_for(ct)
        .values()
        .copied()
        .collect();

    let mut pool_sections: Vec<View> = Vec::new();
    for group in CsLoadoutGroup::EDITOR_GROUPS {
        let items: Vec<_> = for_team_group(ct, group)
            .filter(|w| !equipped_defs.contains(&w.def))
            .collect();
        if items.is_empty() {
            continue;
        }
        let mut tiles: Vec<View> = Vec::new();
        for w in items {
            let selected = app.loadout_ui.picked_def == Some(w.def);
            let icon = weapon_icon_view(w.icon_file, 88.0, 36.0);
            let content = StackPanel::new()
                .spacing(4.0)
                .horizontal_alignment(HorizontalAlignment::Center)
                .children((
                    icon,
                    TextBlock::new()
                        .text(w.localized_name())
                        .font_size(11.5)
                        .text_alignment(TextAlignment::Center)
                        .text_trimming(TextTrimming::CharacterEllipsis)
                        .max_width(116.0),
                ));
            let btn = Button::new()
                .width(128.0)
                .height(74.0)
                .padding(Thickness::uniform(6.0))
                .on_click(ctx.message(Msg::LoadoutPickWeapon(w.def)))
                .content(content);
            tiles.push(if selected { btn.style(ButtonStyle::Accent).into() } else { btn.into() });
        }
        pool_sections.push(
            StackPanel::new()
                .spacing(6.0)
                .children((
                    caption(&group.title()),
                    wrap_grid(tiles, 6),
                ))
                .into(),
        );
    }

    let pool_card = card(
        StackPanel::new().spacing(12.0).children((
            section_title(&t("Loadout_AvailablePool")),
            if pool_sections.is_empty() {
                View::from(caption(&t("Loadout_AllEquipped")))
            } else {
                View::from(StackPanel::new().spacing(10.0).children(pool_sections))
            },
        )),
    );

    page_container((header, team_row, picked_banner, grid, pool_card))
}

fn group_column(
    app: &CalovoWinUi,
    ctx: &mut ViewContext<CalovoWinUi>,
    ct: bool,
    group: CsLoadoutGroup,
) -> Border {
    let slots = app.loadout_ui.working.slots_for(ct);
    let picked_group = app
        .loadout_ui
        .picked_def
        .and_then(by_def)
        .map(|w| w.group());
    let compatible = picked_group == Some(group);

    let mut rows: Vec<View> = Vec::new();
    for &slot in group.slots() {
        let def = slots.get(&slot).copied();
        let weapon = def.and_then(by_def);
        let label = weapon
            .map(|w| w.localized_name())
            .unwrap_or_else(|| tf("Loadout_SlotEmpty_Format", &[slot.to_string()]));

        let cell_body = Grid::new()
            .columns([GridLength::Pixel(96.0), GridLength::STAR])
            .column_spacing(10.0)
            .children((
                Border::new()
                    .height(42.0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(0)
                    .content(
                        weapon
                            .map(|w| weapon_icon_view(w.icon_file, 92.0, 38.0))
                            .unwrap_or_else(|| Border::new().width(92.0).height(38.0).into()),
                    ),
                StackPanel::new()
                    .spacing(2.0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(1)
                    .children((
                        TextBlock::new()
                            .text(label)
                            .font_size(13.0)
                            .font_weight(FontWeight::MEDIUM)
                            .text_trimming(TextTrimming::CharacterEllipsis),
                        caption(&if compatible {
                            tf("Loadout_EquipHint_Format", &[slot.to_string()])
                        } else if def.is_some() {
                            tf("Loadout_UnequipHint_Format", &[slot.to_string()])
                        } else {
                            tf("Loadout_Slot_Format", &[slot.to_string()])
                        }),
                    )),
            ));

        let btn = Button::new()
            .horizontal_alignment(HorizontalAlignment::Stretch)
            .horizontal_content_alignment(HorizontalAlignment::Stretch)
            .padding(Thickness::xy(10.0, 8.0))
            .on_click(ctx.message(Msg::LoadoutSlotClicked(slot)))
            .content(cell_body);
        rows.push(if compatible { btn.style(ButtonStyle::Accent).into() } else { btn.into() });
    }

    card(
        StackPanel::new()
            .spacing(8.0)
            .children((section_title(&group.title()), StackPanel::new().spacing(6.0).children(rows))),
    )
}

/// Renders a crisp native WinUI 3 SVG weapon icon directly from compile-time embedded bytes.
fn weapon_icon_view(icon_file: &str, w: f64, h: f64) -> View {
    if let Some(bytes) = weapon_svg_bytes(icon_file) {
        Image::new()
            .source_svg(EncodedImage::from_static(bytes))
            .width(w)
            .height(h)
            .stretch(Stretch::Uniform)
            .into()
    } else {
        FontIcon::new().glyph("\u{E7FC}").font_size(18.0).opacity(0.4).into()
    }
}

/// Simple responsive multi-column row grid for the weapon pool.
fn wrap_grid(items: Vec<View>, per_row: usize) -> StackPanel {
    let mut rows = Vec::new();
    for chunk in items.chunks(per_row) {
        rows.push(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(6.0)
                .children(chunk.to_vec())
                .into(),
        );
    }
    StackPanel::new().spacing(6.0).children(rows)
}
