fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux")
        || std::env::var_os("CARGO_FEATURE_GSTREAMER_PLAYER").is_none()
    {
        return;
    }
    let source = "src/platform/desktop/wayland/subtitle_decode.c";
    println!("cargo:rerun-if-changed={source}");
    let mut build = cc::Build::new();
    for dependency in ["libass", "libavformat", "libavcodec", "libavutil"] {
        let library = pkg_config::probe_library(dependency)
            .unwrap_or_else(|error| panic!("Could not find {dependency} for subtitles: {error}"));
        for path in library.include_paths {
            build.include(path);
        }
    }
    build.file(source).compile("jellyfin_subtitle_decode");
}
