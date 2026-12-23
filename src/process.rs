use crate::toggle::{ToggleState, ToggleTarget};
use std::{mem, os::windows::ffi::OsStrExt, path::Path};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES,
};
use windows::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_TERMINATE, QueryFullProcessImageNameW, TerminateProcess,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{Error, PCWSTR, PWSTR};

pub struct WindowsProcess {
    process_name: String,
}

#[cfg(target_os = "windows")]
pub fn browse_executable() -> Option<String> {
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
        let len = file_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(file_buf.len());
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

fn same_windows_string(left: &[u16], right: &[u16]) -> bool {
    unsafe { CompareStringOrdinal(left, right, true) == CSTR_EQUAL }
}

fn query_process_image(handle: &AutoHandle) -> Result<std::ffi::OsString, String> {
    use std::os::windows::ffi::OsStringExt;
    let mut stack_buf = [0u16; 260];
    let mut len = stack_buf.len() as u32;
    match unsafe {
        QueryFullProcessImageNameW(
            handle.0,
            PROCESS_NAME_WIN32,
            PWSTR(stack_buf.as_mut_ptr()),
            &mut len,
        )
    } {
        Ok(()) => return Ok(std::ffi::OsString::from_wide(&stack_buf[..len as usize])),
        Err(e) if e.code() == Error::from(ERROR_INSUFFICIENT_BUFFER).code() => {}
        Err(e) => return Err(format!("Read running executable path: {e}")),
    }

    let mut capacity = 1024usize;
    loop {
        let mut buffer = vec![0u16; capacity];
        let mut len = buffer.len() as u32;
        match unsafe {
            QueryFullProcessImageNameW(
                handle.0,
                PROCESS_NAME_WIN32,
                PWSTR(buffer.as_mut_ptr()),
                &mut len,
            )
        } {
            Ok(()) => return Ok(std::ffi::OsString::from_wide(&buffer[..len as usize])),
            Err(e)
                if e.code() == Error::from(ERROR_INSUFFICIENT_BUFFER).code()
                    && capacity < 32_768 =>
            {
                capacity = (capacity * 2).min(32_768);
            }
            Err(e) => return Err(format!("Read running executable path: {e}")),
        }
    }
}

fn matches_process_image(
    handle: &AutoHandle,
    search_name: &[u16],
    search_path: Option<&Path>,
) -> Result<bool, String> {
    let image = query_process_image(handle)?;
    let image = Path::new(&image);
    if let Some(expected) = search_path {
        return image
            .canonicalize()
            .map(|actual| actual == expected)
            .map_err(|e| format!("Resolve running executable path {}: {e}", image.display()));
    }
    Ok(image.file_name().is_some_and(|filename| {
        same_windows_string(&filename.encode_wide().collect::<Vec<_>>(), search_name)
    }))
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

    fn find_processes(
        name: &str,
        access: PROCESS_ACCESS_RIGHTS,
        stop_after_first: bool,
    ) -> Result<Vec<AutoHandle>, String> {
        if name.is_empty() || name.contains('\0') {
            return Err("Enter an executable name or path.".into());
        }
        let path = Path::new(name);
        let search_path = if path.file_name() == Some(path.as_os_str()) {
            None
        } else {
            match path.canonicalize() {
                Ok(path) => Some(path),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                Err(e) => return Err(format!("Resolve executable path {name}: {e}")),
            }
        };
        let search_name: Vec<u16> = search_path
            .as_deref()
            .unwrap_or(path)
            .file_name()
            .ok_or_else(|| format!("Enter an executable filename for {name}."))?
            .encode_wide()
            .collect();

        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
            .map(AutoHandle)
            .map_err(|e| format!("List processes for {name}: {e}"))?;

        let mut entry = PROCESSENTRY32W {
            dwSize: mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        let mut next = unsafe { Process32FirstW(snapshot.0, &mut entry) };
        let mut access_error = None;
        let mut matches = Vec::new();
        while next.is_ok() {
            let filename = entry
                .szExeFile
                .split(|&unit| unit == 0)
                .next()
                .unwrap_or_default();
            if same_windows_string(filename, &search_name) {
                let handle = unsafe {
                    OpenProcess(
                        access | PROCESS_QUERY_LIMITED_INFORMATION,
                        false,
                        entry.th32ProcessID,
                    )
                }
                .map(AutoHandle);
                match handle {
                    Ok(handle) => {
                        match matches_process_image(&handle, &search_name, search_path.as_deref()) {
                            Ok(true) => {
                                matches.push(handle);
                                if stop_after_first {
                                    return Ok(matches);
                                }
                            }
                            Ok(false) => {}
                            Err(e) => access_error = Some(e),
                        }
                    }
                    Err(e) if e.code() == Error::from(ERROR_INVALID_PARAMETER).code() => {}
                    Err(e) => {
                        access_error = Some(format!("Open process {}: {e}", entry.th32ProcessID))
                    }
                }
            }
            next = unsafe { Process32NextW(snapshot.0, &mut entry) };
        }

        if let Err(e) = next
            && e.code() != Error::from(ERROR_NO_MORE_FILES).code()
        {
            return Err(format!("List processes for {name}: {e}"));
        }
        match access_error {
            Some(e) => Err(format!("Check running executable {name}: {e}")),
            None => Ok(matches),
        }
    }
}

impl ToggleTarget for WindowsProcess {
    fn status(&self) -> Result<ToggleState, String> {
        let matches =
            Self::find_processes(&self.process_name, PROCESS_QUERY_LIMITED_INFORMATION, true)?;
        Ok(if matches.is_empty() {
            ToggleState::Off
        } else {
            ToggleState::On
        })
    }

    fn enable(&self) -> Result<(), String> {
        // If already running, nothing to do.
        if self.status()? == ToggleState::On {
            return Ok(());
        }

        let wide = Self::to_wide(&self.process_name);
        let result = unsafe {
            ShellExecuteW(
                None,
                PCWSTR::null(), // default operation ("open")
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(), // no params
                PCWSTR::null(), // no working dir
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
        let mut result = Ok(());
        for handle in Self::find_processes(&self.process_name, PROCESS_TERMINATE, false)? {
            if let Err(error) = unsafe { TerminateProcess(handle.0, 1) } {
                result = Err(format!("Stop executable {}: {error}", self.process_name));
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    use windows::Win32::System::Threading::CREATE_NO_WINDOW;

    #[test]
    fn full_path_distinguishes_same_named_executables() -> std::io::Result<()> {
        let current = std::env::current_exe()?;
        let directory =
            std::env::temp_dir().join(format!("toggle-process-test-{}", std::process::id()));
        std::fs::create_dir(&directory)?;
        let other = directory.join(current.file_name().unwrap());
        std::fs::File::create(&other)?;
        let same = WindowsProcess::find_processes(
            current.to_str().unwrap(),
            PROCESS_QUERY_LIMITED_INFORMATION,
            true,
        );
        let different =
            WindowsProcess::find_processes(other.to_str().unwrap(), PROCESS_TERMINATE, false);
        std::fs::remove_file(other)?;
        std::fs::remove_dir(directory)?;
        assert_eq!(same.unwrap().len(), 1);
        assert!(different.unwrap().is_empty());
        Ok(())
    }

    #[test]
    fn stop_terminates_all_instances_of_the_target() -> Result<(), Box<dyn std::error::Error>> {
        let directory =
            std::env::temp_dir().join(format!("toggle-stop-test-{}", std::process::id()));
        std::fs::create_dir(&directory)?;
        let exe = directory.join(format!("toggle-stop-{}.exe", std::process::id()));
        let cmd =
            std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or("Missing SystemRoot")?)
                .join("System32/cmd.exe");
        let mut children = Vec::new();
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            std::fs::copy(cmd, &exe)?;
            for _ in 0..2 {
                children.push(
                    Command::new(&exe)
                        .args(["/d", "/c", "pause"])
                        .stdin(Stdio::piped())
                        .stdout(Stdio::null())
                        .creation_flags(CREATE_NO_WINDOW.0)
                        .spawn()?,
                );
            }
            let target = WindowsProcess::new(exe.to_str().ok_or("Invalid test executable path")?);
            let matches =
                WindowsProcess::find_processes(&target.process_name, PROCESS_TERMINATE, false)?;
            if matches.len() != 2 {
                return Err(format!(
                    "Expected two active test processes, found {}.",
                    matches.len()
                )
                .into());
            }
            drop(matches);
            target.disable()?;
            let deadline = Instant::now() + Duration::from_secs(5);
            for child in &mut children {
                while child.try_wait()?.is_none() {
                    if Instant::now() >= deadline {
                        return Err(
                            format!("Process {} stayed active after Stop.", child.id()).into()
                        );
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            Ok(())
        })();
        for child in &mut children {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_file(&exe);
        let _ = std::fs::remove_dir(directory);
        result
    }
}
