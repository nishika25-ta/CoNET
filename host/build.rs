fn main() {
    // Icon and version information for the Windows executable.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/conet.rc");
        println!("cargo:rerun-if-changed=assets/conet.ico");
        // Hybrid laptops read these exports to run the process on the discrete GPU (see main.rs).
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo:rustc-link-arg-bin=conet-host=/EXPORT:NvOptimusEnablement,DATA");
            println!("cargo:rustc-link-arg-bin=conet-host=/EXPORT:AmdPowerXpressRequestHighPerformance,DATA");
        }
        embed_resource::compile("assets/conet.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("compiling Windows resources");
    }
}
