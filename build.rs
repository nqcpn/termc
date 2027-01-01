fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");

    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let version =
            std::env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION is set by Cargo");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico")
            .set("ProductName", "Termc")
            .set("FileDescription", "Termc - Native Terminal Emulator")
            .set("CompanyName", "nqcpn")
            .set("LegalCopyright", "Copyright (c) 2026 nqcpn")
            .set("OriginalFilename", "termc.exe")
            .set("InternalName", "termc")
            .set("FileVersion", &version)
            .set("ProductVersion", &version);
        res.compile()
            .expect("failed to compile Windows icon resource");
    }
}
