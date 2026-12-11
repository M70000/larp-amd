//! Intel XeSS frame generation (`LARP_XESS_FG=<2..4>`, the multiplier: 2x to 4x, within what the card offers) from
//! Intel's `libxess_fg.dll` and `libxell.dll` in `LARP_XESS_PATH`. Unlike [`crate::dlssfg`], whose own pacer shows
//! the frames it generates, XeSS FG is a swap chain: Intel's proxy is made in place of ours ([`swap_chain`]) and
//! generates and paces the frames itself at each present. It needs Intel's latency library (XeLL) beside it, whose
//! markers carry each frame's present id.
//!
//! Each frame's inputs are the ones the upscaler's dispatch gives frame generation ([`crate::dlssfg::dispatched`]:
//! our copies of its depth and motion vectors, its jitter and motion-vector scale, the camera), tagged on the list
//! that copies the frame into the back buffer ([`tag`]), with the picture before the title's interface planes as the
//! HUD-less picture: the interface is kept out of the generated frames. Works with any upscaler of the layer's (FSR,
//! XeSS, DLSS), not with the title's own (no dispatch of ours gives the inputs).
//!
//! Ported from MrEikka/jaxe (GPL-3.0, as larp), `crates/jaxe-gpu/src/xefg.rs`. While its swap chain presents,
//! FSR/DLSS frame generation ([`crate::dlssfg`]) and AMD's swap chain ([`crate::fsrfg`]) stay off: one generator.

use std::ffi::{CStr, c_char, c_void};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::{Acquire, Relaxed, Release}};
use std::sync::{Mutex, OnceLock};

mod pacer;

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_STATES, ID3D12CommandQueue, ID3D12Device, ID3D12GraphicsCommandList, ID3D12Resource};
use windows::Win32::Graphics::Dxgi::{DXGI_SWAP_CHAIN_DESC1, IDXGIFactory2, IDXGISwapChain3, IDXGISwapChain4};
use windows::core::{GUID, Interface};

type Handle = *mut c_void;
type LogFn = unsafe extern "C" fn(*const c_char, u32, *mut c_void);

const SUCCESS: i32 = 0;
// xefg_swapchain.h, xefg_swapchain_d3d12.h, xell.h (XeSS SDK 3.0).
const INIT_INVERTED_DEPTH: u32 = 1 << 0;
const INIT_HIGH_RES_MV: u32 = 1 << 2;
const INIT_JITTERED_MV: u32 = 1 << 4;
const RES_HUDLESS_COLOR: u32 = 0;
const RES_DEPTH: u32 = 1;
const RES_MOTION_VECTOR: u32 = 2;
const RV_ONLY_NOW: u32 = 1;
const UI_MODE_BACKBUFFER_HUDLESS: u32 = 4;
const LOG_WARNING: u32 = 2;
const XELL_SIMULATION_START: u32 = 0;
const XELL_SIMULATION_END: u32 = 1;
const XELL_RENDERSUBMIT_START: u32 = 2;
const XELL_RENDERSUBMIT_END: u32 = 3;
const XELL_PRESENT_START: u32 = 4;
const XELL_PRESENT_END: u32 = 5;

#[repr(C)]
struct InitParams {
    application_swap_chain: *mut c_void,
    init_flags: u32,
    max_interpolated_frames: u32,
    creation_node_mask: u32,
    visible_node_mask: u32,
    temp_buffer_heap: *mut c_void,
    buffer_heap_offset: u64,
    temp_texture_heap: *mut c_void,
    texture_heap_offset: u64,
    pipeline_library: *mut c_void,
    ui_mode: u32,
}

#[repr(C)]
struct ResourceData {
    kind: u32,
    validity: u32,
    base: [u32; 2],
    size: [u32; 2],
    resource: *mut c_void,
    incoming_state: i32,
}

#[repr(C)]
struct FrameConstants {
    view: [f32; 16],
    projection: [f32; 16],
    jitter: [f32; 2],
    motion_scale: [f32; 2],
    reset_history: u32,
    frame_render_time: f32,
}

#[repr(C)]
#[derive(Default)]
struct PresentStatus {
    frames_presented: u32,
    frame_gen_result: i32,
    is_frame_gen_enabled: u32,
}

#[repr(C)]
#[derive(Default)]
struct Properties {
    required_descriptor_count: u32,
    temp_buffer_heap_size: u64,
    temp_texture_heap_size: u64,
    constant_buffer_size: u64,
    max_supported_interpolations: u32,
}

#[repr(C)]
#[derive(Default)]
struct Version {
    major: u16,
    minor: u16,
    patch: u16,
    reserved: u16,
}

#[repr(C)]
struct SleepParams {
    minimum_interval_us: u32,
    bits: u32,
}

const _: () = {
    assert!(size_of::<InitParams>() == 72);
    assert!(size_of::<ResourceData>() == 40);
    assert!(size_of::<FrameConstants>() == 152);
    assert!(size_of::<Properties>() == 40);
};

struct Api {
    create: unsafe extern "C" fn(*mut c_void, *mut Handle) -> i32,
    set_logging: unsafe extern "C" fn(Handle, u32, LogFn, *mut c_void) -> i32,
    set_latency: unsafe extern "C" fn(Handle, Handle) -> i32,
    init_from_desc: unsafe extern "C" fn(Handle, HWND, *const DXGI_SWAP_CHAIN_DESC1, *const c_void, *mut c_void, *mut c_void, *const InitParams) -> i32,
    swap_chain_ptr: unsafe extern "C" fn(Handle, *const GUID, *mut *mut c_void) -> i32,
    properties: unsafe extern "C" fn(Handle, *mut Properties) -> i32,
    set_interpolated: unsafe extern "C" fn(Handle, u32) -> i32,
    set_enabled: unsafe extern "C" fn(Handle, u32) -> i32,
    tag_resource: unsafe extern "C" fn(Handle, *mut c_void, u32, *const ResourceData) -> i32,
    tag_constants: unsafe extern "C" fn(Handle, u32, *const FrameConstants) -> i32,
    set_present_id: unsafe extern "C" fn(Handle, u32) -> i32,
    last_status: unsafe extern "C" fn(Handle, *mut PresentStatus) -> i32,
    xell_create: unsafe extern "C" fn(*mut c_void, *mut Handle) -> i32,
    xell_sleep_mode: unsafe extern "C" fn(Handle, *const SleepParams) -> i32,
    xell_sleep: unsafe extern "C" fn(Handle, u32) -> i32,
    xell_marker: unsafe extern "C" fn(Handle, u32, u32) -> i32,
}

