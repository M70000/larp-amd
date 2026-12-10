//! Shared native mod discovery, priority load order (`mods.ini`), enable/disable
//! state, conflict detection, and runtime status reporting for Aetos (`larp.exe`,
//! the Launcher `Mods` tab, and the in-game `F10 -> Mods` tab).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Plugin host DLLs that load every `.asi` beside themselves (`larpcity/larp` #2741).
pub const ASI_HOSTS: &[&str] = &["vicehook.dll"];

/// Runtime load outcome recorded at startup for one mod entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadStatus {
    Pending,
    Loaded,
    Disabled,
    ManagedByHost(String),
    Failed(u32),
}

/// One discovered mod entry in priority order (index 0 = highest priority).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModEntry {
    pub priority: usize,
    pub file_name: String,
    pub display_name: String,
    pub path: PathBuf,
    pub folder_label: String,
    pub enabled: bool,
    pub is_asi: bool,
    pub managed_by: Option<String>,
    pub status: LoadStatus,
    pub conflicts: Vec<String>,
}

/// One line parsed from `mods.ini`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModConfigLine {
    pub file_name: String,
    pub enabled: bool,
}

static RUNTIME_STATUS: OnceLock<Mutex<HashMap<String, LoadStatus>>> = OnceLock::new();

fn status_map() -> &'static Mutex<HashMap<String, LoadStatus>> {
    RUNTIME_STATUS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Records the startup load outcome of `file_name` (ASCII case-insensitive).
pub fn record_status(file_name: &str, status: LoadStatus) {
    let key = file_name.to_ascii_lowercase();
    status_map().lock().unwrap_or_else(|e| e.into_inner()).insert(key, status);
}

/// Returns the runtime root directory (parent of `bin\` when `larp.exe` sits in `bin\`).
pub fn runtime_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let bin_dir = exe.parent()?;
    if bin_dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("bin")) {
        bin_dir.parent().map(Path::to_path_buf)
    } else {
        Some(bin_dir.to_path_buf())
    }
}

/// Standard mod search folders in priority search order, paired with short display labels.
pub fn search_dirs() -> Vec<(PathBuf, &'static str)> {
    let mut dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(bin_dir) = exe.parent()
    {
        if let Some(root) = bin_dir.parent()
            && bin_dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("bin"))
        {
            dirs.push((root.join("mods"), "mods\\"));
        }
        dirs.push((bin_dir.join("mods"), "bin\\mods\\"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        dirs.push((local.join("larp").join("mods"), "%LOCALAPPDATA%\\larp\\mods\\"));
    }
    dirs
}

/// Path to `<root>\mods.ini` (shared with the Aetos Launcher).
pub fn config_path() -> Option<PathBuf> {
    Some(runtime_root()?.join("mods.ini"))
}

/// Parses `mods.ini` lines (`enabled = Foo.dll` / `disabled = Bar.asi`).
pub fn parse_config(text: &str) -> Vec<ModConfigLine> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for raw in text.lines() {
        let line = raw.trim_start_matches('\u{FEFF}').trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((lhs, rhs)) = line.split_once('=') else { continue };
        let flag = lhs.trim();
        let name = rhs.trim();
        if name.is_empty() {
            continue;
        }
        let enabled = match flag.to_ascii_lowercase().as_str() {
            "enabled" | "on" | "1" | "true" => true,
            "disabled" | "off" | "0" | "false" => false,
            _ => continue,
        };
        if seen.insert(name.to_ascii_lowercase()) {
            out.push(ModConfigLine {
                file_name: name.to_owned(),
                enabled,
            });
        }
    }
    out
}

