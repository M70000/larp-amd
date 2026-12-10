//! Native mod DLL/ASI loader, ViceHook `.asi` delegation (`larpcity/larp` #2741),
//! `mods.ini` priority & enable/disable support, delay-loaded `winmm.dll` proxy,
//! and MFG Unlocker loader for Aetos (`larp.exe`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use larp_core::mods::{ASI_HOSTS, LoadStatus};

static MFG_LOADED: AtomicBool = AtomicBool::new(false);
static WINMM_PROXY: OnceLock<PathBuf> = OnceLock::new();

#[allow(dead_code)]
pub fn mfg_loaded() -> bool {
    MFG_LOADED.load(Ordering::Relaxed)
}

#[cfg(windows)]
fn load_library(path: &Path) -> Result<(), u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    // SAFETY: NUL-terminated UTF-16 path.
    let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
    if handle.is_null() {
        Err(unsafe { GetLastError() })
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn load_library(_path: &Path) -> Result<(), u32> {
    Err(0)
}

fn find_mfg_dll() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("LARP_MFG_UNLOCKER_DLL")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        return Some(explicit);
    }
    let enabled = std::env::var("LARP_MFG_UNLOCKER").is_ok_and(|v| v.trim() == "1");
    if !enabled {
        return None;
    }
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin_dir) = exe.parent()
    {
        candidates.push(bin_dir.join("mfg").join("winmm.dll"));
        if let Some(root) = bin_dir.parent() {
            candidates.push(root.join("mfg").join("winmm.dll"));
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        candidates.push(local.join("larp").join("mfg").join("winmm.dll"));
        candidates.push(local.join("darner").join("mfg").join("winmm.dll"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Loads MFG Unlocker before D3D12 / Streamline initialization when requested.
pub fn load_mfg() {
    let Some(dll) = find_mfg_dll() else {
        if std::env::var("LARP_MFG_UNLOCKER").is_ok_and(|v| v.trim() == "1") {
            tracing::warn!(
                "LARP_MFG_UNLOCKER=1 set, but winmm.dll was not found in mfg\\, %LOCALAPPDATA%\\larp\\mfg\\, or %LOCALAPPDATA%\\darner\\mfg\\"
            );
        }
        return;
    };
    match load_library(&dll) {
        Ok(()) => {
            MFG_LOADED.store(true, Ordering::Relaxed);
            tracing::info!(path = %dll.display(), "MFG Unlocker loaded (Backspace opens its menu)");
            eprintln!("MFG Unlocker loaded ({}). Backspace opens its menu.", dll.display());
        }
        Err(code) => {
            tracing::warn!(path = %dll.display(), error = code, "MFG Unlocker failed to load");
            eprintln!("MFG Unlocker did not load (Windows error {code}): running without it.");
        }
    }
}

/// Loads (or finds) `winmm.dll` (proxy beside `larp.exe` or Windows' own),
/// delayed until `LARP_HOST_NAME` is active (`larpcity/larp`).
#[cfg(windows)]
fn load_winmm(host_name: Option<&str>) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW, LoadLibraryW};
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    if mfg_loaded() {
        return;
    }
    let wide = |s: &std::ffi::OsStr| -> Vec<u16> { s.encode_wide().chain(Some(0)).collect() };
    let beside = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join("winmm.dll")))
        .filter(|p| p.is_file());
    let name = wide("winmm.dll".as_ref());
    // SAFETY: NUL-terminated UTF-16 module name.
    let mut module = unsafe { GetModuleHandleW(name.as_ptr()) };
    if module.is_null() {
        let target = beside.as_ref().map_or(name, |p| wide(p.as_os_str()));
        // SAFETY: NUL-terminated path or name.
        module = unsafe { LoadLibraryW(target.as_ptr()) };
    }
    if module.is_null() {
        return;
    }
    let mut path = [0u16; 520];
    // SAFETY: valid buffer and length.
    let n = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) };
    let path = String::from_utf16_lossy(&path[..n as usize]);
    let mut system = [0u16; 260];
    let sn = unsafe { GetSystemDirectoryW(system.as_mut_ptr(), system.len() as u32) };
    let system = String::from_utf16_lossy(&system[..sn as usize]).to_ascii_lowercase();
    if !path.to_ascii_lowercase().starts_with(&system) {
        let _ = WINMM_PROXY.set(PathBuf::from(&path));
        let host = host_name.map_or("real name".to_owned(), |n| format!("shown as {n}"));
        tracing::info!(path = %path, host = %host, "winmm.dll proxy loaded");
    }
}

