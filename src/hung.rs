//! Finds windows that do not respond, the way window managers do: a program that takes part in
//! `_NET_WM_PING` has to send the message back, which it can do only while it handles its events.
//!
//! X11 only (and X11 programs under Wayland); Wayland tells such things to nobody but the compositor.

use crate::apps::X11;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Window, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as _;

/// Time between an answer and the next question.
const ASK_EVERY: Duration = Duration::from_secs(3);
/// Windows calls a program hung after 5 seconds, too.
const HUNG_AFTER: Duration = Duration::from_secs(5);

struct Ping {
    sent: Instant,
    /// X server time in the message; it tells our answers from those to the window manager.
    time: u32,
    answered: bool,
}

impl Ping {
    fn hung(&self, now: Instant) -> bool {
        !self.answered && now - self.sent >= HUNG_AFTER
    }
    fn due(&self, now: Instant) -> bool {
        self.answered && now - self.sent >= ASK_EVERY
    }
}

pub struct HungWindows {
    x: X11,
    protocols: u32,
    ping: u32,
    /// Our own unmapped window, for reading the server's clock.
    own: Window,
    pings: HashMap<Window, Ping>,
}

impl HungWindows {
    pub fn connect() -> Option<HungWindows> {
        // A connection of its own: this one receives events, which pile up unless they are read.
        let x = X11::connect()?;
        let atom = |n: &str| Some(x.conn.intern_atom(false, n.as_bytes()).ok()?.reply().ok()?.atom);
        let (protocols, ping) = (atom("WM_PROTOCOLS")?, atom("_NET_WM_PING")?);
        let own = x.conn.generate_id().ok()?;
        let events = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        x.conn.create_window(0, own, x.root, -1, -1, 1, 1, 0, WindowClass::INPUT_ONLY, 0, &events).ok()?.check().ok()?;
        // Answers are sent to the root window, for those who listen to its substructure.
        let listen = ChangeWindowAttributesAux::new().event_mask(EventMask::SUBSTRUCTURE_NOTIFY);
        x.conn.change_window_attributes(x.root, &listen).ok()?.check().ok()?;
        Some(HungWindows { x, protocols, ping, own, pings: HashMap::new() })
    }

    fn handle(&mut self, e: &Event) {
        let Event::ClientMessage(m) = e else { return };
        if m.format != 32 || m.type_ != self.protocols {
            return;
        }
        let d = m.data.as_data32();
        if d[0] == self.ping {
            if let Some(p) = self.pings.get_mut(&d[2]).filter(|p| p.time == d[1]) {
                p.answered = true;
            }
        }
    }

    fn takes_pings(&self, w: Window) -> bool {
        let r = self.x.conn.get_property(false, w, self.protocols, AtomEnum::ATOM, 0, 64).ok().and_then(|c| c.reply().ok());
        r.is_some_and(|r| r.value32().is_some_and(|mut v| v.any(|a| a == self.ping)))
    }

    /// The X server's clock. Programs may take the time in a message for the present, so it has to be real.
    fn server_time(&mut self) -> Option<u32> {
        self.x.conn.change_property8(PropMode::REPLACE, self.own, AtomEnum::WM_NAME, AtomEnum::STRING, b"LinuxTM").ok()?;
        self.x.conn.flush().ok()?;
        loop {
            match self.x.conn.wait_for_event().ok()? {
                Event::PropertyNotify(e) if e.window == self.own => return Some(e.time),
                e => self.handle(&e),
            }
        }
    }

    /// Read the answers, ask again where it is time, and return the processes with a window that is hung.
    pub fn update(&mut self) -> HashSet<i32> {
        while let Ok(Some(e)) = self.x.conn.poll_for_event() {
            self.handle(&e);
        }
        let clients = self.x.clients();
        self.pings.retain(|w, _| clients.contains(w));
        let now = Instant::now();
        let ask: Vec<Window> = clients.iter().copied().filter(|w| self.pings.get(w).is_none_or(|p| p.due(now)) && self.takes_pings(*w)).collect();
        if let Some(time) = (!ask.is_empty()).then(|| self.server_time()).flatten() {
            for w in ask {
                let ev = ClientMessageEvent::new(32, w, self.protocols, [self.ping, time, w, 0, 0]);
                if self.x.conn.send_event(false, w, EventMask::NO_EVENT, ev).is_ok() {
                    self.pings.insert(w, Ping { sent: now, time, answered: false });
                }
            }
            let _ = self.x.conn.flush();
        }
        let hung = self.pings.iter().filter(|(_, p)| p.hung(now)).map(|(w, _)| *w);
        hung.filter_map(|w| self.x.pid_of(w)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hung_only_without_an_answer() {
        let sent = Instant::now();
        let at = |s| sent + Duration::from_secs(s);
        let p = |answered| Ping { sent, time: 1, answered };
        assert!(!p(false).hung(at(4)) && p(false).hung(at(5)));
        assert!(!p(true).hung(at(60)));
        assert!(!p(true).due(at(2)) && p(true).due(at(3)));
        assert!(!p(false).due(at(60)), "one question at a time");
    }
}
