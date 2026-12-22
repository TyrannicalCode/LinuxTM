//! Opens LinuxTM with Ctrl+Shift+Esc, through the desktop's own keyboard shortcut settings.
//!
//! Cinnamon, GNOME, Budgie and MATE keep custom shortcuts in gsettings, Xfce in xfconf. KDE's
//! shortcut service is asked over D-Bus. Other desktops are left to their settings program.

use crate::util::{own_command, run_capture, which};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Desktop {
    Cinnamon,
    Gnome,
    Mate,
    Xfce,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// This desktop's shortcuts can't be changed from here.
    Unsupported,
    Free,
    /// It opens LinuxTM.
    Ours,
    /// A custom shortcut with this command has the keys; it can be replaced.
    Custom(String),
    /// The desktop itself uses the keys for this.
    Desktop(String),
}

/// A custom shortcut the user or the desktop has set up.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Custom {
    /// The entry's gsettings path, or its xfconf property.
    at: String,
    command: String,
    keys: Vec<String>,
}

const XFCE: [&str; 2] = ["-c", "xfce4-keyboard-shortcuts"];

impl Desktop {
    /// From XDG_CURRENT_DESKTOP, e.g. "X-Cinnamon" or "ubuntu:GNOME".
    fn parse(s: &str) -> Option<Desktop> {
        s.split(':').find_map(|d| match d.to_ascii_lowercase().as_str() {
            "x-cinnamon" | "cinnamon" => Some(Desktop::Cinnamon),
            "gnome" | "budgie" | "unity" => Some(Desktop::Gnome),
            "mate" => Some(Desktop::Mate),
            "xfce" => Some(Desktop::Xfce),
            _ => None,
        })
    }

    fn current() -> Option<Desktop> {
        let d = Desktop::parse(&std::env::var("XDG_CURRENT_DESKTOP").ok()?)?;
        let tool = match d {
            Desktop::Xfce => "xfconf-query",
            // MATE has no list of its custom shortcuts; only dconf can tell which exist.
            Desktop::Mate => "dconf",
            _ => "gsettings",
        };
        which(tool).map(|_| d)
    }

