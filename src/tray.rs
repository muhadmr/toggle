use std::sync::mpsc::Sender;
use eframe::egui;

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DispatchMessageW, GetMessageW, GetWindowLongPtrW, LoadIconW, RegisterClassW,
    SetForegroundWindow, SetWindowLongPtrW, TrackPopupMenu, CW_USEDEFAULT, GWLP_USERDATA,
    HWND_MESSAGE, IDI_APPLICATION, MF_STRING, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_APP,
    WM_LBUTTONDBLCLK, WM_RBUTTONUP, WNDCLASSW,
};

const TRAY_ID: u32 = 1;
const WM_TRAY: u32 = WM_APP + 1;

pub enum TrayMessage {
    Show,
    Exit,
}

struct TrayContext {
    tx: Sender<TrayMessage>,
    ctx: egui::Context,
}

/// Run the tray icon event loop on the calling thread. Blocks until exit.
pub fn run_tray(tx: Sender<TrayMessage>, ctx: egui::Context) {
    // Register window class
    let hinstance = match unsafe { GetModuleHandleW(None) } {
        Ok(h) => h,
        Err(e) => {
            eprintln!("Tray: GetModuleHandleW failed: {e}");
            return;
        }
    };

    let wc = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: hinstance.into(),
        lpszClassName: w!("ToggleTrayClass"),
        ..Default::default()
    };

    if unsafe { RegisterClassW(&wc) } == 0 {
        eprintln!("Tray: RegisterClassW failed");
        return;
    }

    // Create message-only window
    let hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            w!("ToggleTrayClass"),
            w!(""),
            Default::default(),
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            Some(HWND_MESSAGE),
            None,
            Some(hinstance.into()),
            None,
        )
    };

    let hwnd = match hwnd {
        Ok(h) => h,
        Err(e) => {
            eprintln!("Tray: CreateWindowExW failed: {e}");
            return;
        }
    };

    // Add tray icon
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        ..Default::default()
    };

    // Load the application icon from embedded resource, fallback to generic
    let hicon = unsafe {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::HINSTANCE;
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        let hinstance = GetModuleHandleW(None).ok().map(|h| HINSTANCE(h.0));
        LoadIconW(hinstance, PCWSTR(1 as *const u16))
            .or_else(|_| LoadIconW(None, IDI_APPLICATION))
    };
    match hicon {
        Ok(icon) => nid.hIcon = icon,
        Err(e) => {
            eprintln!("Tray: LoadIconW failed: {e}");
        }
    }

    // Copy the tip string into szTip (UTF-16, max 128 chars including null)
    let tip: Vec<u16> = "Toggle"
        .encode_utf16()
        .chain(std::iter::once(0))
        .take(128)
        .collect();
    nid.szTip[..tip.len().min(128)].copy_from_slice(&tip);

    if !unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool() {
        eprintln!("Tray: Shell_NotifyIconW(NIM_ADD) failed");
        return;
    }

    // Store context in GWLP_USERDATA so the wndproc can access it
    unsafe {
        SetWindowLongPtrW(
            hwnd,
            GWLP_USERDATA,
            Box::into_raw(Box::new(TrayContext { tx, ctx })) as isize,
        );
    }

    // Message loop
    let mut msg = MSG::default();
    loop {
        match unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 {
            0 => break,
            -1 => {
                // Should not happen
            }
            _ => {
                unsafe {
                    let _ = DispatchMessageW(&msg);
                }
            }
        }
    }

    // Cleanup: remove tray icon
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }

    // Free the context box
    unsafe {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayContext;
        if !ptr.is_null() {
            let _ = Box::from_raw(ptr);
        }
    }
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_TRAY {
        let lparam_val = lparam.0 as u32;
        if lparam_val == WM_RBUTTONUP {
            // Right-click: show context menu
            unsafe {
                let _ = SetForegroundWindow(hwnd);
            }

            let menu = unsafe { CreatePopupMenu() }.unwrap_or_default();
            unsafe {
                let _ = AppendMenuW(menu, MF_STRING, 1, w!("Show"));
                let _ = AppendMenuW(menu, MF_STRING, 2, w!("Exit"));
            }

            let cmd = unsafe {
                TrackPopupMenu(menu, TPM_BOTTOMALIGN | TPM_LEFTALIGN, 0, 0, Some(0), hwnd, None)
            };

            unsafe {
                let _ = DestroyMenu(menu);
            }

            // Read the sender and ctx from user data
            unsafe {
                let ptr =
                    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayContext;
                if !ptr.is_null() {
                    let tc = &*ptr;
                    match cmd.0 as u32 {
                        1 => {
                            let _ = tc.tx.send(TrayMessage::Show);
                            tc.ctx.request_repaint();
                        }
                        2 => {
                            let _ = tc.tx.send(TrayMessage::Exit);
                            tc.ctx.request_repaint();
                        }
                        _ => {}
                    }
                }
            }
        } else if lparam_val == WM_LBUTTONDBLCLK {
            // Double-click: show window
            unsafe {
                let ptr =
                    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayContext;
                if !ptr.is_null() {
                    let tc = &*ptr;
                    let _ = tc.tx.send(TrayMessage::Show);
                    tc.ctx.request_repaint();
                }
            }
        }
        LRESULT(0)
    } else {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }
}
