#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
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