static API: OnceLock<Result<Api, String>> = OnceLock::new();
static VERSION: OnceLock<String> = OnceLock::new();

/// Maximum generated frames supported by XeMFG (5 generated = 6x total output).
pub const MAX_GENERATED: u32 = 5;

/// `LARP_XESS_FG` environment multiplier (`2..=6`; `0` when unset/off).
pub fn env_asked() -> u32 {
    static ASKED: OnceLock<u32> = OnceLock::new();
    *ASKED.get_or_init(|| {
        std::env::var("LARP_XESS_FG")
            .ok()
            .and_then(|v| v.trim().trim_end_matches(['x', 'X']).parse().ok())
            .filter(|n| (2..=MAX_GENERATED + 1).contains(n))
            .unwrap_or(0)
    })
}

/// Whether `frame_generator = xess` was chosen via `settings.ini` or F10.
static SELECTED: AtomicBool = AtomicBool::new(false);
/// Requested generated frames (`0` = off, `1..=5` = 2x..6x; `u32::MAX` = not yet set by settings).
static ASKED_GENERATED: AtomicU32 = AtomicU32::new(u32::MAX);
/// Whether XeMFG runtime unlock succeeded on the loaded `libxess_fg.dll` + `libxell.dll`.
static UNLOCKED: AtomicBool = AtomicBool::new(false);
/// Highest total multiplier supported by the live swap chain (e.g. `6` when unlocked, `2` stock non-Intel).
static MAX_MULTIPLIER: AtomicU32 = AtomicU32::new(0);

/// Selects or deselects Intel XeSS as the active frame generator (`frame_generator = xess`).
/// Called from `settings::load()` before swap-chain creation and live from the F10 menu.
pub fn ask_selected(selected: bool) {
    SELECTED.store(selected, Release);
}

/// Returns whether Intel XeSS is currently selected as the frame generator.
pub fn selected() -> bool {
    SELECTED.load(Acquire) || env_asked() > 0
}

/// Sets the requested number of generated frames (`0` = off, `1..=5` = 2x..6x) live.
pub fn ask(generated: u32) {
    ASKED_GENERATED.store(generated.min(MAX_GENERATED), Release);
}

/// Current requested generated frames (`0` = off, `1..=5` = 2x..6x).
pub fn asked_generated() -> u32 {
    let live = ASKED_GENERATED.load(Acquire);
    if live != u32::MAX {
        live
    } else {
        env_asked().saturating_sub(1)
    }
}

/// XeSS frame generation is chosen for this run (swap chain is created through Intel's proxy).
pub(crate) fn on() -> bool {
    selected()
}

/// XeSS swap chain is live AND currently asked to generate frames (`2x..=6x`), so the upscaler
/// dispatch should copy depth and motion vectors for it.
pub(crate) fn wants_inputs() -> bool {
    presents() && asked_generated() > 0
}

/// Intel's swap chain presents in this run (made at the swap chain's creation). Read without [`RUNNING`]'s lock: the
/// presenting thread holds it through XeLL's wait ([`sleep`]), and other threads ask this each frame.
pub(crate) fn presents() -> bool {
    PRESENTS.load(Acquire)
}

static PRESENTS: AtomicBool = AtomicBool::new(false);

/// The frames shown to each of the title's while XeSS FG generates now (0: not generating).
static SHOWN_EACH: AtomicU32 = AtomicU32::new(0);
static GENERATED: AtomicU64 = AtomicU64::new(0);

/// For the overlay: XeSS FG's version and the multiplier while it generates.
pub(crate) fn status() -> Option<(String, u32)> {
    let each = SHOWN_EACH.load(Relaxed);
    (each > 1).then(|| (VERSION.get().cloned().unwrap_or_default(), each))
}

/// Human-readable status for the F10 menu.
pub fn status_line() -> String {
    let version = VERSION.get().map_or("?", String::as_str);
    if !presents() {
        if selected() {
            return "Intel XeSS selected — restart the game to activate the XeSS swap chain.".to_owned();
        }
        return String::new();
    }
    let generated = asked_generated();
    if generated == 0 {
        return format!("Intel XeSS {version} ready (off — pick 2x to 6x above to enable live).");
    }
    let most = MAX_MULTIPLIER.load(Relaxed);
    let unlocked = UNLOCKED.load(Relaxed);
    let mut line = match status() {
        Some((v, shown)) => {
            if unlocked && pacer::active() {
                format!("Intel XeSS {v} {shown}x active (XeMFG up to {most}x, flip-queue paced).")
            } else if unlocked {
                format!("Intel XeSS {v} {shown}x active (XeMFG unlocked up to {most}x).")
            } else {
                format!("Intel XeSS {v} {shown}x active.")
            }
        }
        None => {
            if !crate::dlss::on() {
                format!("Intel XeSS {version} waiting — enable FSR, DLSS, or XeSS upscaling.")
            } else {
                format!("Intel XeSS {version} ({}x asked) waiting for upscaler frames.", generated + 1)
            }
        }
    };
    if most > 0 && generated + 1 > most {
        line.push_str(&format!(" Capped at {most}x on this runtime."));
    }
    line
}

