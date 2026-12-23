use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, ChangeWindowMessageFilterEx, CreatePopupMenu, DestroyMenu, GetCursorPos, HICON,
    KillTimer, MF_STRING, MSGFLT_ALLOW, PostMessageW, RegisterWindowMessageW, SetForegroundWindow,
    SetTimer, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu,
    WM_APP, WM_LBUTTONDBLCLK, WM_MOUSEMOVE, WM_NULL, WM_RBUTTONUP, WM_TIMER,
};
use windows::core::w;

const TRAY_ID: u32 = 1;
const WM_TRAY: u32 = WM_APP + 1;
const TRAY_RETRY_TIMER: usize = 2;

pub enum TrayAction {
    Handled,
    Show,
    OpenMenu,
    Hover,
}

pub enum TrayMenuChoice {
    Show,
    Exit,
}

pub struct TrayIcon {
    icon: NOTIFYICONDATAW,
    taskbar_created: u32,
    ready: bool,
}

impl TrayIcon {
    pub fn new(hwnd: HWND, hicon: HICON) -> Self {
        let mut icon = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: hicon,
            ..Default::default()
        };
        let tip_w = w!("Toggle");
        let tip = unsafe { tip_w.as_wide() };
        let len = tip.len().min(icon.szTip.len() - 1);
        icon.szTip[..len].copy_from_slice(&tip[..len]);
        icon.szTip[len] = 0;

        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        if taskbar_created != 0 {
            unsafe {
                let _ = ChangeWindowMessageFilterEx(hwnd, taskbar_created, MSGFLT_ALLOW, None);
            }
        }

        let mut tray = Self {
            icon,
            taskbar_created,
            ready: false,
        };
        tray.add();
        tray
    }

    pub fn add(&mut self) {
        unsafe {
            let ready = Shell_NotifyIconW(NIM_ADD, &self.icon).as_bool()
                || Shell_NotifyIconW(NIM_MODIFY, &self.icon).as_bool();
            self.ready = ready;
            if ready {
                let _ = KillTimer(Some(self.icon.hWnd), TRAY_RETRY_TIMER);
            } else {
                SetTimer(Some(self.icon.hWnd), TRAY_RETRY_TIMER, 1_000, None);
            }
        }
    }

    pub fn remove(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.icon.hWnd), TRAY_RETRY_TIMER);
            if self.ready {
                let _ = Shell_NotifyIconW(NIM_DELETE, &self.icon);
                self.ready = false;
            }
        }
    }

    pub fn is_ready(&self) -> bool {
        self.ready
    }

    pub fn set_tip(&mut self, tip: &str) {
        let mut buf = [0u16; 128];
        let mut len = 0;
        let mut tmp = [0u16; 2];
        for ch in tip.chars() {
            let encoded = ch.encode_utf16(&mut tmp);
            if len + encoded.len() >= buf.len() {
                break;
            }
            buf[len..len + encoded.len()].copy_from_slice(encoded);
            len += encoded.len();
        }
        if buf == self.icon.szTip {
            return;
        }
        self.icon.szTip = buf;
        if self.ready {
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &self.icon);
            }
        }
    }

    pub fn handle_message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<TrayAction> {
        if (self.taskbar_created != 0 && msg == self.taskbar_created)
            || (msg == WM_TIMER && wp.0 == TRAY_RETRY_TIMER)
        {
            self.add();
            return Some(TrayAction::Handled);
        }
        if msg != WM_TRAY {
            return None;
        }
        Some(match lp.0 as u32 {
            WM_LBUTTONDBLCLK => TrayAction::Show,
            WM_RBUTTONUP => TrayAction::OpenMenu,
            WM_MOUSEMOVE => TrayAction::Hover,
            _ => TrayAction::Handled,
        })
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove();
    }
}

pub fn show_menu(hwnd: HWND) -> Option<TrayMenuChoice> {
    let mut cursor = POINT::default();
    let cmd = unsafe {
        GetCursorPos(&mut cursor).ok()?;
        let menu = CreatePopupMenu().ok()?;
        let _ = AppendMenuW(menu, MF_STRING, 1, w!("Show"));
        let _ = AppendMenuW(menu, MF_STRING, 2, w!("Exit"));
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            menu,
            TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_RETURNCMD | TPM_RIGHTBUTTON,
            cursor.x,
            cursor.y,
            None,
            hwnd,
            None,
        );
        let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        cmd.0
    };
    match cmd {
        1 => Some(TrayMenuChoice::Show),
        2 => Some(TrayMenuChoice::Exit),
        _ => None,
    }
}
