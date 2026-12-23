use crate::config::{self, AppConfig, ThemeMode, ToggleItem, WindowSettings};
use crate::toggle::ToggleState;
use crate::{process, registry, startup, tray};
use std::cell::RefCell;
use std::sync::{Arc, Condvar, Mutex, RwLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::{Dwm::*, Gdi::*};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::{Controls::*, HiDpi::*, WindowsAndMessaging::*};
use windows::core::{PCWSTR, PWSTR, w};

const LIST: usize = 100;
const SETTINGS: usize = 101;
const HIDE: usize = 102;
const START_ALL: usize = 103;
const STOP_ALL: usize = 104;
const EDIT: usize = 105;
const REMOVE: usize = 106;
const ADD: usize = 107;
const SAVE: usize = 108;
const CANCEL: usize = 109;
const BROWSE: usize = 110;
const STARTUP: usize = 111;
const CLOSE_TRAY: usize = 112;
const THEME: usize = 113;
const NAME: usize = 114;
const KIND: usize = 115;
const TARGET: usize = 116;
const MORE: usize = 117;
const REDRAW_THEME: u32 = WM_APP + 8;
const WM_APP_UPDATE: u32 = WM_APP + 9;
const GEOMETRY_TIMER: usize = 1;
const COLUMNS: [PCWSTR; 3] = [w!("Target"), w!("State"), w!("Action")];
type Key = (String, String);

enum Update {
    Status(Key, ToggleState),
    Result(Key, Result<ToggleState, String>),
    StartupStatus(u64, Option<bool>),
    StartupSaved(Result<(), String>),
}

enum ModalAction {
    ConfirmRemove { index: usize, name: String },
    ConfirmStopAll { indices: Vec<usize>, prompt: String },
    BrowseExecutable,
    ShowEditor { editor: HWND, focus: HWND },
}

#[derive(Clone, Copy)]
struct RowState {
    state: ToggleState,
    busy: bool,
}

impl Default for RowState {
    fn default() -> Self {
        Self {
            state: ToggleState::Unknown,
            busy: false,
        }
    }
}

#[derive(Default)]
struct MainControls {
    add: HWND,
    settings: HWND,
    more: HWND,
}

impl MainControls {
    fn all(&self) -> [HWND; 3] {
        [self.add, self.settings, self.more]
    }
}

struct EditorControls {
    startup: HWND,
    close_tray: HWND,
    theme: HWND,
    name: HWND,
    kind: HWND,
    target: HWND,
    browse: HWND,
    save: HWND,
    cancel: HWND,
    labels: [HWND; 4],
}

impl EditorControls {
    fn all(&self) -> [HWND; 13] {
        [
            self.startup,
            self.close_tray,
            self.theme,
            self.name,
            self.kind,
            self.target,
            self.browse,
            self.save,
            self.cancel,
            self.labels[0],
            self.labels[1],
            self.labels[2],
            self.labels[3],
        ]
    }
}

struct PollState {
    visible: bool,
    refresh: bool,
    shutdown: bool,
}

struct PollControl {
    state: Mutex<PollState>,
    condvar: Condvar,
}

impl PollControl {
    fn new() -> Self {
        Self {
            state: Mutex::new(PollState {
                visible: true,
                refresh: true,
                shutdown: false,
            }),
            condvar: Condvar::new(),
        }
    }

    fn set_visible(&self, visible: bool) {
        if let Ok(mut state) = self.state.lock() {
            state.visible = visible;
            if visible {
                state.refresh = true;
                self.condvar.notify_one();
            }
        }
    }

    fn request_refresh(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.refresh = true;
            self.condvar.notify_one();
        }
    }

    fn shutdown(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.shutdown = true;
            self.condvar.notify_one();
        }
    }
}

struct OleGuard;

impl OleGuard {
    fn init() -> Result<Self, String> {
        #[link(name = "ole32")]
        unsafe extern "system" {
            fn OleInitialize(reserved: *const std::ffi::c_void) -> i32;
        }
        let result = unsafe { OleInitialize(std::ptr::null()) };
        if result < 0 {
            return Err(format!("Initialize Windows OLE: {result:#x}"));
        }
        Ok(Self)
    }
}

impl Drop for OleGuard {
    fn drop(&mut self) {
        #[link(name = "ole32")]
        unsafe extern "system" {
            fn OleUninitialize();
        }
        unsafe { OleUninitialize() };
    }
}