fn resolve_xess_dir() -> Result<PathBuf, String> {
    if let Ok(p) = std::env::var("LARP_XESS_PATH") {
        let trimmed = p.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        for candidate in [parent.join("xess"), parent.to_path_buf()] {
            if candidate.join("libxess_fg.dll").is_file() && candidate.join("libxell.dll").is_file() {
                return Ok(candidate);
            }
        }
    }
    Err("LARP_XESS_PATH unset (and libxess_fg.dll/libxell.dll not found in bin\\xess)".to_owned())
}

// Verified in-memory XeMFG unlocker for Intel XeSS SDK 3.0.2 (`libxess_fg.dll` 1.3.1.78 /
// `libxell.dll` 1.3.2.10), adapted from dashdogy/MFG-Unlocker (`host_unlock.cpp`, MIT):
//   - Unlocks 2x..6x on AMD/NVIDIA/Intel using Intel's built-in universal DX12 shader model
//     (`fg_keep_2x_model`, zero proprietary shader blobs).
//   - Disables 100-350 ms pipeline re-initialization when switching multipliers live in F10
//     (`fg_live_count_no_reinit`).
//   - Expands XeFG's internal generated-output ring from 1 to 2 entries so batch k+1 generates
//     while batch k presents (`fg_output_ring`).
//   - Bypasses XeFG's aggressive 45.6-deg camera-turn scene-cut heuristic that freezes/jumps on
//     fast mouse turns (`fg_scene_decision`; real game cuts still pass `reset_history = 1`).
// Every site is verified for module ownership, committed RX image protection, and exact original
// bytes before writing; any mismatch cleanly aborts and restores original bytes.
mod xemfg_unlock {
    use std::ffi::c_void;
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_IMAGE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
        VirtualProtect, VirtualQuery,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    #[derive(Clone, Copy)]
    pub(super) struct PatchSite {
        pub name: &'static str,
        pub is_fg: bool,
        pub rva: usize,
        pub verify: &'static [u8],
        pub patch_offset: usize,
        pub replacement: &'static [u8],
    }

    /// The 6 core XeMFG unlock sites for `libxess_fg.dll` 1.3.1.78 + `libxell.dll` 1.3.2.10
    /// (max 5 generated frames = 6x).
    pub(super) const CORE_SITES_FG78: &[PatchSite] = &[
        // mov dword ptr [rdi+16Ch], 1 -> 5
        PatchSite {
            name: "fg_override_clamp",
            is_fg: true,
            rva: 0x1A45C2,
            verify: &[0xC7, 0x87, 0x6C, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00],
            patch_offset: 6,
            replacement: &[0x05],
        },
        // mov ebx, 3 -> 5
        PatchSite {
            name: "fg_default_ceiling",
            is_fg: true,
            rva: 0x1A517D,
            verify: &[0xBB, 0x03, 0x00, 0x00, 0x00],
            patch_offset: 1,
            replacement: &[0x05],
        },
        // mov eax, 1 -> 5 (xefgSwapChainGetProperties max_supported_interpolations)
        PatchSite {
            name: "fg_reported_maximum",
            is_fg: true,
            rva: 0x20973B,
            verify: &[0xB8, 0x01, 0x00, 0x00, 0x00],
            patch_offset: 1,
            replacement: &[0x05],
        },
        // je +09 -> jmp +06 (keep built-in universal model for >1 generated frames)
        PatchSite {
            name: "fg_keep_2x_model",
            is_fg: true,
            rva: 0x1A5DE4,
            verify: &[0x74, 0x09, 0x80, 0x79, 0x64, 0x00, 0x74, 0x03, 0xB0, 0x01, 0xC3],
            patch_offset: 0,
            replacement: &[0xEB, 0x06],
        },
        // cmp eax, 1 / cmp edx, 1 -> 0 (avoid 100-350 ms pipeline re-init on live multiplier change)
        PatchSite {
            name: "fg_live_count_no_reinit",
            is_fg: true,
            rva: 0x21B86B,
            verify: &[0x83, 0xF8, 0x01, 0x74, 0x0F, 0x83, 0xFA, 0x01, 0x74, 0x0A],
            patch_offset: 0,
            replacement: &[0x83, 0xF8, 0x00, 0x74, 0x0F, 0x83, 0xFA, 0x00, 0x74, 0x0A],
        },
        // libxell.dll: xellSetGeneratedFramesCount cmp ebx, 3 -> 5
        PatchSite {
            name: "ll_generated_frames_gate",
            is_fg: false,
            rva: 0x00D1C9,
            verify: &[0x83, 0xFB, 0x03, 0x76, 0x07],
            patch_offset: 2,
            replacement: &[0x05],
        },
    ];

    /// Expands XeFG's generated-output ring from 1 to 2 entries so GPU generation overlaps present pacing.
    pub(super) const OUTPUT_RING_FG78: PatchSite = PatchSite {
        name: "fg_output_ring_2",
        is_fg: true,
        rva: 0x207928,
        verify: &[
            0x49, 0x8D, 0x9F, 0x08, 0x01, 0x00, 0x00,
            0x48, 0xC7, 0x43, 0x08, 0x01, 0x00, 0x00, 0x00,
            0x48, 0x8B, 0xCB, 0xE8,
        ],
        patch_offset: 11,
        replacement: &[0x02],
    };

    /// Disables XeFG's 45.6-deg camera-turn false scene-cut detector (`xor eax, eax; ret; nop`).
    pub(super) const SCENE_DECISION_FG78: PatchSite = PatchSite {
        name: "fg_scene_decision_off",
        is_fg: true,
        rva: 0x18A300,
        verify: &[0x48, 0x83, 0xEC, 0x48, 0xF3, 0x0F, 0x10, 0x6A, 0x08, 0x0F, 0x57, 0xC0],
        patch_offset: 0,
        replacement: &[0x31, 0xC0, 0xC3, 0x90],
    };

