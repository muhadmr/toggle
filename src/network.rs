use crate::toggle::{ToggleState, ToggleTarget};
use std::os::windows::process::CommandExt;
use std::process::Command;
use windows::Win32::NetworkManagement::IpHelper::{
    ConvertInterfaceAliasToLuid, GetIfEntry2Ex, MIB_IF_ROW2, MibIfEntryNormalWithoutStatistics,
};
use windows::Win32::NetworkManagement::Ndis::{NET_IF_ADMIN_STATUS_DOWN, NET_IF_ADMIN_STATUS_UP};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::core::PCWSTR;

pub struct NetworkAdapter {
    adapter_name: String,
}

impl NetworkAdapter {
    pub fn new(name: &str) -> Self {
        Self {
            adapter_name: name.to_owned(),
        }
    }

    fn set_admin_state(&self, admin_arg: &str, action: &str) -> Result<(), String> {
        let output = Command::new("netsh")
            .args([
                "interface",
                "set",
                "interface",
                &self.adapter_name,
                admin_arg,
            ])
            .creation_flags(CREATE_NO_WINDOW.0)
            .output()
            .map_err(|e| format!("netsh: {e}"))?;

        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = if stderr.trim().is_empty() {
                String::from_utf8_lossy(&output.stdout).trim().to_owned()
            } else {
                stderr.trim().to_owned()
            };
            Err(format!("netsh {action} failed: {detail}"))
        }
    }
}

impl ToggleTarget for NetworkAdapter {
    fn status(&self) -> Result<ToggleState, String> {
        if self.adapter_name.is_empty() || self.adapter_name.contains('\0') {
            return Err("Enter a network adapter alias.".into());
        }
        let alias: Vec<u16> = self.adapter_name.encode_utf16().chain([0]).collect();
        let mut row = MIB_IF_ROW2::default();
        unsafe { ConvertInterfaceAliasToLuid(PCWSTR(alias.as_ptr()), &mut row.InterfaceLuid) }
            .ok()
            .map_err(|e| format!("Find network adapter {}: {e}", self.adapter_name))?;
        unsafe { GetIfEntry2Ex(MibIfEntryNormalWithoutStatistics, &mut row) }
            .ok()
            .map_err(|e| format!("Read network adapter {}: {e}", self.adapter_name))?;
        Ok(match row.AdminStatus {
            NET_IF_ADMIN_STATUS_UP => ToggleState::On,
            NET_IF_ADMIN_STATUS_DOWN => ToggleState::Off,
            _ => ToggleState::Unknown,
        })
    }

    fn enable(&self) -> Result<(), String> {
        if let Ok(ToggleState::On) = self.status() {
            return Ok(());
        }
        self.set_admin_state("admin=enabled", "enable")
    }

    fn disable(&self) -> Result<(), String> {
        if let Ok(ToggleState::Off) = self.status() {
            return Ok(());
        }
        self.set_admin_state("admin=disabled", "disable")
    }
}
