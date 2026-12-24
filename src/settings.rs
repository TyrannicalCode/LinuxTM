//! Persistent user settings (~/.config/linuxtm/settings.json).

use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateSpeed {
    High,
    Normal,
    Low,
    Paused,
}

impl UpdateSpeed {
    pub fn interval(self) -> Option<Duration> {
        match self {
            UpdateSpeed::High => Some(Duration::from_millis(500)),
            UpdateSpeed::Normal => Some(Duration::from_millis(1000)),
            UpdateSpeed::Low => Some(Duration::from_millis(4000)),
            UpdateSpeed::Paused => None,
        }
    }
    pub const ALL: [UpdateSpeed; 4] = [Self::High, Self::Normal, Self::Low, Self::Paused];
    pub fn label(self) -> &'static str {
        match self {
            UpdateSpeed::High => "High (0.5 s)",
            UpdateSpeed::Normal => "Normal (1 s)",
            UpdateSpeed::Low => "Low (4 s)",
            UpdateSpeed::Paused => "Paused",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Theme {
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Page {
    Processes,
    Performance,
    AppHistory,
    Startup,
    Users,
    Details,
    Services,
    Settings,
}

impl Page {
    pub const ALL: [Page; 8] = [
        Page::Processes,
        Page::Performance,
        Page::AppHistory,
        Page::Startup,
        Page::Users,
        Page::Details,
        Page::Services,
        Page::Settings,
    ];
    pub fn title(self) -> &'static str {
        match self {
            Page::Processes => "Processes",
            Page::Performance => "Performance",
            Page::AppHistory => "App history",
            Page::Startup => "Startup apps",
            Page::Users => "Users",
            Page::Details => "Details",
            Page::Services => "Services",
            Page::Settings => "Settings",
        }
    }
    pub fn from_arg(s: &str) -> Option<Page> {
        let s = s.to_ascii_lowercase().replace(['-', '_', ' '], "");
        Page::ALL
            .into_iter()
            .find(|p| p.title().to_ascii_lowercase().replace(' ', "").starts_with(&s))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub update_speed: UpdateSpeed,
    pub theme: Theme,
    pub start_page: Page,
    pub always_on_top: bool,
    pub minimize_on_use: bool,
    pub compact: bool,
    pub group_by_type: bool,
    pub show_kernel_times: bool,
    pub confirm_end_task: bool,
    /// Show memory as a percentage (the name predates the disk and network ones).
    pub values_as_percent: bool,
    pub disk_as_percent: bool,
    pub network_as_percent: bool,
    pub processes_columns: Vec<String>,
    pub details_columns: Vec<String>,
    pub users_columns: Vec<String>,
    /// Users page: show the full account name instead of the login name.
    pub show_full_name: bool,
    /// Run new task: most recent first, at most `MAX_RECENT`.
    pub recent_commands: Vec<String>,
    /// Show a CPU meter in the system tray (StatusNotifierItem).
    pub tray_icon: bool,
    /// Hide the window from the taskbar when minimized (needs the tray icon).
    pub hide_when_minimized: bool,
    /// Ask before turning on Efficiency mode.
    pub confirm_efficiency: bool,
    /// App history: list every process, not only apps.
    pub history_all_processes: bool,
    /// App history: keep recording while the window is closed (`linuxtm --record-history`).
    pub history_in_background: bool,
}

pub const MAX_RECENT: usize = 10;

impl Default for Settings {
    fn default() -> Self {
        Settings {
            update_speed: UpdateSpeed::Normal,
            theme: Theme::System,
            start_page: Page::Processes,
            always_on_top: false,
            minimize_on_use: false,
            compact: false,
            group_by_type: true,
            show_kernel_times: true,
            confirm_end_task: true,
            values_as_percent: false,
            disk_as_percent: false,
            network_as_percent: false,
            processes_columns: ["name", "status", "cpu", "memory", "disk", "network", "gpu", "power"]
                .map(String::from)
                .to_vec(),
            details_columns: ["name", "pid", "status", "user", "cpu", "private", "arch", "description"]
                .map(String::from)
                .to_vec(),
            users_columns: ["user", "status", "id", "session", "client", "cpu", "memory", "disk", "network", "gpu", "gpuengine"].map(String::from).to_vec(),
            show_full_name: false,
            recent_commands: Vec::new(),
            tray_icon: true,
            hide_when_minimized: false,
            confirm_efficiency: true,
            history_all_processes: false,
            history_in_background: true,
        }
    }
}

impl Settings {
    /// Remember a command run from "Run new task": newest first, no duplicates, capped.
    pub fn push_recent(&mut self, cmd: &str) {
        let cmd = cmd.trim();
        if cmd.is_empty() {
            return;
        }
        self.recent_commands.retain(|c| c != cmd);
        self.recent_commands.insert(0, cmd.to_string());
        self.recent_commands.truncate(MAX_RECENT);
    }

    fn path() -> std::path::PathBuf {
        crate::util::config_dir().join("settings.json")
    }

    pub fn load() -> Settings {
        std::fs::read_to_string(Self::path()).map(|s| Self::parse(&s)).unwrap_or_default()
    }

    /// A value that can't be read, such as one from a newer version, does not reset the other settings.
    fn parse(s: &str) -> Settings {
        use serde_json::{from_value, Map, Value};
        if let Ok(all) = serde_json::from_str(s) {
            return all;
        }
        let Ok(Value::Object(fields)) = serde_json::from_str(s) else { return Settings::default() };
        let known = |k: &str, v: &Value| from_value::<Settings>(Value::Object(Map::from_iter([(k.to_string(), v.clone())]))).is_ok();
        from_value(Value::Object(fields.into_iter().filter(|(k, v)| known(k, v)).collect())).unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        crate::util::write_atomic(&Self::path(), &serde_json::to_string_pretty(self)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_recent_dedups_and_caps() {
        let mut s = Settings::default();
        for i in 0..12 {
            s.push_recent(&format!("cmd{i}"));
        }
        s.push_recent("cmd5");
        s.push_recent("  ");
        assert_eq!(s.recent_commands.len(), MAX_RECENT);
        assert_eq!(s.recent_commands[0], "cmd5");
        assert_eq!(s.recent_commands.iter().filter(|c| *c == "cmd5").count(), 1);
        assert_eq!(s.recent_commands[1], "cmd11");
    }

    #[test]
    fn old_settings_file_loads_new_fields_as_default() {
        let s: Settings = serde_json::from_str(r#"{"compact":true}"#).unwrap();
        assert!(s.compact && s.confirm_efficiency && s.recent_commands.is_empty());
    }

    #[test]
    fn settings_roundtrip() {
        let s = Settings { compact: true, update_speed: UpdateSpeed::Low, ..Default::default() };
        let j = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Settings>(&j).unwrap(), s);
    }

    #[test]
    fn settings_from_partial_json() {
        let s: Settings = serde_json::from_str(r#"{"compact":true}"#).unwrap();
        assert!(s.compact);
        assert_eq!(s.update_speed, UpdateSpeed::Normal);
        assert!(s.group_by_type);
    }

    #[test]
    fn one_bad_value_does_not_reset_the_rest() {
        let s = Settings::parse(r#"{"compact":true,"update_speed":"Warp","processes_columns":7,"always_on_top":true}"#);
        assert_eq!(s, Settings { compact: true, always_on_top: true, ..Default::default() });
        assert_eq!(Settings::parse("not json"), Settings::default());
    }

    #[test]
    fn intervals() {
        assert_eq!(UpdateSpeed::High.interval(), Some(Duration::from_millis(500)));
        assert_eq!(UpdateSpeed::Paused.interval(), None);
        assert_eq!(Page::from_arg("details"), Some(Page::Details));
        assert_eq!(Page::from_arg("app-history"), Some(Page::AppHistory));
    }
}
