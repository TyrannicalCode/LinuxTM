//! Counts desktop notifications per app by watching `Notify` calls on the session bus
//! (`dbus-monitor`, which uses BecomeMonitor and needs no extra rights for your own session).

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};

/// Line-by-line parser: after a `member=Notify` method call, the first `string "…"` argument is the
/// app name.
#[derive(Default)]
pub struct NotifyParser {
    in_call: bool,
}

impl NotifyParser {
    pub fn feed(&mut self, line: &str) -> Option<String> {
        let t = line.trim_start();
        if t.starts_with("method call") || t.starts_with("signal") || t.starts_with("method return") || t.starts_with("error") {
            self.in_call = t.starts_with("method call") && t.contains("interface=org.freedesktop.Notifications") && t.contains("member=Notify");
            return None;
        }
        if self.in_call {
            if let Some(rest) = t.strip_prefix("string \"") {
                self.in_call = false;
                return Some(rest.strip_suffix('"').unwrap_or(rest).to_string());
            }
        }
        None
    }
}

/// A running watcher; dropping it stops `dbus-monitor`.
pub struct Watcher {
    /// App name of each notification.
    pub rx: Receiver<String>,
    child: Arc<Mutex<Child>>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Start the watcher; `wake` runs after each notification. None when dbus-monitor is missing or there is no session bus.
pub fn spawn(wake: impl Fn() + Send + 'static) -> Option<Watcher> {
    std::env::var_os("DBUS_SESSION_BUS_ADDRESS")?;
    crate::util::which("dbus-monitor")?;
    let mut child = Command::new("dbus-monitor")
        .args(["--session", "type='method_call',interface='org.freedesktop.Notifications',member='Notify'"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let out = child.stdout.take()?;
    let (tx, rx) = channel();
    let child = Arc::new(Mutex::new(child));
    let watcher = Watcher { rx, child: child.clone() };
    std::thread::Builder::new()
        .name("linuxtm-notify".into())
        .spawn(move || {
            let mut p = NotifyParser::default();
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if let Some(app) = p.feed(&line) {
                    if tx.send(app).is_err() {
                        break;
                    }
                    wake();
                }
            }
            // It ended by itself, or was killed on drop.
            if let Ok(mut c) = child.lock() {
                let _ = c.kill();
                let _ = c.wait();
            }
        })
        .ok()?;
    Some(watcher)
}

#[cfg(test)]
mod tests {
    use super::NotifyParser;

    #[test]
    fn app_name_from_notify_call() {
        let log = r#"signal time=1.0 sender=org.freedesktop.DBus -> destination=:1.9 serial=2 path=/org/freedesktop/DBus; interface=org.freedesktop.DBus; member=NameAcquired
   string ":1.9"
method call time=2.0 sender=:1.80 -> destination=:1.20 serial=7 path=/org/freedesktop/Notifications; interface=org.freedesktop.Notifications; member=Notify
   string "Thunderbird"
   uint32 0
   string ""
   string "New mail"
method call time=3.0 sender=:1.81 -> destination=:1.20 serial=8 path=/org/freedesktop/Notifications; interface=org.freedesktop.Notifications; member=GetServerInformation
   string "x"
"#;
        let mut p = NotifyParser::default();
        let got: Vec<String> = log.lines().filter_map(|l| p.feed(l)).collect();
        assert_eq!(got, vec!["Thunderbird".to_string()]);
    }
}
