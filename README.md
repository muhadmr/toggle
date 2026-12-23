# Toggle

Always-on-top native Windows widget for toggling services, processes, and network adapters.

![Toggle](https://img.shields.io/badge/platform-Windows%2010%2B-blue)
![Rust](https://img.shields.io/badge/rust-1.97%2B-orange)

## Features

- **Native Win32 widget** — always-on-top, resizable window with edge snapping to the active monitor work area
- **Three toggle kinds**:
  - **Service** — start and stop Windows services via Service Control Manager
  - **Process** — launch and terminate executables by name or full path
  - **Network** — enable and disable network adapters
- **Bulk actions** — **Start All** and **Stop All**. **Stop All** previews running targets before confirmation
- **System tray** — minimize to tray, hover the tray icon for running targets, double-click to restore, right-click for menu
- **Low idle footprint** — background polling pauses while hidden in the tray and refreshes on hover or restore
- **Persistent config** — items, window geometry, and preferences saved atomically to JSON
- **Auto-start** — optional **Start at Windows startup** via Windows Task Scheduler
- **Close-to-tray** — optional **Close to tray instead of quit** behavior
- **Themes** — **System**, **Dark**, and **Light** modes with native dark-mode styling and high-contrast support
- **Context menu editing** — right-click a row or press `Shift+F10` to **Edit** or **Remove**

## Install

### Winget

```powershell
winget install muhadmr.Toggle
```

### Scoop

```powershell
scoop bucket add toggle https://github.com/muhadmr/toggle
scoop install toggle/toggle
```

### Direct download

Download `toggle.exe` from the [GitHub Releases](https://github.com/muhadmr/toggle/releases) page.

## Build

Requires Rust 1.97+ on Windows.

```bash
cargo build --release
# Binary at target/release/toggle.exe
```

Run tests with `cargo test`.

Toggle requires administrator privileges to control services and network adapters. Launching `toggle.exe` unelevated triggers a UAC prompt via `runas`.

## Usage

### Adding and editing items

Click **Add** to create a target.
Right-click a row or press `Shift+F10` to **Edit** or **Remove** it.
Click **Settings** for preferences.

| Field | Description |
|---|---|
| Name | Display label |
| Kind | `service`, `process`, or `network` |
| Target | Kind-specific identifier (see below) |

Click **Browse** to locate a target: `services.msc` for `service`, a file picker for `process`, or `ncpa.cpl` for `network`.

### Target formats

| Kind | Target | Example |
|---|---|---|
| `service` | Windows service name | `Spooler`, `MSSQLSERVER`, `com.docker.service` |
| `process` | `.exe` name or full path | `notepad.exe`, `D:\tools\app.exe` |
| `network` | Adapter name from `netsh interface show interface` | `WiFi`, `Ethernet`, `VMware Network Adapter` |

### Toggling and bulk actions

- **Row action** — click **Start**, **Stop**, **Enable**, or **Disable**, double-click a row, or select a row and press `Enter`
- **Row details** — hover a row to read its name, kind, target, and state
- **Bulk actions** — open **More** for **Start All**, **Stop All**, and **Hide to tray**
- **Stop All preview** — lists running targets for confirmation before stopping them

### System tray

- **Hide** — click **Minimize** or **More → Hide to tray** to hide the window and pause polling
- **Hover** — hover the tray icon to view running targets (refreshes at most every 2 seconds while hidden)
- **Restore** — double-click the tray icon to restore the window and resume polling
- **Menu** — right-click the tray icon for **Show** or **Exit**
- **Close behavior** — enable **Close to tray instead of quit** in **Settings** to hide on close
- **Fallback** — minimizes to the taskbar when the tray icon is unavailable

### Auto-start

Check **Start at Windows startup** in **Settings** and click **Save**.
Toggle registers an elevated `Toggle` logon task in Windows Task Scheduler.

### Config files

Toggle stores JSON config in `%APPDATA%\toggle\`:

| File | Purpose |
|---|---|
| `items.json` | Toggle items, theme, and close-to-tray config |
| `window.json` | Window position, size, and DPI scale |
| `startup-error.log` | Startup error output if launch fails |

## Adding new toggle kinds

1. Implement `ToggleTarget` (`src/toggle.rs`) in a new module.
2. Add a match arm to `create_target()` in `src/registry.rs`.
3. Add the kind string to `available_kinds()` in `src/registry.rs`.
4. Declare `mod your_kind;` in `src/main.rs`.

Settings loads new kinds from `available_kinds()`.

## Files

| File | Purpose |
|---|---|
| `src/toggle.rs` | `ToggleTarget` trait and `ToggleState` enum |
| `src/registry.rs` | Kind dispatch and registration |
| `src/service.rs` | Win32 Service Control Manager implementation |
| `src/process.rs` | Process enumeration, executable picker, `ShellExecuteW`, and `TerminateProcess` |
| `src/network.rs` | Adapter status via IP Helper and control via `netsh` |
| `src/config.rs` | Atomic JSON config and window geometry persistence |
| `src/tray.rs` | System tray icon, hover tooltip, and popup menu via `Shell_NotifyIconW` |
| `src/startup.rs` | Task Scheduler COM registration and removal |
| `src/app.rs` | Native Win32 UI, settings editor, themes, tray tooltip, and background polling |
| `src/main.rs` | Entry point, UAC elevation, and startup error logging |
| `build.rs` | Embeds `assets/icon.ico` and Windows Common Controls manifest |
