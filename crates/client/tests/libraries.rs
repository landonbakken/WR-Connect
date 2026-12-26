//! FFmpeg and SDL3 are found and start, and are the versions that were built against.

#[link(name = "avcodec")]
unsafe extern "C" {
    fn avcodec_version() -> u32;
    fn avcodec_license() -> *const std::ffi::c_char;
}

#[test]
fn the_libraries_load() {
    // SAFETY: it takes nothing and returns a number.
    let ffmpeg = unsafe { avcodec_version() };
    assert_eq!(ffmpeg >> 16, 63);
    assert_eq!(sdl3::version::version().major, 3);
}

#[test]
fn ffmpeg_is_not_a_gpl_build() {
    // SAFETY: it takes nothing and returns text that is never freed.
    let license = unsafe { std::ffi::CStr::from_ptr(avcodec_license()) };
    assert!(license.to_str().unwrap().starts_with("LGPL"), "{license:?}");
}
