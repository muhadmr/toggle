# Toggle

Lightweight always-on-top Windows widget for toggling services, processes, and network adapters on/off.

![Toggle](https://img.shields.io/badge/platform-Windows%2010%2B-blue)
![Rust](https://img.shields.io/badge/rust-1.97%2B-orange)

## Features

- **Floating widget** — borderless, always-on-top, resizable, drag to reposition
- **Three toggle kinds** built in:
  - **Service** — start/stop Windows services (MySQL, SQL Server, Docker, VPNs…)
  - **Process** — launch/kill executables by name or full path
  - **Network** — enable/disable network adapters (WiFi, Ethernet, VPN adapters…)
- **Bulk actions** — Start All / Stop All with one click
- **System tray** — minimize to tray, double-click to restore, right-click for menu
- **Persistent config** — items, window position, and preferences saved across restarts
- **Auto-start** — optional "Start at Windows startup" via Task Scheduler
- **Close-to-tray** — optional minimize-on-close behavior
- **Dark theme** with smooth status transitions
- **Inline editing** — right-click any item to edit or remove
- **Edge snap** — window snaps to screen edges when dragged near them
- **~14 MB binary**, ~10 MB RAM idle

## Screenshot

```
┌─── Toggle ───────────────── ✕ ──┐
├──────────────────────────────────┤
│                   ⚙ Settings Hide│
│ ──────────────────────────────── │
│ Start All   Stop All             │
│ ──────────────────────────────── │
│ ● MySQL        [service]     ON  │
│ ● Docker       [process]    OFF  │
│ ● WiFi         [network]     ON  │
│ ● SQL Server   [service]     ON  │
└──────────────────────────────────┘
```

## Build

Requires Rust 1.97+.

```bash
cargo build --release
# Binary at target/release/toggle.exe (~14 MB)
```

The app requires **administrator privileges** (UAC prompt on launch) to start/stop services and toggle network adapters.

## Usage

### Adding items

Open **Settings** (gear icon) and fill in:

| Field | Description |
|---|---|
| Name | Display label |
| Kind | `service`, `process`, or `network` |
| Target | Type-specific identifier (see below) |

Click `…` next to the Kind dropdown to open the relevant system browser (`services.msc`, Task Manager, or Network Connections).

### Target formats

| Kind | Target | Example |
|---|---|---|
| service | Windows service name | `Spooler`, `MSSQLSERVER`, `com.docker.service` |
| process | `.exe` name or full path | `notepad.exe`, `D:\tools\app.exe` |
| network | Adapter name from `netsh interface show interface` | `WiFi`, `Ethernet`, `VMware Network Adapter` |

### Bulk actions

**Start All** / **Stop All** buttons at the top of the main tab toggle every item at once.

### System tray

- **Hide** → minimizes to system tray
- **Double-click tray icon** → restores window
- **Right-click tray icon** → Show / Exit
- Enable "Close to tray instead of quit" in Settings to make the title bar ✕ button hide instead of exit

### Auto-start

Check "Start at Windows startup" in Settings. Registers a Task Scheduler task that runs elevated on logon — no UAC prompt on boot.

## Adding new toggle kinds

1. Implement `ToggleTarget` trait (`src/toggle.rs`) in a new module
2. Add an arm to `create_target()` in `src/registry.rs`
3. Add the kind string to `available_kinds()` in `src/registry.rs`
4. Declare `mod your_kind;` in `src/main.rs`

The Settings UI picks up new kinds automatically from `available_kinds()`.

## Files

| File | Purpose |
|---|---|
| `src/toggle.rs` | `ToggleTarget` trait + `ToggleState` enum |
| `src/registry.rs` | Kind dispatch + registration |
| `src/service.rs` | Win32 Service Control Manager implementation |
| `src/process.rs` | Process enumeration + ShellExecute/TerminateProcess |
| `src/network.rs` | Network adapter control via `netsh` |
| `src/config.rs` | JSON config persistence |
| `src/tray.rs` | System tray via `Shell_NotifyIconW` |
| `src/startup.rs` | Task Scheduler auto-start via `schtasks` |
| `src/app.rs` | egui UI — main tab, settings, themes, transitions |
| `src/main.rs` | Entry point, window options, font setup |
| `build.rs` | Embeds `requireAdministrator` manifest |
