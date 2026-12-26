//! Limits where Windows may load this program's DLLs from, because it handles the signing key.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // From System32 only, so a DLL dropped next to the .exe is never loaded.
        println!("cargo::rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
}
