<div align="center">

<h1>Anti-Bar</h1>

<p><strong>A GPU-accelerated glass dock, dynamic notch, and Alt + Space launcher for Windows 10 and 11.</strong></p>

<p>
  <img src="https://img.shields.io/badge/platform-Windows%2010%20%2F%2011%20(x64)-0078D4?style=flat-square" alt="Platform: Windows 10/11 x64" />
  <img src="https://img.shields.io/badge/GPUI-0.2.2-7C3AED?style=flat-square" alt="GPUI 0.2.2" />
  <img src="https://img.shields.io/badge/Tauri-v2-24C8DB?style=flat-square" alt="Tauri v2" />
  <img src="https://img.shields.io/badge/Rust-2021-DEA584?style=flat-square" alt="Rust 2021" />
  <img src="https://img.shields.io/badge/React-18.3-61DAFB?style=flat-square" alt="React 18.3" />
</p>

<p>
  <a href="#preview">Preview</a> ·
  <a href="#features">Features</a> ·
  <a href="#tech-stack">Tech Stack</a> ·
  <a href="#quick-start">Quick Start</a> ·
  <a href="#testing">Testing</a>
</p>

</div>

---

## Preview

<p align="center">
  <img src="./site/assets/antibar-desktop.jpg" alt="Anti-Bar glass dock and dynamic notch on Windows 11" width="900" />
</p>

## At a Glance

Anti-Bar replaces cluttered taskbar workflows with a floating **GPUI** glass dock and a top-edge **Notch / Dynamic Island** rendered directly over Windows DirectComposition. Everything runs locally in compiled Rust (`config.json`, clipboard history, and drop shelf data stay under `%APPDATA%\com.antibar.app`), with WebView2 loaded only on demand when you open Settings.

---

## Features

- **GPU-Antialiased Glass Dock** — Syncs Windows Taskbar pins (`User Pinned\TaskBar`), custom pinned shortcuts, and running Win32/UWP windows with smooth hover magnification, a pinned/running divider, Downloads & Recycle Bin tiles, an optional 12h/24h clock pill, and bottom-edge auto-hide.
- **Notch & Dynamic Island** — Switch between a flush top-edge notch and a floating island, triggered by click or hover with a 300ms leave grace delay.
- **Compact Status Controls** — Shows local time, a clickable Focus timer pill (`MM:SS`), mic mute toggle, pre-Adhan reminder badge, and a speaker pill that steps master volume by `2%` per mouse-wheel tick.
- **Media & Karaoke Mode** — Displays album art, responsive `Prev` / `Play-Pause` / `Next` controls, seek/volume/DDC-CI brightness sliders, and timestamped lyrics from `lrclib.net`.
- **Memo, Clipboard & Drop Shelf** — Combines an interactive checklist, opt-in clipboard history, and a persistent file shelf supporting drag-and-drop (`ExternalPaths`).
- **Offline Prayer Times** — Computes daily prayer schedules (`Karachi`, `MWL`, `ISNA`, `Egyptian`, `UmmAlQura`), Hijri dates, and next-Adhan countdowns locally without network calls.
- **Focus Timer & Telemetry** — Includes Pomodoro presets (`5m`, `15m`, `25m`, `45m`) alongside live Windows CPU % and RAM usage.
- **Spotlight Launcher (`Alt + Space`)** — Indexes Start Menu apps and evaluates inline math expressions, with an optional Windows-key hook.

---

## Tech Stack

| Layer | Technology | Version |
| --- | --- | --- |
| Dock & Notch UI | GPUI (DirectComposition / DirectX) | `0.2.2` |
| Desktop Host & Settings Shell | Tauri | `v2` |
| Settings UI | React + TypeScript + Vite | `18.3.1` / `5.7.2` / `6.0.3` |
| Windows APIs & Shaders | `windows` crate (Win32, Direct2D, Direct3D11, WIC, CoreAudio, SMTC) | `0.58` |
| Persistence | Local JSON (`%APPDATA%\com.antibar.app`) | — |

---

## Architecture

