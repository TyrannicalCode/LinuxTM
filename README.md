# LinuxTM

A task manager for Linux written in Rust. It gives you every page and action of the classic desktop
task manager — Processes, Performance, App history, Startup apps, Users, Details and Services — using
Linux data sources, with its own look.

## Install

### From packages

Each release has a `.deb` (Debian, Ubuntu, Linux Mint), `.rpm` (Fedora, openSUSE), Arch package,
AppImage and tarball, for x86-64 with glibc 2.35 or newer. Add the signed package repository from the
[packages page](https://tyrannicalcode.github.io/LinuxTM/) to get updates with `apt upgrade`, `dnf upgrade`, `zypper update` or `pacman -Syu`.
The packages set up the same extra permissions and network helper as `./install.sh`. How releases
are built and published: [packaging/README.md](packaging/README.md).

### From source

You need a Rust toolchain (`rustup`, Rust 1.85 or newer). On Debian, Ubuntu and Linux Mint the runtime
libraries are normally already present; if the build or launch complains, install:

```sh
sudo apt install build-essential libxkbcommon-x11-0 libgl1
```

Then:

```sh
./install.sh          # builds, installs with the extra permissions below (asks for your password once)
linuxtm               # or open "LinuxTM" from the app menu
```

`./install.sh --no-root` installs to `~/.local/bin` only, with nothing that needs root (the Network
column then shows "—" and other users' disk I/O stays hidden). `./uninstall.sh` removes everything
either way.

### Extra permissions

LinuxTM itself never runs as root. The default install adds two narrow things:

| What | How | Unlocks |
|---|---|---|
| `/usr/local/bin/linuxtm` (owned by root) gets the file capabilities `cap_sys_ptrace,cap_sys_nice` in the *permitted* set only | Nothing is active at start. LinuxTM switches the two on only for its background data-collection and action threads, never for the window or graphics threads, and child programs it starts get none | Disk usage and details of other users' processes; High and Realtime priority without a password prompt |
| `linuxtm-netd`, a small service (`/usr/local/libexec/linuxtm-netd`, unit `linuxtm-netd.service`) | Runs as root under a locked-down systemd unit with no network access. It loads a ~30-instruction eBPF program on the kernel's socket send/receive tracepoints (Linux 6.4+; kprobes on older kernels) and once a second writes per-process byte totals to `/run/linuxtm/netstats` | The Network column on Processes, Users and Details, and network totals in App history |

**Settings → Extra permissions** shows which of these are active. Check the helper with
`systemctl status linuxtm-netd`.

**Ctrl+Shift+Esc:** open your desktop's keyboard settings (Cinnamon: *Keyboard → Shortcuts → Custom
Shortcuts*), add a shortcut with the command `linuxtm` and bind it to Ctrl+Shift+Esc. LinuxTM is
single-instance, so pressing it again brings the open window to the front.

Command-line options: `linuxtm --page details` opens a page directly (or switches the open window to
it); `--new-instance` skips the single-instance check; `--record-startup` is the startup recorder
described below. Right-click LinuxTM's launcher in the panel for shortcuts to Performance, Details,
Services and Users.

**Tray icon:** LinuxTM shows a small CPU meter in the system tray (Cinnamon, KDE, XFCE, MATE; GNOME
needs the AppIndicator extension). Hover for CPU and memory, click to open, right-click for Always on
top and Exit. With *Hide when minimized* on (X11), the minimized window leaves the taskbar and comes
back from the tray icon.

**Startup impact:** the installer adds a hidden autostart entry, *LinuxTM startup recorder*. At each
sign-in it waits 60 seconds, measures CPU time and disk I/O of every startup app's processes, saves
the result to `~/.local/share/linuxtm/startup_impact.json` and exits. Impact is High above 1 s of CPU
or 3 MB of disk, Medium above 300 ms or 300 KB, otherwise Low.

## What each page does

| Page | What you get | Where the data comes from |
|---|---|---|
| **Processes** | Apps / Background / System groups, apps expand to their child processes and window titles; CPU, Memory, Disk, Network, GPU, Power usage and Power usage trend with heat shading; header totals; End task, End process tree, Efficiency mode, Suspend/Resume, Switch to, Go to details, Open file location, Search online, Create dump file, Properties | `/proc`, X11 `_NET_CLIENT_LIST` + `_NET_WM_PID`, `.desktop` entries |
| **Performance** | CPU (overall, NUMA nodes or per logical processor, kernel time shading), Memory (composition bar, committed, cached, swap, speed, slots used, form factor, hardware reserved), each Disk (active time, transfer rate, response time, capacity, system disk, swap), each network adapter (send/receive, IPv4/IPv6, link speed, SSID, signal strength, DNS name), each GPU (four engine graphs with pickers, dedicated and shared memory, temperature, driver version and date, OpenGL and Vulkan versions), NPUs; graph summary window; Copy (Ctrl+C) | `/proc/stat`, `/proc/meminfo`, `/proc/diskstats`, `/proc/net/dev`, `/sys`, SMBIOS (via the helper), NetworkManager, `nvidia-smi`, amdgpu sysfs, DRM fdinfo, `/sys/class/accel` |
| **App history** | CPU time, network, metered and non-metered network, downloads, uploads, notifications, disk I/O and launches per app since a date; optionally every process; Delete usage history | Recorded by LinuxTM while it runs, saved in `~/.local/share/linuxtm/app_history.json` |
| **Startup apps** | Name, publisher (owning package), status, measured startup impact, CPU and disk I/O at startup, running now, disabled time, source, command; Enable/Disable; last firmware (BIOS) time | XDG autostart folders, `systemctl --user`, `systemd-analyze`, the startup recorder |
| **Users** | One row per signed-in user with client name, CPU/memory/disk/network/GPU totals and GPU engine, expandable to their processes; Connect, Disconnect (lock), Sign out, Send message, Manage user accounts; full account names | `loginctl`, `/etc/passwd`, `/proc` |
| **Details** | Every process with 30+ selectable columns (PID, status, user, CPU, private working set, architecture, description, CPU time, threads, handles, base priority, commit size, page faults, I/O counters, network rate and bytes sent/received, cgroup, systemd unit, start time, elevated, publisher, package name, platform, CPU Utility, cycle, working set and page fault deltas, GPU engine and memory, power throttling, hardware-enforced stack protection…); Set priority, Set affinity, Suspend, Kill, Go to service(s) and everything above | `/proc` |
| **Services** | System or per-user systemd services: name, PID, description, status, startup type; Start, Stop, Restart, Enable, Disable, open status in a terminal, Go to details | `systemctl` (polkit asks for your password when needed) |
| **Settings** | Theme (system/light/dark), default start page, update speed (High 0.5 s, Normal 1 s, Low 4 s, Paused), always on top, minimize on use, compact mode, tray icon, hide when minimized, confirm before ending, ask before Efficiency mode, full account names, history for all processes | `~/.config/linuxtm/settings.json` |

Click any column header to sort by it: usage columns (CPU, Memory, Disk, Network, GPU, Power usage)
sort highest first, names sort A to Z, and a second click flips the order.

Keyboard: **Ctrl+F** search, **Ctrl+N** or **Alt+N** run new task (with recent commands and Browse…),
**Delete** or **Alt+E** end the selected task, **Alt+V** Efficiency mode, hold **Ctrl** to pause the display,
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

With the default install, raising priority and Realtime work directly. Without it (or for actions on
another user's process, such as ending it), LinuxTM tells you and offers **Retry as administrator**,
which runs the equivalent `kill`/`renice`/`chrt`/`taskset` command through `pkexec`.

## Limits on Linux

- **Per-process network usage** counts TCP and UDP bytes over IPv4 and IPv6 sent and received by each
  process (including loopback traffic), from the moment the helper starts. It needs the default install;
  with `--no-root` the Network column shows "—".
- **Disk I/O of other users' processes** needs the default install; with `--no-root` it shows "—".
- **Per-process GPU usage** comes from DRM fdinfo (amdgpu, Intel i915/xe, nouveau, NVIDIA open
  kernel modules) or, with the proprietary NVIDIA driver, from `nvidia-smi pmon` (shader utilisation,
  refreshed about every 3 seconds).
- **Wayland** does not let other programs list windows, so on a Wayland session apps are recognised
  by their `.desktop` entries instead of their windows, and "Switch to" may not work. X11 (Cinnamon's
  default) has full support.
- **App history** only counts time while LinuxTM is running. Notifications are counted by the app name
  each program gives the notification service.
- **NPU** usage is shown for Intel NPUs (intel_vpu); other NPU drivers are listed without a graph.
- **Cycle** (Details) is each process's share of scheduler run time, since Linux has no per-process
  cycle counter without `perf`.
- **Send message** to another user needs an administrator password.
- **Browse…** in Run new task needs `zenity`, `kdialog` or `yad`.
- **Create dump file** needs `gcore` from the `gdb` package.

## Development

```sh
cargo test                         # parser, collector, action and page-model tests
                                   # (the eBPF end-to-end test runs only as root)
cargo clippy --all-targets -- -D warnings
cargo run -- --page performance
```

The design spec and implementation plan are in `docs/superpowers/`.
