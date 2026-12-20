//! Shared WinUI 3 Fluent Design helpers, palette accents, and reusable card components.

use crate::i18n::t;
use crate::models::InfoSeverity;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use windows_reactor::*;

const AVATAR_CACHE_LIMIT: usize = 256;

thread_local! {
    /// Caches encoded image bytes keyed by path and modification time so list renders do not
    /// re-read and re-decode avatar files from disk on every frame.
    static IMAGE_CACHE: RefCell<HashMap<PathBuf, (SystemTime, EncodedImage)>> =
        RefCell::new(HashMap::new());
}

/// Loads an image file into an `EncodedImage`, reusing cached bytes while the file is unchanged.
pub fn cached_image(path: &Path) -> Option<EncodedImage> {
    let modified = std::fs::metadata(path).ok()?.modified().ok()?;
    if let Some(hit) = IMAGE_CACHE.with(|cache| {
        cache
            .borrow()
            .get(path)
            .filter(|(mtime, _)| *mtime == modified)
            .map(|(_, image)| image.clone())
    }) {
        return Some(hit);
    }
    let bytes = std::fs::read(path).ok()?;
    let image = EncodedImage::new(bytes);
    IMAGE_CACHE.with(|cache| {
        let mut map = cache.borrow_mut();
        if map.len() >= AVATAR_CACHE_LIMIT {
            map.clear();
        }
        map.insert(path.to_path_buf(), (modified, image.clone()));
    });
    Some(image)
}

/// Standard smooth fade transition for pages and banners.
pub const PAGE_FADE: Duration = Duration::from_millis(180);

/// Subtle semantic accent colors tuned for legibility on both Light and Dark Fluent surfaces.
pub const ACCENT_STEAM_GREEN: Color = Color::rgb(92, 158, 22);
pub const ACCENT_SUCCESS: Color = Color::rgb(16, 137, 62);
pub const ACCENT_WARNING: Color = Color::rgb(198, 134, 0);
pub const ACCENT_DANGER: Color = Color::rgb(196, 43, 28);
pub const ACCENT_INFO: Color = Color::rgb(0, 120, 212);
pub const ACCENT_MUTED: Color = Color::rgb(122, 128, 138);

/// Fluent surface card using native WinUI 3 `CardBackground` and `CardStroke` brushes.
pub fn card(content: impl Into<View>) -> Border {
    Border::new()
        .background(ThemeBrush::CardBackground)
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(Thickness::uniform(1.0))
        .corner_radius(CornerRadius::uniform(10.0))
        .padding(Thickness::uniform(16.0))
        .opacity_transition(PAGE_FADE)
        .content(content)
}

/// Compact Fluent card for list rows or weapon slots.
pub fn compact_card(content: impl Into<View>) -> Border {
    Border::new()
        .background(ThemeBrush::CardBackground)
        .border_brush(ThemeBrush::CardStroke)
        .border_thickness(Thickness::uniform(1.0))
        .corner_radius(CornerRadius::uniform(8.0))
        .padding(Thickness::xy(12.0, 10.0))
        .content(content)
}

/// Highlighted Fluent card with accent border (used for selected rows / active states).
pub fn selected_card(content: impl Into<View>) -> Border {
    Border::new()
        .background(ThemeBrush::CardBackground)
        .border_brush(ThemeBrush::Accent)
        .border_thickness(Thickness::uniform(1.5))
        .corner_radius(CornerRadius::uniform(8.0))
        .padding(Thickness::xy(12.0, 10.0))
        .content(content)
}

/// Tinted pill badge for status labels (VAC, China, Verified, Strength, etc.).
pub fn badge(label: &str, color: Color) -> Border {
    let bg = Color::argb(38, color.r, color.g, color.b);
    Border::new()
        .background(bg)
        .border_brush(Color::argb(90, color.r, color.g, color.b))
        .border_thickness(Thickness::uniform(1.0))
        .corner_radius(CornerRadius::uniform(6.0))
        .padding(Thickness::xy(9.0, 3.0))
        .vertical_alignment(VerticalAlignment::Center)
        .content(
            TextBlock::new()
                .text(label)
                .font_size(11.5)
                .font_weight(FontWeight::SEMI_BOLD)
                .foreground(color),
        )
}

/// Standard outer padding and layout container shared by all pages.
pub const PAGE_PADDING: f64 = 28.0;

/// Wraps page content in consistent padding, spacing, and a subtle fade transition.
pub fn page_container(children: impl IntoViews) -> View {
    Border::new()
        .padding(Thickness::uniform(PAGE_PADDING))
        .opacity_transition(PAGE_FADE)
        .content(StackPanel::new().spacing(16.0).children(children))
        .into()
}

