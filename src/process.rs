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

#[cfg(target_os = "windows")]
pub fn browse_executable() -> Option<String> {
    use windows::core::PWSTR;
    use windows::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };

    let mut file_buf = [0u16; 1024];
    let filter: Vec<u16> = "Executable (*.exe)\0*.exe\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();

    let mut ofn = OPENFILENAMEW {
        lStructSize: mem::size_of::<OPENFILENAMEW>() as u32,
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        nFilterIndex: 1,
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST,
        ..Default::default()
    };

    if unsafe { GetOpenFileNameW(&mut ofn) }.as_bool() {
        let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
        Some(String::from_utf16_lossy(&file_buf[..len]))
    } else {
        None
    }
}

#[cfg(not(target_os = "windows"))]
pub fn browse_executable() -> Option<String> {
    None
}

struct AutoHandle(windows::Win32::Foundation::HANDLE);

impl Drop for AutoHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn matches_exe_name(sz_exe_file: &[u16], search_name: &str) -> bool {
    let null_pos = sz_exe_file.iter().position(|&c| c == 0).unwrap_or(sz_exe_file.len());
    let exe_slice = &sz_exe_file[..null_pos];
    if exe_slice.len() != search_name.len() {
        return false;
    }
    exe_slice.iter().zip(search_name.bytes()).all(|(&u, b)| {
        u < 128 && (u as u8).to_ascii_lowercase() == b.to_ascii_lowercase()
    })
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
        let _guard = AutoHandle(snapshot);

        let mut entry = PROCESSENTRY32W {
            dwSize: mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        if unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok() {
            loop {
                if matches_exe_name(&entry.szExeFile, search_name) {
                    return Some(entry.th32ProcessID);
                }
                if unsafe { Process32NextW(snapshot, &mut entry) }.is_err() {
                    break;
                }
            }
        }

        None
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
                let _guard = AutoHandle(handle);

                unsafe { TerminateProcess(handle, 1) }
                    .map_err(|e| format!("TerminateProcess({pid}) failed: {e}"))?;

                Ok(())
            }
            None => {
                // Not running — already "disabled."
                Ok(())
            }
        }
    }
}
