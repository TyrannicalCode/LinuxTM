//! Which package an executable belongs to, and who publishes it.
//!
//! Lookups run on a background thread in batches (one `dpkg-query`/`rpm`/`pacman` call per
//! batch); the UI calls [`lookup`], which never blocks and returns None until the answer is in.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PkgInfo {
    pub package: String,
    pub publisher: Option<String>,
    pub version: Option<String>,
}

struct Resolver {
    cache: Mutex<HashMap<PathBuf, Option<PkgInfo>>>,
    pending: Mutex<HashSet<PathBuf>>,
    tx: Mutex<Sender<PathBuf>>,
}

fn resolver() -> &'static Resolver {
    static R: OnceLock<Resolver> = OnceLock::new();
    R.get_or_init(|| {
        let (tx, rx) = channel::<PathBuf>();
        std::thread::Builder::new()
            .name("linuxtm-packages".into())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    std::thread::sleep(Duration::from_millis(300));
                    let mut batch = vec![first];
                    batch.extend(rx.try_iter().take(400));
                    let found = resolve_batch(&batch);
                    let r = resolver();
                    if let (Ok(mut c), Ok(mut p)) = (r.cache.lock(), r.pending.lock()) {
                        for path in batch {
                            p.remove(&path);
                            let v = found.get(&path).cloned();
                            c.insert(path, v);
                        }
                    }
                }
            })
            .ok();
        Resolver { cache: Mutex::new(HashMap::new()), pending: Mutex::new(HashSet::new()), tx: Mutex::new(tx) }
    })
}

/// Package of a process: flatpak/snap from its cgroup unit, else the package owning its executable.
pub fn for_process(exe: Option<&Path>, cgroup_unit: Option<&str>) -> Option<PkgInfo> {
    if let Some(p) = cgroup_unit.and_then(sandbox_package) {
        return Some(p);
    }
    lookup(exe?)
}

/// Non-blocking: cached answer, or None while the lookup is queued.
pub fn lookup(exe: &Path) -> Option<PkgInfo> {
    let r = resolver();
    if let Some(v) = r.cache.lock().ok()?.get(exe) {
        return v.clone();
    }
    let mut pending = r.pending.lock().ok()?;
    if pending.insert(exe.to_path_buf()) {
        let _ = r.tx.lock().ok()?.send(exe.to_path_buf());
    }
    None
}

/// Blocking: the packages owning `paths`, from the cache or looked up in one batch.
pub fn lookup_all(paths: &[PathBuf]) -> HashMap<PathBuf, PkgInfo> {
    let r = resolver();
    let cached = |p: &PathBuf| r.cache.lock().ok().and_then(|c| c.get(p).cloned());
    let missing: Vec<PathBuf> = paths.iter().filter(|p| cached(p).is_none()).cloned().collect();
    if !missing.is_empty() {
        let found = resolve_batch(&missing);
        if let Ok(mut c) = r.cache.lock() {
            c.extend(missing.into_iter().map(|p| (p.clone(), found.get(&p).cloned())));
        }
    }
    paths.iter().filter_map(|p| Some((p.clone(), cached(p)??))).collect()
}

/// "app-flatpak-org.mozilla.firefox-1234.scope" / "snap.firefox.firefox-ab12.scope".
pub fn sandbox_package(unit: &str) -> Option<PkgInfo> {
    if let Some(rest) = unit.strip_prefix("app-flatpak-") {
        let id = rest.trim_end_matches(".scope");
        let id = id.rsplit_once('-').map(|(a, _)| a).unwrap_or(id);
        return Some(PkgInfo { package: format!("{id} (Flatpak)"), ..Default::default() });
    }
    if let Some(rest) = unit.strip_prefix("snap.") {
        let name = rest.split('.').next()?;
        return Some(PkgInfo { package: format!("{name} (Snap)"), ..Default::default() });
    }
    None
}

