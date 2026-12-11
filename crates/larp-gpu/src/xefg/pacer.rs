//! GPU-gated Flip-Queue Pacer for Intel XeSS Multi-Frame Generation (XeMFG 2x–6x).
//!
//! Why: Intel's `libxess_fg.dll` (1.3.1.78 / SDK 3.0.2) only invokes its internal CPU `Pace()`
//! once per batch (before the real frame at `0x220411`) on non-Intel GPUs. At 3x–6x, all extra
//! generated frames (`0x2202E8`) are submitted back-to-back in a zero-delay burst, causing severe
//! frame-pacing judder even when the FPS counter reads 120–180 FPS.
//!
//! Adapted from `dashdogy/MFG-Unlocker` (`sdk_pacing.cpp` / `sdk_pacing_meter.h`, MIT):
//! - Hooks the 3 verified `NativePresent` call sites (`0x220DAD` First, `0x2202E8` Extra,
//!   `0x220462` Real) and the `Pace` thunk (`0x003100 -> 0x21EE30`) via a near-allocated RX stub
//!   page without mutating any function prologue.
//! - Skips Intel's blocking CPU `Pace()` and instead gates every output (`Gen 0..k`, `Real`) on
//!   XeFG's own D3D12 presentation queue using `ID3D12CommandQueue::Signal(ready, seq)` +
//!   `ID3D12CommandQueue::Wait(gate, seq)`.
//! - A `THREAD_PRIORITY_TIME_CRITICAL` meter thread (`aetos-xefg-pacer`) using a high-resolution
//!   waitable timer + 350 us spin finish releases each output at an even cadence computed by a
//!   `JitterBufferClock` (`first_at_readiness = true` for minimal input latency).
//! - Dynamically raises the native swap chain's `SetMaximumFrameLatency` to `outputs + 1` (up to
//!   `buffers - 1`) while generating and restores `base_latency` when frame generation pauses.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_FENCE_FLAG_NONE, ID3D12CommandQueue, ID3D12Device, ID3D12Fence,
};
use windows::Win32::Graphics::Dxgi::{
    DXGI_PRESENT_ALLOW_TEARING, DXGI_SWAP_CHAIN_DESC1, IDXGIFactory2, IDXGISwapChain1, IDXGISwapChain2,
};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventW, CreateWaitableTimerExW, GetCurrentThread, SetEvent,
    SetThreadPriority, SetWaitableTimer, THREAD_PRIORITY_TIME_CRITICAL, TIMER_ALL_ACCESS, WaitForSingleObject,
};
use windows::core::Interface;

// Verified RVAs and struct offsets for `libxess_fg.dll` 1.3.1.78 (XeSS SDK 3.0.2, `fg78`).
const RVA_NATIVE_PRESENT: usize = 0x21F730;
const RVA_PACE: usize = 0x21EE30;
const RVA_THUNK_PRESENT: usize = 0x0025C0;
const RVA_THUNK_PACE: usize = 0x003100;
const RVA_CALL_FIRST: usize = 0x220DAD;
const RVA_CALL_EXTRA: usize = 0x2202E8;
const RVA_CALL_REAL: usize = 0x220462;

const OFF_IMPL_CHAIN: usize = 0x08;
const OFF_CHAIN_QUEUE: usize = 0x28;
const OFF_CHAIN_NATIVE: usize = 0x30;
const OFF_CHAIN_PRESENTER: usize = 0x120;
const OFF_PRESENTER_QUEUE: usize = 0x10;
const OFF_PRESENTER_NATIVE: usize = 0x18;
const XEFG_HANDLE_MAGIC: u32 = 0x4746_6558; // "XeFG"

const BYTES_THUNK_PRESENT: [u8; 5] = [0xE9, 0x6B, 0xD1, 0x21, 0x00];
const BYTES_THUNK_PACE: [u8; 5] = [0xE9, 0x2B, 0xBD, 0x21, 0x00];
const BYTES_CALL_FIRST: [u8; 5] = [0xE8, 0x0E, 0x18, 0xDE, 0xFF];
const BYTES_CALL_EXTRA: [u8; 5] = [0xE8, 0xD3, 0x22, 0xDE, 0xFF];
const BYTES_CALL_REAL: [u8; 5] = [0xE8, 0x59, 0x21, 0xDE, 0xFF];

/// GPU fence-wake lead time (0.5 ms): the D3D12 presentation queue typically wakes ~0.5 ms after
/// the CPU signals the gate fence, so we release each gate this much ahead of the target slot.
const GATE_LEAD_NS: i64 = 500_000;
/// High-res waitable timer wakes this far ahead of target, followed by a brief spin for ~0.05 ms precision.
const SPIN_MARGIN_NS: i64 = 350_000;
/// Watchdog timeout: if a gated queue makes no progress for 150 ms, immediately release all pending gates.
const WATCHDOG_NS: i64 = 150_000_000;
/// Maximum queued items allowed in the pacer ring.
const MAX_QUEUE_ITEMS: usize = 32;

type NativePresentFn = unsafe extern "system" fn(
    presenter: *mut c_void,
    sync: u32,
    flags: u32,
    frame: u64,
    params: *const c_void,
    resource: *const *mut c_void,
    generated: u8,
) -> i32;

type PaceFn = unsafe extern "system" fn(
    presenter: *mut c_void,
    bundle: *const c_void,
    first_fence: u8,
    summary: *const c_void,
    index: u32,
) -> u8;

static INSTALLED: AtomicBool = AtomicBool::new(false);
static ORIG_PRESENT_ADDR: AtomicUsize = AtomicUsize::new(0);
static ORIG_PACE_ADDR: AtomicUsize = AtomicUsize::new(0);
/// Current active output count (`2..=6`) set by `xefg.rs` (updated live from F10).
static ACTIVE_OUTPUTS: AtomicU32 = AtomicU32::new(2);

static ACTIVE_OWNER: OnceLock<Mutex<Option<Arc<Owner>>>> = OnceLock::new();

fn owner_slot() -> &'static Mutex<Option<Arc<Owner>>> {
    ACTIVE_OWNER.get_or_init(|| Mutex::new(None))
}

fn current_owner() -> Option<Arc<Owner>> {
    owner_slot().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// High-resolution monotonic clock in nanoseconds (`QueryPerformanceCounter`).
fn now_ns() -> i64 {
    static FREQ: OnceLock<i64> = OnceLock::new();
    let freq = *FREQ.get_or_init(|| {
        let mut f = 0i64;
        // SAFETY: valid pointer.
        if unsafe { windows_sys::Win32::System::Performance::QueryPerformanceFrequency(&mut f) } != 0 && f > 0 {
            f
        } else {
            0
        }
    });
    if freq <= 0 {
        return 0;
    }
    let mut ticks = 0i64;
    // SAFETY: valid pointer.
    if unsafe { windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut ticks) } == 0 || ticks < 0 {
        return 0;
    }
    let secs = ticks / freq;
    let rem = ticks % freq;
    secs.saturating_mul(1_000_000_000)
        .saturating_add(rem.saturating_mul(1_000_000_000) / freq)
}

