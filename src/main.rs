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
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::ViewportBuilder;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    let ws = config::load_window_settings();

    // Tray channel
    let (tray_tx, tray_rx) = mpsc::channel::<tray::TrayMessage>();

    // Toggle result channel
    let (toggle_tx, toggle_result_rx) = mpsc::channel::<(String, String, Result<(), String>)>();

    // Status polling channel and shared state
    let (status_tx, status_rx) = mpsc::channel::<app::StatusUpdate>();
    let poll_items = Arc::new(RwLock::new(Vec::new()));
    let is_visible = Arc::new(AtomicBool::new(true));

    let app_state = app::ToggleApp::new(
        tray_rx,
        toggle_result_rx,
        toggle_tx,
        status_rx,
        poll_items.clone(),
        is_visible.clone(),
    );

    let native_options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_always_on_top()
            .with_decorations(false)
            .with_inner_size([280.0, 400.0])
            .with_min_inner_size([260.0, 200.0])
            .with_position([ws.x as f32, ws.y as f32])
            .with_icon(egui::IconData {
                rgba: include_bytes!("../assets/icon_32.rgba").to_vec(),
                width: 32,
                height: 32,
            })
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

            // Apply configured theme
            app::ToggleApp::apply_theme(&cc.egui_ctx, app_state.theme());
            // Tray thread
            let tray_ctx = cc.egui_ctx.clone();
            thread::spawn(move || {
                tray::run_tray(tray_tx, tray_ctx);
            });

            // Dedicated background status polling thread
            let poll_items_ref = poll_items;
            let is_visible_ref = is_visible;
            let poller_ctx = cc.egui_ctx.clone();
            thread::spawn(move || {
                let mut known_states = HashMap::<String, toggle::ToggleState>::new();
                let mut last_trim = Instant::now();
                loop {
                    let visible = is_visible_ref.load(Ordering::Relaxed);
                    let sleep_duration = if visible {
                        Duration::from_secs(2)
                    } else {
                        Duration::from_secs(4)
                    };
                    thread::sleep(sleep_duration);

                    let items = match poll_items_ref.read() {
                        Ok(lock) => lock.clone(),
                        Err(_) => Vec::new(),
                    };

                    let mut has_changes = false;
                    for item in items {
                        if let Ok(target) = registry::create_target(&item.kind, &item.target) {
                            let state = target.status().unwrap_or(toggle::ToggleState::Unknown);
                            if known_states.get(&item.target) != Some(&state) {
                                known_states.insert(item.target.clone(), state);
                                let _ = status_tx.send(app::StatusUpdate {
                                    target: item.target,
                                    state,
                                });
                                has_changes = true;
                            }
                        }
                    }

                    if has_changes && visible {
                        poller_ctx.request_repaint();
                    }

                    if last_trim.elapsed() >= Duration::from_secs(30) {
                        last_trim = Instant::now();
                        app::trim_working_set();
                    }
                }
            });

            Ok(Box::new(app_state))
        }),
    );
}