fn stdout_of(cmd: &str, args: &[String]) -> String {
    std::process::Command::new(cmd)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// With merged /usr, packages may list /bin/x while the process runs /usr/bin/x (or the reverse).
fn alt_path(p: &Path) -> Option<PathBuf> {
    let s = p.to_str()?;
    if let Some(r) = s.strip_prefix("/usr") {
        Some(PathBuf::from(r))
    } else if s.starts_with("/bin/") || s.starts_with("/sbin/") || s.starts_with("/lib") {
        Some(PathBuf::from(format!("/usr{s}")))
    } else {
        None
    }
}

fn resolve_batch(paths: &[PathBuf]) -> HashMap<PathBuf, PkgInfo> {
    let mut out = HashMap::new();
    let mut query: Vec<String> = Vec::new();
    for p in paths {
        query.push(p.display().to_string());
        if let Some(a) = alt_path(p) {
            query.push(a.display().to_string());
        }
    }
    let have = |c: &str| crate::util::which(c).is_some();
    if have("dpkg-query") {
        let mut args = vec!["-S".to_string()];
        args.extend(query);
        let owners = parse_dpkg_s(&stdout_of("dpkg-query", &args));
        let pkgs: Vec<String> = owners.values().cloned().collect::<HashSet<_>>().into_iter().collect();
        let maint = if pkgs.is_empty() {
            HashMap::new()
        } else {
            let mut a = vec!["-W".to_string(), "-f".to_string(), "${Package}\\t${Version}\\t${Maintainer}\\n".to_string()];
            a.extend(pkgs);
            parse_tab_pairs(&stdout_of("dpkg-query", &a))
        };
        for p in paths {
            let pkg = owners.get(p).or_else(|| alt_path(p).and_then(|a| owners.get(&a)));
            if let Some(pkg) = pkg {
                let (version, publisher) = maint.get(pkg).and_then(|m| m.split_once('\t')).map(|(v, m)| (v.to_string(), publisher_name(m))).unzip();
                out.insert(p.clone(), PkgInfo { package: pkg.clone(), publisher, version });
            }
        }
    } else if have("rpm") {
        for p in paths {
            let s = stdout_of("rpm", &["-qf".into(), "--qf".into(), "%{NAME}\\t%{VERSION}-%{RELEASE}\\t%{VENDOR}\\n".into(), p.display().to_string()]);
            if let Some((name, (version, vendor))) = s.lines().next().and_then(|l| l.split_once('\t')).and_then(|(n, r)| Some((n, r.split_once('\t')?))) {
                if !name.contains(' ') {
                    let vendor = (vendor != "(none)").then(|| vendor.to_string());
                    out.insert(p.clone(), PkgInfo { package: name.into(), publisher: vendor, version: Some(version.into()) });
                }
            }
        }
    } else if have("pacman") {
        let mut args = vec!["-Qo".to_string()];
        args.extend(paths.iter().map(|p| p.display().to_string()));
        for l in stdout_of("pacman", &args).lines() {
            // "/usr/bin/bash is owned by bash 5.2.026-2"
            if let Some((path, rest)) = l.split_once(" is owned by ") {
                let mut t = rest.split_whitespace();
                if let Some(pkg) = t.next() {
                    let version = t.next().map(str::to_string);
                    let desc = version.as_ref().and_then(|v| std::fs::read_to_string(format!("/var/lib/pacman/local/{pkg}-{v}/desc")).ok());
                    out.insert(PathBuf::from(path), PkgInfo { package: pkg.into(), publisher: desc.as_deref().and_then(parse_pacman_packager), version });
                }
            }
        }
    }
    out
}

/// `dpkg-query -S` lines: "pkg1, pkg2: /path" or "pkg:amd64: /path". Diversions are skipped.
pub fn parse_dpkg_s(s: &str) -> HashMap<PathBuf, String> {
    let mut m = HashMap::new();
    for l in s.lines() {
        if l.starts_with("diversion ") {
            continue;
        }
        let Some((pkgs, path)) = l.rsplit_once(": ") else { continue };
        let first = pkgs.split(',').next().unwrap_or(pkgs).trim();
        let name = first.split(':').next().unwrap_or(first);
        m.entry(PathBuf::from(path.trim())).or_insert_with(|| name.to_string());
    }
    m
}

/// The packager in a pacman database `desc` file (the value is on the line after its key).
fn parse_pacman_packager(desc: &str) -> Option<String> {
    let name = publisher_name(desc.lines().skip_while(|l| *l != "%PACKAGER%").nth(1)?);
    (!name.is_empty() && name != "Unknown Packager").then_some(name)
}

fn parse_tab_pairs(s: &str) -> HashMap<String, String> {
    s.lines().filter_map(|l| l.split_once('\t')).map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

/// "Ubuntu Developers <ubuntu-devel-discuss@lists.ubuntu.com>" -> "Ubuntu Developers"
pub fn publisher_name(maintainer: &str) -> String {
    maintainer.split('<').next().unwrap_or(maintainer).trim().trim_matches('"').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dpkg_s_output() {
        let m = parse_dpkg_s("coreutils: /usr/bin/ls\nlibc6:amd64: /usr/lib/x86_64-linux-gnu/libc.so.6\nfoo, bar: /usr/bin/x\ndiversion by dash from: /bin/sh\n");
        assert_eq!(m[Path::new("/usr/bin/ls")], "coreutils");
        assert_eq!(m[Path::new("/usr/lib/x86_64-linux-gnu/libc.so.6")], "libc6");
        assert_eq!(m[Path::new("/usr/bin/x")], "foo");
        assert!(!m.contains_key(Path::new("/bin/sh")));
    }
    #[test]
    fn pacman_packager() {
        assert_eq!(parse_pacman_packager("%NAME%\nbash\n\n%PACKAGER%\nJane Doe <jane@example.org>\n\n%SIZE%\n1\n").as_deref(), Some("Jane Doe"));
        assert_eq!(parse_pacman_packager("%PACKAGER%\nUnknown Packager\n"), None);
        assert_eq!(parse_pacman_packager("%NAME%\nbash\n"), None);
    }
    #[test]
    fn publisher_and_sandboxes() {
        assert_eq!(publisher_name("Ubuntu Developers <ubuntu-devel-discuss@lists.ubuntu.com>"), "Ubuntu Developers");
        assert_eq!(sandbox_package("app-flatpak-org.mozilla.firefox-1234.scope").unwrap().package, "org.mozilla.firefox (Flatpak)");
        assert_eq!(sandbox_package("snap.firefox.firefox-0a1b.scope").unwrap().package, "firefox (Snap)");
        assert!(sandbox_package("session-2.scope").is_none());
        assert_eq!(alt_path(Path::new("/usr/bin/bash")), Some(PathBuf::from("/bin/bash")));
        assert_eq!(alt_path(Path::new("/bin/bash")), Some(PathBuf::from("/usr/bin/bash")));
    }
}
