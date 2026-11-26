mod app;
mod control;
mod jellyfin;
mod job;
mod platform;
mod playback;
mod storage;

const APP_NAME: &str = "Jellyfin Rust";

#[cfg(not(target_os = "android"))]
pub fn run_desktop() -> eframe::Result {
    let settings = directories::ProjectDirs::from("org", "Jellyfin Rust", "Jellyfin Rust")
        .map(|dirs| dirs.config_dir().join("settings.json"));
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1080.0, 740.0])
            .with_min_inner_size([400.0, 420.0]),
        ..Default::default()
    };
    eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, platform::Host, settings)))),
    )
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(android_app: winit::platform::android::activity::AndroidApp) {
    let settings = android_app
        .internal_data_path()
        .map(|dir| dir.join("settings.json"));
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
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, host, settings)))),
    ) {
        eprintln!("Could not open Jellyfin Rust: {error}");
    }
}