/// Display-clock jitter buffer (adapted from `dashdogy/MFG-Unlocker` `JitterBufferClock`, MIT).
///
/// Tracks the smoothed real-frame hand-over cadence, rejects isolated hitches (`> 1.5x` period),
/// rescales smoothly across live multiplier switches (`2x..=6x`), and phase-locks every batch
/// to a small adaptive jitter cushion (`0.25` batch at 2x, `0.15` batch at 3x–6x) so base-frame
/// variations of ±6–8 ms are absorbed cleanly instead of causing display judder.
#[derive(Debug, Clone)]
pub(crate) struct JitterBufferClock {
    last_submit_ns: i64,
    last_flip_ns: i64,
    released: bool,
    outputs: u32,
    interval: f64,
    effective_ns: i64,
    floor_ns: i64,
    target_ns: i64,
    prod_window: [i64; 16],
    prod_count: usize,
    prod_idx: usize,
    buffer_override: Option<f64>,
    hitch_run: u32,
    since_hitch: u32,
    late_firsts: u64,
    hitches: u64,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Release {
    pub ns: i64,
    pub interval_ns: i64,
    pub late: bool,
    pub hitch: bool,
}

impl JitterBufferClock {
    pub const MIN_DELTA_NS: i64 = 1_000_000; // 1 ms
    pub const MAX_DELTA_NS: i64 = 250_000_000; // 250 ms
    pub const MAX_HOLD_NS: i64 = 100_000_000; // 100 ms
    pub const MIN_INTERVAL_NS: f64 = 1_000_000.0; // 1 ms
    pub const RATE_GAIN: f64 = 0.125;
    pub const PHASE_GAIN: f64 = 0.06;
    pub const MAX_CORRECTION: f64 = 0.04;
    pub const PROD_MARGIN_NS: i64 = 1_500_000; // 1.5 ms
    pub const HITCH_NUM: i64 = 3;
    pub const HITCH_DEN: i64 = 2;
    pub const HITCH_RUN: u32 = 3;
    pub const HITCH_SPACING: u32 = 8;
    pub const CADENCE_CLAMP: f64 = 2.0;

    pub fn new() -> Self {
        let buffer_override = std::env::var("AETOS_XEFG_BUFFER_FRAC")
            .ok()
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| (0.0..=0.5).contains(v));
        Self {
            last_submit_ns: 0,
            last_flip_ns: 0,
            released: false,
            outputs: 0,
            interval: 0.0,
            effective_ns: 0,
            floor_ns: 0,
            target_ns: 0,
            prod_window: [0; 16],
            prod_count: 0,
            prod_idx: 0,
            buffer_override,
            hitch_run: 0,
            since_hitch: Self::HITCH_SPACING,
            late_firsts: 0,
            hitches: 0,
        }
    }

    pub fn reset(&mut self) {
        let floor = self.floor_ns;
        let late = self.late_firsts;
        let hitches = self.hitches;
        let ov = self.buffer_override;
        *self = Self::new();
        self.floor_ns = floor;
        self.late_firsts = late;
        self.hitches = hitches;
        self.buffer_override = ov;
    }

    /// Adaptive jitter buffer fraction: 0.25 batch at 2x (~8 ms at 30 FPS to absorb ±8 ms jitter
    /// cleanly across the wide 16.7 ms 2x slot), 0.15 batch at 3x–6x (~5 ms, ultra-snappy).
    fn buffer_fraction(&self, outputs: u32) -> f64 {
        if let Some(ov) = self.buffer_override {
            return ov;
        }
        if outputs <= 2 { 0.25 } else { 0.15 }
    }

    fn prod_p90(&self) -> i64 {
        if self.prod_count == 0 {
            return 0;
        }
        let mut s = [0i64; 16];
        s[..self.prod_count].copy_from_slice(&self.prod_window[..self.prod_count]);
        s[..self.prod_count].sort_unstable();
        let idx = ((self.prod_count - 1) * 9) / 10;
        s[idx]
    }

    /// Target display slot for the next output BEFORE its GPU copy completes (gate-ahead).
    /// Returns `0` when the clock has not learned a cadence yet.
    pub fn slot(&self, _first: bool) -> i64 {
        if !self.released || self.effective_ns <= 0 {
            return 0;
        }
        self.last_flip_ns.saturating_add(self.effective_ns.max(self.floor_ns))
    }

    #[allow(dead_code)]
    pub fn interval_ns(&self) -> i64 {
        self.effective_ns
    }

    pub fn late_firsts(&self) -> u64 {
        self.late_firsts
    }

    pub fn hitches(&self) -> u64 {
        self.hitches
    }

    fn learn(&mut self, delta_ns: i64, outputs: u32, release: &mut Release) {
        let sample = (delta_ns as f64 / f64::from(outputs)).max(Self::MIN_INTERVAL_NS);
        if self.interval <= 0.0 {
            self.interval = sample;
            self.hitch_run = 0;
            self.since_hitch = Self::HITCH_SPACING;
        } else {
            let batch_period = self.interval * f64::from(outputs);
            let is_hitch = (delta_ns as f64) * (Self::HITCH_DEN as f64)
                > batch_period * (Self::HITCH_NUM as f64);
            if is_hitch {
                self.hitches += 1;
                release.hitch = true;
                self.hitch_run += 1;
                if self.hitch_run >= Self::HITCH_RUN {
                    // Sustained drop in base FPS: restart cadence at the new rate.
                    self.interval = sample;
                    self.hitch_run = 0;
                    self.since_hitch = 0;
                } else if self.since_hitch < Self::HITCH_SPACING {
                    // Recurring bimodal/long cadence: blend gently, clamped to 2x.
                    let clamped = sample.min(self.interval * Self::CADENCE_CLAMP);
                    self.interval += Self::RATE_GAIN * (clamped - self.interval);
                    self.since_hitch = 0;
                } else {
                    // Isolated hitch: keep the learned display cadence untouched.
                    self.since_hitch = 0;
                }
            } else {
                self.hitch_run = 0;
                self.since_hitch = self.since_hitch.saturating_add(1);
                self.interval += Self::RATE_GAIN * (sample - self.interval);
            }
        }
        self.effective_ns = (self.interval.round() as i64).max(self.floor_ns).max(Self::MIN_INTERVAL_NS as i64);
    }