/// Loads `mods.ini` if present, falling back to `data\disabled-mods.txt` for compatibility.
pub fn load_config() -> Vec<ModConfigLine> {
    if let Some(path) = config_path()
        && let Ok(text) = std::fs::read_to_string(&path)
    {
        return parse_config(&text);
    }
    // Compatibility fallback: PR #3411 `disabled-mods.txt` in data folder.
    let mut out = Vec::new();
    if let Some(root) = runtime_root() {
        let legacy = root.join("data").join("disabled-mods.txt");
        if let Ok(text) = std::fs::read_to_string(legacy) {
            for line in text.lines() {
                let name = line.trim_start_matches('\u{FEFF}').trim();
                if !name.is_empty() && !name.starts_with('#') && !name.starts_with(';') {
                    out.push(ModConfigLine {
                        file_name: name.to_owned(),
                        enabled: false,
                    });
                }
            }
        }
    }
    out
}

fn has_mod_ext(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("dll") || e.eq_ignore_ascii_case("asi"))
}

/// Checks PE header machine type: returns `Some(false)` when clearly 32-bit x86 (unsupported).
fn is_pe_x64(path: &Path) -> Option<bool> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let mut dos = [0u8; 64];
    f.read_exact(&mut dos).ok()?;
    if &dos[0..2] != b"MZ" {
        return None;
    }
    let pe_off = u32::from_le_bytes([dos[60], dos[61], dos[62], dos[63]]);
    f.seek(SeekFrom::Start(u64::from(pe_off))).ok()?;
    let mut pe = [0u8; 6];
    f.read_exact(&mut pe).ok()?;
    if &pe[0..4] != b"PE\0\0" {
        return None;
    }
    let machine = u16::from_le_bytes([pe[4], pe[5]]);
    Some(machine == 0x8664)
}

/// Discovers all installed mods across `dirs`, ordered by `config` priority
/// (new mods appended alphabetically at the bottom as enabled), with duplicate,
/// stem, architecture, and ASI-host conflict detection.
pub fn discover_in(dirs: &[(PathBuf, &'static str)], config: &[ModConfigLine]) -> Vec<ModEntry> {
    let mut primary: HashMap<String, (PathBuf, &'static str)> = HashMap::new();
    let mut duplicates: HashMap<String, Vec<&'static str>> = HashMap::new();
    let mut folder_hosts: HashMap<PathBuf, String> = HashMap::new();

    for (dir, label) in dirs {
        let Ok(rd) = std::fs::read_dir(dir) else { continue };
        let mut files: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file() && has_mod_ext(p))
            .collect();
        files.sort();
        for path in files {
            let Some(fname) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                continue;
            };
            let key = fname.to_ascii_lowercase();
            if primary.contains_key(&key) {
                duplicates.entry(key).or_default().push(label);
            } else {
                if ASI_HOSTS.contains(&key.as_str()) {
                    folder_hosts.insert(dir.clone(), fname.clone());
                }
                primary.insert(key, (path, label));
            }
        }
    }

    // Order by config first, then append newly discovered mods alphabetically.
    let mut ordered_keys: Vec<(String, bool)> = Vec::new();
    let mut placed = HashSet::new();
    for item in config {
        let key = item.file_name.to_ascii_lowercase();
        if primary.contains_key(&key) && placed.insert(key.clone()) {
            ordered_keys.push((key, item.enabled));
        }
    }
    let mut extras: Vec<String> = primary
        .keys()
        .filter(|k| !placed.contains(*k))
        .cloned()
        .collect();
    extras.sort();
    for key in extras {
        ordered_keys.push((key, true));
    }

    // Check enabled state of any ASI host per directory.
    let enabled_map: HashMap<&str, bool> = ordered_keys.iter().map(|(k, e)| (k.as_str(), *e)).collect();
    // Stem map for detecting `Foo.dll` + `Foo.asi` collisions.
    let mut stems: HashMap<String, Vec<String>> = HashMap::new();
    for (key, _) in &ordered_keys {
        if let Some((path, _)) = primary.get(key)
            && let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase())
        {
            stems.entry(stem).or_default().push(key.clone());
        }
    }

    let statuses = status_map().lock().unwrap_or_else(|e| e.into_inner()).clone();

    let mut entries = Vec::with_capacity(ordered_keys.len());
    for (idx, (key, enabled)) in ordered_keys.iter().enumerate() {
        let (path, label) = &primary[key];
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| key.clone());
        let display_name = path
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| file_name.clone());
        let is_asi = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("asi"));
        let managed_by = if is_asi {
            path.parent()
                .and_then(|dir| folder_hosts.get(dir))
                .filter(|host| enabled_map.get(host.to_ascii_lowercase().as_str()).copied().unwrap_or(false))
                .cloned()
        } else {
            None
        };

        let mut conflicts = Vec::new();
        if let Some(dups) = duplicates.get(key) {
            conflicts.push(format!("Duplicate in {} (shadowed by {})", dups.join(", "), label));
        }
        if let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase())
            && let Some(peers) = stems.get(&stem)
            && peers.len() > 1
        {
            let others: Vec<&str> = peers.iter().filter(|p| *p != key).map(String::as_str).collect();
            conflicts.push(format!("Same stem as {}", others.join(", ")));
        }
        if is_pe_x64(path) == Some(false) {
            conflicts.push("32-bit x86 binary (Aetos requires x64)".to_owned());
        }

        let status = statuses.get(key).cloned().unwrap_or_else(|| {
            if !enabled {
                LoadStatus::Disabled
            } else if let Some(host) = &managed_by {
                LoadStatus::ManagedByHost(host.clone())
            } else {
                LoadStatus::Pending
            }
        });

        entries.push(ModEntry {
            priority: idx + 1,
            file_name,
            display_name,
            path: path.clone(),
            folder_label: (*label).to_owned(),
            enabled: *enabled,
            is_asi,
            managed_by,
            status,
            conflicts,
        });
    }
    entries
}