struct App {
    window: HWND,
    editor: HWND,
    list: HWND,
    controls: MainControls,
    editor_controls: Option<EditorControls>,
    config: AppConfig,
    geometry: WindowSettings,
    row_states: Vec<RowState>,
    items: Arc<RwLock<Vec<ToggleItem>>>,
    poll: Arc<PollControl>,
    updates: mpsc::Receiver<Update>,
    tx: mpsc::Sender<Update>,
    tray: Option<tray::TrayIcon>,
    last_hover_refresh: Option<Instant>,
    icon: HICON,
    editor_startup_enabled: Option<bool>,
    editor_gen: u64,
    editing: Option<usize>,
    font: HFONT,
    brush: HBRUSH,
    images: HIMAGELIST,
    dark: bool,
    high_contrast: bool,
    layout_ready: bool,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn key(item: &ToggleItem) -> Key {
    (item.kind.clone(), item.target.clone())
}

fn notify_ui(window: isize) {
    unsafe {
        let _ = PostMessageW(
            Some(HWND(window as *mut _)),
            WM_APP_UPDATE,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

fn rgb(r: u32, g: u32, b: u32) -> COLORREF {
    COLORREF(r | g << 8 | b << 16)
}

unsafe extern "system" fn header_proc(
    header: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    unsafe {
        match message {
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(header, Some(header_proc), id);
            }
            WM_PAINT | WM_PRINTCLIENT | WM_ERASEBKGND => {
                let dark = APP.with(|slot| {
                    slot.try_borrow()
                        .ok()
                        .is_some_and(|app| app.as_ref().is_some_and(|app| app.dark))
                });
                if dark {
                    if message == WM_ERASEBKGND {
                        return LRESULT(1);
                    }
                    let mut paint = PAINTSTRUCT::default();
                    let dc = if message == WM_PAINT {
                        BeginPaint(header, &mut paint)
                    } else {
                        HDC(wp.0 as *mut _)
                    };
                    let saved = SaveDC(dc);
                    let mut bounds = RECT::default();
                    let _ = GetClientRect(header, &mut bounds);
                    let brush = HBRUSH(GetStockObject(DC_BRUSH).0);
                    SetDCBrushColor(dc, rgb(44, 44, 44));
                    FillRect(dc, &bounds, brush);
                    let font = HGDIOBJ(send(header, WM_GETFONT, 0, 0).0 as *mut _);
                    if !font.is_invalid() {
                        SelectObject(dc, font);
                    }
                    SetBkMode(dc, TRANSPARENT);
                    SetTextColor(dc, rgb(235, 235, 235));
                    SetDCBrushColor(dc, rgb(58, 58, 58));
                    let padding = (8 * GetDpiForWindow(header) / 96) as i32;
                    let mut buf = [0u16; 16];
                    for (index, name) in COLUMNS.iter().enumerate() {
                        let mut rect = RECT::default();
                        if send(header, HDM_GETITEMRECT, index, &mut rect as *mut _ as isize).0 == 0
                        {
                            continue;
                        }
                        FillRect(
                            dc,
                            &RECT {
                                left: rect.right - 1,
                                ..rect
                            },
                            brush,
                        );
                        rect.left += padding;
                        rect.right -= padding;
                        if rect.left < rect.right {
                            let src = name.as_wide();
                            let len = src.len().min(buf.len());
                            buf[..len].copy_from_slice(&src[..len]);
                            DrawTextW(
                                dc,
                                &mut buf[..len],
                                &mut rect,
                                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
                            );
                        }
                    }
                    let _ = RestoreDC(dc, saved);
                    if message == WM_PAINT {
                        let _ = EndPaint(header, &paint);
                    }
                    return LRESULT(0);
                }
            }
            _ => {}
        }
        DefSubclassProc(header, message, wp, lp)
    }
}

fn palette(state: ToggleState, dark: bool) -> COLORREF {
    match (state, dark) {
        (ToggleState::On, true) => rgb(120, 217, 163),
        (ToggleState::On, false) => rgb(20, 98, 60),
        (ToggleState::Off, true) => rgb(255, 162, 159),
        (ToggleState::Off, false) => rgb(165, 37, 44),
        (ToggleState::Pending, true) => rgb(241, 204, 118),
        (ToggleState::Pending, false) => rgb(128, 84, 10),
        (_, true) => rgb(170, 170, 170),
        (_, false) => rgb(96, 96, 96),
    }
}

fn format_tray_tip(items: &[ToggleItem], row_states: &[RowState]) -> String {
    const MAX_UNITS: usize = 127;
    let mut running: Vec<&str> = Vec::new();
    let mut any_known = false;
    for (item, row) in items.iter().zip(row_states.iter()) {
        if row.state != ToggleState::Unknown {
            any_known = true;
        }
        if !row.busy && row.state == ToggleState::On {
            running.push(item.name.as_str());
        }
    }
    if running.is_empty() {
        return if any_known {
            "Toggle\nNone running".into()
        } else {
            "Toggle".into()
        };
    }

    let mut out = format!("Toggle ({} running)", running.len());
    let mut used = out.encode_utf16().count();
    for (idx, name) in running.iter().enumerate() {
        let remaining = running.len() - idx;
        let line_units = 1 + name.encode_utf16().count();
        let more_reserve = if remaining > 1 {
            format!("\n+{} more", remaining - 1).encode_utf16().count()
        } else {
            0
        };
        if used + line_units + more_reserve <= MAX_UNITS {
            out.push('\n');
            out.push_str(name);
            used += line_units;
        } else if idx == 0 {
            let suffix = if remaining > 1 {
                format!("…\n+{} more", remaining - 1)
            } else {
                "…".into()
            };
            let budget = MAX_UNITS.saturating_sub(used + 1 + suffix.encode_utf16().count());
            out.push('\n');
            let mut written = 0;
            for ch in name.chars() {
                let len = ch.len_utf16();
                if written + len > budget {
                    break;
                }
                out.push(ch);
                written += len;
            }
            out.push_str(&suffix);
            break;
        } else {
            let suffix = format!("\n+{remaining} more");
            if used + suffix.encode_utf16().count() <= MAX_UNITS {
                out.push_str(&suffix);
            }
            break;
        }
    }
    out
}

fn state_label(item: &ToggleItem, state: ToggleState) -> &'static str {
    match (state, item.kind == "network") {
        (ToggleState::On, true) => "▶ Enabled",
        (ToggleState::Off, true) => "■ Disabled",
        (ToggleState::On, false) => "▶ Running",
        (ToggleState::Off, false) => "■ Stopped",
        (ToggleState::Pending, _) => "◷ Pending",
        (ToggleState::Unknown, _) => "? Unknown",
    }
}

unsafe fn send(window: HWND, message: u32, wp: usize, lp: isize) -> LRESULT {
    unsafe { SendMessageW(window, message, Some(WPARAM(wp)), Some(LPARAM(lp))) }
}

unsafe fn text(window: HWND) -> String {
    unsafe {
        let mut data = vec![0; GetWindowTextLengthW(window) as usize + 1];
        let count = GetWindowTextW(window, &mut data);
        String::from_utf16_lossy(&data[..count as usize])
    }
}

unsafe fn set_text(window: HWND, value: &str) {
    unsafe {
        let _ = SetWindowTextW(window, PCWSTR(wide(value).as_ptr()));
    }
}

unsafe fn message(window: HWND, value: &str, flags: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    unsafe {
        MessageBoxW(
            Some(window),
            PCWSTR(wide(value).as_ptr()),
            w!("Toggle"),
            flags,
        )
    }
}

unsafe fn create_control(
    parent: HWND,
    class: PCWSTR,
    label: &str,
    id: usize,
    style: WINDOW_STYLE,
) -> Result<HWND, String> {
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class,
            PCWSTR(wide(label).as_ptr()),
            WS_CHILD | WS_VISIBLE | style,
            0,
            0,
            10,
            10,
            Some(parent),
            Some(HMENU(id as *mut _)),
            None,
            None,
        )
        .map_err(|e| format!("Create control {label}: {e}"))
    }
}

