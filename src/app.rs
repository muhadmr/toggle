use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Instant;

use egui::{Align, Color32, Layout, RichText, ViewportCommand};
use egui::panel::{CentralPanel, Panel};

use crate::config::{self, AppConfig, ToggleItem, WindowSettings};
use crate::process;
use crate::registry;
use crate::startup;
use crate::toggle::ToggleState;
use crate::tray::TrayMessage;

fn icon(glyph: &str) -> RichText {
    RichText::new(glyph).size(16.0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Main,
    Settings,
}

pub struct StatusUpdate {
    pub target: String,
    pub state: ToggleState,
}

pub struct ToggleApp {
    config: AppConfig,
    item_states: HashMap<String, ToggleState>,
    /// Previous state + time of transition start (for smooth color interpolation).
    prev_states: HashMap<String, (ToggleState, Instant)>,
    tab: Tab,
    editing_index: Option<usize>,
    name_input: String,
    kind_input: String,
    tray_rx: Receiver<TrayMessage>,
    toggle_result_rx: Receiver<(String, String, Result<(), String>)>,
    toggle_tx: Sender<(String, String, Result<(), String>)>,
    status_rx: Receiver<StatusUpdate>,
    poll_items: Arc<RwLock<Vec<ToggleItem>>>,
    is_visible: Arc<AtomicBool>,
    target_input: String,
    toggle_in_progress: HashSet<String>,
    error_message: Option<(String, Instant)>,
    window_settings: WindowSettings,
    show_window: bool,
    startup_enabled: bool,
    close_to_tray: bool,
    last_pos: Option<[f32; 2]>,
    pos_stable_since: Option<Instant>,
    frames_rendered: u32,
    was_hidden: bool,
}

#[cfg(target_os = "windows")]
pub fn trim_working_set() {
    unsafe {
        use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
        use windows::Win32::System::Threading::GetCurrentProcess;
        let _ = EmptyWorkingSet(GetCurrentProcess());
    }
}

#[cfg(not(target_os = "windows"))]
pub fn trim_working_set() {}

impl ToggleApp {
    pub fn new(
        tray_rx: Receiver<TrayMessage>,
        toggle_result_rx: Receiver<(String, String, Result<(), String>)>,
        toggle_tx: Sender<(String, String, Result<(), String>)>,
        status_rx: Receiver<StatusUpdate>,
        poll_items: Arc<RwLock<Vec<ToggleItem>>>,
        is_visible: Arc<AtomicBool>,
    ) -> Self {
        let config = config::load_config();
        let window_settings = config::load_window_settings();
        let ws = clamp_to_screen(window_settings);
        let startup_enabled = config.startup_enabled;

        if let Ok(mut lock) = poll_items.write() {
            *lock = config.items.clone();
        }

        Self {
            config,
            item_states: HashMap::new(),
            prev_states: HashMap::new(),
            tab: Tab::Main,
            editing_index: None,
            name_input: String::new(),
            kind_input: "service".into(),
            target_input: String::new(),
            tray_rx,
            status_rx,
            poll_items,
            is_visible,
            toggle_in_progress: HashSet::new(),
            error_message: None,
            window_settings: ws,
            show_window: true,
            toggle_result_rx,
            toggle_tx,
            startup_enabled,
            close_to_tray: false,
            last_pos: None,
            pos_stable_since: None,
            frames_rendered: 0,
            was_hidden: false,
        }
    }

    pub fn theme(&self) -> config::ThemeMode {
        self.config.theme
    }

    pub fn apply_theme(ctx: &egui::Context, theme: config::ThemeMode) {
        ctx.set_theme(theme.to_egui());
    }

    pub fn sync_poll_items(&self) {
        if let Ok(mut lock) = self.poll_items.write() {
            *lock = self.config.items.clone();
        }
    }
}

fn clamp_to_screen(ws: WindowSettings) -> WindowSettings {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };

        let pt = POINT { x: ws.x, y: ws.y };
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };

        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let work = mi.rcWork;
            let max_x = (work.right - 280).max(work.left);
            let max_y = (work.bottom - 400).max(work.top);
            let x = ws.x.clamp(work.left, max_x);
            let y = ws.y.clamp(work.top, max_y);
            return WindowSettings { x, y };
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = ws;
    ws
}

