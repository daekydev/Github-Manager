//! GitHub Manager: native Rust application for managing GitHub repositories.
//!
//! The same UI runs on Android (through `android-activity` + OpenGL ES) and on desktop for
//! development. All GitHub calls are made directly from Rust over HTTPS.

mod app;
pub mod github;
mod platform;
pub mod sync;

use app::ManagerApp;
use eframe::egui;

fn native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([430.0, 900.0])
            .with_min_inner_size([340.0, 600.0])
            .with_title("GitHub Manager"),
        renderer: eframe::Renderer::Glow,
        centered: true,
        ..Default::default()
    }
}

/// Desktop entry point (also used for quick UI checks without an Android device).
pub fn run_desktop() -> eframe::Result<()> {
    eframe::run_native(
        "GitHub Manager",
        native_options(),
        Box::new(|cc| Ok(Box::new(ManagerApp::new(cc)))),
    )
}

#[cfg(target_os = "android")]
// android-activity declares this entry point as `extern "Rust" fn(AndroidApp)`.
#[no_mangle]
pub fn android_main(app: winit::platform::android::activity::AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("GitHubManager"),
    );
    log::info!("GitHub Manager starting");

    let mut options = native_options();
    options.android_app = Some(app);

    if let Err(err) = eframe::run_native(
        "GitHub Manager",
        options,
        Box::new(|cc| Ok(Box::new(ManagerApp::new(cc)))),
    ) {
        log::error!("eframe exited with an error: {err}");
    }
}
