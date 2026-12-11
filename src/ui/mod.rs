//! Graphical user interface (egui/eframe).

pub mod app;
pub mod editor;
pub mod highlight;
pub mod managers;
pub mod serial;
pub mod widgets;

use std::path::PathBuf;

/// Launch the IDE window.
pub fn run(open: Option<PathBuf>) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Better Arduino IDE")
            .with_inner_size([1200.0, 800.0])
            .with_min_inner_size([640.0, 400.0])
            .with_app_id("better-arduino-ide"),
        persist_window: true,
        ..Default::default()
    };
    eframe::run_native(
        "Better Arduino IDE",
        options,
        Box::new(move |cc| Ok(Box::new(app::IdeApp::new(cc, open)))),
    )
}