const SNAP_MARGIN: f32 = 20.0;
const SNAP_DELAY_MS: u64 = 400;

impl eframe::App for ToggleApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Drain tray messages
        while let Ok(msg) = self.tray_rx.try_recv() {
            match msg {
                TrayMessage::Show => {
                    self.show_window = true;
                    self.is_visible.store(true, Ordering::Relaxed);
                    self.window_settings = clamp_to_screen(self.window_settings);
                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(
                        self.window_settings.x as f32,
                        self.window_settings.y as f32,
                    )));
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                TrayMessage::Exit => {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                    return;
                }
            }
        }

        // Drain toggle results
        while let Ok((target, kind, result)) = self.toggle_result_rx.try_recv() {
            self.toggle_in_progress.remove(&target);
            match result {
                Ok(()) => {
                    if let Ok(t) = registry::create_target(&kind, &target) {
                        if let Ok(state) = t.status() {
                            self.transition_state(&target, state);
                        }
                    }
                }
                Err(msg) => {
                    self.error_message = Some((format!("{target} failed: {msg}"), Instant::now()));
                }
            }
        }

        // Drain background status updates
        while let Ok(update) = self.status_rx.try_recv() {
            if !self.toggle_in_progress.contains(&update.target) {
                self.transition_state(&update.target, update.state);
            }
        }

        // Hide window
        if !self.show_window {
            if !self.was_hidden {
                self.was_hidden = true;
                self.is_visible.store(false, Ordering::Relaxed);
                ctx.send_viewport_cmd(ViewportCommand::Visible(false));
                trim_working_set();
            }
            return;
        }

        if self.was_hidden {
            self.was_hidden = false;
            self.is_visible.store(true, Ordering::Relaxed);
        }

        self.frames_rendered = self.frames_rendered.saturating_add(1);
        if self.frames_rendered == 3 {
            trim_working_set();
        }

        // Clean up expired transitions
        self.prev_states.retain(|_, (_, start)| start.elapsed().as_secs_f32() < 0.3);

        // Repaint only while color transition is animating
        let is_animating = self.prev_states.values().any(|(_, start)| start.elapsed().as_secs_f32() < 0.3);
        if is_animating {
            ctx.request_repaint();
        }

        // Edge snap: track position, snap when stable
        if let Some(pos) = ctx.input(|i| i.viewport().outer_rect.map(|r| [r.min.x, r.min.y])) {
            self.window_settings = WindowSettings {
                x: pos[0] as i32,
                y: pos[1] as i32,
            };

            if self.last_pos != Some(pos) {
                self.last_pos = Some(pos);
                self.pos_stable_since = Some(Instant::now());
                ctx.request_repaint_after(std::time::Duration::from_millis(SNAP_DELAY_MS));
            } else if let Some(since) = self.pos_stable_since {
                let elapsed = since.elapsed().as_millis() as u64;
                if elapsed >= SNAP_DELAY_MS {
                    self.pos_stable_since = None;
                    let snapped = snap_to_edges(pos[0], pos[1]);
                    if snapped != pos {
                        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(
                            egui::Pos2::new(snapped[0], snapped[1]),
                        ));
                    }
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_millis(SNAP_DELAY_MS - elapsed));
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Error banner
        if let Some((ref msg, ts)) = self.error_message {
            if ts.elapsed().as_secs() >= 4 {
                self.error_message = None;
            } else {
                let error_color = if ui.visuals().dark_mode {
                    Color32::from_rgb(255, 90, 90)
                } else {
                    Color32::from_rgb(210, 30, 30)
                };
                Panel::bottom("error_banner")
                    .show_separator_line(false)
                    .show(ui, |ui| {
                        ui.colored_label(error_color, msg);
                    });
            }
        }

        let is_dark = ui.visuals().dark_mode;
        let title_bg = if is_dark {
            Color32::from_rgb(38, 44, 60)
        } else {
            Color32::from_rgb(228, 234, 246)
        };
        let title_fg = if is_dark {
            Color32::from_rgb(220, 225, 235)
        } else {
            Color32::from_rgb(30, 35, 45)
        };

        // Title bar — drag handle
        Panel::top("title_bar")
            .frame(egui::Frame::side_top_panel(&ui.style()).fill(title_bg))
            .show_separator_line(true)
            .show(ui, |ui| {
                let bar_rect = ui.available_rect_before_wrap();
                let bar_w = ui.available_width();
                let btn_w = 28.0;
                let label_w = 50.0;
                let pad = ((bar_w - label_w - btn_w) / 2.0).max(0.0);
                let mut quit_clicked = false;

                ui.horizontal(|ui| {
                    ui.add_space(pad);
                    ui.add(
                        egui::Label::new(
                            RichText::new("Toggle")
                                .size(13.0)
                                .color(title_fg),
                        ),
                    );
                    ui.add_space(pad);
                    if ui
                        .small_button(icon("\u{E4F6}"))
                        .on_hover_text("Quit")
                        .clicked()
                    {
                        quit_clicked = true;
                    }
                });

                if quit_clicked {
                    if self.close_to_tray {
                        self.show_window = false;
                    } else {
                        ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                    }
                }

                let drag_rect = egui::Rect::from_min_max(
                    bar_rect.min,
                    egui::pos2(bar_rect.max.x - btn_w, bar_rect.max.y),
                );
                let bar_resp = ui.interact(drag_rect, ui.id().with("title_drag"), egui::Sense::drag());
                if bar_resp.drag_started_by(egui::PointerButton::Primary) {
                    ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
                }
            });

        // Main content
        CentralPanel::default().show(ui, |ui| match self.tab {
            Tab::Main => self.render_main_tab(ui),
            Tab::Settings => self.render_settings_tab(ui),
        });
    }


    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        config::save_window_settings(&self.window_settings);
    }
}