    /// Plans the release timestamp for an output (`first == true` for output 0 of a batch).
    pub fn plan(
        &mut self,
        ready_ns: i64,
        submit_ns: i64,
        first: bool,
        outputs: u32,
        committed_ns: i64,
    ) -> Release {
        let mut out = Release::default();
        if ready_ns <= 0 || outputs < 2 {
            self.reset();
            out.ns = ready_ns;
            return out;
        }
        if first {
            // Smoothly rescale per-output interval on live multiplier changes (`2x <-> 6x`).
            if self.outputs != 0 && self.outputs != outputs && self.interval > 0.0 {
                self.interval = self.interval * f64::from(self.outputs) / f64::from(outputs);
                self.effective_ns =
                    (self.interval.round() as i64).max(self.floor_ns).max(Self::MIN_INTERVAL_NS as i64);
            }
            let delta = submit_ns.saturating_sub(self.last_submit_ns);
            if submit_ns <= 0
                || self.last_submit_ns <= 0
                || !(Self::MIN_DELTA_NS..=Self::MAX_DELTA_NS).contains(&delta)
            {
                self.interval = 0.0;
                self.effective_ns = 0;
                self.hitch_run = 0;
            } else {
                self.learn(delta, outputs, &mut out);
            }
            if submit_ns > 0 {
                self.last_submit_ns = submit_ns;
            }
            self.outputs = outputs;

            // Track GPU production latency (`ready - submit`) for adaptive jitter target.
            if submit_ns > 0 && ready_ns > submit_ns && (ready_ns - submit_ns) < Self::MAX_HOLD_NS {
                self.prod_window[self.prod_idx] = ready_ns - submit_ns;
                self.prod_idx = (self.prod_idx + 1) % self.prod_window.len();
                if self.prod_count < self.prod_window.len() {
                    self.prod_count += 1;
                }
            }

            // Phase-lock the display clock toward `submit + target_ns` with gentle ±4% nudge.
            if self.interval > 0.0 {
                let batch_ns = self.interval * f64::from(outputs);
                let frac = self.buffer_fraction(outputs);
                let base_target = (frac * batch_ns) as i64;
                let prod_need = self.prod_p90().saturating_add(Self::PROD_MARGIN_NS);
                let ceiling = (0.50 * batch_ns) as i64;
                self.target_ns = base_target.max(prod_need).min(ceiling);

                if !out.hitch && self.released && submit_ns > 0 && self.effective_ns > 0 && self.target_ns > 0 {
                    let next_slot = self.last_flip_ns.saturating_add(self.interval.round() as i64);
                    let latency = next_slot.saturating_sub(submit_ns);
                    let error = ((latency - self.target_ns) as f64 / batch_ns).clamp(-1.0, 1.0);
                    let correction = (Self::PHASE_GAIN * error).clamp(-Self::MAX_CORRECTION, Self::MAX_CORRECTION);
                    self.effective_ns = ((self.interval * (1.0 - correction)).round() as i64)
                        .max(self.floor_ns)
                        .max(Self::MIN_INTERVAL_NS as i64);
                }
            }
        }

        let target = if committed_ns > 0 {
            committed_ns
        } else if first && !self.released && self.target_ns > 0 && submit_ns > 0 {
            // Seed the initial cushion on startup/reset.
            submit_ns.saturating_add(self.target_ns)
        } else {
            self.slot(first)
        };
        let planned = if target > 0 {
            if ready_ns > target {
                if first {
                    out.late = true;
                    self.late_firsts += 1;
                }
                ready_ns
            } else {
                target.min(ready_ns.saturating_add(Self::MAX_HOLD_NS))
            }
        } else {
            ready_ns
        };

        self.last_flip_ns = planned;
        self.released = true;
        out.ns = planned;
        out.interval_ns = self.effective_ns;
        out
    }
}

/// Temporarily raises `BufferCount` on `IDXGIFactory2::CreateSwapChainForHwnd` (vtable slot 15)
/// while `xefgSwapChainD3D12InitFromSwapChainDesc` creates XeFG's internal native swap chain.
/// Intel's SDK ignores `desc.BufferCount` and hardcodes 3 buffers; raising it to 8 lets the
/// Flip Queue pace 2x–6x batches cleanly without DXGI backbuffer stalls.
pub(super) struct NativeBuffersScope {
    factory_obj: *mut *const *const c_void,
    orig_vtable: *const *const c_void,
}

type CreateSwapChainForHwndFn = unsafe extern "system" fn(
    this: *mut c_void,
    device: *mut c_void,
    hwnd: HWND,
    desc: *const DXGI_SWAP_CHAIN_DESC1,
    fullscreen: *const c_void,
    restrict: *mut c_void,
    swapchain: *mut *mut c_void,
) -> i32;

const FACTORY_VTABLE_SLOTS: usize = 32;
const SLOT_CREATE_FOR_HWND: usize = 15;

static FACTORY_SCOPE_LOCK: Mutex<()> = Mutex::new(());
static mut FACTORY_VTABLE_COPY: [*const c_void; FACTORY_VTABLE_SLOTS + 1] = [std::ptr::null(); FACTORY_VTABLE_SLOTS + 1];
static ORIG_CREATE_FOR_HWND: AtomicUsize = AtomicUsize::new(0);
static TARGET_NATIVE_BUFFERS: AtomicU32 = AtomicU32::new(8);

unsafe extern "system" fn raised_create_swap_chain_for_hwnd(
    this: *mut c_void,
    device: *mut c_void,
    hwnd: HWND,
    desc: *const DXGI_SWAP_CHAIN_DESC1,
    fullscreen: *const c_void,
    restrict: *mut c_void,
    swapchain: *mut *mut c_void,
) -> i32 {
    let orig_addr = ORIG_CREATE_FOR_HWND.load(Ordering::Acquire);
    let orig: CreateSwapChainForHwndFn = unsafe { std::mem::transmute(orig_addr) };
    let target = TARGET_NATIVE_BUFFERS.load(Ordering::Acquire);
    if !desc.is_null() && target >= 4 {
        // SAFETY: caller passed a valid `DXGI_SWAP_CHAIN_DESC1`.
        let orig_desc = unsafe { *desc };
        if orig_desc.BufferCount < target {
            let mut raised = orig_desc;
            raised.BufferCount = target;
            let hr = unsafe { orig(this, device, hwnd, &raised, fullscreen, restrict, swapchain) };
            if hr >= 0 {
                tracing::info!(
                    requested = orig_desc.BufferCount,
                    created = target,
                    "XeMFG native swap chain: raised backbuffer count for non-blocking 2x-6x flip queue"
                );
                return hr;
            }
            tracing::warn!(
                hr,
                requested = orig_desc.BufferCount,
                target,
                "XeMFG native swap chain: raised BufferCount refused, falling back to stock"
            );
        }
    }
    unsafe { orig(this, device, hwnd, desc, fullscreen, restrict, swapchain) }
}

impl NativeBuffersScope {
    pub(super) fn enter(factory: &IDXGIFactory2, target_buffers: u32) -> Option<(Self, std::sync::MutexGuard<'static, ()>)> {
        if !INSTALLED.load(Ordering::Acquire) || target_buffers < 4 {
            return None;
        }
        let guard = FACTORY_SCOPE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let obj = factory.as_raw() as *mut *const *const c_void;
        if obj.is_null() {
            return None;
        }
        // SAFETY: live COM IDXGIFactory2 object; vtable has at least 16 entries (0..=15).
        let orig_vtable = unsafe { *obj };
        if orig_vtable.is_null() {
            return None;
        }
        let orig_create = read_checked::<usize>((orig_vtable as usize) + SLOT_CREATE_FOR_HWND * size_of::<usize>())?;
        if orig_create == 0 {
            return None;
        }
        unsafe {
            // Preserve optional RTTI pointer at vtable[-1] if readable.
            FACTORY_VTABLE_COPY[0] = read_checked::<*const c_void>((orig_vtable as usize).wrapping_sub(size_of::<usize>()))
                .unwrap_or(std::ptr::null());
            for i in 0..FACTORY_VTABLE_SLOTS {
                FACTORY_VTABLE_COPY[1 + i] =
                    read_checked::<*const c_void>((orig_vtable as usize) + i * size_of::<usize>())
                        .unwrap_or(std::ptr::null());
            }
            FACTORY_VTABLE_COPY[1 + SLOT_CREATE_FOR_HWND] = raised_create_swap_chain_for_hwnd as *const () as *const c_void;
            ORIG_CREATE_FOR_HWND.store(orig_create, Ordering::Release);
            TARGET_NATIVE_BUFFERS.store(target_buffers.clamp(4, 12), Ordering::Release);
            let copy_ptr = (&raw const FACTORY_VTABLE_COPY[1]) as *const *const c_void;
            *obj = copy_ptr;
        }
        Some((Self { factory_obj: obj, orig_vtable }, guard))
    }
}

impl Drop for NativeBuffersScope {
    fn drop(&mut self) {
        // SAFETY: restores the exact original COM vtable pointer before releasing the scope lock.
        unsafe { *self.factory_obj = self.orig_vtable };
    }
}

struct QueueItem {
    seq: u64,
    submit_ns: i64,
    outputs: u32,
    first: bool,
}

