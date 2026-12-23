#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod profile;
mod session;
mod sftp;
mod tabs;
mod terminal;
mod ui;

use cpui::{Appearance, FontSpec, Options};

use crate::app::TermcApp;

fn main() -> Result<(), cpui::Error> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let options = Options::new("Termc")
        .size(1100, 700)
        .min_size(520, 320)
        .centered()
        .decorations(false)
        .appearance(Appearance::Dark)
        .mono_font(FontSpec::Name("Cascadia Mono".into()));

    cpui::run(options, TermcApp::new())
}