// ---- Helpers ----

impl ToggleApp {
    /// Record a state change for smooth animation.
    fn transition_state(&mut self, target: &str, new_state: ToggleState) {
        match self.item_states.get_mut(target) {
            Some(curr) => {
                if *curr != new_state {
                    let old = *curr;
                    *curr = new_state;
                    self.prev_states
                        .insert(target.to_owned(), (old, Instant::now()));
                }
            }
            None => {
                self.item_states.insert(target.to_owned(), new_state);
            }
        }
    }

    /// Interpolated dot color between previous and current state.
    fn dot_color(&self, target: &str, default: ToggleState) -> Color32 {
        let current = self.item_states.get(target).copied().unwrap_or(default);
        let color_of = |s: ToggleState| match s {
            ToggleState::On => Color32::from_rgb(80, 220, 80),
            ToggleState::Off => Color32::from_rgb(220, 80, 80),
            ToggleState::Pending => Color32::from_rgb(220, 200, 60),
            ToggleState::Unknown => Color32::from_rgb(140, 140, 140),
        };

        if let Some((prev, start)) = self.prev_states.get(target) {
            let elapsed = start.elapsed().as_secs_f32();
            let t = (elapsed / 0.3).clamp(0.0, 1.0);
            if t >= 1.0 {
                return color_of(current);
            }
            let from = color_of(*prev);
            let to = color_of(current);
            return Color32::from_rgb(
                lerp(from.r(), to.r(), t),
                lerp(from.g(), to.g(), t),
                lerp(from.b(), to.b(), t),
            );
        }
        color_of(current)
    }
}

fn lerp(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t) as u8
}

fn snap_to_edges(x: f32, y: f32) -> [f32; 2] {
    #[cfg(target_os = "windows")]
    unsafe {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };

        let pt = POINT {
            x: x as i32,
            y: y as i32,
        };
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };

        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            let left = mi.rcWork.left as f32;
            let top = mi.rcWork.top as f32;
            let right = mi.rcWork.right as f32;
            let bottom = mi.rcWork.bottom as f32;

            let sx = if (x - left).abs() < SNAP_MARGIN {
                left
            } else if (right - (x + 280.0)).abs() < SNAP_MARGIN {
                (right - 280.0).max(left)
            } else {
                x
            };

            let sy = if (y - top).abs() < SNAP_MARGIN {
                top
            } else if (bottom - (y + 50.0)).abs() < SNAP_MARGIN {
                (bottom - 50.0).max(top)
            } else {
                y
            };

            return [sx, sy];
        }
    }
    #[cfg(not(target_os = "windows"))]
    let _ = (x, y);
    [x, y]
}

// ---- Main Tab ----

