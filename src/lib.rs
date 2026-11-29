mod app;
mod cache;
mod control;
mod jellyfin;
mod job;
mod platform;
mod playback;
mod storage;

const APP_NAME: &str = "Jellyfin Rust";

#[cfg(not(target_os = "android"))]
pub fn run_desktop() -> eframe::Result {
    #[cfg(all(target_os = "linux", feature = "flow-qa"))]
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--scroll-calibration")
    {
        return app::run_scroll_calibration();
    }

    let dirs = directories::ProjectDirs::from("org", "Jellyfin Rust", "Jellyfin Rust");
    let settings = dirs
        .as_ref()
        .map(|dirs| dirs.config_dir().join("settings.json"));
    let cache = dirs.as_ref().map(|dirs| dirs.cache_dir().to_owned());
    let viewport = eframe::egui::ViewportBuilder::default()
        .with_inner_size([1080.0, 740.0])
        .with_min_inner_size([400.0, 420.0]);
    #[cfg(all(target_os = "linux", feature = "gstreamer-player"))]
    let viewport = viewport.with_transparent(platform::Host::native_video_requested());
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |cc| {
            let host = platform::Host::new(cc)?;
            Ok(Box::new(app::App::new(cc, host, settings, cache)))
        }),
    )
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(android_app: winit::platform::android::activity::AndroidApp) {
    let data = android_app.internal_data_path();
    let settings = data.as_ref().map(|dir| dir.join("settings.json"));
    let cache = data
        .as_deref()
        .and_then(std::path::Path::parent)
        .map(|dir| dir.join("cache"));
    let host = match platform::Host::new(android_app.clone()) {
        Ok(host) => host,
        Err(error) => {
            eprintln!("Could not initialize the Android host: {error:#}");
            return;
        }
    };
    let options = eframe::NativeOptions {
        android_app: Some(android_app),
        ..Default::default()
    };
    if let Err(error) = eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, host, settings, cache)))),
    ) {
        eprintln!("Could not open Jellyfin Rust: {error}");
    }
}
