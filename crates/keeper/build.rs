//! Loads `shell32.dll` only when it is first used, which is only in the service.
//!
//! It brings in `user32.dll`, which connects to a desktop as it loads. The download helper runs
//! as an account that may have no access to one, and would then fail to start.
//!
//! It also limits where Windows may load the keeper's DLLs from.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // 0x800 makes Windows load this program's DLLs from System32 only, so a DLL dropped next
        // to the .exe is never loaded with full rights. The release command checks this.
        for argument in [
            "/DELAYLOAD:shell32.dll",
            "delayimp.lib",
            "/DEPENDENTLOADFLAG:0x800",
        ] {
            println!("cargo::rustc-link-arg-bins={argument}");
        }
    }
}
