//! Minimal freedesktop .desktop file parser.

use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DesktopEntry {
    pub id: String,
    pub name: String,
    pub exec: String,
    pub icon: Option<String>,
    pub comment: Option<String>,
    pub hidden: bool,
    pub no_display: bool,
    pub gnome_autostart_enabled: Option<bool>,
    pub only_show_in: Vec<String>,
    pub not_show_in: Vec<String>,
    pub startup_wm_class: Option<String>,
    pub path: PathBuf,
}

pub fn parse_desktop(id: &str, path: PathBuf, s: &str) -> Option<DesktopEntry> {
    let mut e = DesktopEntry { id: id.to_string(), path, ..Default::default() };
    let mut in_main = false;
    let mut saw_main = false;
    for line in s.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            saw_main |= in_main;
            continue;
        }
        if !in_main || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        let b = v.eq_ignore_ascii_case("true");
        let list = || v.split(';').filter(|x| !x.is_empty()).map(str::to_string).collect();
        match k {
            "Name" => e.name = v.to_string(),
            "Exec" => e.exec = v.to_string(),
            "Icon" => e.icon = Some(v.to_string()),
            "Comment" => e.comment = Some(v.to_string()),
            "Hidden" => e.hidden = b,
            "NoDisplay" => e.no_display = b,
            "X-GNOME-Autostart-enabled" => e.gnome_autostart_enabled = Some(b),
            "OnlyShowIn" => e.only_show_in = list(),
            "NotShowIn" => e.not_show_in = list(),
            "StartupWMClass" => e.startup_wm_class = Some(v.to_string()),
            _ => {}
        }
    }
    if !saw_main {
        return None;
    }
    if e.name.is_empty() {
        e.name = id.trim_end_matches(".desktop").to_string();
    }
    Some(e)
}

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The script that a command line like `python3 -u /usr/bin/foo` runs. The interpreter's own name says nothing.
pub fn script(argv: &[String]) -> Option<&str> {
    let (program, args) = argv.split_first()?;
    let program = base(program);
    if !program.starts_with("python") && !matches!(program, "perl" | "ruby" | "node" | "gjs") {
        return None;
    }
    // With -c or -e the next argument is code.
    let arg = args.iter().find(|a| !a.starts_with('-') || matches!(a.as_str(), "-c" | "-e"))?;
    (!arg.starts_with('-')).then(|| base(arg))
}

/// The program that a shell's `-c` command is for: the last one, as in `sleep 5 && exec foo`.
fn shell_program(command: &str) -> Option<String> {
    let last = command.split("&&").flat_map(|p| p.split(';')).map(str::trim).filter(|p| !p.is_empty()).last()?;
    exec_program(last.strip_prefix("exec ").unwrap_or(last))
}

/// The program name an Exec line launches: skips `env`, `VAR=val`, shells and interpreters, and resolves
/// `flatpak run <app>`.
pub fn exec_program(exec: &str) -> Option<String> {
    let owned = tokenize(exec);
    let toks: Vec<&str> = owned.iter().map(String::as_str).collect();
    let mut i = 0;
    while i < toks.len() {
        let t = toks[i];
        let base = t.rsplit('/').next().unwrap_or(t);
        if base == "env" || (t.contains('=') && !t.starts_with('-')) || t.starts_with('%') {
            i += 1;
            continue;
        }
        if base == "flatpak" {
            // flatpak run [--opts] app.id
            return toks[i + 1..]
                .iter()
                .skip_while(|x| **x == "run")
                .find(|x| !x.starts_with('-'))
                .map(|x| x.to_string());
        }
        if base == "sh" || base == "bash" {
            i += 1;
            if let Some(c) = toks[i..].iter().position(|t| t.starts_with('-') && t.ends_with('c')).filter(|c| toks[i..i + c].iter().all(|t| t.starts_with('-'))) {
                return shell_program(toks.get(i + c + 1)?);
            }
            continue;
        }
        return Some(script(&owned[i..]).unwrap_or(base).to_string());
    }
    None
}

