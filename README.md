# GammaDim-rs: the Rust version of GammaDim

**[GammaDim](https://github.com/aswinroshanrajendran/GammaDim), the flicker-free screen dimmer for Windows, rewritten in Rust.**
Same features, same look, same settings file. A 10× smaller download and about 5× less memory.

[![Latest release](https://img.shields.io/github/v/release/aswinroshanrajendran/GammaDim-rs)](../../releases/latest)
![Windows 10/11](https://img.shields.io/badge/Windows-10%20%7C%2011-0078D6)
![Rust](https://img.shields.io/badge/Rust-2024-orange)
[![License: MIT](https://img.shields.io/badge/License-MIT-green.svg)](LICENSE)

**[Download GammaDim.exe (Rust)](https://github.com/aswinroshanrajendran/GammaDim-rs/releases/latest/download/GammaDim.exe)** · [Install](#install) · [Main GammaDim repo](https://github.com/aswinroshanrajendran/GammaDim)

GammaDim makes your Windows screen darker than the lowest brightness setting. It lowers the
graphics driver's **gamma ramp** instead of putting a dark see-through window over the screen,
so there is **no flicker** when you switch windows, scroll or play video. For the full user guide,
the FAQ and the original Python version, see the main repo:
**[aswinroshanrajendran/GammaDim](https://github.com/aswinroshanrajendran/GammaDim)**.

This repo is a feature-for-feature port of GammaDim 1.2.0 from Python to Rust.

![GammaDim slider panel (Rust)](docs/slider-panel.png)

## Rust vs Python

Measured on the same PC (Windows 11, Ryzen 9 5900HX), each version running alone in the tray:

| | Rust | Python (PyInstaller) |
|---|---|---|
| Download (.exe) | **704 KB** | 7.2 MB |
| Memory (private, app + watchdog) | **5.8 MB** | 33 MB |
| Processes | **2** | 4 |
| Start-up, double-click to tray icon | **50–100 ms** | ~250 ms |
| CPU when idle | 0% | 0% |

Both sleep in the Windows message loop until something happens, so idle CPU is the same.
The gains come from not shipping and loading a Python interpreter: Rust compiles to one small
native `.exe` that calls the Windows API directly.

## Features

Everything the Python version has, with the same behaviour and wording:

- **Brightness slider** (left-click the tray icon), presets in the right-click menu, 10% safety floor
- **Scroll to dim:** roll the mouse wheel over the tray icon (5% per notch, touchpads too)
- **Schedule:** up to 6 times a day, each with a brightness and warm tint; fades in gently,
  catches up after sleep, and a change you make by hand stays until the next time
- **Warm evening tint** with Low / Medium / High strength
- **Hotkeys:** Ctrl+Alt+Up / Down (±5%), Ctrl+Alt+T (tint), Ctrl+Alt+0 (back to normal)
- **Every display**, re-applied automatically if a game or driver resets the gamma
- **Never leaves you with a dark screen:** quitting, signing out, crashing or being killed in
  Task Manager all restore the screen (a watchdog process makes sure of that)
- **Start with Windows**, **Allow dimming below 50%**, **one-click uninstall**
- Light/dark theme and accent colour like Windows 11, per-monitor DPI

![GammaDim schedule panel (Rust)](docs/schedule-panel.png)

It uses the same settings file (`%APPDATA%\GammaDim\settings.json`) as the Python version, so your
level and schedule carry over. The two versions share a lock, so only one runs at a time, and
whichever you start last becomes the one *Start with Windows* launches.

## Install

1. Download **`GammaDim.exe`** from the [latest release](../../releases/latest).
2. Move it somewhere permanent, for example `C:\Tools\GammaDim.exe` (not your Downloads folder).
3. Double-click it. A round icon appears in the system tray, next to the clock (it may be under the **^** arrow).

> **"Windows protected your PC"?** GammaDim isn't digitally signed, so SmartScreen warns about it
> the first time. Click **More info**, then **Run anyway**. Each release is built by GitHub Actions
> from this source code and comes with a `GammaDim.exe.sha256` file, so you can check it:
> `Get-FileHash .\GammaDim.exe -Algorithm SHA256`. Or [build it yourself](#build).

If you already use the Python GammaDim, quit it first: they share a lock, so only one runs at a time.

## Build

Needs Windows 10/11 and [Rust](https://rustup.rs) (with the Visual Studio C++ build tools that
the Rust installer offers to install).

```powershell
git clone https://github.com/aswinroshanrajendran/GammaDim-rs.git
```

```powershell
cd GammaDim-rs
```

```powershell
cargo build --release
```

The app is `target\release\gammadim.exe`: one file, no installer. Move it somewhere permanent
(for example `C:\Tools\GammaDim\`) and double-click it.

## Tests

The tests change your screen brightness for about a minute and always put it back. Quit GammaDim first.

| Command | What it checks |
|---|---|
| `cargo test` | Schedule rules: midnight wrap-around, disabled rules, fire-once, fade vs catch-up |
| `python tools\app_test.py target\release\gammadim.exe` | 54 end-to-end checks on the real `.exe`: slider panel, every menu command, Start with Windows, schedule fades with a made-up clock, every Schedule panel control, and the full uninstall |
| `python tools\selftest.py <path to gammadim.exe>` (from the [main repo](https://github.com/aswinroshanrajendran/GammaDim/tree/main/tools)) | Hotkeys, tint, 10% floor, re-apply after a reset, scrolling on the real tray icon, and that a hard kill restores the screen |

Every result is read back from Windows. `app_test.py` uses a throwaway settings folder and
startup task, and never changes the Windows 50% setting.

## How it's built

| File | What it does |
|---|---|
| `src/main.rs` | The app: tray icon, menu, hotkeys, re-apply timer, schedule fades, uninstall |
| `src/gamma.rs` | Builds and applies gamma ramps per display; finds the darkest level Windows accepts |
| `src/watchdog.rs` | The second process that restores the screen however the app ends |
| `src/panel.rs` | Shared panel base: GDI+ drawing, double buffering, theme, DPI |
| `src/popup.rs` / `src/schedulepanel.rs` | The slider panel and the Schedule panel |
| `src/schedule.rs` | Schedule rules (pure logic, unit-tested) |
| `src/traywheel.rs` | Scroll to dim: a mouse hook that only runs while the pointer is on the icon |
| `src/settings.rs` | Settings file, log, Start with Windows (Task Scheduler), the below-50% setting |
| `src/icon_pixels.rs`, `build.rs` | Draws the icon in code; embeds it and the version info in the `.exe` |

It talks to Windows directly through the [`windows-sys`](https://crates.io/crates/windows-sys)
bindings. The only other dependencies are `serde`/`serde_json` (settings file) and
`winresource` (build time only).

## Licence

[MIT](LICENSE) © 2026 Aswin Roshan. Free to use, change and share, with no warranty.
