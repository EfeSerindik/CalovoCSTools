#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// Gives the process its own AppUserModelID so Windows groups the taskbar button under
/// the Calovo icon instead of a generic host icon.
#[cfg(windows)]
fn set_app_user_model_id() {
    #[link(name = "shell32")]
    extern "system" {
        fn SetCurrentProcessExplicitAppUserModelID(app_id: *const u16) -> i32;
    }
    let id: Vec<u16> = "Calovo.CSTools".encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(id.as_ptr());
    }
}

#[cfg(not(windows))]
fn set_app_user_model_id() {}

fn main() {
    set_app_user_model_id();
    calovo::update::cleanup_update_artifacts();
    let args: Vec<String> = std::env::args().collect();

    // Hidden helper mode for CS2 cloud config push (launched as a separate process so the
    // Steamworks native library can be loaded without interfering with the GUI).
    if args.iter().any(|a| a == "--cs2-cloud-push") {
        let code = calovo::cs2_cloud::run_worker_cli(&args).unwrap_or(1);
        std::process::exit(code);
    }

    if let Err(err) = calovo::winui::run() {
        eprintln!("Failed to launch Calovo WinUI 3 application: {err}");
        std::process::exit(1);
    }
}
