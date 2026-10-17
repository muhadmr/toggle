use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    System,
    Dark,
    Light,
}

impl ThemeMode {
    pub fn to_egui(self) -> egui::ThemePreference {
        match self {
            ThemeMode::System => egui::ThemePreference::System,
            ThemeMode::Dark => egui::ThemePreference::Dark,
            ThemeMode::Light => egui::ThemePreference::Light,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToggleItem {
    pub name: String,
    pub kind: String,
    pub target: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub items: Vec<ToggleItem>,
    #[serde(default)]
    pub startup_enabled: bool,
    #[serde(default)]
    pub theme: ThemeMode,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct WindowSettings {
    pub x: i32,
    pub y: i32,
}

fn app_data_dir() -> PathBuf {
    let path = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("toggle");
    let _ = fs::create_dir_all(&path);
    path
}

fn config_path() -> PathBuf {
    app_data_dir().join("items.json")
}

fn window_settings_path() -> PathBuf {
    app_data_dir().join("window.json")
}

fn default_config() -> AppConfig {
    AppConfig {
        startup_enabled: false,
        theme: ThemeMode::System,
        items: vec![
            ToggleItem {
                name: "MySQL".into(),
                kind: "service".into(),
                target: "MySQL80".into(),
            },
            ToggleItem {
                name: "SQL Server".into(),
                kind: "service".into(),
                target: "MSSQLSERVER".into(),
            },
            ToggleItem {
                name: "Print Spooler".into(),
                kind: "service".into(),
                target: "Spooler".into(),
            },
            ToggleItem {
                name: "WiFi".into(),
                kind: "network".into(),
                target: "WiFi".into(),
            },
        ],
    }
}

/// Atomic write: write to temp file, then rename.
fn atomic_write<T: Serialize>(path: &PathBuf, data: &T) {
    let tmp = path.with_extension("tmp");
    let res: io::Result<()> = (|| {
        let file = fs::File::create(&tmp)?;
        let mut writer = io::BufWriter::new(file);
        serde_json::to_writer_pretty(&mut writer, data)?;
        writer.flush()?;
        drop(writer);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if let Err(e) = res {
        eprintln!("Failed to save config to {:?}: {e}", path);
    }
}

pub fn load_config() -> AppConfig {
    match fs::read_to_string(config_path()) {
        Ok(content) => serde_json::from_str(&content).unwrap_or_else(|e| {
            eprintln!("Corrupt config ({e}), using defaults");
            let cfg = default_config();
            atomic_write(&config_path(), &cfg);
            cfg
        }),
        Err(_) => {
            let cfg = default_config();
            atomic_write(&config_path(), &cfg);
            cfg
        }
    }
}

pub fn save_config(cfg: &AppConfig) {
    atomic_write(&config_path(), cfg);
}

fn default_window_settings() -> WindowSettings {
    #[cfg(target_os = "windows")]
    {
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
            let sw = GetSystemMetrics(SM_CXSCREEN) as i32;
            let sh = GetSystemMetrics(SM_CYSCREEN) as i32;
            WindowSettings {
                x: ((sw - 280) / 2).max(0),
                y: ((sh - 400) / 2).max(0),
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    WindowSettings { x: 100, y: 100 }
}

pub fn load_window_settings() -> WindowSettings {
    match fs::read_to_string(window_settings_path()) {
        Ok(content) => serde_json::from_str(&content).unwrap_or_else(|e| {
            eprintln!("Corrupt window settings ({e}), using defaults");
            let ws = default_window_settings();
            atomic_write(&window_settings_path(), &ws);
            ws
        }),
        Err(_) => {
            let ws = default_window_settings();
            atomic_write(&window_settings_path(), &ws);
            ws
        }
    }
}

pub fn save_window_settings(ws: &WindowSettings) {
    atomic_write(&window_settings_path(), ws);
}
