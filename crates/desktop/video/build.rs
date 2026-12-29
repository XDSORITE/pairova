fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The decoder is C++. Build in the small part of the C++ library that it uses, so that nobody has to
    // install it and the background service doesn't load it. Goes with CXXSTDLIB in .cargo/config.toml.
    // libgcc has what that library needs on ARM.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-arg=-Wl,-Bstatic,-lstdc++,-lgcc,-Bdynamic");
    }
}