    struct VerifiedSite {
        site: PatchSite,
        patch_ptr: *mut u8,
        prior_protect: u32,
        original: Vec<u8>,
    }

    unsafe fn verify_site(fg: *mut c_void, xell: *mut c_void, site: PatchSite) -> Result<VerifiedSite, String> {
        let module = if site.is_fg { fg } else { xell };
        if module.is_null() {
            return Err(format!("{}: null module", site.name));
        }
        let base = module as usize;
        let addr = base.checked_add(site.rva).ok_or_else(|| format!("{}: rva overflow", site.name))?;
        let mut info = std::mem::MaybeUninit::<MEMORY_BASIC_INFORMATION>::zeroed();
        // SAFETY: `info` is valid writable memory of size `MEMORY_BASIC_INFORMATION`.
        let queried = unsafe {
            VirtualQuery(addr as *const c_void, info.as_mut_ptr(), size_of::<MEMORY_BASIC_INFORMATION>())
        };
        if queried != size_of::<MEMORY_BASIC_INFORMATION>() {
            return Err(format!("{}: VirtualQuery failed", site.name));
        }
        // SAFETY: `VirtualQuery` succeeded.
        let info = unsafe { info.assume_init() };
        let region_end = (info.BaseAddress as usize).saturating_add(info.RegionSize);
        if info.AllocationBase != module
            || info.State != MEM_COMMIT
            || info.Type != MEM_IMAGE
            || info.Protect != PAGE_EXECUTE_READ
            || addr.saturating_add(site.verify.len()) > region_end
        {
            return Err(format!("{}: ownership/protection mismatch", site.name));
        }
        // SAFETY: verified committed readable image memory within module bounds.
        let actual = unsafe { std::slice::from_raw_parts(addr as *const u8, site.verify.len()) };
        if actual != site.verify {
            return Err(format!("{}: unexpected bytes", site.name));
        }
        let patch_ptr = (addr + site.patch_offset) as *mut u8;
        let original = site.verify[site.patch_offset..site.patch_offset + site.replacement.len()].to_vec();
        Ok(VerifiedSite { site, patch_ptr, prior_protect: info.Protect, original })
    }

    unsafe fn write_bytes(ptr: *mut u8, expected: &[u8], replacement: &[u8], prior: u32, name: &str) -> Result<(), String> {
        // SAFETY: caller verified committed image memory.
        let cur = unsafe { std::slice::from_raw_parts(ptr, expected.len()) };
        if cur != expected {
            return Err(format!("{name}: pre-write byte mismatch"));
        }
        let mut old_prot = 0u32;
        // SAFETY: modifying protection on a verified image page.
        if unsafe { VirtualProtect(ptr.cast(), replacement.len(), PAGE_EXECUTE_READWRITE, &mut old_prot) } == 0 {
            return Err(format!("{name}: VirtualProtect RWX failed"));
        }
        // SAFETY: page is RWX and bounds were verified.
        unsafe { std::ptr::copy_nonoverlapping(replacement.as_ptr(), ptr, replacement.len()) };
        // SAFETY: flush icache for modified instruction bytes.
        let flushed = unsafe { FlushInstructionCache(GetCurrentProcess(), ptr.cast(), replacement.len()) } != 0;
        let mut tmp = 0u32;
        // SAFETY: restore original page protection.
        let restored = unsafe { VirtualProtect(ptr.cast(), replacement.len(), old_prot, &mut tmp) } != 0;
        let mut now = std::mem::MaybeUninit::<MEMORY_BASIC_INFORMATION>::zeroed();
        let queried = unsafe {
            VirtualQuery(ptr.cast(), now.as_mut_ptr(), size_of::<MEMORY_BASIC_INFORMATION>())
        } == size_of::<MEMORY_BASIC_INFORMATION>();
        let prot_ok = queried && unsafe { now.assume_init().Protect } == prior;
        let readback = unsafe { std::slice::from_raw_parts(ptr, replacement.len()) };
        if !flushed || !restored || !prot_ok || readback != replacement {
            return Err(format!("{name}: post-write verification failed"));
        }
        Ok(())
    }

