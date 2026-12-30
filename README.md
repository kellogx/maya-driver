# Maya Driver

[![Latest Release](https://img.shields.io/github/v/release/kellogx/maya-driver?style=flat-square&color=a855f7)](https://github.com/kellogx/maya-driver/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue?style=flat-square)](LICENSE)
[![Platform: Windows 11](https://img.shields.io/badge/platform-Windows%2011-0078d4?style=flat-square)](#build-from-source)
[![Ko-fi](https://img.shields.io/badge/Ko--fi-Buy%20me%20a%20coffee-FF5E5B?style=flat-square&logo=ko-fi&logoColor=white)](https://ko-fi.com/kellogx)

A lightweight, single-binary, 100% offline native Windows 11 desktop & system tray control utility for **Maya X 8K** gaming mouse hardware.

> **Unofficial Disclaimer:** Maya Driver is an independent, unofficial open-source utility built for hardware interoperability. It is **not affiliated with, sponsored by, or endorsed by Lamzu**. No vendor logos, product renders, firmware binaries, or proprietary SDK files are bundled or distributed in this repository.

---

## Features

- **Native Windows 11 Executable:** Compact single binary built in Rust using `tao`, `wry` (Edge WebView2), `tray-icon`, and `hidapi`.
- **Direct Onboard Hardware Control:** Configure DPI stages, polling rate (`125`–`8000 Hz`), debounce (`0`–`20 ms`), Lift-Off Distance (`0.7` / `1.0` / `2.0 mm`), sleep timeout, Motion Sync, Angle Snapping, and Ripple Control.
- **Unbranded Vector Showcase + Local Custom Skins:** Ships with a clean, logos-free inline SVG mouse illustration in three colorways (`Purple Shadow`, `Obsidian Black`, `Cloud White`). Drop your own images into `%LOCALAPPDATA%\MayaDriver\skins\` to unlock 1-click **Unbranded ↔ Custom Skin** switching.
- **System Tray & Autostart:** Minimize-to-tray on close, live battery tooltip/menu readout, Windows 11 tray icon promotion, and optional Start with Windows toggle.
- **GitHub Releases Self-Updater:** Checks `releases/latest` from the About modal (or `check-update` CLI), verifies `SHA256SUMS.txt`, atomically swaps the executable, and restarts cleanly.
- **No Unofficial Firmware Flashing:** Displays live mouse MCU and 8K receiver firmware versions read-only, with a direct link to the official vendor website for safe firmware updates.
- **Dual Mode (GUI & CLI):** Works both as a desktop window and as a scriptable command-line tool.

---

## Custom Skins

Place optional local images in:

```text
%LOCALAPPDATA%\MayaDriver\skins\
```

Supported filenames (`.png`, `.webp`, `.svg`, `.jpg`, `.jpeg`):
- `purple.png`
- `black.png`
- `white.png`

Click the folder icon inside the left showcase panel (or inside the About modal) to open your skins folder. Local skin files are never uploaded or bundled.

---

## Self-Updater

From **About → Check for Updates**, Maya Driver queries GitHub Releases for a newer `v*` tag, downloads `maya_driver.exe` and `SHA256SUMS.txt`, verifies the SHA-256 hash before replacing disk files, stages the current binary as `.old`, and relaunches seamlessly. The `.old` file is cleaned up automatically on the next start.

You can override the target GitHub repository for forks or testing via the `MAYA_DRIVER_UPDATE_REPO` environment variable (e.g. `owner/repo`).

---

## CLI Usage

```powershell
# Print full hardware status and firmware versions
.\maya_driver.exe status

# Check battery level (text or JSON)
.\maya_driver.exe battery
.\maya_driver.exe battery --json

# Check for app updates
.\maya_driver.exe check-update

# Toggle Start with Windows 11
.\maya_driver.exe autostart on|off|status

# Adjust hardware settings
.\maya_driver.exe set-dpi <1-5>
.\maya_driver.exe set-polling <125|250|500|1000|2000|4000|8000>
.\maya_driver.exe set-debounce <0-20>
.\maya_driver.exe set-lod <0.7|1.0|2.0>
.\maya_driver.exe set-sleep <seconds>
.\maya_driver.exe set-motion-sync <on|off>
.\maya_driver.exe set-angle-snap <on|off>
.\maya_driver.exe set-ripple <on|off>
```

---

## Build from Source

Requires Rust (stable, edition 2024) and Windows 11 (WebView2 runtime is pre-installed on Windows 11).

```powershell
cargo test
cargo build --release
```

The compiled executable is emitted at `target\release\maya_driver.exe`.

---

## Support

If this lightweight offline tool saved you from browser web-hub tabs or bloatware, feel free to buy me a coffee on [Ko-fi](https://ko-fi.com/kellogx) or leave a star on the repo — it helps a lot!

---

## License

Licensed under the [MIT License](LICENSE).