`anti-bar-native.exe` (also copied as [`Anti-Bar.exe`](./Anti-Bar.exe) in the repository root) runs the GPUI event loop on the main thread for the Dock and Notch while hosting the Win32 tray icon, global hotkeys, Spotlight, Control Center popover, and desktop widgets on background threads. `anti-bar.exe --settings` opens the Tauri WebView2 Settings window and signals the running native host via `WM_APP_RELOAD_CONFIG` whenever you change a setting.

```mermaid
flowchart LR
  Tray["anti-bar-native.exe (Tray + Hotkeys)"] --> Dock["GPUI Dock (dock.rs)"]
  Tray --> Notch["GPUI Notch / Island (notch.rs)"]
  Tray --> Pop["Control Center Popover (popover.rs)"]
  Tray --> Spot["Spotlight Launcher (spotlight.rs)"]
  Settings["anti-bar.exe --settings (WebView2)"] -->|saves config.json + WM_APP_RELOAD_CONFIG| Tray
```

---

## Quick Start

### Run Prebuilt Binary

Double-click [`Anti-Bar.exe`](./Anti-Bar.exe) in the repository root to start the standalone Dock, Notch, Spotlight (`Alt + Space`), and Tray runtime on Windows 10 or 11 (x64).

> [!NOTE]
> `Anti-Bar.exe` runs standalone without external DLLs. To open the WebView2 **Anti-Bar Settings** window from the tray or dock menu, build `anti-bar.exe` so it sits alongside `anti-bar-native.exe` (or edit `%APPDATA%\com.antibar.app\config.json` directly).

### Build from Source

> [!IMPORTANT]
> Requires **Windows 10/11 (x64)** with **Microsoft Edge WebView2 Runtime**, **Node.js 22+**, and **Rust (edition 2021)** (`stable-x86_64-pc-windows-gnu` with UCRT64 `bin` on `PATH`, or `stable-x86_64-pc-windows-msvc` with Windows SDK for NSIS bundling).

1. **Build the Settings frontend (`app/dist/`):**

   ```powershell
   cd app
   npm install
   npx tsc --noEmit
   npm run build
   ```

2. **Build the native runtime and Tauri binary (`app/src-tauri/`):**

   ```powershell
   cd app/src-tauri
   cargo build --release --bin anti-bar-native --no-default-features
   cargo build --release --bin anti-bar
   ```

3. **Launch:**

   ```powershell
   Start-Process ".\target\release\anti-bar-native.exe"
   ```

<details>
<summary>Project Structure</summary>

```text
Anti-Bar/
├── Anti-Bar.exe                 # Standalone native runtime in repo root
├── .github/workflows/release.yml
├── app/
│   ├── src/
│   │   ├── windows/             # SettingsWindow, DockWindow, NotchWindow, SpotlightWindow
│   │   ├── utils.ts
│   │   └── types.ts
│   ├── tests/frontend.test.ts   # Node strip-types frontend unit tests
│   └── src-tauri/
│       ├── Cargo.toml
│       ├── tauri.conf.json
│       └── src/
│           ├── bin/anti_bar_native.rs
│           ├── native_ui/       # gpui_host, dock, notch, popover, spotlight, desktop_clock, genie
│           ├── audio_mixer.rs   # CoreAudio master & mic controls
│           ├── clipboard.rs     # Opt-in clipboard history + monitor-exclusion guard
│           ├── config.rs        # %APPDATA%\com.antibar.app config + com.orbit.app migration
│           ├── dock_win.rs      # Win32/UWP window enumeration & taskbar sync
│           ├── prayer.rs        # Offline astronomical prayer times & Hijri date
│           ├── shelf.rs         # Persistent drop shelf storage
│           ├── spotlight.rs     # Start Menu indexer & math evaluator
│           └── system_panels.rs # SMTC media, LRCLIB lyrics, DDC/CI brightness, CPU/RAM stats
└── site/                        # Landing page & assets/antibar-desktop.jpg
```

</details>

---

## Testing

**Frontend unit tests (`app/`):**

```powershell
cd app
node --experimental-strip-types --test tests/frontend.test.ts
```

**Rust library & binary test suites (`app/src-tauri/`):**

```powershell
cd app/src-tauri
cargo test --lib --no-default-features
cargo test --bin anti-bar
```

*(Using the GNU toolchain: pass `+stable-x86_64-pc-windows-gnu` with `C:\msys64\ucrt64\bin` on `PATH`.)*
