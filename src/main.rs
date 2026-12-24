#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod profile;
mod session;
mod sftp;
mod tabs;
mod terminal;
mod ui;
#[cfg(windows)]
mod windows_dpi_guard;

use cpui::{Appearance, Bitmap, FontSpec, Options};

use crate::app::TermcApp;

const APP_ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

fn load_app_icon() -> Option<Bitmap> {
    match Bitmap::from_png(APP_ICON_PNG) {
        Ok(bitmap) => Some(bitmap),
        Err(err) => {
            log::warn!("Failed to decode embedded app icon: {err}");
            None
        }
    }
}

fn main() -> Result<(), cpui::Error> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let mut options = Options::new("Termc")
        .size(1100, 700)
        .min_size(520, 320)
        .centered()
        .decorations(false)
        .appearance(Appearance::Dark)
        .mono_font(FontSpec::Name("Cascadia Mono".into()));

    if let Some(icon) = load_app_icon() {
        options = options.icon(icon);
    }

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
