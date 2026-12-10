<p align="left">
  <img src="assets/aetos-logo.png" alt="Aetos" width="76">
</p>

# Aetos

Independent Windows compatibility layer build derived from [iceboerg00/larp-amd](https://github.com/iceboerg00/larp-amd) (`amd-4.6.1`), with frame-pacing and CPU overhead fixes ported from [larpcity/larp](https://github.com/larpcity/larp) and a redesigned D3D12 overlay.

This repository contains no game files, binaries, or assets. You must supply your own copy of the title. Not affiliated with or endorsed by the title's developer or publisher.

## Hardware Scope

Aetos is tuned and tested **only** on the following configuration:

- **CPU:** AMD Ryzen 7 5700X (8C/16T, Zen 3)
- **GPU:** AMD Radeon RX 6800 XT 16 GB (RDNA 2)
- **RAM:** 32 GB
- **OS:** Windows 11 (x64)

Other AMD, NVIDIA, or Intel configurations are untested. Defaults, release compiler flags (`target-cpu=znver3` on local builds, or generic x64 when built without `RUSTFLAGS`), and pipeline budgets reflect this hardware.

## Changes Over Upstream

- **Frame pacing & CPU submission overhead**
  - Replaced global `heapfeed` lock contention with 256 x 4 KiB stripe locks for direct mapped VRAM writes.
  - Replaced busy-spin GPU fence wait (`+0x4FB0AD0`) with a short spin followed by Win32 `WaitOnAddress` / `WakeByAddressAll` (opt-out: `LARP_OPT_FENCE_WAIT=0`).
  - Cached published `heap_buffers` spans, eliminated redundant slot rebuilds, and moved `WHOLE` dirty tracking per shadow copy.
  - Raised `descriptor/stage` and `ENDED_LOG` capacities to 262,144 entries to avoid full-scan fallback stalls during heavy streaming.
  - Added leaf x86-64 SSE2 fast path for small `safecopy` reads (`<= 1 KiB`) with VEH fault handling.
  - Separated foreground (4 dedicated workers) and background (1 worker) pipeline compilation threads; raised `DRAWN_CAP` to 12,000 (`LARP_DRAWN_CAP` override) and `DRAWN_AGE` to 20.
  - Sliced descriptor staging sweeps across frames, raised the resource reaper budget to 256 MiB, and removed per-draw COM/clone overhead in `draw.rs` and `host.rs`.
  - Merged 8-row macro-tile texture detile/tile fast path while preserving 3D thick mip chains.
- **D3D12 Glassmorphism overlays & launcher**
  - Hardware-accelerated monochrome frosted-glass backdrop blur behind the F9 telemetry HUD, F10 settings menu, and F12 screenshot toast (opt-out: `AETOS_OVERLAY_GLASS=0`).
  - Sidebar-tabbed F10 overlay with 2x supersampled ClearType typography, full mouse support (click tabs, toggles, dropdowns, and wheel scrolling), and a live read-only **Mods** tab.
  - Matching WPF Acrylic Glassmorphism launcher ([tools/launcher.ps1](tools/launcher.ps1)) with a **Mods** tab for priority ordering, enable/disable toggles, and conflict detection.
- **Mod support (`mods\` + `mods.ini`)**
  - Ported `larpcity/larp` native `.dll`/`.asi` loader improvements: `ViceHook.dll` `.asi` delegation, `LARP_HOST_NAME` main-module spoofing while loading mods, and delay-loaded `winmm.dll` proxy support.
  - Priority load ordering and per-mod enable/disable persisted in `mods.ini`, compatible with native DLL plugins such as [Meritline](https://github.com/iamdopamine/Meritline) (`Achievements.dll`).
  - Conflict checks across `<root>\mods`, `bin\mods`, and `%LOCALAPPDATA%\larp\mods` (duplicate filenames, same-stem collisions, 32-bit x86 binaries, host delegation warnings, and overlapping subfolder files).
- **Quality of life**
  - Discord Rich Presence over local IPC (`[discord]` in `settings.ini` and live F10 page), including live status (`Compiling shaders`, `Loading`, `In menus`, `Away`).
  - `F12` (or `View + Y` on controller) saves full-resolution PNG screenshots without overlays to `screenshots\`.
  - Full Xbox and PlayStation controller navigation in the `F10` settings menu.

## Setup & Usage

The binary keeps the `larp.exe` filename so it drops directly into an existing runtime directory without breaking `cache\`, `data\` saves, `options.ini`, or `settings.ini`.

1. Place the compiled `larp.exe` inside your existing runtime `bin\` folder (alongside `shader-replace\`, `fsr\`, `dlss\`, and `D3D12\`).
2. Keep your existing `options.ini`, `settings.ini`, `cache\`, and `data\` folders intact (existing shader and pipeline caches remain valid).
3. Launch as usual. Avoid external RAM-trimming utilities while running; aggressive working-set trimming causes severe hitching.

**Hotkeys:**

| Key / Pad | Action |
|---|---|
| `F9` | Toggle telemetry overlay |
| `F10` / `View + Menu` | Open settings menu |
| `F12` / `View + Y` | Save PNG screenshot (without overlays) |
| `F7` | Toggle first-person view |

## Building from Source

Requires Windows 10/11 x64, Rust (`stable`, MSVC toolchain), Visual Studio 2022 C++ Build Tools, and the Windows SDK (`dxc.exe`).

```powershell
# Portable x64 release build
cargo build --release -p larp

# Optional: native Zen 3 build (Ryzen 5000 series)
$env:RUSTFLAGS = "-C target-cpu=znver3"
cargo build --release -p larp
```

Output binary: `target\release\larp.exe`.

## Credits & License

- [iceboerg00/larp-amd](https://github.com/iceboerg00/larp-amd) — upstream AMD fork and base (`amd-4.6.1`)
- [larpcity/larp](https://github.com/larpcity/larp) — upstream reference for CPU/submission optimizations
- [Marvisak/VIctory](https://github.com/Marvisak/VIctory) — original compatibility layer

Licensed under **GPL-3.0-or-later**. See [LICENSE](LICENSE).
