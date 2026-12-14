//! Embeds the app icon and version info into `rohditor-desktop.exe` (Windows only), so Explorer,
//! the taskbar and the file properties show them. Other platforms need no build step.

fn main() {
    #[cfg(windows)]
    embed_windows_resources();
}

#[cfg(windows)]
fn embed_windows_resources() {
    let icon = "../../assets/app-icons/violet.ico";
    println!("cargo:rerun-if-changed={icon}");
    println!("cargo:rerun-if-changed=build.rs");
    let mut resources = winresource::WindowsResource::new();
    // The file version comes from the package version; the rest is shown in the file properties.
    resources
        .set_icon(icon)
        .set("ProductName", "Rohditor")
        .set("FileDescription", "Rohditor RAW editor");
    resources
        .compile()
        .expect("embed the Windows icon and version info");
}
