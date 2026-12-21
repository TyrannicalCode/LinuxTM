//! Resolve freedesktop icon names (from .desktop `Icon=`) to image files in the user's icon theme.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

fn base_dirs() -> Vec<PathBuf> {
    let home = crate::util::home();
    let mut v = vec![home.join(".local/share/icons"), home.join(".icons")];
    let data = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    v.extend(data.split(':').filter(|d| !d.is_empty()).map(|d| PathBuf::from(d).join("icons")));
    v.push(PathBuf::from("/var/lib/flatpak/exports/share/icons"));
    v.push(home.join(".local/share/flatpak/exports/share/icons"));
    v.push(PathBuf::from("/usr/share/icons"));
    v
}

/// Current icon theme name from desktop settings.
pub fn current_theme() -> Option<String> {
    for schema in ["org.cinnamon.desktop.interface", "org.gnome.desktop.interface", "org.mate.interface"] {
        if let Some(s) = crate::util::run_capture("gsettings", &["get", schema, "icon-theme"]) {
            let t = s.trim().trim_matches('\'').to_string();
            if !t.is_empty() {
                return Some(t);
            }
        }
    }
    let ini = std::fs::read_to_string(crate::util::config_home().join("gtk-3.0/settings.ini")).ok()?;
    ini.lines().find_map(|l| l.trim().strip_prefix("gtk-icon-theme-name").map(|r| r.trim_start_matches([' ', '=']).trim().to_string()))
}

struct Theme {
    /// (dir, preference score — lower is better)
    dirs: Vec<(PathBuf, u32)>,
}

fn score(dir: &str) -> u32 {
    // Prefer ~32–48 px raster, then scalable, then anything else.
    for (k, s) in [("32", 0), ("48", 1), ("64", 2), ("24", 3), ("scalable", 4), ("128", 5), ("256", 6), ("22", 7), ("16", 8)] {
        if dir.contains(k) {
            return s;
        }
    }
    9
}

fn load_theme(name: &str, bases: &[PathBuf], seen: &mut Vec<String>, out: &mut Vec<(PathBuf, u32)>, depth: u32) {
    if seen.iter().any(|s| s == name) || depth > 6 {
        return;
    }
    seen.push(name.to_string());
    let mut inherits = Vec::new();
    for b in bases {
        let root = b.join(name);
        let Ok(idx) = std::fs::read_to_string(root.join("index.theme")) else { continue };
        let mut local: Vec<(PathBuf, u32)> = Vec::new();
        for l in idx.lines() {
            if let Some(d) = l.strip_prefix("Directories=").or_else(|| l.strip_prefix("ScaledDirectories=")) {
                for dir in d.split(',').map(str::trim).filter(|x| x.contains("apps") || x.contains("Apps")) {
                    if dir.contains("symbolic") {
                        continue;
                    }
                    local.push((root.join(dir), score(dir) + depth * 20));
                }
            } else if let Some(i) = l.strip_prefix("Inherits=") {
                inherits.extend(i.split(',').map(|s| s.trim().to_string()));
            }
        }
        out.extend(local);
    }
    for i in inherits {
        load_theme(&i, bases, seen, out, depth + 1);
    }
}

fn theme() -> &'static Theme {
    static T: OnceLock<Theme> = OnceLock::new();
    T.get_or_init(|| {
        let bases = base_dirs();
        let mut dirs = Vec::new();
        let mut seen = Vec::new();
        if let Some(t) = current_theme() {
            load_theme(&t, &bases, &mut seen, &mut dirs, 0);
        }
        load_theme("hicolor", &bases, &mut seen, &mut dirs, 3);
        load_theme("Adwaita", &bases, &mut seen, &mut dirs, 4);
        dirs.sort_by_key(|d| d.1);
        dirs.dedup_by(|a, b| a.0 == b.0);
        Theme { dirs }
    })
}

/// Find an icon file for `name` (an icon name or absolute path). Cached.
pub fn resolve(name: &str) -> Option<PathBuf> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<PathBuf>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(v) = cache.lock().ok()?.get(name) {
        return v.clone();
    }
    let r = lookup(name);
    if let Ok(mut c) = cache.lock() {
        c.insert(name.to_string(), r.clone());
    }
    r
}

fn lookup(name: &str) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    let p = Path::new(name);
    if p.is_absolute() {
        return p.is_file().then(|| p.to_path_buf());
    }
    for (dir, _) in &theme().dirs {
        for ext in ["png", "svg"] {
            let f = dir.join(format!("{name}.{ext}"));
            if f.is_file() {
                return Some(f);
            }
        }
    }
    for ext in ["png", "svg", "xpm"] {
        let f = PathBuf::from(format!("/usr/share/pixmaps/{name}.{ext}"));
        if f.is_file() && ext != "xpm" {
            return Some(f);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn missing_and_absolute() {
        assert!(super::resolve("").is_none());
        assert!(super::resolve("definitely-not-an-icon-xyz").is_none());
        assert!(super::resolve("/nonexistent/icon.png").is_none());
    }
}