struct QueueState {
    items: VecDeque<QueueItem>,
    issued: u64,
}

struct RawHandle(HANDLE);
// SAFETY: Win32 event/timer handles are thread-safe kernel objects.
unsafe impl Send for RawHandle {}
unsafe impl Sync for RawHandle {}

impl Drop for RawHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: owned kernel handle.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

struct BatchTrack {
    active: bool,
    frame: u64,
    outputs: u32,
    next_index: u32,
    sync: u32,
}

struct Owner {
    presenter: usize,
    flip_queue: ID3D12CommandQueue,
    native_sc2: Option<IDXGISwapChain2>,
    buffers: u32,
    base_latency: u32,
    max_latency: u32,
    current_latency: AtomicU32,
    gate: ID3D12Fence,
    ready: ID3D12Fence,
    ready_event: RawHandle,
    wake_event: RawHandle,
    queue: Mutex<QueueState>,
    batch: Mutex<BatchTrack>,
    signaled: AtomicU64,
    progress_ns: AtomicI64,
    sdk_pace: AtomicBool,
    reset: AtomicBool,
    failed: AtomicBool,
    stop: AtomicBool,
}

// SAFETY: all COM pointers (`ID3D12CommandQueue`, `ID3D12Fence`, `IDXGISwapChain2`) are
// free-threaded D3D12/DXGI objects synchronized via atomics and mutexes.
unsafe impl Send for Owner {}
unsafe impl Sync for Owner {}

impl Owner {
    fn apply_native_latency(&self, wanted: u32) {
        if self.max_latency <= self.base_latency {
            return;
        }
        let clamped = wanted.clamp(self.base_latency, self.max_latency);
        if self.current_latency.load(Ordering::Acquire) == clamped {
            return;
        }
        if let Some(sc2) = &self.native_sc2 {
            // SAFETY: live IDXGISwapChain2 retained by `Owner`.
            let hr = unsafe { sc2.SetMaximumFrameLatency(clamped) };
            if hr.is_ok() {
                self.current_latency.store(clamped, Ordering::Release);
                tracing::info!(
                    latency = clamped,
                    buffers = self.buffers,
                    "XeMFG flip queue: updated native swap chain max frame latency"
                );
            }
        }
    }

    fn release_all_gates(&self) {
        let issued = self.queue.lock().unwrap_or_else(|e| e.into_inner()).issued;
        if issued > self.signaled.load(Ordering::Acquire) {
            // SAFETY: live ID3D12Fence.
            let _ = unsafe { self.gate.Signal(issued) };
            self.signaled.store(issued, Ordering::Release);
        }
    }
}

/// Precisely sleeps until `target_ns` using a high-resolution Win32 waitable timer
/// followed by a short `YieldProcessor` spin for sub-0.1 ms cadence accuracy.
fn sleep_until(timer: HANDLE, target_ns: i64, stop: &AtomicBool) {
    loop {
        if stop.load(Ordering::Acquire) {
            return;
        }
        let now = now_ns();
        let rem = target_ns - now;
        if rem <= 0 {
            return;
        }
        if rem > SPIN_MARGIN_NS && !timer.is_invalid() {
            // Relative negative 100 ns units.
            let sleep_100ns = -((rem - SPIN_MARGIN_NS) / 100).max(1);
            // SAFETY: valid high-resolution waitable timer handle.
            let ok = unsafe { SetWaitableTimer(timer, &sleep_100ns, 0, None, None, false) };
            if ok.is_ok() {
                // SAFETY: valid handle.
                unsafe { WaitForSingleObject(timer, 50) };
                continue;
            }
        }
        // Final spin window (< 350 us).
        while now_ns() < target_ns && !stop.load(Ordering::Acquire) {
            std::hint::spin_loop();
        }
        return;
    }
}

enum ReadyWait {
    Ready(i64),
    Deadline,
    Timeout,
}

/// Waits for `ready_fence >= seq`, stopping early if `deadline_ns` arrives first (gate-ahead).
fn wait_ready_until(owner: &Owner, seq: u64, deadline_ns: i64, timer: HANDLE) -> ReadyWait {
    // SAFETY: live ID3D12Fence.
    if unsafe { owner.ready.GetCompletedValue() } >= seq {
        return ReadyWait::Ready(now_ns());
    }
    // SAFETY: live fence and event handle.
    if unsafe { owner.ready.SetEventOnCompletion(seq, owner.ready_event.0) }.is_err() {
        return ReadyWait::Timeout;
    }
    // Re-check after arming event.
    if unsafe { owner.ready.GetCompletedValue() } >= seq {
        return ReadyWait::Ready(now_ns());
    }
    let start = now_ns();
    loop {
        if owner.stop.load(Ordering::Acquire) || owner.failed.load(Ordering::Acquire) {
            return ReadyWait::Timeout;
        }
        let now = now_ns();
        if deadline_ns > 0 && now >= deadline_ns {
            return ReadyWait::Deadline;
        }
        if now - start > WATCHDOG_NS {
            return ReadyWait::Timeout;
        }
        let wait_ms = if deadline_ns > 0 {
            let rem_ns = deadline_ns - now;
            if rem_ns <= 1_500_000 {
                // Last 1.5 ms before deadline: poll tightly so we don't overshoot the slot.
                let step = (rem_ns / 2).clamp(100_000, 400_000);
                sleep_until(timer, now + step, &owner.stop);
                if unsafe { owner.ready.GetCompletedValue() } >= seq {
                    return ReadyWait::Ready(now_ns());
                }
                continue;
            }
            ((rem_ns - 1_000_000) / 1_000_000).clamp(1, 20) as u32
        } else {
            20
        };
        // SAFETY: valid event handle.
        let r = unsafe { WaitForSingleObject(owner.ready_event.0, wait_ms) };
        if r == WAIT_OBJECT_0 || unsafe { owner.ready.GetCompletedValue() } >= seq {
            return ReadyWait::Ready(now_ns());
        }
    }
}

