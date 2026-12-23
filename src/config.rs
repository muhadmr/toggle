use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    System,
    Dark,
    Light,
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
    pub close_to_tray: bool,
    #[serde(default)]
    pub theme: ThemeMode,
}

pub const MIN_WINDOW_SIZE: [f32; 2] = [296.0, 200.0];

fn default_window_size() -> [f32; 2] {
    [296.0, 400.0]
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowSettings {
    pub x: i32,
    pub y: i32,
    #[serde(default = "default_window_size")]
    pub size: [f32; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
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
        close_to_tray: false,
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
fn atomic_write<T: Serialize>(path: &Path, data: &T) -> io::Result<()> {
    static NEXT_WRITE: AtomicU64 = AtomicU64::new(0);
    let (tmp, file) = loop {
        let sequence = NEXT_WRITE.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!("{}.{}.tmp", std::process::id(), sequence));
        match fs::File::create_new(&tmp) {
            Ok(file) => break (tmp, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    };
    let result = (|| {
        let mut writer = io::BufWriter::new(file);
        serde_json::to_writer_pretty(&mut writer, data)?;
        writer.flush()?;
        drop(writer);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn load_or_create<T: Serialize + serde::de::DeserializeOwned>(
    path: &Path,
    defaults: fn() -> T,
) -> Result<T, String> {
    match fs::read_to_string(path) {
        Ok(content) => serde_json::from_str(&content).map_err(|e| {
            format!(
                "Read {}: {e}. Correct the JSON and relaunch Toggle.",
                path.display()
            )
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let data = defaults();
            atomic_write(path, &data).map_err(|e| format!("Create {}: {e}", path.display()))?;
            Ok(data)
        }
        Err(e) => Err(format!(
            "Read {}: {e}. Check file access and relaunch Toggle.",
            path.display()
        )),
    }
}

pub fn load_config() -> Result<AppConfig, String> {
    load_or_create(&config_path(), default_config)
}

pub fn try_save_config(cfg: &AppConfig) -> Result<(), String> {
    let path = config_path();
    atomic_write(&path, cfg).map_err(|e| {
        format!(
            "Save {}: {e}. Check file access and try again.",
            path.display()
        )
    })
}

fn default_window_settings() -> WindowSettings {
    #[cfg(target_os = "windows")]
    {
        unsafe {
            use windows::Win32::UI::WindowsAndMessaging::{
                GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN,
            };
            let sw = GetSystemMetrics(SM_CXSCREEN) as i32;
            let sh = GetSystemMetrics(SM_CYSCREEN) as i32;
            let size = default_window_size();
            WindowSettings {
                x: ((sw - size[0] as i32) / 2).max(0),
                y: ((sh - size[1] as i32) / 2).max(0),
                size,
                scale: None,
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    WindowSettings {
        x: 100,
        y: 100,
        size: default_window_size(),
        scale: None,
    }
}

pub fn load_window_settings() -> Result<WindowSettings, String> {
    let mut settings = load_or_create(&window_settings_path(), default_window_settings)?;
    for (size, minimum) in settings.size.iter_mut().zip(MIN_WINDOW_SIZE) {
        *size = size.max(minimum);
    }
    settings.scale = settings
        .scale
        .filter(|scale| scale.is_finite() && *scale > 0.0);
    Ok(settings)
}

pub fn save_window_settings(ws: &WindowSettings) {
    let path = window_settings_path();
    if let Err(e) = atomic_write(&path, ws) {
        eprintln!("Save {}: {e}", path.display());
    }
}

pub fn log_startup_error(error: &str) {
    let path = app_data_dir().join("startup-error.log");
    if fs::write(&path, error).is_err() {
        let _ = fs::write(std::env::temp_dir().join("toggle-startup-error.log"), error);
    }
    eprintln!("{error}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_config_writes_leave_one_complete_document() -> io::Result<()> {
        let path = std::env::temp_dir().join(format!(
            "toggle-concurrent-test-{}.json",
            std::process::id()
        ));
        let first = "a".repeat(16_384);
        let second = "b".repeat(16_384);
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            let write_first = scope.spawn(|| {
                barrier.wait();
                atomic_write(&path, &first)
            });
            barrier.wait();
            let write_second = atomic_write(&path, &second);
            write_first.join().unwrap().and(write_second)
        })?;
        let data = fs::read_to_string(&path)?;
        fs::remove_file(&path)?;
        let saved: String = serde_json::from_str(&data)?;
        assert!(saved == first || saved == second);
        Ok(())
    }

    #[test]
    fn window_size_defaults_and_round_trips() -> serde_json::Result<()> {
        let mut old: WindowSettings = serde_json::from_str(r#"{"x":42,"y":71}"#)?;
        assert_eq!(old.size, default_window_size());
        assert_eq!(old.scale, None);
        old.size = [420.0, 260.0];
        old.scale = Some(1.25);
        let restored: WindowSettings = serde_json::from_str(&serde_json::to_string(&old)?)?;
        assert_eq!(restored, old);
        Ok(())
    }

    #[test]
    fn close_to_tray_defaults_and_round_trips() -> serde_json::Result<()> {
        let mut config: AppConfig = serde_json::from_str(r#"{"items":[]}"#)?;
        assert!(!config.close_to_tray);
        config.close_to_tray = true;
        let restored: AppConfig = serde_json::from_str(&serde_json::to_string(&config)?)?;
        assert!(restored.close_to_tray);
        Ok(())
    }

    #[test]
    fn legacy_startup_setting_does_not_round_trip() -> serde_json::Result<()> {
        let config: AppConfig = serde_json::from_str(r#"{"items":[],"startup_enabled":true}"#)?;
        assert!(
            serde_json::to_value(config)?
                .get("startup_enabled")
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn malformed_config_is_preserved() -> io::Result<()> {
        let path =
            std::env::temp_dir().join(format!("toggle-config-test-{}.json", std::process::id()));
        let _ = fs::remove_file(&path);
        assert!(load_or_create(&path, default_config).is_ok());
        fs::write(&path, b"{broken")?;
        let result = load_or_create(&path, default_config);
        let content = fs::read(&path);
        fs::remove_file(&path)?;
        assert!(result.is_err());
        assert_eq!(content?, b"{broken");
        Ok(())
    }
}