impl ToggleApp {
    fn render_main_tab(&mut self, ui: &mut egui::Ui) {
        let toggle_tx = self.toggle_tx.clone();

        // Action buttons
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Hide").on_hover_text("Hide to tray").clicked() {
                    self.show_window = false;
                }
                if ui
                    .button(icon("\u{E272}"))
                    .on_hover_text("Settings")
                    .clicked()
                {
                    self.tab = Tab::Settings;
                    self.name_input.clear();
                    self.kind_input = "service".into();
                    self.target_input.clear();
                    self.editing_index = None;
                }
                let is_dark = ui.visuals().dark_mode;
                let theme_icon = if is_dark { "\u{E4B8}" } else { "\u{E35E}" };
                let theme_hover = if is_dark { "Switch to light theme" } else { "Switch to dark theme" };
                if ui.button(icon(theme_icon)).on_hover_text(theme_hover).clicked() {
                    let next_theme = if is_dark {
                        config::ThemeMode::Light
                    } else {
                        config::ThemeMode::Dark
                    };
                    self.config.theme = next_theme;
                    config::save_config(&self.config);
                    Self::apply_theme(ui.ctx(), next_theme);
                }
            });
        });

        ui.separator();

        ui.horizontal(|ui| {
            if ui.small_button("Start All").clicked() {
                let ctx = ui.ctx().clone();
                for item in &self.config.items {
                    if self.item_states.get(&item.target) != Some(&ToggleState::On) {
                        self.toggle_in_progress.insert(item.target.clone());
                        let tx = toggle_tx.clone();
                        let target = item.target.clone();
                        let kind = item.kind.clone();
                        let ctx_clone = ctx.clone();
                        thread::spawn(move || {
                            let result = registry::create_target(&kind, &target)
                                .and_then(|t| t.enable());
                            let _ = tx.send((target, kind, result));
                            ctx_clone.request_repaint();
                        });
                    }
                }
            }
            if ui.small_button("Stop All").clicked() {
                let ctx = ui.ctx().clone();
                for item in &self.config.items {
                    if self.item_states.get(&item.target) == Some(&ToggleState::On) {
                        self.toggle_in_progress.insert(item.target.clone());
                        let tx = toggle_tx.clone();
                        let target = item.target.clone();
                        let kind = item.kind.clone();
                        let ctx_clone = ctx.clone();
                        thread::spawn(move || {
                            let result = registry::create_target(&kind, &target)
                                .and_then(|t| t.disable());
                            let _ = tx.send((target, kind, result));
                            ctx_clone.request_repaint();
                        });
                    }
                }
            }
        });

        ui.separator();
        ui.add_space(4.0);

        enum MainAction {
            Toggle { target: String, kind: String, is_on: bool },
            Edit(usize),
            Remove(usize),
        }
        let mut action: Option<MainAction> = None;

        // Items
        for (idx, item) in self.config.items.iter().enumerate() {
            let state = self
                .item_states
                .get(&item.target)
                .copied()
                .unwrap_or(ToggleState::Unknown);
            let in_progress = self.toggle_in_progress.contains(&item.target);

            let row_response = ui
                .horizontal(|ui| {
                    let dot = self.dot_color(&item.target, ToggleState::Unknown);
                    ui.colored_label(dot, "\u{25CF}");
                    ui.label(&item.name);
                    let kind_badge = match item.kind.as_str() {
                        "service" => "[service]",
                        "process" => "[process]",
                        "network" => "[network]",
                        _ => &item.kind,
                    };
                    ui.label(
                        RichText::new(kind_badge)
                            .color(ui.visuals().weak_text_color())
                            .size(11.0),
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if in_progress {
                            ui.add(egui::Spinner::new());
                        } else {
                            let is_on = state == ToggleState::On;
                            let pill_text = if is_on { " ON " } else { "OFF" };
                            if ui
                                .small_button(RichText::new(pill_text).color(ui.visuals().text_color()))
                                .clicked()
                            {
                                action = Some(MainAction::Toggle {
                                    target: item.target.clone(),
                                    kind: item.kind.clone(),
                                    is_on,
                                });
                            }
                        }
                    });
                })
                .response;

            // Right-click context menu for inline editing
            row_response.context_menu(|ui| {
                if ui.button(icon("\u{E3B4}")).on_hover_text("Edit").clicked() {
                    action = Some(MainAction::Edit(idx));
                }
                if ui.button(icon("\u{E4F6}")).on_hover_text("Remove").clicked() {
                    action = Some(MainAction::Remove(idx));
                }
            });

            ui.add_space(2.0);
        }

        if let Some(act) = action {
            match act {
                MainAction::Toggle { target, kind, is_on } => {
                    self.toggle_in_progress.insert(target.clone());
                    let tx = toggle_tx;
                    let ctx = ui.ctx().clone();
                    thread::spawn(move || {
                        let result = if is_on {
                            registry::create_target(&kind, &target)
                                .and_then(|t| t.disable())
                        } else {
                            registry::create_target(&kind, &target)
                                .and_then(|t| t.enable())
                        };
                        let _ = tx.send((target, kind, result));
                        ctx.request_repaint();
                    });
                }
                MainAction::Edit(idx) => {
                    if let Some(item) = self.config.items.get(idx) {
                        self.name_input = item.name.clone();
                        self.kind_input = item.kind.clone();
                        self.target_input = item.target.clone();
                        self.editing_index = Some(idx);
                        self.tab = Tab::Settings;
                    }
                }
                MainAction::Remove(idx) => {
                    if idx < self.config.items.len() {
                        self.config.items.remove(idx);
                        config::save_config(&self.config);
                        self.sync_poll_items();
                    }
                }
            }
        }
    }
}