fn meter_thread(owner: Arc<Owner>) {
    // SAFETY: current thread pseudo-handle.
    let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
    // SAFETY: standard Win10/11 high-resolution waitable timer creation.
    let timer = unsafe {
        CreateWaitableTimerExW(
            None,
            None,
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS.0,
        )
    }
    .unwrap_or_default();

    let mut clock = JitterBufferClock::new();
    let mut stat_start = now_ns();
    let mut stat_outputs = 0u32;
    let mut last_release_ns = 0i64;
    let mut gaps_us: Vec<u32> = Vec::with_capacity(1024);

    loop {
        if owner.stop.load(Ordering::Acquire) || owner.failed.load(Ordering::Acquire) {
            break;
        }
        let item = {
            let mut q = owner.queue.lock().unwrap_or_else(|e| e.into_inner());
            q.items.pop_front()
        };
        let Some(item) = item else {
            // SAFETY: valid event handle.
            unsafe { WaitForSingleObject(owner.wake_event.0, 50) };
            continue;
        };
        if owner.reset.swap(false, Ordering::AcqRel) {
            clock.reset();
            last_release_ns = 0;
        }

        // Gate-ahead: predict target slot before waiting on GPU copy completion.
        let slot = clock.slot(item.first);
        let deadline = if slot > 0 { slot - GATE_LEAD_NS } else { 0 };
        let wait = wait_ready_until(&owner, item.seq, deadline, timer);
        let mut committed = slot;
        if let ReadyWait::Ready(rns) = wait
            && slot > 0
        {
            committed = slot.min(rns.saturating_add(JitterBufferClock::MAX_HOLD_NS));
            sleep_until(timer, committed - GATE_LEAD_NS, &owner.stop);
        }

        let signaled_ns = now_ns();
        // SAFETY: live ID3D12Fence.
        if unsafe { owner.gate.Signal(item.seq) }.is_err() {
            owner.failed.store(true, Ordering::Release);
            break;
        }
        owner.signaled.store(item.seq, Ordering::Release);
        owner.progress_ns.store(signaled_ns, Ordering::Relaxed);

        let effective_ready = match wait {
            ReadyWait::Ready(rns) => Some(rns),
            ReadyWait::Deadline => {
                // Gate is already open; wait briefly for actual copy completion so the clock learns real GPU time.
                match wait_ready_until(&owner, item.seq, 0, timer) {
                    ReadyWait::Ready(rns) => Some(rns),
                    _ => None,
                }
            }
            ReadyWait::Timeout => None,
        };

        let release = if let Some(rns) = effective_ready {
            clock.plan(rns, item.submit_ns, item.first, item.outputs, if slot > 0 { committed } else { 0 })
        } else {
            clock.reset();
            Release { ns: signaled_ns, ..Default::default() }
        };

        stat_outputs += 1;
        if last_release_ns > 0 && signaled_ns > last_release_ns {
            let gap_us = ((signaled_ns - last_release_ns) / 1000).min(u32::MAX as i64) as u32;
            if gaps_us.len() < 4096 {
                gaps_us.push(gap_us);
            }
        }
        last_release_ns = signaled_ns;

        if signaled_ns - stat_start >= 5_000_000_000 && stat_outputs > 0 {
            let secs = (signaled_ns - stat_start) as f64 / 1e9;
            gaps_us.sort_unstable();
            let pct = |p: usize| -> f64 {
                if gaps_us.is_empty() {
                    0.0
                } else {
                    let idx = (gaps_us.len() - 1) * p / 100;
                    f64::from(gaps_us[idx]) / 1000.0
                }
            };
            tracing::info!(
                "XeMFG flip queue pacer: {:.1} outputs/s ({}x), target slot {:.2} ms; flip gap median {:.2} ms, p95 {:.2} ms, max {:.2} ms; late_firsts={}, hitches={}",
                f64::from(stat_outputs) / secs,
                item.outputs,
                release.interval_ns as f64 / 1e6,
                pct(50),
                pct(95),
                pct(100),
                clock.late_firsts(),
                clock.hitches(),
            );
            stat_start = signaled_ns;
            stat_outputs = 0;
            gaps_us.clear();
        }
    }

    owner.release_all_gates();
    if !timer.is_invalid() {
        // SAFETY: owned waitable timer handle.
        let _ = unsafe { CloseHandle(timer) };
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SiteKind {
    First,
    Extra,
    Real,
}

fn gate_before_present(
    owner: &Owner,
    kind: SiteKind,
    presenter: *mut c_void,
    sync: u32,
    flags: u32,
    frame: u64,
    generated: u8,
) {
    if presenter as usize != owner.presenter
        || owner.failed.load(Ordering::Acquire)
        || owner.stop.load(Ordering::Acquire)
    {
        return;
    }
    let valid_mode = sync <= 1 && (flags & !DXGI_PRESENT_ALLOW_TEARING.0) == 0;
    let is_gen = generated != 0;
    let (first, outputs) = {
        let mut b = owner.batch.lock().unwrap_or_else(|e| e.into_inner());
        match kind {
            SiteKind::First => {
                let want_outputs = ACTIVE_OUTPUTS.load(Ordering::Acquire).clamp(2, 6);
                let ok = valid_mode && is_gen && owner.max_latency >= want_outputs.saturating_sub(1);
                owner.sdk_pace.store(!ok, Ordering::Release);
                if !ok {
                    b.active = false;
                    return;
                }
                b.active = true;
                b.frame = frame;
                b.outputs = want_outputs;
                b.next_index = 1;
                b.sync = sync;
                (true, want_outputs)
            }
            SiteKind::Extra => {
                if !b.active
                    || !valid_mode
                    || !is_gen
                    || sync != b.sync
                    || frame != b.frame
                    || b.next_index + 1 >= b.outputs
                {
                    b.active = false;
                    return;
                }
                b.next_index += 1;
                (false, b.outputs)
            }
            SiteKind::Real => {
                if !b.active || !valid_mode || is_gen || sync != b.sync || frame != b.frame {
                    b.active = false;
                    return;
                }
                let out = b.outputs;
                b.active = false;
                (false, out)
            }
        }
    };

    if first {
        owner.apply_native_latency(outputs + 1);
    }

    let now = now_ns();
    let mut q = owner.queue.lock().unwrap_or_else(|e| e.into_inner());
    let signaled = owner.signaled.load(Ordering::Acquire);
    if q.issued > signaled && now - owner.progress_ns.load(Ordering::Relaxed) > WATCHDOG_NS {
        tracing::warn!(
            issued = q.issued,
            signaled,
            "XeMFG flip queue watchdog: releasing stalled gates and falling back to SDK pacing"
        );
        // SAFETY: live ID3D12Fence.
        let _ = unsafe { owner.gate.Signal(q.issued) };
        owner.signaled.store(q.issued, Ordering::Release);
        owner.failed.store(true, Ordering::Release);
        owner.sdk_pace.store(true, Ordering::Release);
        return;
    }
    if q.items.len() >= MAX_QUEUE_ITEMS {
        return;
    }
    let seq = q.issued + 1;
    // Queue GPU ready signal + GPU gate wait on XeFG's presentation queue BEFORE NativePresent.
    // SAFETY: live ID3D12CommandQueue and fences on the same device.
    let signaled_ok = unsafe { owner.flip_queue.Signal(&owner.ready, seq) }.is_ok();
    let waited_ok = signaled_ok && unsafe { owner.flip_queue.Wait(&owner.gate, seq) }.is_ok();
    if !waited_ok {
        owner.failed.store(true, Ordering::Release);
        owner.sdk_pace.store(true, Ordering::Release);
        return;
    }
    if q.issued == signaled {
        owner.progress_ns.store(now, Ordering::Relaxed);
    }
    q.issued = seq;
    q.items.push_back(QueueItem {
        seq,
        submit_ns: if first { now } else { 0 },
        outputs,
        first,
    });
    drop(q);
    // SAFETY: valid event handle.
    let _ = unsafe { SetEvent(owner.wake_event.0) };
}

unsafe fn dispatch_present(
    kind: SiteKind,
    presenter: *mut c_void,
    sync: u32,
    flags: u32,
    frame: u64,
    params: *const c_void,
    resource: *const *mut c_void,
    generated: u8,
) -> i32 {
    if let Some(owner) = current_owner() {
        gate_before_present(&owner, kind, presenter, sync, flags, frame, generated);
    }
    let orig_addr = ORIG_PRESENT_ADDR.load(Ordering::Acquire);
    // SAFETY: verified `NativePresent` address inside pinned `libxess_fg.dll`.
    let orig: NativePresentFn = unsafe { std::mem::transmute(orig_addr) };
    unsafe { orig(presenter, sync, flags, frame, params, resource, generated) }
}

unsafe extern "system" fn hook_present_first(
    presenter: *mut c_void,
    sync: u32,
    flags: u32,
    frame: u64,
    params: *const c_void,
    resource: *const *mut c_void,
    generated: u8,
) -> i32 {
    unsafe { dispatch_present(SiteKind::First, presenter, sync, flags, frame, params, resource, generated) }
}

unsafe extern "system" fn hook_present_extra(
    presenter: *mut c_void,
    sync: u32,
    flags: u32,
    frame: u64,
    params: *const c_void,
    resource: *const *mut c_void,
    generated: u8,
) -> i32 {
    unsafe { dispatch_present(SiteKind::Extra, presenter, sync, flags, frame, params, resource, generated) }
}

unsafe extern "system" fn hook_present_real(
    presenter: *mut c_void,
    sync: u32,
    flags: u32,
    frame: u64,
    params: *const c_void,
    resource: *const *mut c_void,
    generated: u8,
) -> i32 {
    unsafe { dispatch_present(SiteKind::Real, presenter, sync, flags, frame, params, resource, generated) }
}

unsafe extern "system" fn hook_pace(
    presenter: *mut c_void,
    bundle: *const c_void,
    first_fence: u8,
    summary: *const c_void,
    index: u32,
) -> u8 {
    if let Some(owner) = current_owner()
        && presenter as usize == owner.presenter
        && !owner.failed.load(Ordering::Acquire)
        && !owner.stop.load(Ordering::Acquire)
        && !owner.sdk_pace.load(Ordering::Acquire)
    {
        // Flip queue owns this batch's timing on the GPU; skip Intel's blocking CPU Pace().
        return 0;
    }
    let orig_addr = ORIG_PACE_ADDR.load(Ordering::Acquire);
    // SAFETY: verified `Pace` address inside pinned `libxess_fg.dll`.
    let orig: PaceFn = unsafe { std::mem::transmute(orig_addr) };
    unsafe { orig(presenter, bundle, first_fence, summary, index) }
}

/// Safely reads a `T` from process memory after verifying `VirtualQuery` committed read access.
fn read_checked<T: Copy>(addr: usize) -> Option<T> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
    };
    if addr == 0 {
        return None;
    }
    let mut info = std::mem::MaybeUninit::<MEMORY_BASIC_INFORMATION>::zeroed();
    // SAFETY: valid output buffer.
    let got = unsafe { VirtualQuery(addr as *const c_void, info.as_mut_ptr(), size_of::<MEMORY_BASIC_INFORMATION>()) };
    if got != size_of::<MEMORY_BASIC_INFORMATION>() {
        return None;
    }
    // SAFETY: `VirtualQuery` succeeded.
    let info = unsafe { info.assume_init() };
    let end = (info.BaseAddress as usize).saturating_add(info.RegionSize);
    if info.State != MEM_COMMIT
        || (info.Protect & (PAGE_GUARD | PAGE_NOACCESS)) != 0
        || addr.saturating_add(size_of::<T>()) > end
    {
        return None;
    }
    // SAFETY: verified committed readable memory within region bounds.
    Some(unsafe { (addr as *const T).read_unaligned() })
}

