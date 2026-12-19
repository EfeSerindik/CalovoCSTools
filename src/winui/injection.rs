//! DLL Injection page: select a target process, choose a .dll file, and inject.

use crate::injector::ProcessInfo;
use crate::winui::style::*;
use crate::winui::{CalovoWinUi, Msg};
use std::rc::Rc;
use windows_reactor::*;

pub fn view(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> View {
    let header = page_header(
        "DLL Injection",
        "Inject a DLL into a running process with the standard LoadLibrary method. Only .dll files are supported.",
        Some(
            Button::new()
                .on_click(ctx.message(Msg::InjectRefreshProcesses))
                .is_enabled(!app.injection.loading)
                .content(icon_button("\u{E72C}", "Refresh Processes"))
                .into(),
        ),
    );

    page_container((
        header,
        build_process_card(app, ctx),
        build_dll_card(app, ctx),
        build_action_card(app, ctx),
    ))
}

fn build_process_card(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> Border {
    let st = &app.injection;
    let query = st.search.trim().to_lowercase();
    let filtered: Vec<&ProcessInfo> = st
        .processes
        .iter()
        .filter(|p| {
            query.is_empty()
                || p.name.to_lowercase().contains(&query)
                || p.pid.to_string().contains(&query)
        })
        .collect();

    let loading_view: View = if st.loading {
        ProgressRing::new()
            .is_active(true)
            .width(16.0)
            .height(16.0)
            .into()
    } else {
        Border::new().width(0.0).height(0.0).into()
    };

    let top = Grid::new()
        .columns([GridLength::STAR, GridLength::Pixel(280.0)])
        .column_spacing(10.0)
        .children((
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(0)
                .children((
                    section_title(&format!("1. Select Target Process ({})", st.processes.len())),
                    loading_view,
                )),
            TextBox::new()
                .placeholder_text("Search by process name or PID...")
                .text(&st.search)
                .on_text_changed(ctx.callback(|v: Rc<str>| Msg::InjectSearchChanged(v.to_string())))
                .grid_column(1),
        ));

    let list_view: View = if filtered.is_empty() {
        empty_state(
            "\u{E7B8}",
            if st.loading {
                "Loading processes..."
            } else if st.processes.is_empty() {
                "No processes found"
            } else {
                "No matching processes"
            },
            "Open the target application first, then refresh the process list.",
        )
    } else {
        let mut rows: Vec<View> = Vec::with_capacity(filtered.len());
        for p in filtered {
            let selected = st.selected_pid == Some(p.pid);
            let pid = p.pid;
            let badge_view: View = if selected {
                badge("Selected", ACCENT_SUCCESS).into()
            } else {
                Border::new().width(0.0).height(0.0).into()
            };
            let inner = Grid::new()
                .columns([GridLength::STAR, GridLength::Auto])
                .column_spacing(10.0)
                .children((
                    StackPanel::new().spacing(2.0).grid_column(0).children((
                        Button::new()
                            .style(ButtonStyle::TextLink)
                            .padding(Thickness::uniform(0.0))
                            .on_click(ctx.message(Msg::InjectSelectProcess(pid)))
                            .content(
                                TextBlock::new()
                                    .text(&p.name)
                                    .font_size(13.5)
                                    .font_weight(FontWeight::SEMI_BOLD),
                            ),
                        caption(&format!("PID {}", p.pid)),
                    )),
                    Border::new()
                        .vertical_alignment(VerticalAlignment::Center)
                        .grid_column(1)
                        .content(badge_view),
                ));
            rows.push(if selected {
                selected_card(inner).into()
            } else {
                compact_card(inner).into()
            });
        }
        ScrollViewer::new()
            .max_height(300.0)
            .vertical_scroll_bar_visibility(ScrollBarVisibility::Auto)
            .content(StackPanel::new().spacing(6.0).children(rows))
            .into()
    };

    card(StackPanel::new().spacing(10.0).children((top, list_view)))
}

fn build_dll_card(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> Border {
    let st = &app.injection;
    let has_dll = st.dll_path.is_some();
    let path_text = st
        .dll_path
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "No DLL selected.".to_string());

    let dll_row = Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .column_spacing(10.0)
        .children((
            StackPanel::new().spacing(4.0).grid_column(0).children((
                section_title("2. Select DLL File"),
                TextBlock::new()
                    .text(&path_text)
                    .font_size(12.5)
                    .font_family("Consolas")
                    .text_wrapping(TextWrapping::Wrap)
                    .is_text_selection_enabled(has_dll)
                    .opacity(if has_dll { 1.0 } else { 0.7 }),
            )),
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(6.0)
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(1)
                .children((
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .on_click(ctx.message(Msg::InjectPickDll))
                        .content(icon_button("\u{E8E5}", "Choose DLL")),
                    Button::new()
                        .on_click(ctx.message(Msg::InjectClearDll))
                        .is_enabled(has_dll)
                        .content(icon_button("\u{E74D}", "Clear")),
                )),
        ));

    card(
        StackPanel::new().spacing(8.0).children((
            dll_row,
            caption(
                "Only .dll files are accepted. The DLL file must match the target process architecture.",
            ),
        )),
    )
}

fn build_action_card(app: &CalovoWinUi, ctx: &mut ViewContext<CalovoWinUi>) -> Border {
    let st = &app.injection;
    let target_name = st
        .selected_pid
        .and_then(|pid| {
            st.processes
                .iter()
                .find(|p| p.pid == pid)
                .map(|p| format!("{} (PID {})", p.name, pid))
        })
        .unwrap_or_else(|| "No process selected".to_string());
    let dll_name = st
        .dll_path
        .as_ref()
        .map(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| p.display().to_string())
        })
        .unwrap_or_else(|| "No DLL selected".to_string());
    let ready = st.selected_pid.is_some() && st.dll_path.is_some() && !st.injecting;

    let action_row = Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .column_spacing(12.0)
        .children((
            StackPanel::new().spacing(6.0).grid_column(0).children((
                section_title("3. Inject"),
                kv_row("Target", &target_name, None),
                kv_row("DLL", &dll_name, None),
            )),
            Button::new()
                .style(ButtonStyle::Accent)
                .is_enabled(ready)
                .on_click(ctx.message(Msg::InjectRun))
                .vertical_alignment(VerticalAlignment::Center)
                .grid_column(1)
                .content(icon_button("\u{E8E5}", "Inject DLL")),
        ));

    let injecting_view: View = if st.injecting {
        StackPanel::new()
            .orientation(Orientation::Horizontal)
            .spacing(8.0)
            .children((
                ProgressRing::new().is_active(true).width(16.0).height(16.0),
                caption("Injecting DLL..."),
            ))
            .into()
    } else {
        Border::new().height(0.0).into()
    };

    let status_view: View = match &st.last_result {
        None => Border::new().height(0.0).into(),
        Some(Ok(msg)) => InfoBar::new()
            .severity(InfoBarSeverity::Success)
            .is_open(true)
            .is_closable(false)
            .title("Injection complete")
            .message(msg.as_str())
            .into(),
        Some(Err(err)) => InfoBar::new()
            .severity(InfoBarSeverity::Error)
            .is_open(true)
            .is_closable(false)
            .title("Injection failed")
            .message(err.as_str())
            .into(),
    };

    card(
        StackPanel::new().spacing(10.0).children((
            action_row,
            injecting_view,
            status_view,
            caption(
                "The DLL loads through LoadLibraryW in a remote thread. Only inject DLLs you trust into processes you own or have permission to modify.",
            ),
        )),
    )
}
