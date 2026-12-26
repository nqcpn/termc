#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod i18n;
mod profile;
mod session;
mod settings;
mod sftp;
mod tabs;
mod terminal;
mod ui;
#[cfg(windows)]
mod windows_dpi_guard;
#[cfg(windows)]
mod windows_hit_test;
#[cfg(windows)]
mod windows_sftp_drag;

use cpui::{Appearance, Bitmap, FontSpec, Options};

use crate::app::TermcApp;

rust_i18n::i18n!("locales", fallback = "en");

const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

pub(crate) const DEFAULT_WINDOW_WIDTH: f32 = 1100.0;
pub(crate) const DEFAULT_WINDOW_HEIGHT: f32 = 700.0;
pub(crate) const MIN_WINDOW_WIDTH: f32 = 520.0;
pub(crate) const MIN_WINDOW_HEIGHT: f32 = 320.0;

pub(crate) fn load_app_icon() -> Option<Bitmap> {
    match Bitmap::from_png(APP_ICON_PNG) {
        Ok(bitmap) => Some(bitmap),
        Err(err) => {
            log::warn!("Failed to decode embedded app icon: {err}");
            None
        }
    }
}

/// Build consistent frameless Termc window options for both the main window
/// and newly detached windows.
pub(crate) fn build_window_options(
    title: impl Into<String>,
    size: (f32, f32),
    position: Option<(f32, f32)>,
    icon: Option<Bitmap>,
) -> Options {
    let mut options = Options::new(title)
        .size(size.0.max(MIN_WINDOW_WIDTH), size.1.max(MIN_WINDOW_HEIGHT))
        .min_size(MIN_WINDOW_WIDTH, MIN_WINDOW_HEIGHT)
        .decorations(false)
        .appearance(Appearance::Dark)
        .mono_font(FontSpec::Name("Cascadia Mono".into()));

    options = match position {
        Some((x, y)) => options.position(x, y),
        None => options.centered(),
    };

    if let Some(icon) = icon {
        options = options.icon(icon);
    }

    options
}

fn main() -> Result<(), cpui::Error> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let options = build_window_options(
        "Termc",
        (DEFAULT_WINDOW_WIDTH, DEFAULT_WINDOW_HEIGHT),
        None,
        load_app_icon(),
    );

    cpui::run(options, TermcApp::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_app_icon_decodes_cleanly() {
        let icon = load_app_icon().expect("embedded icon.png should decode");
        assert_eq!(icon.size(), (256, 256));
    }
}