    /// Directory of the custom shortcuts in dconf.
    fn dir(self) -> &'static str {
        match self {
            Desktop::Cinnamon => "/org/cinnamon/desktop/keybindings/custom-keybindings/",
            Desktop::Gnome => "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/",
            Desktop::Mate => "/org/mate/desktop/keybindings/",
            Desktop::Xfce => "/commands/custom/",
        }
    }

    /// Schema of one custom shortcut, and its key for the command.
    fn entry(self) -> (&'static str, &'static str) {
        match self {
            Desktop::Cinnamon => ("org.cinnamon.desktop.keybindings.custom-keybinding", "command"),
            Desktop::Mate => ("org.mate.control-center.keybinding", "action"),
            _ => ("org.gnome.settings-daemon.plugins.media-keys.custom-keybinding", "command"),
        }
    }

    /// Schema and key of the list of custom shortcuts.
    fn list(self) -> Option<(&'static str, &'static str)> {
        match self {
            Desktop::Cinnamon => Some(("org.cinnamon.desktop.keybindings", "custom-list")),
            Desktop::Gnome => Some(("org.gnome.settings-daemon.plugins.media-keys", "custom-keybindings")),
            _ => None,
        }
    }

    /// Schemas of the desktop's own shortcuts.
    fn builtin(self) -> &'static [&'static str] {
        match self {
            Desktop::Cinnamon => &["org.cinnamon.desktop.keybindings", "org.cinnamon.muffin.keybindings"],
            Desktop::Gnome => &["org.gnome.settings-daemon.plugins.media-keys", "org.gnome.desktop.wm.keybindings", "org.gnome.shell.keybindings", "org.gnome.mutter.keybindings"],
            Desktop::Mate => &["org.mate.SettingsDaemon.plugins.media-keys", "org.mate.Marco.global-keybindings", "org.mate.Marco.window-keybindings"],
            Desktop::Xfce => &[],
        }
    }

    /// Entries of the list, as it holds them: names on Cinnamon, paths on GNOME.
    fn listed(self) -> Vec<String> {
        match self.list() {
            Some((schema, key)) => strings(&run_capture("gsettings", &["get", schema, key]).unwrap_or_default()),
            None => run_capture("dconf", &["list", self.dir()]).unwrap_or_default().lines().map(|l| l.trim_end_matches('/').to_string()).collect(),
        }
    }

    fn path(self, listed: &str) -> String {
        if listed.starts_with('/') { listed.to_string() } else { format!("{}{listed}/", self.dir()) }
    }

    fn customs(self) -> Vec<Custom> {
        if self == Desktop::Xfce {
            return xfce_commands(&run_capture("xfconf-query", &[XFCE[0], XFCE[1], "-l", "-v"]).unwrap_or_default());
        }
        let (schema, command) = self.entry();
        let read = |at: &str, key: &str| run_capture("gsettings", &["get", &format!("{schema}:{at}"), key]).unwrap_or_default();
        let listed = self.listed();
        // Cinnamon's settings program keeps a "__dummy__" in the list.
        let paths = listed.iter().filter(|l| !l.starts_with("__")).map(|l| self.path(l));
        paths.map(|at| Custom { command: strings(&read(&at, command)).concat(), keys: strings(&read(&at, "binding")), at }).collect()
    }

    fn state(self) -> State {
        let mut other = None;
        for c in self.customs().into_iter().filter(|c| c.keys.iter().any(|k| is_ours(k))) {
            if opens_linuxtm(&c.command) {
                return State::Ours;
            }
            other = Some(State::Custom(c.command));
        }
        let builtin = || self.builtin().iter().find_map(|s| builtin_use(&run_capture("gsettings", &["list-recursively", s])?));
        other.or_else(|| builtin().map(State::Desktop)).unwrap_or(State::Free)
    }

    fn turn_on(self, command: &str) -> Result<(), String> {
        let customs = self.customs();
        if self == Desktop::Xfce {
            let old = customs.iter().find(|c| c.keys.iter().any(|k| is_ours(k)));
            let at = old.map_or_else(|| format!("{}<Primary><Shift>Escape", self.dir()), |c| c.at.clone());
            return run("xfconf-query", &[XFCE[0], XFCE[1], "-p", &at, "-n", "-t", "string", "-s", command]);
        }
        let (schema, command_key) = self.entry();
        let binding = |keys: &[String]| if self == Desktop::Cinnamon { array(keys) } else { quote(keys.first().map_or("", |k| k)) };
        for c in customs.iter().filter(|c| c.keys.iter().any(|k| is_ours(k))) {
            let rest: Vec<String> = c.keys.iter().filter(|k| !is_ours(k)).cloned().collect();
            run("gsettings", &["set", &format!("{schema}:{}", c.at), "binding", &binding(&rest)])?;
        }
        let mut listed = self.listed();
        let name = (0..).map(|n| format!("custom{n}")).find(|n| !listed.iter().any(|l| self.path(l) == self.path(n))).unwrap_or_default();
        let at = format!("{schema}:{}", self.path(&name));
        run("gsettings", &["set", &at, "name", &quote("LinuxTM")])?;
        run("gsettings", &["set", &at, command_key, &quote(command)])?;
        run("gsettings", &["set", &at, "binding", &binding(&["<Primary><Shift>Escape".to_string()])])?;
        // Last, because the desktop reads the entry when the list changes.
        if let Some((schema, key)) = self.list() {
            listed.push(if self == Desktop::Gnome { self.path(&name) } else { name });
            run("gsettings", &["set", schema, key, &array(&listed)])?;
        }
        Ok(())
    }

    fn turn_off(self) -> Result<(), String> {
        for c in self.customs().iter().filter(|c| opens_linuxtm(&c.command) && c.keys.iter().any(|k| is_ours(k))) {
            if self == Desktop::Xfce {
                run("xfconf-query", &[XFCE[0], XFCE[1], "-p", &c.at, "-r"])?;
                continue;
            }
            if let Some((schema, key)) = self.list() {
                let rest: Vec<String> = self.listed().into_iter().filter(|l| self.path(l) != c.at).collect();
                run("gsettings", &["set", schema, key, &array(&rest)])?;
            }
            let (schema, command) = self.entry();
            for key in ["binding", command, "name"] {
                run("gsettings", &["reset", &format!("{schema}:{}", c.at), key])?;
            }
        }
        Ok(())
    }
}

/// KDE Plasma 5 and 6. Its shortcut service starts apps by their .desktop file.
mod kde {
    use super::{run, strings, State};
    use crate::util::{run_capture, which};

    const APP: &str = "linuxtm.desktop";
    /// Ctrl+Shift+Esc as a Qt key sequence.
    const KEYS: &str = "([117440512, 0, 0, 0],)";

