use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, RPC_E_CHANGED_MODE,
};
use windows::Win32::Security::Authentication::Identity::{GetUserNameExW, NameSamCompatible};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::System::TaskScheduler::{
    ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN, TaskScheduler,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Error};

const TASK_NAME: &str = "Toggle";

struct ComGuard(bool);

impl ComGuard {
    fn init() -> Result<Self, String> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_ok() {
            Ok(Self(true))
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self(false))
        } else {
            Err(format!("Initialize COM: {}", Error::from(hr)))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn root_folder() -> Result<(ComGuard, ITaskFolder), String> {
    let guard = ComGuard::init()?;
    let service: ITaskService =
        unsafe { CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| format!("Connect to Task Scheduler: {e}"))?;
    let empty = VARIANT::default();
    unsafe { service.Connect(&empty, &empty, &empty, &empty) }
        .map_err(|e| format!("Connect to Task Scheduler: {e}"))?;
    let folder = unsafe { service.GetFolder(&BSTR::from("\\")) }
        .map_err(|e| format!("Open Task Scheduler root folder: {e}"))?;
    Ok((guard, folder))
}

fn is_not_found(error: &Error) -> bool {
    error.code() == Error::from(ERROR_FILE_NOT_FOUND).code()
        || error.code() == Error::from(ERROR_PATH_NOT_FOUND).code()
}

pub fn is_enabled() -> Result<bool, String> {
    let (_guard, folder) = root_folder()?;
    match unsafe { folder.GetTask(&BSTR::from(TASK_NAME)) } {
        Ok(task) => unsafe { task.Enabled() }
            .map(|enabled| enabled.as_bool())
            .map_err(|e| format!("Read task {TASK_NAME}: {e}")),
        Err(ref e) if is_not_found(e) => Ok(false),
        Err(e) => Err(format!("Read task {TASK_NAME}: {e}")),
    }
}

fn current_user() -> Result<String, String> {
    let mut stack_buf = [0u16; 256];
    let mut size = stack_buf.len() as u32;
    if unsafe { GetUserNameExW(NameSamCompatible, Some(windows::core::PWSTR(stack_buf.as_mut_ptr())), &mut size) } {
        return Ok(String::from_utf16_lossy(&stack_buf[..size as usize]));
    }
    let err = Error::from_thread();
    if err.code() == Error::from(ERROR_MORE_DATA).code() && size > 0 {
        let mut buf = vec![0u16; size as usize];
        if unsafe { GetUserNameExW(NameSamCompatible, Some(windows::core::PWSTR(buf.as_mut_ptr())), &mut size) } {
            return Ok(String::from_utf16_lossy(&buf[..size as usize]));
        }
        return Err(format!("Read current Windows user: {}", Error::from_thread()));
    }
    Err(format!("Read current Windows user: {err}"))
}

fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

pub fn enable() -> Result<(), String> {
    let exe =
        std::env::current_exe().map_err(|e| format!("Read the current executable path: {e}"))?;
    let exe_str = exe
        .to_str()
        .ok_or_else(|| "Current executable path is not valid UTF-8.".to_string())?;
    let user = escape_xml(&current_user()?);
    let command = escape_xml(exe_str);
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
      <UserId>{user}</UserId>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <UserId>{user}</UserId>
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>HighestAvailable</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <RestartOnFailure>
      <Interval>PT1M</Interval>
      <Count>3</Count>
    </RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{command}</Command>
    </Exec>
  </Actions>
</Task>"#
    );

    let (_guard, folder) = root_folder()?;
    let empty = VARIANT::default();
    unsafe {
        folder.RegisterTask(
            &BSTR::from(TASK_NAME),
            &BSTR::from(xml),
            TASK_CREATE_OR_UPDATE.0,
            &empty,
            &empty,
            TASK_LOGON_INTERACTIVE_TOKEN,
            &empty,
        )
    }
    .map(|_| ())
    .map_err(|e| format!("Create task {TASK_NAME}: {e}"))
}

/// Remove the scheduled task.
pub fn disable() -> Result<(), String> {
    let (_guard, folder) = root_folder()?;
    match unsafe { folder.DeleteTask(&BSTR::from(TASK_NAME), 0) } {
        Ok(()) => Ok(()),
        Err(ref e) if is_not_found(e) => Ok(()),
        Err(e) => Err(format!("Remove task {TASK_NAME}: {e}")),
    }
}