    pub(super) fn apply(fg: *mut c_void, xell: *mut c_void, version: &super::Version) -> bool {
        if std::env::var("AETOS_XEFG_UNLOCK").is_ok_and(|v| matches!(v.trim(), "0" | "off" | "false")) {
            tracing::info!("XeMFG unlock disabled via AETOS_XEFG_UNLOCK=0");
            return false;
        }
        if (version.major, version.minor, version.patch) != (1, 3, 1) {
            tracing::info!(
                version = format_args!("{}.{}.{}", version.major, version.minor, version.patch),
                "XeMFG unlock: skipping unrecognized libxess_fg version (expected 1.3.1 / SDK 3.0.2)"
            );
            return false;
        }
        let mut verified = Vec::with_capacity(CORE_SITES_FG78.len());
        for &site in CORE_SITES_FG78 {
            // SAFETY: live HMODULE handles returned by LoadLibraryExW.
            match unsafe { verify_site(fg, xell, site) } {
                Ok(v) => verified.push(v),
                Err(why) => {
                    tracing::warn!(why, "XeMFG unlock: verification failed; keeping stock Intel limits");
                    return false;
                }
            }
        }
        let mut applied_count = 0usize;
        for target in &verified {
            // SAFETY: all sites verified above.
            if let Err(why) = unsafe {
                write_bytes(
                    target.patch_ptr,
                    &target.original,
                    target.site.replacement,
                    target.prior_protect,
                    target.site.name,
                )
            } {
                tracing::warn!(why, "XeMFG unlock: write failed, rolling back");
                for prev in verified[..applied_count].iter().rev() {
                    let _ = unsafe {
                        write_bytes(
                            prev.patch_ptr,
                            prev.site.replacement,
                            &prev.original,
                            prev.prior_protect,
                            prev.site.name,
                        )
                    };
                }
                return false;
            }
            applied_count += 1;
        }

        // Optional pacing polish: 2-entry output ring (unless AETOS_XEFG_RING_DEPTH=1).
        let ring_ok = if !std::env::var("AETOS_XEFG_RING_DEPTH").is_ok_and(|v| v.trim() == "1") {
            unsafe { verify_site(fg, xell, OUTPUT_RING_FG78) }
                .and_then(|t| unsafe {
                    write_bytes(t.patch_ptr, &t.original, t.site.replacement, t.prior_protect, t.site.name)
                })
                .is_ok()
        } else {
            false
        };

        // Optional fast-turn fix: bypass 45.6-deg scene-cut detector (unless AETOS_XEFG_SCENE_CUT=1).
        let scene_ok = if !std::env::var("AETOS_XEFG_SCENE_CUT").is_ok_and(|v| matches!(v.trim(), "1" | "on" | "true")) {
            unsafe { verify_site(fg, xell, SCENE_DECISION_FG78) }
                .and_then(|t| unsafe {
                    write_bytes(t.patch_ptr, &t.original, t.site.replacement, t.prior_protect, t.site.name)
                })
                .is_ok()
        } else {
            false
        };

        tracing::info!(
            max_multiplier = 6,
            output_ring_2 = ring_ok,
            scene_cut_bypass = scene_ok,
            "XeMFG unlock applied to XeSS SDK 3.0.2 (2x-6x live switching enabled)"
        );
        true
    }
}

fn load() -> Result<Api, String> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_WITH_ALTERED_SEARCH_PATH, LoadLibraryExW};
    let dir = resolve_xess_dir()?;
    let dir = dir.to_string_lossy();
    let open = |name: &str| -> Result<_, String> {
        let path = format!(r"{}\{name}", dir.trim_end_matches(['\\', '/']));
        let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
        // SAFETY: a terminated path.
        let module = unsafe { LoadLibraryExW(wide.as_ptr(), null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
        if module.is_null() { Err(format!("no {path}")) } else { Ok(module) }
    };
    let xell = open("libxell.dll")?;
    let fg = open("libxess_fg.dll")?;
    let find = |m, name: &CStr| -> Result<usize, String> {
        // SAFETY: a loaded module and a terminated name.
        unsafe { GetProcAddress(m, name.as_ptr().cast()) }.map(|f| f as usize).ok_or_else(|| format!("no {}", name.to_string_lossy()))
    };
    macro_rules! f {
        ($m:expr, $n:literal) => {
            // SAFETY: the SDK's export of the field's signature.
            unsafe { std::mem::transmute::<usize, _>(find($m, $n)?) }
        };
    }
    let mut v = Version::default();
    let get_version: unsafe extern "C" fn(*mut Version) -> i32 = f!(fg, c"xefgSwapChainGetVersion");
    // SAFETY: room for the answer.
    if unsafe { get_version(&mut v) } == SUCCESS {
        let _ = VERSION.set(format!("{}.{}.{}", v.major, v.minor, v.patch));
        if xemfg_unlock::apply(fg, xell, &v) {
            UNLOCKED.store(true, Release);
            let _ = pacer::install(fg, &v);
        }
    }
    Ok(Api {
        create: f!(fg, c"xefgSwapChainD3D12CreateContext"),
        set_logging: f!(fg, c"xefgSwapChainSetLoggingCallback"),
        set_latency: f!(fg, c"xefgSwapChainSetLatencyReduction"),
        init_from_desc: f!(fg, c"xefgSwapChainD3D12InitFromSwapChainDesc"),
        swap_chain_ptr: f!(fg, c"xefgSwapChainD3D12GetSwapChainPtr"),
        properties: f!(fg, c"xefgSwapChainGetProperties"),
        set_interpolated: f!(fg, c"xefgSwapChainSetNumInterpolatedFrames"),
        set_enabled: f!(fg, c"xefgSwapChainSetEnabled"),
        tag_resource: f!(fg, c"xefgSwapChainD3D12TagFrameResource"),
        tag_constants: f!(fg, c"xefgSwapChainTagFrameConstants"),
        set_present_id: f!(fg, c"xefgSwapChainSetPresentId"),
        last_status: f!(fg, c"xefgSwapChainGetLastPresentStatus"),
        xell_create: f!(xell, c"xellD3D12CreateContext"),
        xell_sleep_mode: f!(xell, c"xellSetSleepMode"),
        xell_sleep: f!(xell, c"xellSleep"),
        xell_marker: f!(xell, c"xellAddMarkerData"),
    })
}

fn api() -> Option<&'static Api> {
    match API.get_or_init(load) {
        Ok(api) => Some(api),
        Err(why) => {
            static SAID: AtomicBool = AtomicBool::new(false);
            if !SAID.swap(true, Relaxed) {
                tracing::warn!(why, "XeSS frame generation: not loaded; frames are presented as they are");
            }
            None
        }
    }
}

unsafe extern "C" fn log(message: *const c_char, level: u32, _: *mut c_void) {
    if message.is_null() {
        return;
    }
    // SAFETY: the SDK passes a terminated message for the call.
    let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
    if level >= 3 {
        tracing::warn!(%text, "XeSS frame generation");
    } else {
        tracing::info!(%text, "XeSS frame generation");
    }
}