// ---- Settings Tab ----

impl ToggleApp {
    fn render_settings_tab(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .button(icon("\u{E058}"))
                            .on_hover_text("Back")
                            .clicked()
                        {
                            self.tab = Tab::Main;
                        }
                    });
                });
                ui.separator();
                ui.add_space(4.0);

                // --- General ---
                ui.label(RichText::new("General").size(13.0).strong());
                ui.add_space(4.0);

                let mut checked = self.startup_enabled;
                if ui
                    .checkbox(&mut checked, "Start at Windows startup")
                    .changed()
                {
                    self.startup_enabled = checked;
                    self.config.startup_enabled = checked;
                    config::save_config(&self.config);
                    if checked {
                        if let Err(e) = startup::enable() {
                            self.startup_enabled = false;
                            self.config.startup_enabled = false;
                            config::save_config(&self.config);
                            self.error_message = Some((e, Instant::now()));
                        }
                    } else if let Err(e) = startup::disable() {
                        self.error_message = Some((e, Instant::now()));
                    }
                }

                let mut ctt = self.close_to_tray;
                if ui
                    .checkbox(&mut ctt, "Close to tray instead of quit")
                    .changed()
                {
                    self.close_to_tray = ctt;
                }

                ui.horizontal(|ui| {
                    ui.label("Theme:");
                    let current_label = match self.config.theme {
                        config::ThemeMode::System => "System",
                        config::ThemeMode::Dark => "Dark",
                        config::ThemeMode::Light => "Light",
                    };
                    egui::ComboBox::from_id_salt("theme_selector")
                        .selected_text(current_label)
                        .show_ui(ui, |ui| {
                            for (mode, label) in [
                                (config::ThemeMode::System, "System"),
                                (config::ThemeMode::Dark, "Dark"),
                                (config::ThemeMode::Light, "Light"),
                            ] {
                                if ui
                                    .selectable_value(&mut self.config.theme, mode, label)
                                    .clicked()
                                {
                                    config::save_config(&self.config);
                                    Self::apply_theme(ui.ctx(), mode);
                                }
                            }
                        });
                });
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);

                // --- Add / Edit item ---
                ui.label(RichText::new("Toggle Item").size(13.0).strong());
                ui.add_space(4.0);

                ui.horizontal(|ui| {
                    ui.label("Name:");
                    let edit_width = ui.available_width().max(40.0);
                    ui.add_sized(
                        [edit_width, ui.spacing().interact_size.y],
                        egui::TextEdit::singleline(&mut self.name_input).clip_text(true),
                    );
                });
                ui.horizontal(|ui| {
                    ui.label("Kind:");
                    egui::ComboBox::from_id_salt("kind_combo")
                        .selected_text(&self.kind_input)
                        .show_ui(ui, |ui| {
                            for kind in registry::available_kinds() {
                                if ui
                                    .selectable_label(self.kind_input == *kind, *kind)
                                    .clicked()
                                {
                                    self.kind_input = kind.to_string();
                                }
                            }
                        });
                    if ui.small_button("\u{2026}").on_hover_text("Browse...").clicked() {
                        match self.kind_input.as_str() {
                            "service" => {
                                let _ = std::process::Command::new("cmd")
                                    .args(["/c", "start", "services.msc"])
                                    .spawn();
                            }
                            "process" => {
                                if let Some(path) = process::browse_executable() {
                                    if self.name_input.is_empty() {
                                        if let Some(stem) = std::path::Path::new(&path)
                                            .file_stem()
                                            .and_then(|s| s.to_str())
                                        {
                                            self.name_input = stem.to_string();
                                        }
                                    }
                                    self.target_input = path;
                                }
                            }
                            "network" => {
                                let _ = std::process::Command::new("cmd")
                                    .args(["/c", "start", "ncpa.cpl"])
                                    .spawn();
                            }
                            _ => {}
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Target:");
                    let browse_width = if self.kind_input == "process" {
                        ui.spacing().interact_size.x.max(24.0) + ui.spacing().item_spacing.x
                    } else {
                        0.0
                    };
                    let edit_width = (ui.available_width() - browse_width).max(40.0);
                    ui.add_sized(
                        [edit_width, ui.spacing().interact_size.y],
                        egui::TextEdit::singleline(&mut self.target_input).clip_text(true),
                    );
                    if self.kind_input == "process" {
                        if ui.small_button("\u{2026}").on_hover_text("Browse executable...").clicked() {
                            if let Some(path) = process::browse_executable() {
                                if self.name_input.is_empty() {
                                    if let Some(stem) = std::path::Path::new(&path)
                                        .file_stem()
                                        .and_then(|s| s.to_str())
                                    {
                                        self.name_input = stem.to_string();
                                    }
                                }
                                self.target_input = path;
                            }
                        }
                    }
                });
                ui.add_space(4.0);

                if self.editing_index.is_some() {
                    if ui.button("Update").clicked() {
                        if !self.name_input.is_empty() && !self.target_input.is_empty() {
                            if let Some(idx) = self.editing_index {
                                self.config.items[idx] = ToggleItem {
                                    name: self.name_input.clone(),
                                    kind: self.kind_input.clone(),
                                    target: self.target_input.clone(),
                                };
                                config::save_config(&self.config);
                                self.sync_poll_items();
                                self.clear_form();
                            }
                        }
                    }
                } else if ui.button("Add").clicked() {
                    if !self.name_input.is_empty() && !self.target_input.is_empty() {
                        self.config.items.push(ToggleItem {
                            name: self.name_input.clone(),
                            kind: self.kind_input.clone(),
                            target: self.target_input.clone(),
                        });
                        config::save_config(&self.config);
                        self.sync_poll_items();
                        self.clear_form();
                    }
                }

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(4.0);
                ui.label(RichText::new("Current Items").size(13.0).strong());
                ui.add_space(4.0);

                let mut remove_idx = None;
                let mut edit_idx = None;
                for (idx, item) in self.config.items.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .small_button(icon("\u{E4F6}"))
                                .on_hover_text("Remove")
                                .clicked()
                            {
                                remove_idx = Some(idx);
                            }
                            if ui
                                .small_button(icon("\u{E3B4}"))
                                .on_hover_text("Edit")
                                .clicked()
                            {
                                edit_idx = Some(idx);
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(egui::Label::new(&item.name).truncate());
                            });
                        });
                    });
                    ui.add_space(2.0);
                }

                if let Some(idx) = remove_idx {
                    if idx < self.config.items.len() {
                        self.config.items.remove(idx);
                        config::save_config(&self.config);
                        self.sync_poll_items();
                        if self.editing_index == Some(idx) {
                            self.clear_form();
                        }
                    }
                }

                if let Some(idx) = edit_idx {
                    if let Some(item) = self.config.items.get(idx) {
                        self.name_input = item.name.clone();
                        self.kind_input = item.kind.clone();
                        self.target_input = item.target.clone();
                        self.editing_index = Some(idx);
                    }
                }
            });
    }

    fn clear_form(&mut self) {
        self.name_input.clear();
        self.kind_input = "service".into();
        self.target_input.clear();
        self.editing_index = None;
    }
}
