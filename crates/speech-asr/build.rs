fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rustc-check-cfg=cfg(tinyasr_static)");
    println!("cargo::rerun-if-env-changed=SPEECH_TINYASR_STATIC_DIR");
    if cfg!(feature = "tinyasr")
        && std::env::var("CARGO_CFG_TARGET_FAMILY").as_deref() != Ok("wasm")
        && let Some(dir) = std::env::var_os("SPEECH_TINYASR_STATIC_DIR")
    {
        let dir = std::path::Path::new(&dir)
            .canonicalize()
            .expect("TinyASR static library directory");
        let archive = if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            "tinyasr.lib"
        } else {
            "libtinyasr.a"
        };
        println!("cargo::rerun-if-changed={}", dir.join(archive).display());
        println!("cargo::rustc-link-search=native={}", dir.display());
        println!("cargo::rustc-link-lib=static=tinyasr");
        println!("cargo::rustc-cfg=tinyasr_static");
    }
}