/// Discovers installed mods from the standard directories using `mods.ini`.
pub fn discover() -> Vec<ModEntry> {
    let dirs = search_dirs();
    let cfg = load_config();
    discover_in(&dirs, &cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_priority_and_enabled_flags_in_order() {
        let cfg = parse_config(
            "\u{FEFF}; comment\n\
             enabled = ViceHook.dll\n\
             disabled = Old.asi\n\
             enabled = Achievements.dll\n\
             enabled = vicehook.dll\n",
        );
        assert_eq!(
            cfg,
            vec![
                ModConfigLine { file_name: "ViceHook.dll".into(), enabled: true },
                ModConfigLine { file_name: "Old.asi".into(), enabled: false },
                ModConfigLine { file_name: "Achievements.dll".into(), enabled: true },
            ]
        );
    }

    #[test]
    fn discovers_priority_order_duplicates_and_vicehook_delegation() {
        let base = std::env::temp_dir().join(format!("aetos_mods_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let d1 = base.join("mods");
        let d2 = base.join("bin_mods");
        std::fs::create_dir_all(&d1).unwrap();
        std::fs::create_dir_all(&d2).unwrap();
        std::fs::write(d1.join("Achievements.dll"), b"x").unwrap();
        std::fs::write(d1.join("ViceHook.dll"), b"x").unwrap();
        std::fs::write(d1.join("Trainer.asi"), b"x").unwrap();
        std::fs::write(d2.join("Achievements.dll"), b"x").unwrap();

        let cfg = parse_config("enabled = Achievements.dll\nenabled = ViceHook.dll\ndisabled = Trainer.asi\n");
        let list = discover_in(&[(d1.clone(), "mods\\"), (d2.clone(), "bin\\mods\\")], &cfg);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].file_name, "Achievements.dll");
        assert_eq!(list[0].priority, 1);
        assert!(!list[0].conflicts.is_empty());
        assert_eq!(list[1].file_name, "ViceHook.dll");
        assert_eq!(list[2].file_name, "Trainer.asi");
        assert!(!list[2].enabled);
        assert_eq!(list[2].managed_by.as_deref(), Some("ViceHook.dll"));

        let _ = std::fs::remove_dir_all(&base);
    }
}