/// Split an Exec line into arguments, honouring double quotes.
pub fn tokenize(exec: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' if quoted => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Is the entry meant to be shown on the given desktop (XDG_CURRENT_DESKTOP, colon separated)?
pub fn shown_in(e: &DesktopEntry, current: &str) -> bool {
    let cur: Vec<&str> = current.split(':').filter(|x| !x.is_empty()).collect();
    if !e.only_show_in.is_empty() && !e.only_show_in.iter().any(|d| cur.iter().any(|c| c.eq_ignore_ascii_case(d))) {
        return false;
    }
    !e.not_show_in.iter().any(|d| cur.iter().any(|c| c.eq_ignore_ascii_case(d)))
}

/// Set (or add) `key=value` inside the [Desktop Entry] group, preserving all other lines.
pub fn set_key(s: &str, key: &str, value: &str) -> String {
    let mut out = Vec::new();
    let mut in_main = false;
    let mut done = false;
    let lines: Vec<&str> = s.lines().collect();
    for (idx, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.starts_with('[') {
            if in_main && !done {
                out.push(format!("{key}={value}"));
                done = true;
            }
            in_main = t == "[Desktop Entry]";
        } else if in_main && t.split_once('=').map(|(k, _)| k.trim() == key).unwrap_or(false) {
            if !done {
                out.push(format!("{key}={value}"));
                done = true;
            }
            continue;
        }
        out.push(line.to_string());
        if idx == lines.len() - 1 && in_main && !done {
            out.push(format!("{key}={value}"));
            done = true;
        }
    }
    if !done {
        if out.is_empty() {
            out.push("[Desktop Entry]".into());
        }
        out.push(format!("{key}={value}"));
    }
    let mut r = out.join("\n");
    r.push('\n');
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    const FF: &str = "[Desktop Entry]\nVersion=1.0\nName=Firefox Web Browser\nName[de]=Firefox-Webbrowser\nExec=firefox %u\nIcon=firefox\nType=Application\n\n[Desktop Action new-window]\nName=Open a New Window\nExec=firefox -new-window\n";

    #[test]
    fn parse_firefox() {
        let e = parse_desktop("firefox.desktop", "/x".into(), FF).unwrap();
        assert_eq!(e.name, "Firefox Web Browser");
        assert_eq!(exec_program(&e.exec).as_deref(), Some("firefox"));
        assert_eq!(e.icon.as_deref(), Some("firefox"));
    }

    #[test]
    fn exec_programs() {
        assert_eq!(exec_program("env GDK_BACKEND=x11 /usr/bin/foo --bar %U").as_deref(), Some("foo"));
        assert_eq!(exec_program("flatpak run org.gimp.GIMP").as_deref(), Some("org.gimp.GIMP"));
        assert_eq!(exec_program("/usr/bin/flatpak run --branch=stable --command=gimp org.gimp.GIMP %U").as_deref(), Some("org.gimp.GIMP"));
        assert_eq!(exec_program("\"/opt/My App/app\"").as_deref(), Some("app"));
        // Not the interpreter, or every Python program would count as this one.
        assert_eq!(exec_program("/usr/bin/python3 -u /usr/share/foo/foo.py --tray").as_deref(), Some("foo.py"));
        assert_eq!(exec_program("python3 -c \"import x\"").as_deref(), Some("python3"));
        assert_eq!(exec_program("sh -c \"sleep 5 && exec /usr/bin/nm-applet --indicator\"").as_deref(), Some("nm-applet"));
        assert_eq!(exec_program("bash -lc foo").as_deref(), Some("foo"));
        assert_eq!(exec_program("sh /opt/x/run.sh").as_deref(), Some("run.sh"));
    }

    #[test]
    fn show_in() {
        let mut e = DesktopEntry::default();
        assert!(shown_in(&e, "X-Cinnamon"));
        e.only_show_in = vec!["GNOME".into()];
        assert!(!shown_in(&e, "X-Cinnamon"));
        assert!(shown_in(&e, "ubuntu:GNOME"));
    }

    #[test]
    fn set_keys() {
        let s = "[Desktop Entry]\nName=Foo\nHidden=false\n[Other]\nHidden=x\n";
        let r = set_key(s, "Hidden", "true");
        assert_eq!(r, "[Desktop Entry]\nName=Foo\nHidden=true\n[Other]\nHidden=x\n");
        let r2 = set_key("[Desktop Entry]\nName=Foo\n", "X-GNOME-Autostart-enabled", "false");
        assert_eq!(r2, "[Desktop Entry]\nName=Foo\nX-GNOME-Autostart-enabled=false\n");
        let r3 = set_key("[Desktop Entry]\nName=Foo\n[X]\na=b\n", "Hidden", "true");
        assert_eq!(r3, "[Desktop Entry]\nName=Foo\nHidden=true\n[X]\na=b\n");
    }
}