/// The running context: XeSS FG's and XeLL's, the present id both carry, the flags it was made with.
struct Running {
    fg: Handle,
    xell: Handle,
    id: u32,
    flags: u32,
    enabled: bool,
    tagged: bool,
    /// Current interpolated frames configured on `fg` (`1..=max_interpolated`).
    interpolated: u32,
    /// Maximum interpolated frames reported by `xefgSwapChainGetProperties` (`1..=5`).
    max_interpolated: u32,
    /// The frame id last given to `xellSleep`.
    slept: Option<u32>,
    meter: Meter,
}

/// What a log line every 5 s says of the presents through Intel's swap chain: the times between them, the pictures
/// shown, XeLL's waits, and the frames generation paused for (no inputs, or switched off and on again).
struct Meter {
    start: std::time::Instant,
    last: Option<std::time::Instant>,
    presents: u32,
    shown: u64,
    longest_ms: f32,
    over_50: u32,
    over_100: u32,
    untagged: u32,
    pauses: u32,
    sleep_ms: f64,
    sleep_longest_ms: f32,
}

impl Meter {
    fn new() -> Meter {
        Meter {
            start: std::time::Instant::now(),
            last: None,
            presents: 0,
            shown: 0,
            longest_ms: 0.0,
            over_50: 0,
            over_100: 0,
            untagged: 0,
            pauses: 0,
            sleep_ms: 0.0,
            sleep_longest_ms: 0.0,
        }
    }

    fn presented(&mut self, shown: u32) {
        let now = std::time::Instant::now();
        if let Some(last) = self.last {
            let ms = now.duration_since(last).as_secs_f32() * 1000.0;
            self.longest_ms = self.longest_ms.max(ms);
            self.over_50 += u32::from(ms > 50.0);
            self.over_100 += u32::from(ms > 100.0);
        }
        self.last = Some(now);
        self.presents += 1;
        self.shown += u64::from(shown.max(1));
        let secs = now.duration_since(self.start).as_secs_f64();
        if secs >= 5.0 {
            tracing::info!(
                "XeSS frame generation: {:.1} presents a second, {:.1} pictures shown; between presents longest {:.1} ms, {} over 50 ms, {} over 100 ms; {} without inputs, {} paused; XeLL waited {:.1} ms a present, longest {:.1}",
                f64::from(self.presents) / secs,
                self.shown as f64 / secs,
                self.longest_ms,
                self.over_50,
                self.over_100,
                self.untagged,
                self.pauses,
                self.sleep_ms / f64::from(self.presents.max(1)),
                self.sleep_longest_ms,
            );
            let last = self.last;
            *self = Meter::new();
            self.last = last;
        }
    }
}

// SAFETY: used under the presenter's lock, one thread at a time.
unsafe impl Send for Running {}

static RUNNING: Mutex<Option<Running>> = Mutex::new(None);

fn held() -> std::sync::MutexGuard<'static, Option<Running>> {
    RUNNING.lock().unwrap_or_else(|e| e.into_inner())
}

/// Intel's proxy swap chain for `hwnd` in place of a plain one, when XeSS FG is asked for; `None` (asked for or
/// not) leaves the plain one to the caller. Depth inverted, motion vectors at render size without jitter: the
/// title's (1.0.2.1); a frame of another kind is presented without generation.
pub(crate) fn swap_chain(
    factory: &IDXGIFactory2,
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    hwnd: HWND,
    desc: &DXGI_SWAP_CHAIN_DESC1,
) -> Option<IDXGISwapChain3> {
    if !on() {
        return None;
    }
    let api = api()?;
    let mut xell = null_mut();
    // SAFETY: the host device and room for the handle.
    if unsafe { (api.xell_create)(device.as_raw(), &mut xell) } != SUCCESS || xell.is_null() {
        tracing::warn!("XeSS frame generation: XeLL could not be made; presenting without it");
        return None;
    }
    // SAFETY: a made XeLL context. Latency reduction on (`bLowLatencyMode`, bit 0): Intel's swap chain generates
    // nothing while it is off ("Frame generation will be disabled if XeLL is not initialized and enabled",
    // xess_fg_developer_guide); each frame id is first given to `xellSleep` ([`sleep`]).
    unsafe { (api.xell_sleep_mode)(xell, &SleepParams { minimum_interval_us: 0, bits: 1 }) };
    let mut fg = null_mut();
    // SAFETY: as above.
    if unsafe { (api.create)(device.as_raw(), &mut fg) } != SUCCESS || fg.is_null() {
        tracing::warn!("XeSS frame generation: not supported on this device; presenting without it");
        return None;
    }
    let flags = INIT_INVERTED_DEPTH;
    let params = InitParams {
        application_swap_chain: null_mut(),
        init_flags: flags,
        // The most the card offers (a fixed number past it is refused: "invalid argument" off Intel cards, which
        // offer one); the multiplier asked is set below within it.
        max_interpolated_frames: u32::MAX,
        creation_node_mask: 0,
        visible_node_mask: 0,
        temp_buffer_heap: null_mut(),
        buffer_heap_offset: 0,
        temp_texture_heap: null_mut(),
        texture_heap_offset: 0,
        pipeline_library: null_mut(),
        ui_mode: UI_MODE_BACKBUFFER_HUDLESS,
    };
    let mut chain = null_mut();
    // SAFETY: live handles; the description, factory and queue outlive the call.
    // Temporarily raise IDXGIFactory2::CreateSwapChainForHwnd BufferCount to 8 (XeFG ignores
    // desc.BufferCount and hardcodes 3) so 2x-6x flip-queue batches never stall DXGI Present.
    let code = {
        let _buffers_scope = pacer::NativeBuffersScope::enter(factory, desc.BufferCount.max(8));
        unsafe {
            (api.set_logging)(fg, LOG_WARNING, log, null_mut());
            (api.set_latency)(fg, xell);
            let code = (api.init_from_desc)(fg, hwnd, desc, null(), queue.as_raw(), factory.as_raw(), &params);
            if code == SUCCESS { (api.swap_chain_ptr)(fg, &IDXGISwapChain4::IID, &mut chain) } else { code }
        }
    };
    if code != SUCCESS || chain.is_null() {
        tracing::warn!(code, "XeSS frame generation: its swap chain could not be made; presenting without it");
        return None;
    }
    let mut props = Properties::default();
    // SAFETY: a made context and room for the answer.
    unsafe { (api.properties)(fg, &mut props) };
    let max_interpolated = props.max_supported_interpolations.clamp(1, MAX_GENERATED);
    let initial_gen = asked_generated();
    let interpolated = initial_gen.clamp(1, max_interpolated);
    // SAFETY: as above.
    unsafe { (api.set_interpolated)(fg, interpolated) };
    let flip_paced = pacer::register(fg, device, interpolated + 1);
    let swap_chain: IDXGISwapChain3 = match unsafe { IDXGISwapChain4::from_raw(chain) }.cast() {
        Ok(sc) => sc,
        Err(e) => {
            tracing::warn!(error = %e, "XeSS frame generation: swap chain did not cast to IDXGISwapChain3; presenting without it");
            return None;
        }
    };
    MAX_MULTIPLIER.store(max_interpolated.saturating_add(1), Release);
    tracing::info!(
        version = VERSION.get().map_or("?", String::as_str),
        asked = if initial_gen == 0 { 0 } else { initial_gen + 1 },
        most = max_interpolated + 1,
        multiplier = if initial_gen == 0 { 0 } else { interpolated + 1 },
        unlocked = UNLOCKED.load(Relaxed),
        flip_queue_pacer = flip_paced,
        "XeSS frame generation: its swap chain presents"
    );
    *held() = Some(Running {
        fg,
        xell,
        id: 0,
        flags,
        enabled: false,
        tagged: false,
        interpolated,
        max_interpolated,
        slept: None,
        meter: Meter::new(),
    });
    SHOWN_EACH.store(0, Relaxed);
    PRESENTS.store(true, Release);
    Some(swap_chain)
}