    fn args<'a>(method: &'a str, rest: &[&'a str]) -> Vec<&'a str> {
        [&["call", "--session", "--dest", "org.kde.kglobalaccel", "--object-path", "/kglobalaccel", "--method", method], rest].concat()
    }

    /// Whether this is KDE, and it can find LinuxTM's .desktop file.
    pub fn is_current() -> bool {
        let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.split(':').any(|d| d.eq_ignore_ascii_case("kde")));
        kde && which("gdbus").is_some() && crate::apps::application_dirs().iter().any(|d| d.join(APP).is_file())
    }

    /// The shortcut that has the keys: its component, its name, and both as shown to people.
    fn holder() -> Option<Vec<String>> {
        let out = run_capture("gdbus", &args("org.kde.KGlobalAccel.actionList", &[KEYS]))?;
        Some(strings(&out)).filter(|v| v.len() == 4)
    }

    /// Give the shortcut `id` these keys and no others.
    fn set_keys(id: &[String], keys: &str) -> Result<(), String> {
        run("gdbus", &args("org.kde.KGlobalAccel.setForeignShortcutKeys", &[&super::array(id), keys]))
    }

    pub fn state() -> State {
        match holder() {
            None => State::Free,
            Some(h) if h[0] == APP => State::Ours,
            // An app or a command the user has set up.
            Some(h) if h[0].ends_with(".desktop") => State::Custom(h[2].clone()),
            Some(h) => State::Desktop(h[3].clone()),
        }
    }

    pub fn turn_on() -> Result<(), String> {
        if let Some(old) = holder() {
            // Its other keys stay.
            let keys = run_capture("gdbus", &args("org.kde.KGlobalAccel.shortcutKeys", &[&super::array(&old)])).ok_or("KDE's shortcut service did not answer.")?;
            set_keys(&old, &without_ours(&keys))?;
        }
        let id = [APP, "_launch", "LinuxTM", "LinuxTM"].map(String::from);
        // An empty action, taken away at once, makes the service read the .desktop file, which has the real
        // one. KDE's settings do the same. Registering "_launch" itself would replace it by one that does nothing.
        let empty = [APP, "", "LinuxTM", ""].map(String::from);
        run("gdbus", &args("org.kde.KGlobalAccel.doRegister", &[&super::array(&empty)]))?;
        run("gdbus", &args("org.kde.KGlobalAccel.unregister", &[APP, ""]))?;
        set_keys(&id, &format!("[{KEYS}]"))
    }

    pub fn turn_off() -> Result<(), String> {
        holder().filter(|h| h[0] == APP).map_or(Ok(()), |h| set_keys(&h, "@a(ai) []"))
    }

    /// The key sequences in an answer like `([([117440512, 0, 0, 0],), ([16777249, 0, 0, 0],)],)`, but not ours.
    pub fn without_ours(answer: &str) -> String {
        let rest: Vec<String> = answer
            .split(['[', ']'])
            .map(str::trim)
            .filter(|s| s.starts_with(|c: char| c.is_ascii_digit() || c == '-') && !s.starts_with("117440512, 0"))
            .map(|s| format!("([{s}],)"))
            .collect();
        format!("@a(ai) [{}]", rest.join(", "))
    }
}

/// Who has Ctrl+Shift+Esc now. Runs a few programs, so not for the UI thread.
pub fn state() -> State {
    if kde::is_current() {
        return kde::state();
    }
    Desktop::current().map_or(State::Unsupported, Desktop::state)
}

/// Give Ctrl+Shift+Esc to LinuxTM, or take it away again.
pub fn set(on: bool) -> Result<String, String> {
    if kde::is_current() {
        if on { kde::turn_on() } else { kde::turn_off() }?;
    } else {
        let d = Desktop::current().ok_or("This desktop's shortcuts can't be changed from here.")?;
        if on {
            d.turn_on(&own_command().ok_or("LinuxTM's program file was not found.")?)?;
        } else {
            d.turn_off()?;
        }
    }
    if (state() == State::Ours) != on {
        return Err("The desktop did not keep the new shortcut.".into());
    }
    Ok(if on { "Ctrl+Shift+Esc opens LinuxTM" } else { "Shortcut removed" }.into())
}

