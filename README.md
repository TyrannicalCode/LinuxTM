# LinuxTM

A task manager for Linux written in Rust. It gives you every page and action of the classic desktop
task manager — Processes, Performance, App history, Startup apps, Users, Details and Services — using
Linux data sources, with its own look.

## Install

You need a Rust toolchain (`rustup`, Rust 1.85 or newer). On Debian, Ubuntu and Linux Mint the runtime
libraries are normally already present; if the build or launch complains, install:

```sh
sudo apt install build-essential libxkbcommon-x11-0 libgl1
```

Then:

```sh
./install.sh          # builds in release mode, installs to ~/.local/bin and adds a menu entry
linuxtm               # or open "LinuxTM" from the app menu
```

`./uninstall.sh` removes it again.

**Ctrl+Shift+Esc:** open your desktop's keyboard settings (Cinnamon: *Keyboard → Shortcuts → Custom
Shortcuts*), add a shortcut with the command `linuxtm` and bind it to Ctrl+Shift+Esc. LinuxTM is
single-instance, so pressing it again brings the open window to the front.

Command-line options: `linuxtm --page details` opens a page directly; `--new-instance` skips the
single-instance check.

## What each page does

| Page | What you get | Where the data comes from |
|---|---|---|
| **Processes** | Apps / Background / System groups, apps expand to their child processes and window titles; CPU, Memory, Disk, GPU, Power usage and Power usage trend with heat shading; header totals; End task, End process tree, Efficiency mode, Suspend/Resume, Switch to, Go to details, Open file location, Search online, Create dump file, Properties | `/proc`, X11 `_NET_CLIENT_LIST` + `_NET_WM_PID`, `.desktop` entries |
| **Performance** | CPU (overall or per logical processor, kernel time shading), Memory (composition bar, committed, cached, swap), each Disk (active time, transfer rate, response time, capacity, system disk, swap), each network adapter (send/receive, IPv4/IPv6, link speed, SSID), each GPU (utilisation, memory, temperature, driver); graph summary window; Copy | `/proc/stat`, `/proc/meminfo`, `/proc/diskstats`, `/proc/net/dev`, `/sys`, `nvidia-smi`, amdgpu sysfs, DRM fdinfo |
| **App history** | CPU time, disk I/O and launches per app since a date; Delete usage history | Recorded by LinuxTM while it runs, saved in `~/.local/share/linuxtm/app_history.json` |
| **Startup apps** | Name, publisher (owning package), status, startup impact, source, command; Enable/Disable; last firmware (BIOS) time | XDG autostart folders, `systemctl --user`, `systemd-analyze` |
| **Users** | One row per signed-in user with CPU/memory/disk/GPU totals, expandable to their processes; Disconnect (lock), Sign out, Manage user accounts | `loginctl`, `/proc` |
| **Details** | Every process with 30+ selectable columns (PID, status, user, CPU, private working set, architecture, description, CPU time, threads, handles, base priority, commit size, page faults, I/O counters, cgroup, systemd unit, start time, elevated…); Set priority, Set affinity, Suspend, Kill, Go to service(s) and everything above | `/proc` |
| **Services** | System or per-user systemd services: name, PID, description, status, startup type; Start, Stop, Restart, Enable, Disable, open status in a terminal, Go to details | `systemctl` (polkit asks for your password when needed) |
| **Settings** | Theme (system/light/dark), default start page, update speed (High 0.5 s, Normal 1 s, Low 4 s, Paused), always on top, minimize on use, compact mode, confirm before ending | `~/.config/linuxtm/settings.json` |

Keyboard: **Ctrl+F** search, **Ctrl+N** run new task, **Delete** or **Alt+E** end the selected task,
**Ctrl+Tab / Ctrl+Shift+Tab** next/previous page, **↑/↓** move the selection, **←/→** collapse/expand a group,
**Enter** switch to the app (Processes) or open Properties (Details), **F5** refresh, **Esc** clear search
or leave the graph summary view.

### Look and behaviour

The window follows the familiar task-manager layout: a title strip with a centred search box, a
collapsible navigation pane with Settings at the bottom, page commands on the right of each page title
with a "•••" overflow menu, yellow-to-orange heat shading on resource columns with totals in the column
headers, colour-coded Performance graphs (CPU blue, memory purple, disk green, network orange), and app
icons from your desktop icon theme. Light, dark, or follow-the-system themes. As in the classic tool,
**End task** on the Processes page acts at once, while ending from Details or Users asks first.
Double-click a Performance graph for the graph summary view. LinuxTM uses its own name, icon and the
Ubuntu font, with no Microsoft logos or artwork.

### Priorities

| Class | Linux setting |
|---|---|
| Realtime | `SCHED_RR`, priority 1 |
| High | nice −10 |
| Above normal | nice −5 |
| Normal | nice 0 |
| Below normal | nice 5 |
| Low | nice 19 |
| Efficiency mode | nice 19 + `SCHED_IDLE` |

LinuxTM runs as your user. When an action needs root (another user's process, raising priority,
real-time scheduling), it tells you and offers **Retry as administrator**, which runs the equivalent
`kill`/`renice`/`chrt`/`taskset` command through `pkexec`.

## Limits on Linux

- **Per-process network usage** is not available to normal programs on Linux (it needs root and eBPF),
  so the Network column shows "—". Total network throughput is on the Performance page.
- **Disk I/O of other users' processes** needs root to read, so it shows "—" for them.
- **Per-process GPU usage** comes from DRM fdinfo, which amdgpu, Intel (i915/xe), nouveau and NVIDIA's
  open kernel modules provide. The proprietary NVIDIA driver reports whole-GPU usage through
  `nvidia-smi` only.
- **Wayland** does not let other programs list windows, so on a Wayland session apps are recognised
  by their `.desktop` entries instead of their windows, and "Switch to" may not work. X11 (Cinnamon's
  default) has full support.
- **App history** only counts time while LinuxTM is running.
- **Create dump file** needs `gcore` from the `gdb` package.

## Development

```sh
cargo test                         # parser, collector, action and page-model tests
cargo clippy --all-targets -- -D warnings
cargo run -- --page performance
```

The design spec and implementation plan are in `docs/superpowers/`.
