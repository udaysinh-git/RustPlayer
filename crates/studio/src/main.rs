//! A desktop program for making Flash games.

// Windows would open a console next to the window otherwise.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod board;
mod code;
mod document;
mod player;
mod recent;
mod theme;

use std::path::PathBuf;

use eframe::egui;

fn main() -> eframe::Result {
    let viewport = egui::ViewportBuilder::default()
        .with_title("RustPlayer Studio")
        .with_app_id("rustplayer-studio")
        .with_inner_size([1180.0, 760.0])
        .with_min_inner_size([640.0, 420.0]);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let path = std::env::args_os().nth(1).map(PathBuf::from);
    eframe::run_native(
        "RustPlayer Studio",
        options,
        Box::new(|context| {
            theme::apply(&context.egui_ctx);
            Ok(Box::new(app::Studio::new(path)))
        }),
    )
}