/// Standard page header with title, optional subtitle, and right-aligned action view.
pub fn page_header(title: &str, subtitle: &str, right: Option<View>) -> View {
    let left = StackPanel::new().spacing(2.0).children((
        TextBlock::new()
            .text(title)
            .font_size(24.0)
            .font_weight(FontWeight::SEMI_BOLD),
        if subtitle.is_empty() {
            TextBlock::new().text("").font_size(1.0).height(0.0)
        } else {
            TextBlock::new()
                .text(subtitle)
                .font_size(13.0)
                .opacity(0.72)
                .text_wrapping(TextWrapping::Wrap)
        },
    ));

    if let Some(actions) = right {
        Grid::new()
            .columns([GridLength::STAR, GridLength::Auto])
            .column_spacing(12.0)
            .margin(Thickness::new(0.0, 0.0, 0.0, 4.0))
            .children((
                left.grid_column(0),
                Border::new()
                    .vertical_alignment(VerticalAlignment::Center)
                    .grid_column(1)
                    .content(actions),
            ))
            .into()
    } else {
        Border::new()
            .margin(Thickness::new(0.0, 0.0, 0.0, 4.0))
            .content(left)
            .into()
    }
}

/// Section heading inside a card.
pub fn section_title(text: &str) -> TextBlock {
    TextBlock::new()
        .text(text)
        .font_size(14.5)
        .font_weight(FontWeight::SEMI_BOLD)
}

/// Muted helper/caption text.
pub fn caption(text: &str) -> TextBlock {
    TextBlock::new()
        .text(text)
        .font_size(12.0)
        .opacity(0.70)
        .text_wrapping(TextWrapping::Wrap)
}

/// Key/value metadata row inside detail panels.
pub fn kv_row(label: &str, value: &str, value_color: Option<Color>) -> Grid {
    let mut val = TextBlock::new()
        .text(if value.trim().is_empty() { "—" } else { value })
        .font_size(13.0)
        .font_weight(FontWeight::MEDIUM)
        .is_text_selection_enabled(true)
        .text_wrapping(TextWrapping::Wrap)
        .grid_column(1);
    if let Some(c) = value_color {
        val = val.foreground(c);
    }
    Grid::new()
        .columns([GridLength::Pixel(132.0), GridLength::STAR])
        .column_spacing(10.0)
        .children((
            TextBlock::new()
                .text(label)
                .font_size(12.5)
                .opacity(0.68)
                .grid_column(0),
            val,
        ))
}

/// Maps app `InfoSeverity` to native WinUI 3 `InfoBarSeverity`.
pub fn to_infobar_severity(severity: InfoSeverity) -> InfoBarSeverity {
    match severity {
        InfoSeverity::Info => InfoBarSeverity::Informational,
        InfoSeverity::Success => InfoBarSeverity::Success,
        InfoSeverity::Warning => InfoBarSeverity::Warning,
        InfoSeverity::Error => InfoBarSeverity::Error,
    }
}

/// Returns a crisp icon label pair using Segoe Fluent Icons glyphs.
pub fn icon_button(glyph: &str, label: &str) -> StackPanel {
    StackPanel::new()
        .orientation(Orientation::Horizontal)
        .spacing(6.0)
        .vertical_alignment(VerticalAlignment::Center)
        .children((
            FontIcon::new()
                .glyph(glyph)
                .font_size(13.5)
                .vertical_alignment(VerticalAlignment::Center),
            TextBlock::new()
                .text(label)
                .font_size(13.0)
                .vertical_alignment(VerticalAlignment::Center),
        ))
}

/// Loads an avatar from disk path into an `Image` or falls back to `PersonPicture`.
pub fn avatar_view(path: Option<&str>, display_name: &str, size: f64) -> View {
    if let Some(p) = path.filter(|s| !s.trim().is_empty()) {
        if let Some(encoded) = cached_image(Path::new(p)) {
            return Border::new()
                .width(size)
                .height(size)
                .corner_radius(CornerRadius::uniform(size / 2.0))
                .content(
                    Image::new()
                        .source_data(encoded)
                        .width(size)
                        .height(size)
                        .stretch(Stretch::UniformToFill),
                )
                .into();
        }
    }
    let initials: String = display_name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase();
    PersonPicture::new()
        .display_name(display_name)
        .initials(if initials.is_empty() { "S" } else { &initials })
        .width(size)
        .height(size)
        .into()
}

/// Wraps a localized empty state cleanly.
pub fn empty_state(glyph: &str, title: &str, subtitle: &str) -> View {
    Border::new()
        .padding(Thickness::uniform(32.0))
        .horizontal_alignment(HorizontalAlignment::Center)
        .content(
            StackPanel::new()
                .spacing(8.0)
                .horizontal_alignment(HorizontalAlignment::Center)
                .children((
                    FontIcon::new()
                        .glyph(glyph)
                        .font_size(32.0)
                        .opacity(0.45)
                        .horizontal_alignment(HorizontalAlignment::Center),
                    TextBlock::new()
                        .text(title)
                        .font_size(15.0)
                        .font_weight(FontWeight::SEMI_BOLD)
                        .horizontal_alignment(HorizontalAlignment::Center),
                    TextBlock::new()
                        .text(subtitle)
                        .font_size(12.5)
                        .opacity(0.68)
                        .text_alignment(TextAlignment::Center)
                        .text_wrapping(TextWrapping::Wrap)
                        .max_width(420.0)
                        .horizontal_alignment(HorizontalAlignment::Center),
                )),
        )
        .into()
}

/// Convenience helper for localized string fallback when a key is not in JSON packs.
pub fn tr(key: &str, fallback: &str) -> String {
    let v = t(key);
    if v == key {
        fallback.to_string()
    } else {
        v
    }
}
