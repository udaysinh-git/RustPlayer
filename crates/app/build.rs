//! Tells Windows that the player handles high-resolution screens itself, so that
//! it does not draw at a low resolution and stretch the result.

fn main() {
    println!("cargo:rerun-if-changed=windows.manifest");
    let target = |name: &str| std::env::var(name).unwrap_or_default();
    if target("CARGO_CFG_TARGET_OS") == "windows" && target("CARGO_CFG_TARGET_ENV") == "msvc" {
        let folder = target("CARGO_MANIFEST_DIR");
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{folder}/windows.manifest");
    }
}