fn flat(m: [[f32; 4]; 4]) -> [f32; 16] {
    let mut out = [0.0; 16];
    for (i, row) in m.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(row);
    }
    out
}

const IDENTITY: [f32; 16] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

/// Tags the frame about to be presented, on `list` (the one that copies it into the back buffer): its depth and
/// motion vectors, `hudless` (the picture before the interface planes, in `hudless_state`, `size`) and constants.
/// Without inputs (no dispatch of the layer's upscaler this frame) generation pauses.
///
/// Returns the depth and motion vector copies tagged: the caller holds them on the list until it has run. Intel's
/// swap chain records its reads of them into `list` (valid only now), and the copies' other holders (the layer's
/// slot, the title's list that wrote them) may let go of them before this list runs: a new pair is made when the
/// title's textures change size, and the title's list is reset once it has landed, while this one may still wait
/// on the card. Without this hold the card could read freed memory.
#[must_use]
pub(crate) fn tag(
    list: &ID3D12GraphicsCommandList,
    hudless: &ID3D12Resource,
    hudless_state: D3D12_RESOURCE_STATES,
    size: [u32; 2],
) -> Option<[ID3D12Resource; 2]> {
    let mut running = held();
    let r = running.as_mut()?;
    let api = api()?;
    let id = r.id;
    sleep(api, r);
    // SAFETY: a live XeLL context; SIMULATION_START was emitted when `sleep` began this frame.
    unsafe {
        for marker in [XELL_SIMULATION_END, XELL_RENDERSUBMIT_START] {
            (api.xell_marker)(r.xell, id, marker);
        }
    }
    r.tagged = false;
    let wanted_gen = asked_generated();
    if wanted_gen == 0 {
        // User turned Frame generation off live in F10: drop any queued input and pause cleanly.
        let _ = crate::dlssfg::take_for_xefg();
        set_enabled(api, r, false);
        return None;
    }
    let target_interp = wanted_gen.clamp(1, r.max_interpolated);
    if target_interp != r.interpolated {
        // SAFETY: live XeFG context; with `fg_live_count_no_reinit` this switches instantaneously.
        let rc = unsafe { (api.set_interpolated)(r.fg, target_interp) };
        if rc == SUCCESS {
            tracing::info!(
                from = r.interpolated + 1,
                to = target_interp + 1,
                "XeSS frame generation: multiplier updated live"
            );
            r.interpolated = target_interp;
            pacer::notify_outputs(target_interp + 1);
        } else {
            tracing::warn!(
                code = rc,
                wanted = target_interp + 1,
                "XeSS frame generation: live multiplier change refused"
            );
        }
    }
    let Some(input) = crate::dlssfg::take_for_xefg() else {
        r.meter.untagged += 1;
        set_enabled(api, r, false);
        return None;
    };
    let want = (if input.depth_inverted { INIT_INVERTED_DEPTH } else { 0 })
        | (if input.vectors_jittered { INIT_JITTERED_MV } else { 0 })
        | (if input.vectors_at_output { INIT_HIGH_RES_MV } else { 0 });
    if want != r.flags {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(made = r.flags, frame = want, "XeSS frame generation: the frame's motion vectors or depth are of another kind; presented as they are (said once)");
        }
        set_enabled(api, r, false);
        return None;
    }
    let tag = |kind: u32, res: &ID3D12Resource, size: [u32; 2], state: D3D12_RESOURCE_STATES| ResourceData {
        kind,
        validity: RV_ONLY_NOW,
        base: [0, 0],
        size,
        resource: res.as_raw(),
        incoming_state: state.0,
    };
    let rest = crate::dlssfg::XEFG_INPUT_STATE;
    let (view, projection) = input.camera.map_or((IDENTITY, IDENTITY), |(v, p)| (flat(v), flat(p)));
    let constants = FrameConstants {
        view,
        projection,
        jitter: input.jitter,
        motion_scale: input.vectors_scale,
        reset_history: u32::from(input.reset || !r.enabled),
        frame_render_time: 0.0,
    };
    let raw = list.as_raw();
    // SAFETY: a live context and an open list; the resources live until the list has run (the frame's copies are
    // kept by the next frame's dispatch only after this present).
    let code = unsafe {
        let mut code = (api.tag_resource)(r.fg, raw, id, &tag(RES_DEPTH, &input.depth, input.vectors_size, rest));
        if code == SUCCESS {
            code = (api.tag_resource)(r.fg, raw, id, &tag(RES_MOTION_VECTOR, &input.vectors, input.vectors_size, rest));
        }
        if code == SUCCESS {
            code = (api.tag_resource)(r.fg, raw, id, &tag(RES_HUDLESS_COLOR, hudless, size, hudless_state));
        }
        if code == SUCCESS {
            code = (api.tag_constants)(r.fg, id, &constants);
        }
        code
    };
    if code != SUCCESS {
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::warn!(code, "XeSS frame generation: a frame could not be tagged; presented as it is (said once)");
        }
        set_enabled(api, r, false);
        // Some may have been tagged (recorded into the list) before the failure.
        return Some([input.depth, input.vectors]);
    }
    r.tagged = true;
    set_enabled(api, r, true);
    Some([input.depth, input.vectors])
}