/// Allocates a single 4 KiB page within ±1.5 GiB of `anchor` so 32-bit `E8`/`E9` relative calls reach it.
fn alloc_near_page(anchor: usize) -> Option<*mut u8> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
    const STEP: usize = 0x10000; // 64 KiB allocation granularity
    const MAX_DIST: usize = 0x5800_0000; // ~1.375 GiB (safely inside ±2 GiB rel32)
    let base = anchor & !(STEP - 1);
    let mut dist = STEP;
    while dist <= MAX_DIST {
        for cand in [base.checked_add(dist), base.checked_sub(dist)] {
            let Some(addr) = cand else { continue };
            if addr < 0x10000 {
                continue;
            }
            // SAFETY: requesting a new private RW page at hint `addr`.
            let p = unsafe { VirtualAlloc(addr as *const c_void, 0x1000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
            if !p.is_null() {
                let delta = (p as isize).wrapping_sub(anchor as isize);
                if (i32::MIN as isize + 0x10000..=i32::MAX as isize - 0x10000).contains(&delta) {
                    return Some(p.cast());
                }
            }
        }
        dist += STEP;
    }
    None
}

fn write_stub(slot: *mut u8, target: usize) {
    // mov rax, imm64; jmp rax (12 bytes; preserves rsp and all x64 Win64 ABI argument registers/stack)
    let mut code = [0u8; 16];
    code[0] = 0x48;
    code[1] = 0xB8;
    code[2..10].copy_from_slice(&(target as u64).to_le_bytes());
    code[10] = 0xFF;
    code[11] = 0xE0;
    code[12..16].fill(0xCC);
    // SAFETY: caller allocated writable 4 KiB page with 16-byte aligned slots.
    unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), slot, 16) };
}

/// Installs the 4 verified call/thunk hooks on `libxess_fg.dll` 1.3.1.78.
pub(super) fn install(fg: *mut c_void, version: &super::Version) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_IMAGE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ,
        VirtualProtect, VirtualQuery,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    if INSTALLED.load(Ordering::Acquire) {
        return true;
    }
    if std::env::var("AETOS_XEFG_FLIP_QUEUE").is_ok_and(|v| matches!(v.trim(), "0" | "off" | "false")) {
        tracing::info!("XeMFG flip queue pacer disabled via AETOS_XEFG_FLIP_QUEUE=0");
        return false;
    }
    if (version.major, version.minor, version.patch) != (1, 3, 1) {
        return false;
    }
    let base = fg as usize;
    let check_site = |rva: usize, expected: &[u8; 5]| -> Option<(*mut u8, u32)> {
        let addr = base.checked_add(rva)?;
        let mut info = std::mem::MaybeUninit::<MEMORY_BASIC_INFORMATION>::zeroed();
        let got = unsafe { VirtualQuery(addr as *const c_void, info.as_mut_ptr(), size_of::<MEMORY_BASIC_INFORMATION>()) };
        if got != size_of::<MEMORY_BASIC_INFORMATION>() {
            return None;
        }
        let info = unsafe { info.assume_init() };
        let region_end = (info.BaseAddress as usize).saturating_add(info.RegionSize);
        if info.AllocationBase != fg
            || info.State != MEM_COMMIT
            || info.Type != MEM_IMAGE
            || info.Protect != PAGE_EXECUTE_READ
            || addr.saturating_add(5) > region_end
        {
            return None;
        }
        let actual = unsafe { std::slice::from_raw_parts(addr as *const u8, 5) };
        (actual == expected).then_some((addr as *mut u8, info.Protect))
    };

    // Verify incremental-link thunk + all 4 hook targets before modifying anything.
    if check_site(RVA_THUNK_PRESENT, &BYTES_THUNK_PRESENT).is_none() {
        return false;
    }
    let Some((p_first, prot_first)) = check_site(RVA_CALL_FIRST, &BYTES_CALL_FIRST) else { return false };
    let Some((p_extra, prot_extra)) = check_site(RVA_CALL_EXTRA, &BYTES_CALL_EXTRA) else { return false };
    let Some((p_real, prot_real)) = check_site(RVA_CALL_REAL, &BYTES_CALL_REAL) else { return false };
    let Some((p_pace, prot_pace)) = check_site(RVA_THUNK_PACE, &BYTES_THUNK_PACE) else { return false };

    let Some(page) = alloc_near_page(base + RVA_CALL_FIRST) else {
        tracing::warn!("XeMFG flip queue pacer: could not allocate near trampoline page");
        return false;
    };

    ORIG_PRESENT_ADDR.store(base + RVA_NATIVE_PRESENT, Ordering::Release);
    ORIG_PACE_ADDR.store(base + RVA_PACE, Ordering::Release);

    let stubs = [
        (unsafe { page.add(0x00) }, hook_present_first as *const () as usize),
        (unsafe { page.add(0x10) }, hook_present_extra as *const () as usize),
        (unsafe { page.add(0x20) }, hook_present_real as *const () as usize),
        (unsafe { page.add(0x30) }, hook_pace as *const () as usize),
    ];
    for (slot, target) in stubs {
        write_stub(slot, target);
    }
    let mut old_page_prot = 0u32;
    if unsafe { VirtualProtect(page.cast(), 0x1000, PAGE_EXECUTE_READ, &mut old_page_prot) } == 0 {
        return false;
    }
    unsafe { FlushInstructionCache(GetCurrentProcess(), page.cast(), 0x40) };

    let patches = [
        (p_first, prot_first, BYTES_CALL_FIRST, 0xE8u8, stubs[0].0 as usize),
        (p_extra, prot_extra, BYTES_CALL_EXTRA, 0xE8u8, stubs[1].0 as usize),
        (p_real, prot_real, BYTES_CALL_REAL, 0xE8u8, stubs[2].0 as usize),
        (p_pace, prot_pace, BYTES_THUNK_PACE, 0xE9u8, stubs[3].0 as usize),
    ];

    let mut applied: Vec<(*mut u8, [u8; 5], u32)> = Vec::with_capacity(4);
    for (site_ptr, prior_prot, orig_bytes, opcode, stub_addr) in patches {
        let next_ip = (site_ptr as usize) + 5;
        let rel = (stub_addr as isize).wrapping_sub(next_ip as isize);
        let Ok(rel32) = i32::try_from(rel) else {
            rollback(&applied);
            return false;
        };
        let mut replacement = [0u8; 5];
        replacement[0] = opcode;
        replacement[1..5].copy_from_slice(&rel32.to_le_bytes());
        if !patch_5(site_ptr, &orig_bytes, &replacement, prior_prot) {
            rollback(&applied);
            return false;
        }
        applied.push((site_ptr, orig_bytes, prior_prot));
    }

    INSTALLED.store(true, Ordering::Release);
    tracing::info!("XeMFG flip queue pacer: hooks installed on libxess_fg.dll 1.3.1 (First/Extra/Real + Pace)");
    true
}

