//! Build step: draws the .exe icon (same artwork as the tray icon) and embeds it,
//! plus the Windows file details (right-click the .exe -> Properties -> Details).

#[path = "src/icon_pixels.rs"]
mod icon_pixels;

fn main() {
    println!("cargo:rerun-if-changed=src/icon_pixels.rs");
    println!("cargo:rerun-if-changed=build.rs");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let ico = out.join("gammadim.ico");
    std::fs::write(&ico, icon_pixels::ico_file(0.6, false)).unwrap();

    let version = env!("CARGO_PKG_VERSION");
    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico.to_str().unwrap())
        .set("CompanyName", "Aswin Roshan")
        .set("FileDescription", "GammaDim - flicker-free screen dimmer")
        .set("FileVersion", version)
        .set("InternalName", "GammaDim")
        .set("LegalCopyright", "Copyright (c) 2026 Aswin Roshan. MIT License.")
        .set("OriginalFilename", "GammaDim.exe")
        .set("ProductName", "GammaDim")
        .set("ProductVersion", version)
        .set("Comments", "https://github.com/aswinroshanrajendran/GammaDim");
    res.compile().unwrap();
}
