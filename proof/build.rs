//! Limits where Windows may load the proof's DLLs from.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // 0x800 makes Windows load this program's DLLs from System32 only, so a DLL dropped next
        // to the .exe is never loaded with full rights. The release command checks this.
        println!("cargo::rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
}