fn patch_5(ptr: *mut u8, expected: &[u8; 5], replacement: &[u8; 5], prior_prot: u32) -> bool {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let cur = unsafe { std::slice::from_raw_parts(ptr, 5) };
    if cur != expected {
        return false;
    }
    let mut old = 0u32;
    if unsafe { VirtualProtect(ptr.cast(), 5, PAGE_EXECUTE_READWRITE, &mut old) } == 0 {
        return false;
    }
    unsafe { std::ptr::copy_nonoverlapping(replacement.as_ptr(), ptr, 5) };
    let flushed = unsafe { FlushInstructionCache(GetCurrentProcess(), ptr.cast(), 5) } != 0;
    let mut tmp = 0u32;
    let restored = unsafe { VirtualProtect(ptr.cast(), 5, prior_prot, &mut tmp) } != 0;
    let ok = flushed && restored && unsafe { std::slice::from_raw_parts(ptr, 5) } == replacement;
    ok
}

fn rollback(applied: &[(*mut u8, [u8; 5], u32)]) {
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, VirtualProtect};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    for &(ptr, ref orig, prior_prot) in applied.iter().rev() {
        let mut old = 0u32;
        if unsafe { VirtualProtect(ptr.cast(), 5, PAGE_EXECUTE_READWRITE, &mut old) } != 0 {
            unsafe {
                std::ptr::copy_nonoverlapping(orig.as_ptr(), ptr, 5);
                FlushInstructionCache(GetCurrentProcess(), ptr.cast(), 5);
                let mut tmp = 0u32;
                VirtualProtect(ptr.cast(), 5, prior_prot, &mut tmp);
            }
        }
    }
}

/// Registers the initialized XeFG context so the Flip Queue pacer gates its presentation queue.
pub(super) fn register(fg_handle: *mut c_void, device: &ID3D12Device, initial_outputs: u32) -> bool {
    if !INSTALLED.load(Ordering::Acquire) || fg_handle.is_null() {
        return false;
    }
    ACTIVE_OUTPUTS.store(initial_outputs.clamp(2, 6), Ordering::Release);

    let handle = fg_handle as usize;
    let Some(magic) = read_checked::<u32>(handle) else { return false };
    if magic != XEFG_HANDLE_MAGIC {
        tracing::warn!(magic = format_args!("{magic:#x}"), "XeMFG flip queue: unexpected handle magic");
        return false;
    }
    let Some(impl_ptr) = read_checked::<usize>(handle + 8) else { return false };
    let Some(chain_ptr) = read_checked::<usize>(impl_ptr + OFF_IMPL_CHAIN) else { return false };
    let Some(chain_queue) = read_checked::<usize>(chain_ptr + OFF_CHAIN_QUEUE) else { return false };
    let Some(chain_native) = read_checked::<usize>(chain_ptr + OFF_CHAIN_NATIVE) else { return false };
    let Some(presenter) = read_checked::<usize>(chain_ptr + OFF_CHAIN_PRESENTER) else { return false };
    let Some(presenter_queue) = read_checked::<usize>(presenter + OFF_PRESENTER_QUEUE) else { return false };
    let Some(presenter_native) = read_checked::<usize>(presenter + OFF_PRESENTER_NATIVE) else { return false };

    if chain_queue == 0 || chain_queue != presenter_queue || chain_native == 0 || chain_native != presenter_native {
        tracing::warn!("XeMFG flip queue: internal queue/native layout mismatch; keeping stock pacing");
        return false;
    }

    // Borrow & AddRef the presentation ID3D12CommandQueue via COM QueryInterface.
    let raw_queue = chain_queue as *mut c_void;
    // SAFETY: verified live COM pointer inside XeFG's initialized swap chain.
    let flip_queue: ID3D12CommandQueue = match unsafe { ID3D12CommandQueue::from_raw_borrowed(&raw_queue) } {
        Some(q) => q.clone(),
        None => return false,
    };
    // SAFETY: valid D3D12 command queue.
    if unsafe { flip_queue.GetDesc() }.Type != D3D12_COMMAND_LIST_TYPE_DIRECT {
        tracing::warn!("XeMFG flip queue: presentation queue is not DIRECT; keeping stock pacing");
        return false;
    }

    // Inspect native swap chain back buffer count & base maximum frame latency.
    let raw_native = chain_native as *mut c_void;
    let (native_sc2, buffers, base_latency) = match unsafe { IDXGISwapChain1::from_raw_borrowed(&raw_native) } {
        Some(sc1) => {
            let buffers = unsafe { sc1.GetDesc1() }
                .map(|d| d.BufferCount.clamp(2, 16))
                .unwrap_or(4);
            let sc2 = sc1.cast::<IDXGISwapChain2>().ok();
            let base = sc2
                .as_ref()
                .and_then(|s| unsafe { s.GetMaximumFrameLatency() }.ok())
                .map(|v| v.clamp(1, 16))
                .unwrap_or(3);
            (sc2, buffers, base)
        }
        None => (None, 4, 3),
    };
    let max_latency = buffers.saturating_sub(1).max(base_latency);

    let Ok(gate) = (unsafe { device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }) else {
        return false;
    };
    let Ok(ready) = (unsafe { device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE) }) else {
        return false;
    };
    let Ok(ready_event) = (unsafe { CreateEventW(None, false, false, None) }) else {
        return false;
    };
    let Ok(wake_event) = (unsafe { CreateEventW(None, false, false, None) }) else {
        let _ = unsafe { CloseHandle(ready_event) };
        return false;
    };

    let owner = Arc::new(Owner {
        presenter,
        flip_queue,
        native_sc2,
        buffers,
        base_latency,
        max_latency,
        current_latency: AtomicU32::new(base_latency),
        gate,
        ready,
        ready_event: RawHandle(ready_event),
        wake_event: RawHandle(wake_event),
        queue: Mutex::new(QueueState {
            items: VecDeque::with_capacity(MAX_QUEUE_ITEMS),
            issued: 0,
        }),
        batch: Mutex::new(BatchTrack {
            active: false,
            frame: 0,
            outputs: initial_outputs.clamp(2, 6),
            next_index: 0,
            sync: 0,
        }),
        signaled: AtomicU64::new(0),
        progress_ns: AtomicI64::new(now_ns()),
        sdk_pace: AtomicBool::new(false),
        reset: AtomicBool::new(false),
        failed: AtomicBool::new(false),
        stop: AtomicBool::new(false),
    });

    let thread_owner = Arc::clone(&owner);
    if std::thread::Builder::new()
        .name("aetos-xefg-pacer".to_owned())
        .spawn(move || meter_thread(thread_owner))
        .is_err()
    {
        return false;
    }

    *owner_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(owner);
    tracing::info!(
        buffers,
        base_latency,
        max_latency,
        initial_outputs,
        "XeMFG flip queue pacer: active on presentation queue (GPU-gated even cadence)"
    );
    true
}