#[cfg(not(windows))]
fn load_winmm(_host_name: Option<&str>) {}

/// Loads enabled `.dll` and `.asi` mods in exact `mods.ini` priority order,
/// leaving `.asi` files beside a successfully loaded `ViceHook.dll` to ViceHook
/// (`larpcity/larp` #2741) and recording live status for the F10 Mods tab.
pub fn load_mods() {
    let entries = larp_core::mods::discover();
    if std::env::var("LARP_NO_MODS").is_ok_and(|v| v.trim() == "1") {
        for e in &entries {
            larp_core::mods::record_status(&e.file_name, LoadStatus::Disabled);
        }
        return;
    }

    // Track folders where an enabled ASI host (e.g. ViceHook.dll) exists & whether it loaded.
    let mut host_dirs_enabled: HashSet<PathBuf> = HashSet::new();
    let mut host_dirs_loaded: HashSet<PathBuf> = HashSet::new();
    let mut deferred_asis: Vec<larp_core::mods::ModEntry> = Vec::new();

    for e in &entries {
        if e.enabled
            && ASI_HOSTS.contains(&e.file_name.to_ascii_lowercase().as_str())
            && let Some(dir) = e.path.parent()
        {
            host_dirs_enabled.insert(dir.to_path_buf());
        }
    }

    for e in entries {
        if !e.enabled {
            larp_core::mods::record_status(&e.file_name, LoadStatus::Disabled);
            tracing::info!(mod_name = %e.display_name, file = %e.file_name, "mod disabled via mods.ini");
            continue;
        }
        // Defer `.asi` files that sit beside an enabled ASI host until after the host loads.
        if e.is_asi
            && e.path.parent().is_some_and(|dir| host_dirs_enabled.contains(dir))
        {
            deferred_asis.push(e);
            continue;
        }
        let is_host = ASI_HOSTS.contains(&e.file_name.to_ascii_lowercase().as_str());
        match load_library(&e.path) {
            Ok(()) => {
                if is_host && let Some(dir) = e.path.parent() {
                    host_dirs_loaded.insert(dir.to_path_buf());
                }
                larp_core::mods::record_status(&e.file_name, LoadStatus::Loaded);
                tracing::info!(priority = e.priority, mod_name = %e.display_name, path = %e.path.display(), "mod loaded");
                eprintln!("Mod #{} {} loaded ({}).", e.priority, e.display_name, e.path.display());
            }
            Err(code) => {
                larp_core::mods::record_status(&e.file_name, LoadStatus::Failed(code));
                tracing::warn!(priority = e.priority, mod_name = %e.display_name, path = %e.path.display(), error = code, "mod failed to load");
                eprintln!("Mod #{} {} did not load (Windows error {code}): running without it.", e.priority, e.display_name);
            }
        }
    }

    for asi in deferred_asis {
        if asi.path.parent().is_some_and(|dir| host_dirs_loaded.contains(dir)) {
            let host = asi.managed_by.clone().unwrap_or_else(|| "ViceHook.dll".to_owned());
            larp_core::mods::record_status(&asi.file_name, LoadStatus::ManagedByHost(host.clone()));
            tracing::info!(mod_name = %asi.display_name, host = %host, "mod left to its plugin host");
            eprintln!("Mod {} left to {host} (loads .asi beside it).", asi.display_name);
        } else {
            match load_library(&asi.path) {
                Ok(()) => {
                    larp_core::mods::record_status(&asi.file_name, LoadStatus::Loaded);
                    tracing::info!(priority = asi.priority, mod_name = %asi.display_name, path = %asi.path.display(), "mod loaded (fallback)");
                    eprintln!("Mod #{} {} loaded ({}).", asi.priority, asi.display_name, asi.path.display());
                }
                Err(code) => {
                    larp_core::mods::record_status(&asi.file_name, LoadStatus::Failed(code));
                    tracing::warn!(priority = asi.priority, mod_name = %asi.display_name, path = %asi.path.display(), error = code, "mod failed to load");
                    eprintln!("Mod #{} {} did not load (Windows error {code}).", asi.priority, asi.display_name);
                }
            }
        }
    }
}

/// Loads MFG Unlocker, delay-loaded `winmm.dll` proxy, and `mods\` while
/// `LARP_HOST_NAME` is active, then restores the real process module name.
pub fn load_all(host: crate::host_name::Guard) {
    load_mfg();
    load_winmm(host.shown_as());
    load_mods();
    drop(host);
}
