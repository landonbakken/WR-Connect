//! Finds FFmpeg and SDL3, builds the C code that uses FFmpeg, and puts the libraries beside the
//! built program.
//!
//! On Windows both are in `third_party/`. On Linux only FFmpeg is, and SDL3 is the system's.

use std::path::{Path, PathBuf};
use std::{env, fs, process};

/// The parts of FFmpeg that decoding needs. avcodec itself needs swresample.
const WINDOWS_FILES: [&str; 4] = [
    "ffmpeg/bin/avcodec-63.dll",
    "ffmpeg/bin/avutil-61.dll",
    "ffmpeg/bin/swresample-7.dll",
    "sdl3/lib/x64/SDL3.dll",
];
const LINUX_FILES: [&str; 3] = [
    "ffmpeg/lib/libavcodec.so.63",
    "ffmpeg/lib/libavutil.so.61",
    "ffmpeg/lib/libswresample.so.7",
];

fn main() {
    if let Err(why) = build() {
        println!("cargo::error={why}");
        process::exit(1);
    }
}

fn build() -> Result<(), String> {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=src/decode/ffmpeg.c");
    let windows = env::var("CARGO_CFG_WINDOWS").is_ok();
    let third_party = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../third_party");
    let files: &[&str] = if windows {
        &WINDOWS_FILES
    } else {
        &LINUX_FILES
    };
    let files: Vec<PathBuf> = files.iter().map(|file| third_party.join(file)).collect();
    for file in &files {
        println!("cargo::rerun-if-changed={}", file.display());
    }
    if !files.iter().all(|file| file.is_file()) {
        return Err(format!(
            "The client needs libraries that are not in third_party yet. In the repo's folder, \
             run: {}",
            if windows {
                r"powershell -ExecutionPolicy Bypass -File crates\client\fetch-libraries.ps1"
            } else {
                "sh crates/client/fetch-libraries.sh"
            }
        ));
    }

    let mut c = cc::Build::new();
    // Optimised also in debug builds, because it goes through every pixel.
    c.file("src/decode/ffmpeg.c")
        .warnings_into_errors(true)
        .opt_level(2);
    // As somebody else's headers, so that only our own code is checked for warnings.
    if windows {
        c.flag("/external:W0").flag("/external:I");
    } else {
        c.flag("-isystem");
    }
    c.flag(third_party.join("ffmpeg/include"))
        .compile("wr_connect_ffmpeg");
    link(&third_party.join("ffmpeg/lib"));
    println!("cargo::rustc-link-lib=avcodec");
    println!("cargo::rustc-link-lib=avutil");
    if windows {
        link(&third_party.join("sdl3/lib/x64"));
        // 0xA00 makes Windows load this program's DLLs only from the program's own folder (0x200)
        // and System32 (0x800), never from the folder it is started in or from PATH.
        println!("cargo::rustc-link-arg-bins=/DEPENDENTLOADFLAG:0xA00");
    } else {
        // Look beside the program, also for the libraries that avcodec needs.
        println!("cargo::rustc-link-arg-bins=-Wl,--disable-new-dtags,-rpath,$ORIGIN");
    }

    // The program goes in the folder that holds "build", which holds OUT_DIR. Tests go elsewhere,
    // but cargo lets them find libraries that are in OUT_DIR.
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("Cargo did not set OUT_DIR.")?);
    link(&out);
    let mut above = out.ancestors().skip_while(|f| !f.ends_with("build"));
    let programs = above.nth(1).ok_or("OUT_DIR has no \"build\" folder.")?;
    for file in &files {
        let name = file.file_name().ok_or("A library has no name.")?;
        for folder in [programs, &out] {
            fs::copy(file, folder.join(name)).map_err(|e| {
                format!(
                    "Could not copy {} to {}: {e}",
                    file.display(),
                    folder.display()
                )
            })?;
        }
    }
    Ok(())
}

fn link(folder: &Path) {
    println!("cargo::rustc-link-search=native={}", folder.display());
}
