fn main() {
    let conf = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", conf).expect("the interface compiles");

    // For the video decoder, see video/build.rs. Cargo doesn't pass this on by itself.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-arg=-Wl,-Bstatic,-lstdc++,-lgcc,-Bdynamic");
    }

    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("../../assets/pairova.ico").set("ProductName", "Pairova").set("FileDescription", "Pairova").set("InternalName", "pairova").set("OriginalFilename", "pairova.exe").set("CompanyName", "XDSORITE").set("LegalCopyright", "Copyright (C) 2026 XDSORITE. GPL-3.0.");
        r.set_manifest(include_str!("../../packaging/windows/pairova.manifest"));
        r.compile().expect("the icon and manifest compile");
    }
}
