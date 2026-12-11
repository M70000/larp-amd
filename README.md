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
- **Fast texture streaming & mip responsiveness**
  - DirectStorage 4-class priority scheduling (`Low / Normal / High / Realtime`, weights `1000 / 100 / 10 / 1`, port of `larpcity #4014`) with a 64 MiB default staging floor on 24+ GiB RAM systems (`LARP_DSTORAGE_STAGING_MB` override) and `THREAD_PRIORITY_BELOW_NORMAL` workers (`LARP_DSTORAGE_PRIORITY` override) so streaming never steals CPU time from title threads.
  - Auto-detects USB storage (`IOCTL_STORAGE_QUERY_PROPERTY`) and applies a priority-aware concurrent read limiter (`2` reads on USB BOT without UASP/NCQ, `4` on USB UASP, uncapped on internal NVMe/SATA; `LARP_DSTORAGE_FILE_READS` override) so urgent `Realtime`/`High` reads never pile up behind 12 FIFO USB seeks (~10x lower p95 latency on USB enclosures).
  - Pre-creates streamed mip host textures ahead of `Host::mips_send` on a dedicated `larp-mips-textures` thread (`EARLY_MOST = 512`, `64 MiB` cap, port of `larpcity #3092`), gates `mips::submission()` once per frame (`larpcity #3035`), and replaces `Host::mips_send`'s `O(N)` scan and per-op barriers with `O(1)` `FastMap` + wave-batched `ResourceBarrier` (`larpcity #4404`).
  - Lowered `kept_limit()`'s tight 128-512 MiB ceiling threshold from 14 GiB to 11 GiB so Windows 11 DXGI budget dips on 16 GB GPUs (~13.2-15.5 GiB) no longer wipe the kept-mip cache mid-drive.
- **Audio crackling fixes (GIMZZY / vodka suite)**
  - `x86_64` MXCSR `FTZ+DAZ` denormal flushing on title and audio worker threads (`LARP_DENORMALS=keep` opt-out) to eliminate subnormal stalls in the mixer, DSP reverb, and XMA/Opus decoders.
  - 2 partitioned XMA decoder workers elevated to `THREAD_PRIORITY_TIME_CRITICAL` + MMCSS `"Pro Audio"` (`LARP_AUDIO_PRIORITY=0` opt-out).
  - 60 ms XMA decoded-ahead lead buffer (`LARP_AUDIO_BUFFER_MS`), pooled voice buffers (zero allocator jitter on the mixer thread), non-blocking `try_lock` refill on `advance_read`, and 50 ms dry-hold (`LARP_XMA_HOLD_MS`) while preserving `VXO2` overlap carry.
- **Intel XeSS Multi-Frame Generation (XeMFG 2x-6x on AMD/NVIDIA/Intel)**
  - Verified in-memory XeMFG unlock for Intel XeSS SDK 3.0.2 (`libxess_fg.dll` 1.3.1.78 / `libxell.dll` 1.3.2.10, adapted from [dashdogy/MFG-Unlocker](https://github.com/dashdogy/MFG-Unlocker), MIT): unlocks 2x-6x on AMD/NVIDIA/Intel using Intel's built-in universal DX12 shader model (`AETOS_XEFG_UNLOCK=0` opt-out), disables 100-350 ms pipeline re-init on live multiplier switches, expands the generated output ring to 2 slots, and bypasses the 45.6-deg camera-turn false scene-cut detector (`AETOS_XEFG_SCENE_CUT=1` opt-out).
  - **GPU-gated Flip-Queue Pacer (`AETOS_XEFG_FLIP_QUEUE=0` opt-out):** raises XeFG's swap chain to 8 backbuffers with dynamic `SetMaximumFrameLatency`, skips Intel's single-frame CPU `Pace()`, and paces every output (`Gen 0..k` + `Real`) on XeFG's D3D12 presentation queue via a `THREAD_PRIORITY_TIME_CRITICAL` `JitterBufferClock` meter thread (`first_at_readiness`) for even 3x-6x cadence without burst judder, plus accurate XeLL simulation markers.
  - Full F10 menu and launcher integration: `Frame generator = xess` and live `off / 2x / 3x / 4x / 5x / 6x` multiplier switching synced across `settings.ini`, F10, and the F9 HUD.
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

Aetos keeps the `larp.exe` filename and is packaged as a **drop-in update** over an existing `larp-amd` runtime folder (third-party vendor SDK DLLs like `D3D12Core.dll`, `SDL3.dll`, `fsr\*.dll`, and `xess\*.dll` are not redistributed inside Aetos releases).

**First-time setup:**

1. Download a base `larp-amd` release archive (for `series-x.cmd`, `bin\launch.ps1`, `bin\D3D12\`, `bin\SDL3.dll`, `bin\fsr\`, `bin\xess\`, and `bin\shader-replace\`) and extract it to a folder of your choice.
2. Download the latest `Aetos-*-win64.zip` from [GitHub Releases](https://github.com/M70000/larp-amd/releases) and extract it over that folder (replacing `bin\larp.exe`, `bin\launcher.ps1`, and `launcher.cmd`).
3. Run `launcher.cmd`, select your game folder (`game_scarlett_master.exe`), adjust settings/mods, and click **Start game**.

**Updating an existing installation:**

1. Extract `Aetos-*-win64.zip` over your runtime folder (or replace `bin\larp.exe` directly).
2. Keep your existing `options.ini`, `settings.ini`, `mods.ini`, `cache\`, and `data\` folders intact (existing shader and pipeline caches remain valid).
3. Avoid external RAM-trimming utilities while running; aggressive working-set trimming causes severe hitching.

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
- [larpcity/larp](https://github.com/larpcity/larp) — upstream reference for CPU/submission optimizations and mod loader
- [skuza-oss/vodka](https://github.com/skuza-oss/vodka) & GIMZZY (`GimzzyLarpSrcV3.0.0`, GPL-3.0-or-later) — audio crackling fix suite
- [dashdogy/MFG-Unlocker](https://github.com/dashdogy/MFG-Unlocker) (MIT) — verified XeSS 3.0.2 host-unlock architecture for XeMFG
- [Marvisak/VIctory](https://github.com/Marvisak/VIctory) — original compatibility layer

Licensed under **GPL-3.0-or-later**. See [LICENSE](LICENSE).