fn run(prog: &str, args: &[&str]) -> Result<(), String> {
    let out = std::process::Command::new(prog).args(args).stdin(std::process::Stdio::null()).output().map_err(|e| format!("Could not run {prog}: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(if why.is_empty() { format!("{prog} failed") } else { why })
}

/// `keys` ("<Control><Shift>Escape") is Ctrl+Shift+Esc.
fn is_ours(keys: &str) -> bool {
    let k = keys.to_ascii_lowercase().replace("<control>", "<primary>").replace("<ctrl>", "<primary>").replace("<ctl>", "<primary>");
    k == "<primary><shift>escape" || k == "<shift><primary>escape"
}

fn opens_linuxtm(command: &str) -> bool {
    if own_command().is_some_and(|c| c == command) {
        return true;
    }
    let c = command.trim_start();
    let program = match c.chars().next() {
        Some(q @ ('\'' | '"')) => c[1..].split(q).next(),
        _ => c.split(' ').next(),
    };
    program.is_some_and(|p| p.rsplit('/').next() == Some("linuxtm"))
}

/// The strings in a GVariant text such as `['a', "it's"]` or `'a'`.
fn strings(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = s.chars();
    while let Some(q) = it.find(|c| matches!(c, '\'' | '"')) {
        let mut v = String::new();
        while let Some(c) = it.next().filter(|c| *c != q) {
            v.push(if c == '\\' { it.next().unwrap_or(c) } else { c });
        }
        out.push(v);
    }
    out
}

/// A string as GVariant text.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

fn array(v: &[String]) -> String {
    // An empty array needs its type.
    format!("@as [{}]", v.iter().map(|s| quote(s)).collect::<Vec<_>>().join(", "))
}

/// The key in `gsettings list-recursively` output that uses the keys, in words: "close-window" as "close window".
fn builtin_use(s: &str) -> Option<String> {
    s.lines().find_map(|l| {
        let mut f = l.splitn(3, ' ');
        let (_, key, value) = (f.next()?, f.next()?, f.next()?);
        strings(value).iter().any(|k| is_ours(k)).then(|| key.replace('-', " "))
    })
}

/// Commands in `xfconf-query -l -v` output: "/commands/custom/<Alt>F2   xfce4-appfinder --collapsed".
fn xfce_commands(s: &str) -> Vec<Custom> {
    s.lines()
        .filter_map(|l| {
            let (at, command) = l.split_once(char::is_whitespace)?;
            let keys = at.strip_prefix(Desktop::Xfce.dir())?;
            Some(Custom { at: at.into(), command: command.trim().into(), keys: vec![keys.into()] })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktops() {
        assert_eq!(Desktop::parse("X-Cinnamon"), Some(Desktop::Cinnamon));
        assert_eq!(Desktop::parse("ubuntu:GNOME"), Some(Desktop::Gnome));
        assert_eq!(Desktop::parse("KDE"), None);
    }

    #[test]
    fn gvariant_text() {
        assert_eq!(strings("@as []"), Vec::<String>::new());
        assert_eq!(strings(r#"['a', "it's", 'q\'s \\']"#), ["a", "it's", r"q's \"]);
        let odd = vec!["it's".to_string(), r"b\".to_string()];
        assert_eq!(strings(&array(&odd)), odd);
    }

    #[test]
    fn recognises_the_keys_and_the_program() {
        for k in ["<Primary><Shift>Escape", "<Control><Shift>Escape", "<shift><ctrl>escape"] {
            assert!(is_ours(k), "{k}");
        }
        assert!(!is_ours("<Primary>Escape") && !is_ours("<Primary><Shift><Alt>Escape"));
        for c in ["linuxtm", "/usr/bin/linuxtm --page details", "'/home/a b/linuxtm'"] {
            assert!(opens_linuxtm(c), "{c}");
        }
        assert!(!opens_linuxtm("xfce4-taskmanager") && !opens_linuxtm(""));
    }

    #[test]
    fn kde_keeps_the_other_keys() {
        assert_eq!(kde::without_ours("([([117440512, 0, 0, 0],), ([16777249, 0, 0, 0],)],)"), "@a(ai) [([16777249, 0, 0, 0],)]");
        assert_eq!(kde::without_ours("([([117440512, 0, 0, 0],)],)"), "@a(ai) []");
        assert_eq!(kde::without_ours("(@a(ai) [],)"), "@a(ai) []");
    }

    #[test]
    fn finds_who_uses_the_keys() {
        let s = "org.x.wm close ['<Alt>F4']\norg.x.wm show-task-list ['<Super>t', '<Control><Shift>Escape']\n";
        assert_eq!(builtin_use(s).as_deref(), Some("show task list"));
        assert_eq!(builtin_use("org.x.wm close ['<Alt>F4']\n"), None);
        let x = xfce_commands("/commands/custom/<Primary><Shift>Escape   xfce4-taskmanager\n/commands/custom/override  true\n/xfwm4/custom/<Alt>F4  close_window_key\n");
        assert_eq!(x.len(), 2);
        assert!(is_ours(&x[0].keys[0]) && x[0].command == "xfce4-taskmanager");
    }
}