/// Updates the active output multiplier (`2..=6`) when changed live in F10.
pub(super) fn notify_outputs(outputs: u32) {
    ACTIVE_OUTPUTS.store(outputs.clamp(2, 6), Ordering::Release);
}

/// Resets the flip-queue display clock and restores base swapchain latency when FG pauses.
pub(super) fn notify_paused() {
    if let Some(owner) = current_owner() {
        owner.reset.store(true, Ordering::Release);
        owner.apply_native_latency(owner.base_latency);
    }
}

/// Returns whether the GPU-gated Flip Queue pacer is currently active and healthy.
pub(super) fn active() -> bool {
    current_owner().is_some_and(|o| !o.failed.load(Ordering::Acquire) && !o.stop.load(Ordering::Acquire))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_spaces_4x_and_5x_batches_evenly() {
        let mut clock = JitterBufferClock::new();
        let batch_ns = 33_333_333i64; // 30 FPS base
        let mut t = 1_000_000_000i64;

        // Warm up 4x cadence over 8 batches (30 -> 120 FPS, target slot = 8.333 ms).
        for _ in 0..8 {
            let mut prev = 0i64;
            for i in 0..4u32 {
                let first = i == 0;
                let slot = clock.slot(first);
                let ready = if first { t + 2_000_000 } else { prev + 500_000 };
                let r = clock.plan(ready, if first { t } else { 0 }, first, 4, slot);
                prev = r.ns;
            }
            t += batch_ns;
        }
        assert!((clock.interval_ns() - 8_333_333).abs() < 200_000, "interval={}", clock.interval_ns());

        // Check a 4x batch's inter-frame gaps are ~8.33 ms each, not clumped.
        let mut flips = [0i64; 4];
        for i in 0..4u32 {
            let first = i == 0;
            let slot = clock.slot(first);
            let ready = t + 2_000_000 + i64::from(i) * 300_000;
            flips[i as usize] = clock.plan(ready, if first { t } else { 0 }, first, 4, slot).ns;
        }
        for w in flips.windows(2) {
            let gap = w[1] - w[0];
            assert!((gap - 8_333_333).abs() < 250_000, "uneven 4x gap: {gap} ns");
        }
    }

    #[test]
    fn clock_ignores_isolated_hitch_and_rescales_on_live_switch() {
        let mut clock = JitterBufferClock::new();
        let batch_ns = 33_333_333i64;
        let mut t = 1_000_000_000i64;
        for _ in 0..10 {
            let r = clock.plan(t + 1_000_000, t, true, 4, clock.slot(true));
            let mut prev = r.ns;
            for _ in 1..4 {
                prev = clock.plan(prev + 200_000, 0, false, 4, clock.slot(false)).ns;
            }
            t += batch_ns;
        }
        let steady = clock.interval_ns();

        // Single 90 ms hitch must be ignored (no cadence stretch toward 22.5 ms).
        t += 90_000_000;
        let r = clock.plan(t + 1_000_000, t, true, 4, clock.slot(true));
        assert!(r.hitch);
        assert!((clock.interval_ns() - steady).abs() < 100_000, "hitch stretched interval: {} vs {}", clock.interval_ns(), steady);

        // Live switch 4x -> 5x rescales interval from ~8.33 ms to ~6.67 ms (±4% phase lock).
        t += batch_ns;
        let r5 = clock.plan(t + 1_000_000, t, true, 5, 0);
        assert!(
            (r5.interval_ns - 6_666_667).abs() < 350_000,
            "expected ~6.67 ms after 4x->5x switch, got {} ns",
            r5.interval_ns
        );
    }

    #[test]
    fn clock_smooths_2x_with_base_jitter() {
        let mut clock = JitterBufferClock::new();
        let mut t = 1_000_000_000i64;
        // Warm up 2x at 30 FPS (33.33 ms -> 16.67 ms slots).
        for _ in 0..10 {
            let s0 = clock.slot(true);
            let r0 = clock.plan(t + 2_000_000, t, true, 2, s0);
            let s1 = clock.slot(false);
            let _r1 = clock.plan(r0.ns + 500_000, 0, false, 2, s1);
            t += 33_333_333;
        }
        let late_before = clock.late_firsts();
        // Now feed alternating ±5 ms base frame jitter (28.3 ms / 38.3 ms).
        let deltas = [28_333_333i64, 38_333_333, 29_333_333, 37_333_333, 28_333_333, 38_333_333];
        let mut flips = Vec::new();
        for &d in &deltas {
            let s0 = clock.slot(true);
            let r0 = clock.plan(t + 2_000_000, t, true, 2, s0);
            flips.push(r0.ns);
            let s1 = clock.slot(false);
            let r1 = clock.plan(r0.ns + 500_000, 0, false, 2, s1);
            flips.push(r1.ns);
            t += d;
        }
        assert_eq!(clock.late_firsts(), late_before, "2x cushion should absorb ±5 ms jitter with 0 late_firsts");
        for w in flips.windows(2) {
            let gap = w[1] - w[0];
            assert!(
                (gap - 16_666_667).abs() < 1_000_000,
                "2x flip gap drifted despite cushion: {:.2} ms",
                gap as f64 / 1e6
            );
        }
    }

    #[test]
    fn fg78_call_thunks_resolve_to_expected_rvas() {
        let decode = |rva: usize, bytes: [u8; 5]| -> usize {
            let rel = i32::from_le_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
            (rva as isize + 5 + rel as isize) as usize
        };
        assert_eq!(decode(RVA_CALL_FIRST, BYTES_CALL_FIRST), RVA_THUNK_PRESENT);
        assert_eq!(decode(RVA_CALL_EXTRA, BYTES_CALL_EXTRA), RVA_THUNK_PRESENT);
        assert_eq!(decode(RVA_CALL_REAL, BYTES_CALL_REAL), RVA_THUNK_PRESENT);
        assert_eq!(decode(RVA_THUNK_PRESENT, BYTES_THUNK_PRESENT), RVA_NATIVE_PRESENT);
        assert_eq!(decode(RVA_THUNK_PACE, BYTES_THUNK_PACE), RVA_PACE);
    }
}
