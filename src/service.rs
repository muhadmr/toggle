use crate::toggle::{ToggleState, ToggleTarget};
use std::thread;
use std::time::Duration;
use windows::core::Error;
use windows::Win32::Foundation::{ERROR_SERVICE_ALREADY_RUNNING, ERROR_SERVICE_NOT_ACTIVE};
use windows::Win32::System::Services::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
    StartServiceW, SC_HANDLE, SC_MANAGER_CONNECT, SERVICE_CONTROL_STOP, SERVICE_PAUSED,
    SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_START_PENDING, SERVICE_STATUS,
    SERVICE_STOP, SERVICE_STOPPED, SERVICE_STOP_PENDING,
};
use windows::core::PCWSTR;

pub struct WindowsService {
    service_name: String,
}

impl WindowsService {
    pub fn new(name: &str) -> Self {
        Self {
            service_name: name.to_owned(),
        }
    }

    /// Encode a wide string (null-terminated UTF-16) from a Rust &str.
    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

fn open_scm() -> Result<SC_HANDLE, String> {
    unsafe { OpenSCManagerW(None, None, SC_MANAGER_CONNECT) }
        .map_err(|e| format!("OpenSCManagerW failed: {e}"))
}

fn open_service(scm: SC_HANDLE, name: &str, access: u32) -> Result<SC_HANDLE, String> {
    let wname = WindowsService::to_wide(name);
    unsafe { OpenServiceW(scm, PCWSTR(wname.as_ptr()), access) }
        .map_err(|e| format!("service not found: {name} ({e})"))
}

fn status_to_state(status: &SERVICE_STATUS) -> ToggleState {
    let state = status.dwCurrentState;
    if state == SERVICE_RUNNING {
        ToggleState::On
    } else if state == SERVICE_STOPPED {
        ToggleState::Off
    } else if state == SERVICE_PAUSED {
        ToggleState::Off
    } else if state == SERVICE_START_PENDING || state == SERVICE_STOP_PENDING {
        ToggleState::Pending
    } else {
        ToggleState::Unknown
    }
}

impl ToggleTarget for WindowsService {
    fn status(&self) -> Result<ToggleState, String> {
        let scm = open_scm()?;
        let svc = open_service(scm, &self.service_name, SERVICE_QUERY_STATUS)?;

        let mut status = SERVICE_STATUS::default();
        let result = unsafe { QueryServiceStatus(svc, &mut status) };
        unsafe {
            let _ = CloseServiceHandle(svc);
            let _ = CloseServiceHandle(scm);
        }

        match result {
            Ok(()) => Ok(status_to_state(&status)),
            Err(e) => Err(format!("QueryServiceStatus failed: {e}")),
        }
    }

    fn enable(&self) -> Result<(), String> {
        let scm = open_scm()?;
        let svc = open_service(scm, &self.service_name, SERVICE_START | SERVICE_QUERY_STATUS)?;

        let start_result = unsafe { StartServiceW(svc, None) };
        let start_err = start_result.err();

        // Already running is success.
        if let Some(ref e) = start_err {
            if e.code() == Error::from(ERROR_SERVICE_ALREADY_RUNNING).code() {
                unsafe {
                    let _ = CloseServiceHandle(svc);
                    let _ = CloseServiceHandle(scm);
                }
                return Ok(());
            }
        }

        // Poll for SERVICE_RUNNING up to 10 x 500ms = 5s
        for _ in 0..10 {
            thread::sleep(Duration::from_millis(500));
            let mut status = SERVICE_STATUS::default();
            if unsafe { QueryServiceStatus(svc, &mut status) }.is_ok()
                && status.dwCurrentState == SERVICE_RUNNING
            {
                unsafe {
                    let _ = CloseServiceHandle(svc);
                    let _ = CloseServiceHandle(scm);
                }
                return Ok(());
            }
        }

        unsafe {
            let _ = CloseServiceHandle(svc);
            let _ = CloseServiceHandle(scm);
        }

        if let Some(e) = start_err {
            Err(format!("StartServiceW failed: {e}"))
        } else {
            Err("start timed out".into())
        }
    }

    fn disable(&self) -> Result<(), String> {
        let scm = open_scm()?;
        let svc = open_service(scm, &self.service_name, SERVICE_STOP | SERVICE_QUERY_STATUS)?;

        let mut status = SERVICE_STATUS::default();
        let ctrl_result =
            unsafe { ControlService(svc, SERVICE_CONTROL_STOP, &mut status) };

        // Not active is success.
        if let Err(ref e) = ctrl_result {
            if e.code() == Error::from(ERROR_SERVICE_NOT_ACTIVE).code() {
                unsafe {
                    let _ = CloseServiceHandle(svc);
                    let _ = CloseServiceHandle(scm);
                }
                return Ok(());
            }
        }

        // Poll for SERVICE_STOPPED up to 20 x 500ms = 10s
        for _ in 0..20 {
            thread::sleep(Duration::from_millis(500));
            let mut status = SERVICE_STATUS::default();
            if unsafe { QueryServiceStatus(svc, &mut status) }.is_ok()
                && status.dwCurrentState == SERVICE_STOPPED
            {
                unsafe {
                    let _ = CloseServiceHandle(svc);
                    let _ = CloseServiceHandle(scm);
                }
                return Ok(());
            }
        }

        unsafe {
            let _ = CloseServiceHandle(svc);
            let _ = CloseServiceHandle(scm);
        }

        if let Err(e) = ctrl_result {
            Err(format!("ControlService failed: {e}"))
        } else {
            Err("stop timed out".into())
        }
    }
}
