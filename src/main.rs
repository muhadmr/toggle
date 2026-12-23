#![cfg_attr(not(test), windows_subsystem = "windows")]
mod app;
mod config;
mod network;
mod process;
mod registry;
mod service;
mod startup;
mod toggle;
mod tray;

fn main() -> std::process::ExitCode {
    if let Err(error) = launch() {
        config::log_startup_error(&error);
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

fn launch() -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::{IsUserAnAdmin, ShellExecuteW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{PCWSTR, w};

    if unsafe { IsUserAnAdmin() }.as_bool() {
        return app::run();
    }
    let path = std::env::current_exe().map_err(|error| format!("Read the Toggle path: {error}"))?;
    let exe: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            PCWSTR(exe.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = result.0 as isize;
    if code <= 32 {
        return Err(format!(
            "Run {} as administrator: ShellExecuteW returned {code}.",
            path.display()
        ));
    }
    Ok(())
}
