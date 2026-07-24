#![windows_subsystem = "windows"]

mod app;
mod config;
mod network;
mod process;
mod registry;
mod service;
mod startup;
mod toggle;
mod tray;
use std::sync::mpsc;
use std::thread;

use eframe::egui::{ViewportBuilder, Visuals};

fn main() {
    let _cfg = config::load_config();
    let ws = config::load_window_settings();

    // Tray channel
    let (tray_tx, tray_rx) = mpsc::channel::<tray::TrayMessage>();
    thread::spawn(move || {
        tray::run_tray(tray_tx);
    });

    // Toggle result channel
    let (toggle_tx, toggle_result_rx) = mpsc::channel::<(String, String, Result<(), String>)>();
    let app_state = app::ToggleApp::new(tray_rx, toggle_result_rx, toggle_tx);

    let native_options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_always_on_top()
            .with_decorations(false)
            .with_inner_size([280.0, 400.0])
            .with_min_inner_size([260.0, 200.0])
            .with_position([ws.x as f32, ws.y as f32])
            .with_resizable(true),
        ..Default::default()
    };

    let _ = eframe::run_native(
        "Toggle",
        native_options,
        Box::new(|cc| {
            // Phosphor icon font
            let mut fonts = egui::FontDefinitions::default();
            egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
            cc.egui_ctx.set_fonts(fonts);

            // Dark theme
            cc.egui_ctx.set_visuals(Visuals::dark());

            Ok(Box::new(app_state))
        }),
    );
}
