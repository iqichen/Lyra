use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, UNIX_EPOCH};

use crate::models::FontOption;

const MAX_FONT_FILE_BYTES: u64 = 64 * 1024 * 1024; // 64 MiB safety cap
const DEFAULT_FONT_FILENAME: &str = "钉钉进步体.ttf";
const DEFAULT_FONT_BYTES: &[u8] = include_bytes!("../../fonts/钉钉进步体.ttf");

/// Seeds the bundled default font into `dir` when the folder has no font files yet,
/// so a single portable `Lyra.exe` ships with a crisp default lyric typeface out of the box.
fn ensure_default_font(dir: &Path) {
    let has_any_font = fs::read_dir(dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|entry| {
            entry.path().is_file()
                && entry
                    .path()
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| detect_font_format(&e.to_ascii_lowercase()).is_some())
                    .unwrap_or(false)
        });
    if !has_any_font {
        let target = dir.join(DEFAULT_FONT_FILENAME);
        let _ = fs::write(target, DEFAULT_FONT_BYTES);
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedFontFile {
    pub option: FontOption,
    pub path: PathBuf,
    pub mime: &'static str,
}

/// Resolves the portable `fonts/` folder right next to `Lyra.exe` (or project root in dev).
pub fn resolve_fonts_dir() -> PathBuf {
    #[cfg(debug_assertions)]
    {
        let dev_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("fonts");
        let _ = fs::create_dir_all(&dev_dir);
        ensure_default_font(&dev_dir);
        dev_dir
    }

    #[cfg(not(debug_assertions))]
    {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                let dir = parent.join("fonts");
                let _ = fs::create_dir_all(&dir);
                ensure_default_font(&dir);
                return dir;
            }
        }
        let fallback = PathBuf::from("fonts");
        let _ = fs::create_dir_all(&fallback);
        ensure_default_font(&fallback);
        fallback
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn detect_font_format(ext_lower: &str) -> Option<(&'static str, &'static str)> {
    match ext_lower {
        "ttf" => Some(("ttf", "font/ttf")),
        "otf" => Some(("otf", "font/otf")),
        "woff" => Some(("woff", "font/woff")),
        "woff2" => Some(("woff2", "font/woff2")),
        _ => None,
    }
}

fn has_valid_font_magic(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut hdr = [0u8; 4];
    if f.read_exact(&mut hdr).is_err() {
        return false;
    }
    matches!(
        &hdr,
        [0x00, 0x01, 0x00, 0x00] // TrueType
            | b"OTTO"            // OpenType CFF
            | b"true"            // Apple TrueType
            | b"ttcf"            // TrueType Collection
            | b"wOFF"            // WOFF 1
            | b"wOF2"            // WOFF 2
    )
}

/// Thread-safe registry of all local font files inside `<Lyra>/fonts/`.
/// Keeps only lightweight metadata + validated paths in memory; font bytes are streamed on demand
/// via Tauri's asynchronous `lyrafont://` custom URI protocol.
#[derive(Clone)]
pub struct FontRegistry {
    dir: PathBuf,
    entries: Arc<RwLock<Vec<ResolvedFontFile>>>,
    by_id: Arc<RwLock<HashMap<String, ResolvedFontFile>>>,
}

impl FontRegistry {
    pub fn new() -> Self {
        let dir = resolve_fonts_dir();
        let reg = Self {
            dir,
            entries: Arc::new(RwLock::new(Vec::new())),
            by_id: Arc::new(RwLock::new(HashMap::new())),
        };
        let _ = reg.refresh();
        reg
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn list(&self) -> Vec<FontOption> {
        self.entries
            .read()
            .unwrap()
            .iter()
            .map(|e| e.option.clone())
            .collect()
    }

    pub fn get_by_id(&self, id: &str) -> Option<ResolvedFontFile> {
        self.by_id.read().unwrap().get(id).cloned()
    }

    /// Resolves a saved font ID (or legacy name/label) to a valid registered font ID, if any exist.
    pub fn resolve_valid_id(&self, wanted: &str) -> Option<String> {
        let list = self.entries.read().unwrap();
        if list.is_empty() {
            return None;
        }
        if let Some(found) = list.iter().find(|e| e.option.id == wanted) {
            return Some(found.option.id.clone());
        }
        // Seamless one-time migration from older built-in string IDs to local files in `fonts/`
        let legacy_label = match wanted {
            "lxgw-marker-gothic" => Some("霞鹜漫黑"),
            "dingtalk" => Some("钉钉进步体"),
            "maoken-sans" => Some("猫啃什锦黑"),
            "maru-975" => Some("975圆体"),
            "maoken-zhuyuan" => Some("猫啃珠圆体"),
            "yozai-light" => Some("悠哉细体"),
            _ => None,
        };
        if let Some(lbl) = legacy_label {
            if let Some(found) = list.iter().find(|e| e.option.label == lbl) {
                return Some(found.option.id.clone());
            }
        }
        Some(list[0].option.id.clone())
    }

    /// Rescans `fonts/` directory and returns `true` if the catalog changed.
    pub fn refresh(&self) -> bool {
        let mut next: Vec<ResolvedFontFile> = Vec::new();
        let canonical_root = fs::canonicalize(&self.dir).unwrap_or_else(|_| self.dir.clone());

        if let Ok(rd) = fs::read_dir(&self.dir) {
            for entry in rd.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                let size = meta.len();
                if !(128..=MAX_FONT_FILE_BYTES).contains(&size) {
                    continue;
                }
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|e| e.to_ascii_lowercase())
                    .unwrap_or_default();
                let Some((format, mime)) = detect_font_format(&ext) else {
                    continue;
                };
                // Enforce containment inside `fonts/`
                let canonical = match fs::canonicalize(&path) {
                    Ok(c) if c.starts_with(&canonical_root) => c,
                    _ => continue,
                };
                if !has_valid_font_magic(&canonical) {
                    continue;
                }

                let file_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(file_name)
                    .trim();
                if stem.is_empty() {
                    continue;
                }

                let hash = fnv1a_64(file_name.to_ascii_lowercase().as_bytes());
                let hex = format!("{:012x}", hash & 0x0000_FFFF_FFFF_FFFF);
                let id = format!("f{hex}");
                let family = format!("LyraFont_{hex}");
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let revision = format!("{mtime}-{size}");

                next.push(ResolvedFontFile {
                    option: FontOption {
                        id,
                        label: stem.to_string(),
                        family,
                        format: format.to_string(),
                        revision,
                    },
                    path: canonical,
                    mime,
                });
            }
        }

        next.sort_by(|a, b| a.option.label.cmp(&b.option.label));

        let changed = {
            let cur = self.entries.read().unwrap();
            cur.len() != next.len()
                || cur
                    .iter()
                    .zip(next.iter())
                    .any(|(a, b)| a.option != b.option)
        };

        if changed {
            let mut map = HashMap::with_capacity(next.len());
            for item in &next {
                map.insert(item.option.id.clone(), item.clone());
            }
            *self.entries.write().unwrap() = next;
            *self.by_id.write().unwrap() = map;
        }
        changed
    }

    /// Reads the validated font file bytes for a protocol request path segment (`<id>__<revision>` or `<id>`).
    pub fn read_font_bytes(&self, request_segment: &str) -> Option<(Vec<u8>, &'static str)> {
        let clean = request_segment.trim_matches('/');
        let id = clean.split("__").next().unwrap_or(clean);
        let entry = self.get_by_id(id)?;
        let meta = fs::metadata(&entry.path).ok()?;
        if meta.len() > MAX_FONT_FILE_BYTES {
            return None;
        }
        let bytes = fs::read(&entry.path).ok()?;
        Some((bytes, entry.mime))
    }

    /// Spawns a zero-CPU Windows native directory watcher (`FindFirstChangeNotificationW`)
    /// with 350ms settle debounce so dropping/removing font files refreshes Lyra without restart.
    pub fn spawn_watcher<F>(&self, on_change: F)
    where
        F: Fn() + Send + 'static,
    {
        #[cfg(windows)]
        {
            use windows::core::PCWSTR;
            use windows::Win32::Foundation::WAIT_OBJECT_0;
            use windows::Win32::Storage::FileSystem::{
                FindCloseChangeNotification, FindFirstChangeNotificationW,
                FindNextChangeNotification, FILE_NOTIFY_CHANGE_FILE_NAME,
                FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE,
            };
            use windows::Win32::System::Threading::WaitForSingleObject;

            let reg = self.clone();
            let dir = self.dir.clone();
            std::thread::Builder::new()
                .name("lyra-font-watcher".into())
                .spawn(move || unsafe {
                    let wide: Vec<u16> = dir
                        .as_os_str()
                        .to_string_lossy()
                        .encode_utf16()
                        .chain(std::iter::once(0))
                        .collect();
                    let flags = FILE_NOTIFY_CHANGE_FILE_NAME
                        | FILE_NOTIFY_CHANGE_SIZE
                        | FILE_NOTIFY_CHANGE_LAST_WRITE;
                    let Ok(handle) =
                        FindFirstChangeNotificationW(PCWSTR(wide.as_ptr()), false, flags)
                    else {
                        return;
                    };
                    if handle.is_invalid() {
                        return;
                    }
                    loop {
                        let wait = WaitForSingleObject(handle, u32::MAX);
                        if wait != WAIT_OBJECT_0 {
                            break;
                        }
                        // Debounce large font copies (20MB files trigger multiple write events)
                        std::thread::sleep(Duration::from_millis(380));
                        while WaitForSingleObject(handle, 0) == WAIT_OBJECT_0 {
                            if FindNextChangeNotification(handle).is_err() {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(180));
                        }
                        if reg.refresh() {
                            on_change();
                        }
                        if FindNextChangeNotification(handle).is_err() {
                            break;
                        }
                    }
                    let _ = FindCloseChangeNotification(handle);
                })
                .ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_local_fonts_directory_cleanly() {
        let reg = FontRegistry::new();
        let list = reg.list();
        // Project fonts/ folder contains our 6 offline fonts
        assert!(!list.is_empty(), "expected fonts in Lyra/fonts/");
        for f in &list {
            assert!(f.id.starts_with('f'));
            assert!(f.family.starts_with("LyraFont_"));
            assert!(!f.label.is_empty());
        }
    }
}
