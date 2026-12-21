//! Pure text parsers for /proc, /sys and command output. No I/O here.

pub mod desktop;
#[allow(dead_code)] // the DMI parts are used by linuxtm-netd
pub mod hwinfo;
pub mod net;
pub mod proc;
pub mod sys;
pub mod systemd;
