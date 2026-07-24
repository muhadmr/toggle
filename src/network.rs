use crate::toggle::{ToggleState, ToggleTarget};
use std::process::Command;

pub struct NetworkAdapter {
    adapter_name: String,
}

impl NetworkAdapter {
    pub fn new(name: &str) -> Self {
        Self {
            adapter_name: name.to_owned(),
        }
    }
}

impl ToggleTarget for NetworkAdapter {
    fn status(&self) -> Result<ToggleState, String> {
        let output = Command::new("netsh")
            .args(["interface", "show", "interface", &self.adapter_name])
            .output()
            .map_err(|e| format!("netsh: {e}"))?;

        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);

        // Look for "Admin State:" line
        for line in stdout.lines().chain(stderr.lines()) {
            if line.contains("Admin State") {
                if line.to_lowercase().contains("enabled") {
                    return Ok(ToggleState::On);
                } else if line.to_lowercase().contains("disabled") {
                    return Ok(ToggleState::Off);
                }
            }
        }

        Err(format!("adapter not found: {}", self.adapter_name))
    }

    fn enable(&self) -> Result<(), String> {
        // Already enabled?
        if let Ok(ToggleState::On) = self.status() {
            return Ok(());
        }

        let output = Command::new("netsh")
            .args([
                "interface",
                "set",
                "interface",
                &self.adapter_name,
                "admin=enabled",
            ])
            .output()
            .map_err(|e| format!("netsh: {e}"))?;

        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(format!("netsh enable failed: {}", stderr.trim()))
        }
    }

    fn disable(&self) -> Result<(), String> {
        // Already disabled?
        if let Ok(ToggleState::Off) = self.status() {
            return Ok(());
        }

        let output = Command::new("netsh")
            .args([
                "interface",
                "set",
                "interface",
                &self.adapter_name,
                "admin=disabled",
            ])
            .output()
            .map_err(|e| format!("netsh: {e}"))?;

        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(format!("netsh disable failed: {}", stderr.trim()))
        }
    }
}