pub fn run() -> Result<(), String> {
    let _ole = OleGuard::init()?;
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let icon = LoadIconW(
            Some(instance.into()),
            PCWSTR(std::ptr::without_provenance(1)),
        )
        .map_err(|e| format!("Read the Toggle icon: {e}"))?;
        let init = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_LISTVIEW_CLASSES | ICC_STANDARD_CLASSES,
        };
        if !InitCommonControlsEx(&init).as_bool() {
            return Err("Initialize Windows controls.".into());
        }
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hIcon: icon,
            hCursor: LoadCursorW(None, IDC_ARROW).map_err(|e| e.to_string())?,
            lpszClassName: w!("ToggleNativeWindow"),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(format!(
                "Register Toggle window: {}",
                windows::core::Error::from_thread()
            ));
        }
        let config = config::load_config()?;
        let geometry = config::load_window_settings()?;
        let (tx, updates) = mpsc::channel();
        let items = Arc::new(RwLock::new(config.items.clone()));
        let poll = Arc::new(PollControl::new());
        let row_states = vec![RowState::default(); config.items.len()];
        let window = CreateWindowExW(
            WS_EX_TOPMOST,
            w!("ToggleNativeWindow"),
            w!("Toggle"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            350,
            500,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .map_err(|e| format!("Create Toggle window: {e}"))?;
        let mut app = App {
            window,
            editor: HWND::default(),
            list: HWND::default(),
            controls: MainControls::default(),
            editor_controls: None,
            config,
            geometry,
            row_states,
            items: items.clone(),
            poll: poll.clone(),
            updates,
            tx: tx.clone(),
            tray: None,
            last_hover_refresh: None,
            icon,
            editor_startup_enabled: None,
            editor_gen: 0,
            editing: None,
            font: HFONT::default(),
            brush: HBRUSH::default(),
            images: HIMAGELIST::default(),
            dark: false,
            high_contrast: false,
            layout_ready: false,
        };
        app.initialize()?;
        APP.with(|slot| *slot.borrow_mut() = Some(app));
        let window_id = window.0 as isize;
        let poll_worker = poll.clone();
        let poll_thread = thread::spawn(move || {
            let mut last_sent: Vec<(Key, ToggleState)> = Vec::new();
            loop {
                let forced = {
                    let Ok(mut state) = poll_worker.state.lock() else {
                        return;
                    };
                    while !state.visible && !state.refresh && !state.shutdown {
                        state = match poll_worker.condvar.wait(state) {
                            Ok(s) => s,
                            Err(_) => return,
                        };
                    }
                    if state.shutdown {
                        return;
                    }
                    let forced = state.refresh;
                    state.refresh = false;
                    forced
                };
                let targets = match items.read() {
                    Ok(items) => items.clone(),
                    Err(_) => return,
                };
                if forced {
                    last_sent.clear();
                }
                let mut current = Vec::with_capacity(targets.len());
                let mut sent_any = false;
                for item in targets {
                    let state = registry::create_target(&item.kind, &item.target)
                        .and_then(|target| target.status())
                        .unwrap_or(ToggleState::Unknown);
                    let item_key = key(&item);
                    let changed = forced
                        || !last_sent
                            .iter()
                            .any(|(k, s)| *k == item_key && *s == state);
                    current.push((item_key.clone(), state));
                    if changed {
                        if tx.send(Update::Status(item_key, state)).is_err() {
                            return;
                        }
                        sent_any = true;
                    }
                }
                last_sent = current;
                if sent_any {
                    notify_ui(window_id);
                }
                let Ok(guard) = poll_worker.state.lock() else {
                    return;
                };
                let _ = poll_worker.condvar.wait_timeout_while(
                    guard,
                    Duration::from_secs(3),
                    |s| s.visible && !s.refresh && !s.shutdown,
                );
            }
        });
        let _ = ShowWindow(window, SW_SHOW);
        let mut msg = MSG::default();
        loop {
            match GetMessageW(&mut msg, None, 0, 0).0 {
                -1 => {
                    poll.shutdown();
                    return Err(format!(
                        "Read window message: {}",
                        windows::core::Error::from_thread()
                    ));
                }
                0 => break,
                _ => {}
            }
            let active = APP
                .with(|slot| {
                    slot.borrow().as_ref().map(|app| {
                        if IsWindowVisible(app.editor).as_bool() {
                            app.editor
                        } else {
                            app.window
                        }
                    })
                })
                .unwrap_or(window);
            if !IsDialogMessageW(active, &msg).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        APP.with(|slot| {
            if let Some(mut app) = slot.borrow_mut().take() {
                app.poll.shutdown();
                if let Some(mut tray) = app.tray.take() {
                    tray.remove();
                }
                if !app.font.is_invalid() {
                    let _ = DeleteObject(app.font.into());
                }
                if !app.brush.is_invalid() {
                    let _ = DeleteObject(app.brush.into());
                }
                if !app.images.is_invalid() {
                    let _ = ImageList_Destroy(Some(app.images));
                }
            }
        });
        let _ = poll_thread.join();
    }
    Ok(())
}

impl App {
    unsafe fn initialize(&mut self) -> Result<(), String> {
        unsafe {
            self.controls.add = create_control(self.window, w!("BUTTON"), "+ Add", ADD, WS_TABSTOP)?;
            self.controls.settings =
                create_control(self.window, w!("BUTTON"), "Settings", SETTINGS, WS_TABSTOP)?;
            self.controls.more =
                create_control(self.window, w!("BUTTON"), "More ▾", MORE, WS_TABSTOP)?;
            self.list = create_control(
                self.window,
                WC_LISTVIEWW,
                "Targets",
                LIST,
                WS_TABSTOP
                    | WINDOW_STYLE(
                        LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | LVS_SHAREIMAGELISTS,
                    ),
            )?;
            send(
                self.list,
                LVM_SETEXTENDEDLISTVIEWSTYLE,
                0,
                (LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER | LVS_EX_INFOTIP) as isize,
            );
            for (index, name) in COLUMNS.iter().enumerate() {
                let column = LVCOLUMNW {
                    mask: LVCF_TEXT | LVCF_WIDTH,
                    cx: 100,
                    pszText: PWSTR(name.0.cast_mut()),
                    ..Default::default()
                };
                send(
                    self.list,
                    LVM_INSERTCOLUMNW,
                    index,
                    &column as *const _ as isize,
                );
            }
            let header = HWND(send(self.list, LVM_GETHEADER, 0, 0).0 as *mut _);
            if !SetWindowSubclass(header, Some(header_proc), 1, 0).as_bool() {
                return Err("Style the table header.".into());
            }
            self.images = ImageList_Create(16, 20, ILC_COLOR32 | ILC_MASK, 3, 0);
            if self.images.is_invalid() {
                return Err("Create target type icons.".into());
            }
            for stock in [SIID_SERVERSHARE, SIID_APPLICATION, SIID_NETWORKCONNECT] {
                let mut info = SHSTOCKICONINFO {
                    cbSize: size_of::<SHSTOCKICONINFO>() as u32,
                    ..Default::default()
                };
                SHGetStockIconInfo(stock, SHGSI_ICON | SHGSI_SMALLICON, &mut info)
                    .map_err(|e| e.to_string())?;
                ImageList_ReplaceIcon(self.images, -1, info.hIcon);
                let _ = DestroyIcon(info.hIcon);
            }
            send(
                self.list,
                LVM_SETIMAGELIST,
                LVSIL_SMALL as usize,
                self.images.0,
            );
            self.tray = Some(tray::TrayIcon::new(self.window, self.icon));
            self.restore_geometry();
            self.rebuild();
            self.apply_theme();
            self.layout_ready = true;
            self.layout();
        }
        Ok(())
    }

    fn state_at(&self, index: usize) -> ToggleState {
        match self.row_states.get(index) {
            Some(row) if row.busy => ToggleState::Pending,
            Some(row) => row.state,
            None => ToggleState::Unknown,
        }
    }

    fn replace_config(&mut self, config: AppConfig) {
        let mut next_states = Vec::with_capacity(config.items.len());
        for item in &config.items {
            let existing = self
                .config
                .items
                .iter()
                .zip(self.row_states.iter())
                .find(|(old, _)| old.kind == item.kind && old.target == item.target)
                .map(|(_, state)| *state)
                .unwrap_or_default();
            next_states.push(existing);
        }
        self.config = config;
        self.row_states = next_states;
        self.update_tray_tip();
        self.sync_items();
    }

    fn update_tray_tip(&mut self) {
        if let Some(ref mut tray) = self.tray {
            let tip = format_tray_tip(&self.config.items, &self.row_states);
            tray.set_tip(&tip);
        }
    }

    unsafe fn selected(&self) -> Option<usize> {
        let row = unsafe {
            send(
                self.list,
                LVM_GETNEXTITEM,
                usize::MAX,
                LVNI_SELECTED as isize,
            )
            .0
        };
        (row >= 0)
            .then_some(row as usize)
            .filter(|&index| index < self.config.items.len())
    }

    unsafe fn set_cell(&self, row: usize, column: i32, value: &str) {
        unsafe {
            let mut value = wide(value);
            let item = LVITEMW {
                iSubItem: column,
                pszText: PWSTR(value.as_mut_ptr()),
                ..Default::default()
            };
            send(self.list, LVM_SETITEMTEXTW, row, &item as *const _ as isize);
        }
    }

    unsafe fn refresh_row(&self, index: usize) {
        unsafe {
            let item = &self.config.items[index];
            let state = self.state_at(index);
            self.set_cell(index, 1, state_label(item, state));
            let action = match (state, item.kind == "network") {
                (ToggleState::On, true) => "Disable",
                (ToggleState::Off, true) => "Enable",
                (ToggleState::On, false) => "Stop",
                (ToggleState::Off, false) => "Start",
                _ => "",
            };
            self.set_cell(index, 2, action);
        }
    }

    unsafe fn rebuild(&self) {
        unsafe {
            send(self.list, WM_SETREDRAW, 0, 0);
            send(self.list, LVM_DELETEALLITEMS, 0, 0);
            for (index, target) in self.config.items.iter().enumerate() {
                let mut name = wide(&target.name);
                let row = LVITEMW {
                    mask: LVIF_TEXT | LVIF_IMAGE,
                    iItem: index as i32,
                    pszText: PWSTR(name.as_mut_ptr()),
                    iImage: match target.kind.as_str() {
                        "service" => 0,
                        "process" => 1,
                        _ => 2,
                    },
                    ..Default::default()
                };
                send(self.list, LVM_INSERTITEMW, 0, &row as *const _ as isize);
                self.refresh_row(index);
            }
            send(self.list, WM_SETREDRAW, 1, 0);
            if self.layout_ready {
                self.layout_columns();
            }
            let _ = InvalidateRect(Some(self.list), None, true);
        }
    }

    unsafe fn move_control(&self, handle: HWND, x: i32, y: i32, width: i32, height: i32) {
        unsafe {
            let scale = GetDpiForWindow(GetParent(handle).unwrap_or(self.window)) as f32 / 96.0;
            let px = |value: i32| (value as f32 * scale).round() as i32;
            let _ = MoveWindow(
                handle,
                px(x),
                px(y),
                px(width.max(1)),
                px(height.max(1)),
                false,
            );
        }
    }

    unsafe fn layout(&self) {
        unsafe {
            let mut rect = RECT::default();
            let _ = GetClientRect(self.window, &mut rect);
            let scale = GetDpiForWindow(self.window) as f32 / 96.0;
            let width = (rect.right as f32 / scale) as i32;
            let height = (rect.bottom as f32 / scale) as i32;
            self.move_control(self.controls.add, 8, 8, 68, 28);
            self.move_control(self.controls.settings, width - 152, 8, 74, 28);
            self.move_control(self.controls.more, width - 72, 8, 64, 28);
            self.move_control(self.list, 8, 44, width - 16, height - 52);
            self.layout_columns();
            let _ = RedrawWindow(
                Some(self.window),
                None,
                None,
                RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
            );
        }
    }

    unsafe fn layout_columns(&self) {
        unsafe {
            let mut rect = RECT::default();
            let _ = GetClientRect(self.list, &mut rect);
            let dpi = GetDpiForWindow(self.list) as i32;
            let state = (94 * dpi + 48) / 96;
            let action = (60 * dpi + 48) / 96;
            let target = (rect.right - state - action).max(1);
            for (index, width) in [target, state, action].into_iter().enumerate() {
                send(self.list, LVM_SETCOLUMNWIDTH, index, width as isize);
            }
        }
    }

    unsafe fn restore_geometry(&self) {
        unsafe {
            let old_scale = self.geometry.scale.unwrap_or(1.0);
            let x = (self.geometry.x as f32 * old_scale).round() as i32;
            let y = (self.geometry.y as f32 * old_scale).round() as i32;
            let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                let work = info.rcWork;
                let x = x.clamp(work.left, work.right - 100);
                let y = y.clamp(work.top, work.bottom - 80);
                let _ = SetWindowPos(
                    self.window,
                    None,
                    x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let scale = GetDpiForWindow(self.window) as f32 / 96.0;
                let mut rect = RECT {
                    left: 0,
                    top: 0,
                    right: (self.geometry.size[0] * scale) as i32,
                    bottom: (self.geometry.size[1] * scale) as i32,
                };
                let _ = AdjustWindowRectExForDpi(
                    &mut rect,
                    WS_OVERLAPPEDWINDOW,
                    false,
                    WS_EX_TOPMOST,
                    (scale * 96.0) as u32,
                );
                let width = (rect.right - rect.left).min(work.right - work.left);
                let height = (rect.bottom - rect.top).min(work.bottom - work.top);
                let x = x.min(work.right - width).max(work.left);
                let y = y.min(work.bottom - height).max(work.top);
                let _ = SetWindowPos(
                    self.window,
                    None,
                    x,
                    y,
                    width,
                    height,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
    }

    unsafe fn save_geometry(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.window), GEOMETRY_TIMER);
            if IsIconic(self.window).as_bool() || IsZoomed(self.window).as_bool() {
                return;
            }
            let mut outer = RECT::default();
            let mut inner = RECT::default();
            if GetWindowRect(self.window, &mut outer).is_ok()
                && GetClientRect(self.window, &mut inner).is_ok()
            {
                let scale = GetDpiForWindow(self.window) as f32 / 96.0;
                self.geometry = WindowSettings {
                    x: (outer.left as f32 / scale).round() as i32,
                    y: (outer.top as f32 / scale).round() as i32,
                    size: [inner.right as f32 / scale, inner.bottom as f32 / scale],
                    scale: Some(scale),
                };
                config::save_window_settings(&self.geometry);
            }
        }
    }

    unsafe fn apply_theme(&mut self) {
        unsafe {
            let mut light = 1u32;
            let mut size = 4u32;
            let _ = RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                w!("AppsUseLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some(&mut light as *mut _ as *mut _),
                Some(&mut size),
            );
            let theme_mode = self
                .editor_controls
                .as_ref()
                .map_or(self.config.theme, |ec| {
                    match send(ec.theme, CB_GETCURSEL, 0, 0).0 {
                        0 => ThemeMode::System,
                        1 => ThemeMode::Dark,
                        2 => ThemeMode::Light,
                        _ => self.config.theme,
                    }
                });
            self.dark = match theme_mode {
                ThemeMode::Dark => true,
                ThemeMode::Light => false,
                ThemeMode::System => light == 0,
            };
            #[repr(C)]
            struct Contrast {
                size: u32,
                flags: u32,
                scheme: PWSTR,
            }
            let mut contrast = Contrast {
                size: size_of::<Contrast>() as u32,
                flags: 0,
                scheme: PWSTR::null(),
            };
            let _ = SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                contrast.size,
                Some(&mut contrast as *mut _ as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
            self.high_contrast = contrast.flags & 1 != 0;
            if self.high_contrast {
                self.dark = false;
            }
            let bg = self.background();
            let fg = self.foreground();
            if !self.brush.is_invalid() {
                let _ = DeleteObject(self.brush.into());
            }
            self.brush = CreateSolidBrush(bg);
            let theme = if self.dark {
                w!("DarkMode_Explorer")
            } else {
                w!("Explorer")
            };
            let dark = i32::from(self.dark);
            for window in [self.window, self.editor] {
                if !window.is_invalid() {
                    let _ = DwmSetWindowAttribute(
                        window,
                        DWMWA_USE_IMMERSIVE_DARK_MODE,
                        &dark as *const _ as *const _,
                        size_of::<i32>() as u32,
                    );
                    if window == self.editor && !self.high_contrast {
                        for (attribute, color) in
                            [(DWMWA_CAPTION_COLOR, bg), (DWMWA_TEXT_COLOR, fg)]
                        {
                            let _ = DwmSetWindowAttribute(
                                window,
                                attribute,
                                &color as *const _ as *const _,
                                size_of::<COLORREF>() as u32,
                            );
                        }
                    } else if window == self.editor {
                        let default_color = COLORREF(u32::MAX);
                        for attribute in [DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR] {
                            let _ = DwmSetWindowAttribute(
                                window,
                                attribute,
                                &default_color as *const _ as *const _,
                                size_of::<COLORREF>() as u32,
                            );
                        }
                    }
                    let _ = PostMessageW(Some(window), REDRAW_THEME, WPARAM(0), LPARAM(0));
                }
            }
            let surface = if self.high_contrast {
                bg
            } else if self.dark {
                rgb(32, 32, 32)
            } else {
                rgb(255, 255, 255)
            };
            send(self.list, LVM_SETBKCOLOR, 0, surface.0 as isize);
            send(self.list, LVM_SETTEXTBKCOLOR, 0, surface.0 as isize);
            send(self.list, LVM_SETTEXTCOLOR, 0, fg.0 as isize);
            let _ = SetWindowTheme(self.list, theme, PCWSTR::null());
            for control in self.controls.all() {
                let _ = SetWindowTheme(control, theme, PCWSTR::null());
            }
            if let Some(ref ec) = self.editor_controls {
                for control in ec.all() {
                    let _ = SetWindowTheme(control, theme, PCWSTR::null());
                }
                if self.dark {
                    for control in [ec.theme, ec.kind] {
                        let _ = SetWindowTheme(control, w!("DarkMode_CFD"), PCWSTR::null());
                    }
                }
            }
            let dpi = GetDpiForWindow(self.window);
            let mut metrics = NONCLIENTMETRICSW {
                cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
                ..Default::default()
            };
            if SystemParametersInfoForDpi(
                SPI_GETNONCLIENTMETRICS.0,
                metrics.cbSize,
                Some(&mut metrics as *mut _ as *mut _),
                0,
                dpi,
            )
            .is_ok()
            {
                let font = CreateFontIndirectW(&metrics.lfMessageFont);
                let old = self.font;
                self.font = font;
                for control in self.controls.all() {
                    send(control, WM_SETFONT, font.0 as usize, 1);
                }
                if let Some(ref ec) = self.editor_controls {
                    for control in ec.all() {
                        send(control, WM_SETFONT, font.0 as usize, 1);
                    }
                }
                send(self.list, WM_SETFONT, font.0 as usize, 1);
                if !old.is_invalid() {
                    let _ = DeleteObject(old.into());
                }
            }
            let _ = InvalidateRect(Some(self.list), None, true);
        }
    }

    fn modal_owner(&self) -> HWND {
        if self.editor.is_invalid() {
            self.window
        } else {
            self.editor
        }
    }

    fn background(&self) -> COLORREF {
        if self.high_contrast {
            unsafe { COLORREF(GetSysColor(COLOR_WINDOW)) }
        } else if self.dark {
            rgb(27, 27, 27)
        } else {
            rgb(246, 246, 246)
        }
    }

    fn foreground(&self) -> COLORREF {
        if self.high_contrast {
            unsafe { COLORREF(GetSysColor(COLOR_WINDOWTEXT)) }
        } else if self.dark {
            rgb(228, 228, 228)
        } else {
            rgb(40, 40, 40)
        }
    }

    unsafe fn snap_window(&mut self) {
        unsafe {
            let mut rect = RECT::default();
            if GetWindowRect(self.window, &mut rect).is_err() {
                return;
            }
            let monitor = MonitorFromWindow(self.window, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return;
            }
            let margin = (20.0 * GetDpiForWindow(self.window) as f32 / 96.0) as i32;
            let work = info.rcWork;
            let x = if (rect.left - work.left).abs() < margin {
                work.left
            } else if (rect.right - work.right).abs() < margin {
                work.right - (rect.right - rect.left)
            } else {
                rect.left
            };
            let y = if (rect.top - work.top).abs() < margin {
                work.top
            } else if (rect.bottom - work.bottom).abs() < margin {
                work.bottom - (rect.bottom - rect.top)
            } else {
                rect.top
            };
            let _ = SetWindowPos(
                self.window,
                None,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            self.save_geometry();
        }
    }

    unsafe fn command(&mut self, id: usize) -> Result<Option<ModalAction>, String> {
        unsafe {
            match id {
                SETTINGS => return self.open_editor(None),
                ADD => return self.open_editor(Some(self.config.items.len())),
                EDIT => {
                    if let Some(index) = self.selected() {
                        return self.open_editor(Some(index));
                    }
                }
                REMOVE => {
                    if let Some(index) = self.selected() {
                        return Ok(Some(ModalAction::ConfirmRemove {
                            index,
                            name: self.config.items[index].name.clone(),
                        }));
                    }
                }
                HIDE => {
                    self.minimize();
                }
                START_ALL => {
                    for index in 0..self.config.items.len() {
                        if self.state_at(index) == ToggleState::Off {
                            self.toggle(index);
                        }
                    }
                }
                STOP_ALL => {
                    let indices: Vec<usize> = (0..self.config.items.len())
                        .filter(|&index| self.state_at(index) == ToggleState::On)
                        .collect();
                    if !indices.is_empty() {
                        let names = indices
                            .iter()
                            .map(|&index| {
                                let item = &self.config.items[index];
                                format!(
                                    "{} {} ({})",
                                    if item.kind == "network" {
                                        "Disable"
                                    } else {
                                        "Stop"
                                    },
                                    item.name,
                                    item.target
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        return Ok(Some(ModalAction::ConfirmStopAll {
                            indices,
                            prompt: format!("Stop these targets?\n\n{names}"),
                        }));
                    }
                }
                CANCEL => self.close_editor(),
                SAVE => self.save_editor()?,
                BROWSE => {
                    if let Some(ref ec) = self.editor_controls {
                        let selected = send(ec.kind, CB_GETCURSEL, 0, 0).0;
                        if selected == 1 {
                            return Ok(Some(ModalAction::BrowseExecutable));
                        } else {
                            let command = if selected == 0 {
                                w!("services.msc")
                            } else {
                                w!("ncpa.cpl")
                            };
                            let result = ShellExecuteW(
                                Some(self.editor),
                                PCWSTR::null(),
                                command,
                                PCWSTR::null(),
                                PCWSTR::null(),
                                SW_SHOWNORMAL,
                            );
                            if result.0 as isize <= 32 {
                                return Err(format!(
                                    "Open system tool: ShellExecuteW returned {}.",
                                    result.0 as isize
                                ));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(None)
    }

    unsafe fn remove_item(&mut self, index: usize) -> Result<(), String> {
        if index >= self.config.items.len() {
            return Ok(());
        }
        let mut config = self.config.clone();
        config.items.remove(index);
        config::try_save_config(&config)?;
        self.replace_config(config);
        unsafe { self.rebuild() };
        Ok(())
    }

    fn sync_items(&self) {
        if let Ok(mut items) = self.items.write() {
            *items = self.config.items.clone();
        }
        self.poll.request_refresh();
    }

    unsafe fn minimize(&mut self) {
        unsafe {
            self.save_geometry();
            let tray_ready = self.tray.as_ref().is_some_and(tray::TrayIcon::is_ready);
            let command = if tray_ready {
                self.poll.set_visible(false);
                SW_HIDE
            } else {
                SW_MINIMIZE
            };
            let _ = ShowWindow(self.window, command);
        }
    }

    unsafe fn prepare_show_from_tray(&mut self) {
        unsafe {
            self.restore_geometry();
            self.poll.set_visible(true);
        }
    }

    unsafe fn exit(&mut self) {
        unsafe {
            self.save_geometry();
            self.poll.shutdown();
            if let Some(mut tray) = self.tray.take() {
                tray.remove();
            }
            let _ = DestroyWindow(self.window);
            PostQuitMessage(0);
        }
    }

    unsafe fn toggle(&mut self, index: usize) {
        unsafe {
            let item = self.config.items[index].clone();
            let state = self.state_at(index);
            if !matches!(state, ToggleState::On | ToggleState::Off) {
                return;
            }
            let item_key = key(&item);
            for (idx, existing) in self.config.items.iter().enumerate() {
                if existing.kind == item_key.0 && existing.target == item_key.1 {
                    self.row_states[idx].busy = true;
                    self.refresh_row(idx);
                }
            }
            let tx = self.tx.clone();
            let window_id = self.window.0 as isize;
            thread::spawn(move || {
                let result = registry::create_target(&item.kind, &item.target).and_then(|target| {
                    if state == ToggleState::Off {
                        target.enable()?;
                    } else {
                        target.disable()?;
                    }
                    target.status()
                });
                let _ = tx.send(Update::Result(item_key, result));
                notify_ui(window_id);
            });
        }
    }

    unsafe fn drain_updates(&mut self) -> Vec<String> {
        unsafe {
            let mut tip_dirty = false;
            let mut errors = Vec::new();
            while let Ok(update) = self.updates.try_recv() {
                match update {
                    Update::Status(item_key, state) => {
                        for idx in 0..self.config.items.len() {
                            if self.config.items[idx].kind == item_key.0
                                && self.config.items[idx].target == item_key.1
                                && self.row_states[idx].state != state
                            {
                                self.row_states[idx].state = state;
                                self.refresh_row(idx);
                                tip_dirty = true;
                            }
                        }
                    }
                    Update::Result(item_key, result) => {
                        for idx in 0..self.config.items.len() {
                            if self.config.items[idx].kind == item_key.0
                                && self.config.items[idx].target == item_key.1
                            {
                                self.row_states[idx].busy = false;
                                if let Ok(state) = result {
                                    self.row_states[idx].state = state;
                                }
                                self.refresh_row(idx);
                                tip_dirty = true;
                            }
                        }
                        if let Err(error) = result {
                            errors.push(error);
                        }
                    }
                    Update::StartupStatus(gen_id, status) => {
                        if gen_id != self.editor_gen {
                            continue;
                        }
                        self.editor_startup_enabled = status;
                        if let Some(ref ec) = self.editor_controls {
                            match status {
                                Some(enabled) => {
                                    set_text(ec.startup, "Start at Windows startup");
                                    send(ec.startup, BM_SETCHECK, enabled as usize, 0);
                                    let _ = EnableWindow(ec.startup, true);
                                }
                                None => {
                                    set_text(
                                        ec.startup,
                                        "Windows startup unavailable. Reopen Settings to retry.",
                                    );
                                    let _ = EnableWindow(ec.startup, false);
                                }
                            }
                        }
                    }
                    Update::StartupSaved(Err(error)) => {
                        errors.push(format!(
                            "Saved Toggle config. {error}. Reopen Settings to retry."
                        ));
                    }
                    Update::StartupSaved(Ok(())) => {}
                }
            }
            if tip_dirty {
                self.update_tray_tip();
            }
            errors
        }
    }

    unsafe fn open_editor(&mut self, index: Option<usize>) -> Result<Option<ModalAction>, String> {
        unsafe {
            if !self.editor.is_invalid() {
                let _ = SetForegroundWindow(self.editor);
                return Ok(None);
            }
            self.editor_gen = self.editor_gen.wrapping_add(1);
            let gen_id = self.editor_gen;
            self.editor_startup_enabled = None;
            self.editing = index;
            self.editor = CreateWindowExW(
                WS_EX_DLGMODALFRAME,
                w!("ToggleNativeWindow"),
                w!("Toggle Settings"),
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                560,
                510,
                Some(self.window),
                None,
                None,
                None,
            )
            .map_err(|e| e.to_string())?;
            let mut parent = RECT::default();
            let _ = GetWindowRect(self.window, &mut parent);
            let _ = SetWindowPos(
                self.editor,
                None,
                parent.left + 20,
                parent.top + 20,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let dpi = GetDpiForWindow(self.editor);
            let scale = dpi as f32 / 96.0;
            let mut bounds = RECT {
                left: 0,
                top: 0,
                right: (430.0 * scale) as i32,
                bottom: (360.0 * scale) as i32,
            };
            let _ = AdjustWindowRectExForDpi(
                &mut bounds,
                WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
                false,
                WS_EX_DLGMODALFRAME,
                dpi,
            );
            let _ = SetWindowPos(
                self.editor,
                None,
                0,
                0,
                bounds.right - bounds.left,
                bounds.bottom - bounds.top,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            let result = (|| -> Result<EditorControls, String> {
                let labels = [
                    create_control(self.editor, w!("STATIC"), "Theme", THEME + 200, WINDOW_STYLE::default())?,
                    create_control(self.editor, w!("STATIC"), "Name", NAME + 200, WINDOW_STYLE::default())?,
                    create_control(self.editor, w!("STATIC"), "Kind", KIND + 200, WINDOW_STYLE::default())?,
                    create_control(self.editor, w!("STATIC"), "Target", TARGET + 200, WINDOW_STYLE::default())?,
                ];
                let ec = EditorControls {
                    startup: create_control(
                        self.editor,
                        w!("BUTTON"),
                        "Checking Windows startup...",
                        STARTUP,
                        WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
                    )?,
                    close_tray: create_control(
                        self.editor,
                        w!("BUTTON"),
                        "Close to tray instead of quit",
                        CLOSE_TRAY,
                        WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
                    )?,
                    theme: create_control(
                        self.editor,
                        w!("COMBOBOX"),
                        "Theme",
                        THEME,
                        WS_TABSTOP | WINDOW_STYLE(CBS_DROPDOWNLIST as u32 | WS_VSCROLL.0),
                    )?,
                    name: create_control(
                        self.editor,
                        w!("EDIT"),
                        "",
                        NAME,
                        WS_TABSTOP | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                    )?,
                    kind: create_control(
                        self.editor,
                        w!("COMBOBOX"),
                        "Kind",
                        KIND,
                        WS_TABSTOP | WINDOW_STYLE(CBS_DROPDOWNLIST as u32 | WS_VSCROLL.0),
                    )?,
                    target: create_control(
                        self.editor,
                        w!("EDIT"),
                        "",
                        TARGET,
                        WS_TABSTOP | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                    )?,
                    browse: create_control(
                        self.editor,
                        w!("BUTTON"),
                        "Browse",
                        BROWSE,
                        WS_TABSTOP,
                    )?,
                    save: create_control(
                        self.editor,
                        w!("BUTTON"),
                        "Save",
                        SAVE,
                        WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
                    )?,
                    cancel: create_control(
                        self.editor,
                        w!("BUTTON"),
                        "Cancel",
                        CANCEL,
                        WS_TABSTOP,
                    )?,
                    labels,
                };
                for (label, y) in ec.labels.into_iter().zip([84, 134, 176, 218]) {
                    self.move_control(label, 12, y, 65, 24);
                }
                for (handle, x, y, width, height) in [
                    (ec.startup, 12, 12, 370, 26),
                    (ec.close_tray, 12, 46, 370, 26),
                    (ec.theme, 84, 80, 200, 200),
                    (ec.name, 84, 130, 320, 26),
                    (ec.kind, 84, 172, 200, 200),
                    (ec.target, 84, 214, 320, 26),
                    (ec.browse, 84, 252, 100, 28),
                    (ec.save, 214, 314, 90, 28),
                    (ec.cancel, 314, 314, 90, 28),
                ] {
                    self.move_control(handle, x, y, width, height);
                }
                for label in ["System", "Dark", "Light"] {
                    send(ec.theme, CB_ADDSTRING, 0, wide(label).as_ptr() as isize);
                }
                for kind in registry::available_kinds() {
                    send(ec.kind, CB_ADDSTRING, 0, wide(kind).as_ptr() as isize);
                }
                send(
                    ec.theme,
                    CB_SETCURSEL,
                    match self.config.theme {
                        ThemeMode::System => 0,
                        ThemeMode::Dark => 1,
                        ThemeMode::Light => 2,
                    },
                    0,
                );
                let _ = EnableWindow(ec.startup, false);
                send(ec.close_tray, BM_SETCHECK, self.config.close_to_tray as usize, 0);
                send(ec.kind, CB_SETCURSEL, 0, 0);
                if let Some(index) = index
                    && let Some(item) = self.config.items.get(index)
                {
                    set_text(ec.name, &item.name);
                    set_text(ec.target, &item.target);
                    let kind = registry::available_kinds()
                        .iter()
                        .position(|kind| *kind == item.kind)
                        .unwrap_or(0);
                    send(ec.kind, CB_SETCURSEL, kind, 0);
                }
                Ok(ec)
            })();
            let ec = match result {
                Ok(ec) => ec,
                Err(error) => {
                    self.close_editor();
                    return Err(error);
                }
            };
            let focus = ec.name;
            let editor = self.editor;
            self.editor_controls = Some(ec);
            self.apply_theme();
            let tx = self.tx.clone();
            let window_id = self.window.0 as isize;
            thread::spawn(move || {
                let status = startup::is_enabled().ok();
                let _ = tx.send(Update::StartupStatus(gen_id, status));
                notify_ui(window_id);
            });
            let _ = EnableWindow(self.window, false);
            Ok(Some(ModalAction::ShowEditor { editor, focus }))
        }
    }

    unsafe fn save_editor(&mut self) -> Result<(), String> {
        unsafe {
            let Some(ref ec) = self.editor_controls else {
                return Ok(());
            };
            let mut updated = self.config.clone();
            let startup_checked = send(ec.startup, BM_GETCHECK, 0, 0).0 != 0;
            updated.close_to_tray = send(ec.close_tray, BM_GETCHECK, 0, 0).0 != 0;
            updated.theme = match send(ec.theme, CB_GETCURSEL, 0, 0).0 {
                1 => ThemeMode::Dark,
                2 => ThemeMode::Light,
                _ => ThemeMode::System,
            };
            let name = text(ec.name).trim().to_string();
            let target = text(ec.target).trim().to_string();
            let mut items_changed = false;
            if self.editing.is_some() || !name.is_empty() || !target.is_empty() {
                if name.is_empty() || target.is_empty() {
                    return Err("Enter both Name and Target before saving.".into());
                }
                let kind = send(ec.kind, CB_GETCURSEL, 0, 0).0 as usize;
                let kind = registry::available_kinds()
                    .get(kind)
                    .ok_or("Choose a target kind.")?;
                let item = ToggleItem {
                    name,
                    kind: kind.to_string(),
                    target,
                };
                if let Some(index) = self.editing.filter(|&index| index < updated.items.len()) {
                    updated.items[index] = item;
                } else {
                    updated.items.push(item);
                }
                items_changed = true;
            }
            config::try_save_config(&updated)?;
            self.replace_config(updated);
            if items_changed {
                self.rebuild();
            }
            let startup_change = self
                .editor_startup_enabled
                .filter(|&enabled| enabled != startup_checked)
                .map(|_| startup_checked);
            self.close_editor();
            if let Some(enable) = startup_change {
                let tx = self.tx.clone();
                let window_id = self.window.0 as isize;
                thread::spawn(move || {
                    let result = if enable {
                        startup::enable()
                    } else {
                        startup::disable()
                    };
                    let _ = tx.send(Update::StartupSaved(result));
                    notify_ui(window_id);
                });
            }
            Ok(())
        }
    }

    unsafe fn close_editor(&mut self) {
        unsafe {
            let editor = self.editor;
            self.editor = HWND::default();
            self.editor_controls = None;
            self.editing = None;
            let _ = EnableWindow(self.window, true);
            if !editor.is_invalid() {
                let _ = DestroyWindow(editor);
            }
            self.apply_theme();
            let _ = SetForegroundWindow(self.window);
        }
    }

    unsafe fn notify(&mut self, lp: LPARAM) -> LRESULT {
        unsafe {
            let header = &*(lp.0 as *const NMHDR);
            if header.hwndFrom != self.list {
                return LRESULT(0);
            }
            match header.code {
                NM_CUSTOMDRAW if !self.high_contrast => {
                    let draw = &mut *(lp.0 as *mut NMLVCUSTOMDRAW);
                    match draw.nmcd.dwDrawStage {
                        CDDS_PREPAINT => return LRESULT(CDRF_NOTIFYITEMDRAW as isize),
                        CDDS_ITEMPREPAINT => {
                            let selected = send(
                                self.list,
                                LVM_GETITEMSTATE,
                                draw.nmcd.dwItemSpec,
                                LVIS_SELECTED.0 as isize,
                            )
                            .0 != 0;
                            if selected {
                                return LRESULT(CDRF_DODEFAULT as isize);
                            }
                            if draw.nmcd.dwItemSpec < self.config.items.len() {
                                draw.clrText = palette(self.state_at(draw.nmcd.dwItemSpec), self.dark);
                            }
                            return LRESULT(CDRF_NEWFONT as isize);
                        }
                        _ => {}
                    }
                }
                NM_CLICK | NM_DBLCLK => {
                    let hit = &*(lp.0 as *const NMITEMACTIVATE);
                    if hit.iItem >= 0 && (hit.iSubItem == 2 || header.code == NM_DBLCLK) {
                        let index = hit.iItem as usize;
                        if index < self.config.items.len() {
                            self.toggle(index);
                        }
                    }
                }
                LVN_KEYDOWN => {
                    let event = &*(lp.0 as *const NMLVKEYDOWN);
                    if event.wVKey == 13
                        && let Some(index) = self.selected()
                    {
                        self.toggle(index);
                    }
                }
                LVN_GETINFOTIPW => {
                    let tip = &mut *(lp.0 as *mut NMLVGETINFOTIPW);
                    let index = tip.iItem as usize;
                    if let Some(item) = self.config.items.get(index) {
                        let value = wide(&format!(
                            "{} | {} | {} | {}",
                            item.name,
                            item.kind,
                            item.target,
                            state_label(item, self.state_at(index))
                        ));
                        if tip.cchTextMax > 0 && !tip.pszText.is_null() {
                            let count = (tip.cchTextMax as usize - 1).min(value.len() - 1);
                            std::ptr::copy_nonoverlapping(value.as_ptr(), tip.pszText.0, count);
                            *tip.pszText.0.add(count) = 0;
                        }
                    }
                }
                _ => {}
            }
        }
        LRESULT(0)
    }
}

unsafe fn popup(window: HWND, point: POINT, entries: &[(usize, PCWSTR)]) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        for &(id, title) in entries {
            let _ = AppendMenuW(menu, MF_STRING, id, title);
        }
        let result = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
            point.x,
            point.y,
            None,
            window,
            None,
        );
        let _ = DestroyMenu(menu);
        if result.0 != 0 {
            let _ = PostMessageW(
                Some(window),
                WM_COMMAND,
                WPARAM(result.0 as usize),
                LPARAM(0),
            );
        }
    }
}

unsafe extern "system" fn wndproc(
    window: HWND,
    message_id: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    APP.with(|slot| {
        let Ok(mut borrowed) = slot.try_borrow_mut() else {
            return unsafe { DefWindowProcW(window, message_id, wp, lp) };
        };
        let Some(app) = borrowed.as_mut() else {
            return unsafe { DefWindowProcW(window, message_id, wp, lp) };
        };
        unsafe {
            let editor = window == app.editor;
            if !editor
                && let Some(action) = app
                    .tray
                    .as_mut()
                    .and_then(|tray| tray.handle_message(message_id, wp, lp))
            {
                match action {
                    tray::TrayAction::Handled => {
                        if app.tray.as_ref().is_some_and(|t| !t.is_ready())
                            && !IsWindowVisible(app.window).as_bool()
                        {
                            let _ = ShowWindow(app.window, SW_SHOWMINNOACTIVE);
                        }
                        return LRESULT(0);
                    }
                    tray::TrayAction::Show => {
                        app.prepare_show_from_tray();
                        drop(borrowed);
                        let _ = ShowWindow(window, SW_RESTORE);
                        let _ = SetForegroundWindow(window);
                        let _ = RedrawWindow(
                            Some(window),
                            None,
                            None,
                            RDW_INVALIDATE
                                | RDW_ERASE
                                | RDW_FRAME
                                | RDW_ALLCHILDREN
                                | RDW_UPDATENOW,
                        );
                        return LRESULT(0);
                    }
                    tray::TrayAction::Hover => {
                        if !IsWindowVisible(app.window).as_bool()
                            && app
                                .last_hover_refresh
                                .is_none_or(|at| at.elapsed() >= Duration::from_secs(2))
                        {
                            app.last_hover_refresh = Some(Instant::now());
                            app.poll.request_refresh();
                        }
                        return LRESULT(0);
                    }
                    tray::TrayAction::OpenMenu => {
                        drop(borrowed);
                        if let Some(choice) = tray::show_menu(window) {
                            match choice {
                                tray::TrayMenuChoice::Show => {
                                    if let Ok(mut borrowed) = slot.try_borrow_mut()
                                        && let Some(app) = borrowed.as_mut()
                                    {
                                        app.prepare_show_from_tray();
                                    }
                                    let _ = ShowWindow(window, SW_RESTORE);
                                    let _ = SetForegroundWindow(window);
                                    let _ = RedrawWindow(
                                        Some(window),
                                        None,
                                        None,
                                        RDW_INVALIDATE
                                            | RDW_ERASE
                                            | RDW_FRAME
                                            | RDW_ALLCHILDREN
                                            | RDW_UPDATENOW,
                                    );
                                }
                                tray::TrayMenuChoice::Exit => {
                                    if let Ok(mut borrowed) = slot.try_borrow_mut()
                                        && let Some(app) = borrowed.as_mut()
                                    {
                                        app.exit();
                                    }
                                }
                            }
                        }
                        return LRESULT(0);
                    }
                }
            }
            match message_id {
                WM_APP_UPDATE if !editor => {
                    let errors = app.drain_updates();
                    let owner = app.modal_owner();
                    drop(borrowed);
                    for error in errors {
                        message(owner, &error, MB_OK | MB_ICONERROR);
                    }
                    return LRESULT(0);
                }
                WM_COMMAND => {
                    let mut id = wp.0 & 0xffff;
                    if id == MORE && wp.0 >> 16 == 0 {
                        let mut bounds = RECT::default();
                        let _ = GetWindowRect(app.controls.more, &mut bounds);
                        drop(borrowed);
                        popup(
                            window,
                            POINT {
                                x: bounds.left,
                                y: bounds.bottom,
                            },
                            &[
                                (START_ALL, w!("Start All")),
                                (STOP_ALL, w!("Stop All")),
                                (HIDE, w!("Hide to tray")),
                            ],
                        );
                        return LRESULT(0);
                    }
                    if editor && id == THEME && wp.0 >> 16 == CBN_SELCHANGE as usize {
                        app.apply_theme();
                        return LRESULT(0);
                    }
                    if editor && id == IDOK.0 as usize {
                        id = SAVE;
                    }
                    if wp.0 >> 16 == 0 {
                        if id == IDCANCEL.0 as usize {
                            if editor {
                                app.close_editor();
                            }
                            return LRESULT(0);
                        }
                        let outcome = app.command(id);
                        let owner = app.modal_owner();
                        drop(borrowed);
                        match outcome {
                            Err(error) => {
                                message(owner, &error, MB_OK | MB_ICONERROR);
                            }
                            Ok(Some(ModalAction::ShowEditor { editor, focus })) => {
                                let _ = ShowWindow(editor, SW_SHOW);
                                let _ = SetFocus(Some(focus));
                            }
                            Ok(Some(ModalAction::ConfirmRemove { index, name })) => {
                                if message(
                                    window,
                                    &format!("Remove {name} from Toggle?"),
                                    MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
                                ) == IDYES
                                {
                                    let result = slot.try_borrow_mut().ok().and_then(|mut b| {
                                        b.as_mut().map(|app| app.remove_item(index))
                                    });
                                    if let Some(Err(error)) = result {
                                        message(window, &error, MB_OK | MB_ICONERROR);
                                    }
                                }
                            }
                            Ok(Some(ModalAction::ConfirmStopAll { indices, prompt })) => {
                                if message(
                                    window,
                                    &prompt,
                                    MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
                                ) == IDYES
                                    && let Ok(mut b) = slot.try_borrow_mut()
                                    && let Some(app) = b.as_mut()
                                {
                                    for index in indices {
                                        if index < app.config.items.len() {
                                            app.toggle(index);
                                        }
                                    }
                                }
                            }
                            Ok(Some(ModalAction::BrowseExecutable)) => {
                                if let Some(path) = process::browse_executable()
                                    && let Ok(b) = slot.try_borrow()
                                    && let Some(app) = b.as_ref()
                                    && let Some(ref ec) = app.editor_controls
                                {
                                    set_text(ec.target, &path);
                                }
                            }
                            Ok(None) => {}
                        }
                    }
                    return LRESULT(0);
                }
                WM_NOTIFY => return app.notify(lp),
                WM_TIMER if !editor && wp.0 == GEOMETRY_TIMER => {
                    app.save_geometry();
                    return LRESULT(0);
                }
                WM_EXITSIZEMOVE if !editor => {
                    app.snap_window();
                    return LRESULT(0);
                }
                WM_SIZE | WM_MOVE if !editor => {
                    if app.layout_ready && !IsIconic(window).as_bool() {
                        if message_id == WM_SIZE {
                            app.layout();
                        }
                        let _ = SetTimer(Some(window), GEOMETRY_TIMER, 500, None);
                    }
                    return LRESULT(0);
                }
                WM_DPICHANGED => {
                    let rect = &*(lp.0 as *const RECT);
                    let _ = SetWindowPos(
                        window,
                        None,
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                    app.apply_theme();
                    app.layout();
                    return LRESULT(0);
                }
                WM_GETMINMAXINFO if !editor => {
                    let info = &mut *(lp.0 as *mut MINMAXINFO);
                    let scale = GetDpiForWindow(window) as f32 / 96.0;
                    info.ptMinTrackSize = POINT {
                        x: (config::MIN_WINDOW_SIZE[0] * scale) as i32,
                        y: (config::MIN_WINDOW_SIZE[1] * scale) as i32,
                    };
                    return LRESULT(0);
                }
                WM_SYSCOMMAND if !editor && wp.0 & 0xfff0 == SC_MINIMIZE as usize => {
                    app.minimize();
                    return LRESULT(0);
                }
                WM_CLOSE => {
                    if editor {
                        app.close_editor();
                    } else if app.config.close_to_tray {
                        app.minimize();
                    } else {
                        app.exit();
                    }
                    return LRESULT(0);
                }
                WM_DESTROY if !editor => {
                    app.poll.shutdown();
                    if let Some(mut tray) = app.tray.take() {
                        tray.remove();
                    }
                    PostQuitMessage(0);
                    return LRESULT(0);
                }
                WM_ERASEBKGND => {
                    let mut rect = RECT::default();
                    let _ = GetClientRect(window, &mut rect);
                    FillRect(HDC(wp.0 as *mut _), &rect, app.brush);
                    return LRESULT(1);
                }
                REDRAW_THEME => {
                    drop(borrowed);
                    let _ = RedrawWindow(
                        Some(window),
                        None,
                        None,
                        RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_ALLCHILDREN | RDW_UPDATENOW,
                    );
                    return LRESULT(0);
                }
                WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT | WM_CTLCOLORBTN | WM_CTLCOLORLISTBOX => {
                    let dc = HDC(wp.0 as *mut _);
                    SetTextColor(dc, app.foreground());
                    SetBkColor(dc, app.background());
                    return LRESULT(app.brush.0 as isize);
                }
                WM_SETTINGCHANGE | WM_THEMECHANGED => {
                    app.apply_theme();
                    return LRESULT(0);
                }
                WM_CONTEXTMENU if HWND(wp.0 as *mut _) == app.list => {
                    let mut point = POINT {
                        x: lp.0 as i16 as i32,
                        y: (lp.0 >> 16) as i16 as i32,
                    };
                    if lp.0 as u32 == u32::MAX {
                        let Some(row) = app.selected() else {
                            return LRESULT(0);
                        };
                        let mut rect = RECT {
                            left: LVIR_BOUNDS as i32,
                            ..Default::default()
                        };
                        if send(app.list, LVM_GETITEMRECT, row, &mut rect as *mut _ as isize).0 == 0
                        {
                            return LRESULT(0);
                        }
                        point = POINT {
                            x: rect.left,
                            y: rect.bottom,
                        };
                        let _ = ClientToScreen(app.list, &mut point);
                    } else {
                        let mut hit = LVHITTESTINFO {
                            pt: point,
                            ..Default::default()
                        };
                        let _ = ScreenToClient(app.list, &mut hit.pt);
                        let row =
                            send(app.list, LVM_SUBITEMHITTEST, 0, &mut hit as *mut _ as isize).0;
                        if row < 0 {
                            return LRESULT(0);
                        }
                        let state = LIST_VIEW_ITEM_STATE_FLAGS(LVIS_SELECTED.0 | LVIS_FOCUSED.0);
                        let item = LVITEMW {
                            state,
                            stateMask: state,
                            ..Default::default()
                        };
                        send(
                            app.list,
                            LVM_SETITEMSTATE,
                            row as usize,
                            &item as *const _ as isize,
                        );
                    }
                    drop(borrowed);
                    popup(window, point, &[(EDIT, w!("Edit")), (REMOVE, w!("Remove"))]);
                    return LRESULT(0);
                }
                _ => {}
            }
            drop(borrowed);
            DefWindowProcW(window, message_id, wp, lp)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn status_labels_preserve_unknown_and_network_state() {
        let item = ToggleItem {
            name: "Test".into(),
            kind: "network".into(),
            target: "Test".into(),
        };
        assert_eq!(state_label(&item, ToggleState::On), "▶ Enabled");
        assert_eq!(state_label(&item, ToggleState::Off), "■ Disabled");
        assert_eq!(state_label(&item, ToggleState::Unknown), "? Unknown");
    }

    #[test]
    fn tray_tip_lists_running_items_and_fits_127_utf16_units() {
        let items: Vec<ToggleItem> = (1..=10)
            .map(|i| ToggleItem {
                name: format!("Long Service Name {i}"),
                kind: "service".into(),
                target: format!("svc{i}"),
            })
            .collect();
        let states = vec![
            RowState {
                state: ToggleState::On,
                busy: false,
            };
            items.len()
        ];
        let tip = format_tray_tip(&items, &states);
        assert!(tip.starts_with("Toggle (10 running)\nLong Service Name 1"));
        assert!(tip.contains("more"));
        assert!(tip.encode_utf16().count() <= 127);

        let stopped = vec![
            RowState {
                state: ToggleState::Off,
                busy: false,
            };
            2
        ];
        assert_eq!(format_tray_tip(&items[..2], &stopped), "Toggle\nNone running");

        let long_item = vec![ToggleItem {
            name: "A".repeat(150),
            kind: "process".into(),
            target: "a.exe".into(),
        }];
        let long_tip = format_tray_tip(&long_item, &states[..1]);
        assert!(long_tip.starts_with("Toggle (1 running)\nAAA"));
        assert!(long_tip.ends_with('…'));
        assert!(long_tip.encode_utf16().count() <= 127);
    }
}
