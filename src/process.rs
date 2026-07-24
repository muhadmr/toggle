use crate::toggle::{ToggleState, ToggleTarget};
use std::mem;
use windows::core::PCWSTR;
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
    TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, TerminateProcess, PROCESS_TERMINATE,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub struct WindowsProcess {
    process_name: String,
}

impl WindowsProcess {
    pub fn new(name: &str) -> Self {
        Self {
            process_name: name.to_owned(),
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Find the PID of a running process by name. Returns None if not running.
    fn find_pid(name: &str) -> Option<u32> {
        // Extract just the filename if a full path was given
        let search_name = std::path::Path::new(name)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(name);

        let snapshot = unsafe {
            CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()
        }?;

        let mut entry = PROCESSENTRY32W {
            dwSize: mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        let mut result = None;
        if unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok() {
            loop {
                let exe_name = String::from_utf16_lossy(
                    &entry.szExeFile[..entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(260)]
                );
                if exe_name.eq_ignore_ascii_case(search_name) {
                    result = Some(entry.th32ProcessID);
                    break;
                }
                if unsafe { Process32NextW(snapshot, &mut entry) }.is_err() {
                    break;
                }
            }
        }

        unsafe { let _ = CloseHandle(snapshot); }
        result
    }
}

impl ToggleTarget for WindowsProcess {
    fn status(&self) -> Result<ToggleState, String> {
        match Self::find_pid(&self.process_name) {
            Some(_) => Ok(ToggleState::On),
            None => Ok(ToggleState::Off),
        }
    }

    fn enable(&self) -> Result<(), String> {
        // If already running, nothing to do.
        if Self::find_pid(&self.process_name).is_some() {
            return Ok(());
        }

        let wide = Self::to_wide(&self.process_name);
        let result = unsafe {
            ShellExecuteW(
                None,
                PCWSTR::null(),    // default operation ("open")
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),    // no params
                PCWSTR::null(),    // no working dir
                SW_SHOWNORMAL,
            )
        };

        // ShellExecuteW returns a value > 32 on success.
        if result.0 as isize > 32 {
            Ok(())
        } else {
            let code = result.0 as isize;
            Err(format!("ShellExecuteW failed: exit code {code}"))
        }
    }

    fn disable(&self) -> Result<(), String> {
        match Self::find_pid(&self.process_name) {
            Some(pid) => {
                let handle = unsafe {
                    OpenProcess(PROCESS_TERMINATE, false, pid)
                }.map_err(|e| format!("OpenProcess({pid}) failed: {e}"))?;

                unsafe { TerminateProcess(handle, 1) }
                    .map_err(|e| format!("TerminateProcess({pid}) failed: {e}"))?;

                unsafe { let _ = CloseHandle(handle); }
                Ok(())
            }
            None => {
                // Not running — already "disabled."
                Ok(())
            }
        }
    }
}