/// XeLL's wait before the frame of `r.id`, once per id: the first XeLL call with a new id while latency reduction is on.
fn sleep(api: &Api, r: &mut Running) {
    if r.slept != Some(r.id) {
        let started = std::time::Instant::now();
        // SAFETY: a live XeLL context.
        unsafe {
            (api.xell_sleep)(r.xell, r.id);
            (api.xell_marker)(r.xell, r.id, XELL_SIMULATION_START);
        };
        let ms = started.elapsed().as_secs_f32() * 1000.0;
        r.meter.sleep_ms += f64::from(ms);
        r.meter.sleep_longest_ms = r.meter.sleep_longest_ms.max(ms);
        r.slept = Some(r.id);
    }
}

fn set_enabled(api: &Api, r: &mut Running, on: bool) {
    if r.enabled != on {
        // SAFETY: a live context.
        unsafe { (api.set_enabled)(r.fg, u32::from(on)) };
        r.enabled = on;
        if !on {
            r.meter.pauses += 1;
            SHOWN_EACH.store(0, Relaxed);
            pacer::notify_paused();
        } else {
            pacer::notify_outputs(r.interpolated + 1);
        }
    }
}

/// Right before the present call: the frame's id handed to the swap chain.
pub(crate) fn before_present() {
    let running = held();
    // Not running: nothing to load (the loader's "not loaded" line is for a run that asked).
    let Some(r) = running.as_ref() else { return };
    let Some(api) = api() else { return };
    // SAFETY: live contexts.
    unsafe {
        (api.xell_marker)(r.xell, r.id, XELL_RENDERSUBMIT_END);
        (api.set_present_id)(r.fg, r.id);
        (api.xell_marker)(r.xell, r.id, XELL_PRESENT_START);
    }
}

/// Right after the present call: what the present showed.
pub(crate) fn after_present() {
    let mut running = held();
    let Some(r) = running.as_mut() else { return };
    let Some(api) = api() else { return };
    let mut status = PresentStatus::default();
    // SAFETY: live contexts and room for the answer.
    unsafe {
        (api.xell_marker)(r.xell, r.id, XELL_PRESENT_END);
        (api.last_status)(r.fg, &mut status);
    }
    r.id = r.id.wrapping_add(1);
    r.meter.presented(status.frames_presented);
    // The next frame starts here on the presenting thread: XeLL's wait for it.
    sleep(api, r);
    if r.enabled && status.frame_gen_result < 0 {
        // Said for the first few: generation is enabled again at the next tagged frame, so a lasting failure would
        // otherwise say it every other frame.
        static SAID: AtomicU32 = AtomicU32::new(0);
        if SAID.fetch_add(1, Relaxed) < 20 {
            tracing::warn!(result = status.frame_gen_result, "XeSS frame generation: generating failed; paused for this frame");
        }
        set_enabled(api, r, false);
        return;
    }
    if status.frames_presented > 1 {
        if GENERATED.fetch_add(u64::from(status.frames_presented - 1), Relaxed) == 0 {
            tracing::info!(shown = status.frames_presented, "XeSS frame generation: generating");
        }
        SHOWN_EACH.store(status.frames_presented, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xemfg_patch_sites_have_consistent_bounds() {
        for site in xemfg_unlock::CORE_SITES_FG78
            .iter()
            .chain([&xemfg_unlock::OUTPUT_RING_FG78, &xemfg_unlock::SCENE_DECISION_FG78])
        {
            assert!(
                site.patch_offset + site.replacement.len() <= site.verify.len(),
                "site {} patch exceeds verified bytes",
                site.name
            );
            let orig = &site.verify[site.patch_offset..site.patch_offset + site.replacement.len()];
            assert_ne!(orig, site.replacement, "site {} replacement is a no-op", site.name);
        }
        assert_eq!(xemfg_unlock::CORE_SITES_FG78.len(), 6);
    }

    #[test]
    fn live_asked_generated_clamps_to_max() {
        ask(0);
        assert_eq!(asked_generated(), 0);
        ask(3);
        assert_eq!(asked_generated(), 3);
        ask(99);
        assert_eq!(asked_generated(), MAX_GENERATED);
        ask(0);
    }
}
