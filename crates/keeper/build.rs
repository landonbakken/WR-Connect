//! Loads two Windows libraries only when they are first used, which is only in the service.
//!
//! They bring in `user32.dll`, which connects to a desktop as it loads. The download helper runs
//! as an account that may have no access to one, and would then fail to start.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        for argument in [
            "/DELAYLOAD:shell32.dll",
            "/DELAYLOAD:ole32.dll",
            "delayimp.lib",
        ] {
            println!("cargo::rustc-link-arg-bins={argument}");
        }
    }
}
