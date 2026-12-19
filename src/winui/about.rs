//! About page with basic application information and project links.

use crate::i18n::t;
use crate::update::{CURRENT_VERSION, RELEASES_URL, REPOSITORY_URL};
use crate::winui::style::*;
use crate::winui::{CalovoWinUi, Msg};
use windows_reactor::*;

const LOGO_PNG: &[u8] = include_bytes!("../../assets/Logo.png");

pub fn view(_app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let header = page_header(&t("Nav_About"), &t("About_Tagline"), None);

    let hero = card(
        Grid::new()
            .columns([GridLength::Auto, GridLength::STAR])
            .column_spacing(20.0)
            .children((
                Image::new()
                    .source_data(EncodedImage::from_static(LOGO_PNG))
                    .width(88.0)
                    .height(88.0)
                    .stretch(Stretch::Uniform)
                    .grid_column(0),
                StackPanel::new()
                    .spacing(6.0)
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(1)
                    .children((
                        TextBlock::new()
                            .text("Calovo CS Tools")
                            .font_size(24.0)
                            .font_weight(FontWeight::SEMI_BOLD),
                        TextBlock::new()
                            .text(t("About_Description"))
                            .font_size(13.0)
                            .opacity(0.78)
                            .text_wrapping(TextWrapping::Wrap),
                    )),
            )),
    );

    let info_card = card(
        StackPanel::new().spacing(8.0).children((
            section_title(&t("About_VersionLabel")),
            kv_row(&t("About_VersionLabel"), &format!("v{CURRENT_VERSION}"), None),
            kv_row(&t("About_PlatformLabel"), &t("About_PlatformValue"), None),
            kv_row(&t("About_DeveloperLabel"), &format!("{}, {}", t("About_Credits_Yasin"), t("About_Credits_Efe")), None),
            kv_row(&t("About_LicenseLabel"), &t("About_LicenseValue"), None),
            caption(&t("About_Credits_Thanks")),
        )),
    );

    let links_card = card(
        StackPanel::new().spacing(10.0).children((
            section_title(&t("About_Links")),
            TextBlock::new()
                .text(REPOSITORY_URL)
                .font_family("Consolas")
                .font_size(12.5)
                .opacity(0.85)
                .is_text_selection_enabled(true),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .on_click(ctx.message(Msg::OpenUrl(REPOSITORY_URL.to_string())))
                        .content(icon_button("\u{E774}", &t("About_Btn_OpenGitHub"))),
                    Button::new()
                        .on_click(ctx.message(Msg::OpenUrl(RELEASES_URL.to_string())))
                        .content(icon_button("\u{E8A7}", &t("About_OpenReleases"))),
                )),
        )),
    );

    page_container((header, hero, info_card, links_card))
}
