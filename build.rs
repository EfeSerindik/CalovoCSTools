//! Embeds the application icon and version metadata into the Windows executable so the
//! taskbar, Alt+Tab and Explorer show the Calovo icon instead of the generic one.

fn main() {
    println!("cargo:rerun-if-changed=assets/AppIcon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/AppIcon.ico");
    res.set("ProductName", "Calovo CS Tools");
    res.set("FileDescription", "Calovo CS Tools");
    res.set("CompanyName", "Calovo");
    res.set("OriginalFilename", "calovo.exe");
    let _ = res.compile();
}
