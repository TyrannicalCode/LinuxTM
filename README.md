<p align="center">
  <img src="assets/linuxtm.svg" width="96" alt="LinuxTM icon">
</p>

<h1 align="center">LinuxTM</h1>

<p align="center">
  A full-featured task manager for Linux, with every page of the classic desktop task manager.
  <br>
  <a href="https://github.com/TyrannicalCode/LinuxTM/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/TyrannicalCode/LinuxTM"></a>
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-blue"></a>
  <img alt="Written in Rust" src="https://img.shields.io/badge/rust-1.85%2B-orange">
</p>

<p align="center">
  <img src="docs/screenshots/processes.png" alt="The Processes page" width="900">
</p>

LinuxTM gives you Processes, Performance, App history, Startup apps, Users, Details and Services
in one fast native window, using Linux's own data sources. If you have used a desktop task manager
before, you already know how to use it.

## Features

- **Processes** grouped into Apps, Background and System, with CPU, memory, disk, network, GPU and
  power columns, heat shading, End task, End process tree, Efficiency mode, Suspend and Resume.
- **Performance** graphs for CPU, memory, every disk, every network adapter, every GPU (with engine
  graphs) and Intel NPUs, plus a compact graph summary window.
- **Per-process network and GPU usage**, measured with a small eBPF helper and DRM fdinfo or
  NVML (or `nvidia-smi`).
- **App history** of CPU time, network, disk I/O, notifications and launches per app.
- **Startup apps** from XDG autostart and systemd user units, with measured startup impact.
- **Users**, **Details** (30+ columns, priority and affinity) and **Services** (start, stop,
  enable and disable systemd units).
- Light and dark themes, a tray icon with a CPU meter, single-instance window, keyboard shortcuts
  and sortable columns everywhere.

<table>
  <tr>
    <td><img src="docs/screenshots/performance-dark.png" alt="The Performance page in the dark theme"></td>
    <td><img src="docs/screenshots/details.png" alt="The Details page"></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/processes-dark.png" alt="The Processes page in the dark theme"></td>
    <td><img src="docs/screenshots/settings.png" alt="The Settings page"></td>
  </tr>
</table>

## Install

Packages are built for x86-64 with glibc 2.35 or newer (Debian 12, Ubuntu 22.04, Linux Mint 21,
Fedora, openSUSE and Arch, or newer). Adding the signed repository means LinuxTM updates along with
the rest of your system. The packages also set up the [extra permissions](#extra-permissions).

The signing key fingerprint is `6E43 68A0 B9C8 0930 DD5A 001A CE0E 8B61 3078 3852`.

<details open>
<summary><b>Debian, Ubuntu, Linux Mint</b> (apt)</summary>

```sh
sudo install -d -m 0755 /etc/apt/keyrings
curl -fsSL https://tyrannicalcode.github.io/LinuxTM/linuxtm.gpg | sudo tee /etc/apt/keyrings/linuxtm.gpg >/dev/null
echo "deb [arch=amd64 signed-by=/etc/apt/keyrings/linuxtm.gpg] https://tyrannicalcode.github.io/LinuxTM/apt stable main" | sudo tee /etc/apt/sources.list.d/linuxtm.list
sudo apt update
sudo apt install linuxtm
```
</details>

<details>
<summary><b>Fedora</b> (dnf)</summary>

```sh
sudo rpm --import https://tyrannicalcode.github.io/LinuxTM/linuxtm.asc
sudo curl -fsSL -o /etc/yum.repos.d/linuxtm.repo https://tyrannicalcode.github.io/LinuxTM/rpm/linuxtm.repo
sudo dnf install linuxtm
```
</details>

<details>
<summary><b>openSUSE</b> (zypper)</summary>

```sh
sudo rpm --import https://tyrannicalcode.github.io/LinuxTM/linuxtm.asc
sudo curl -fsSL -o /etc/zypp/repos.d/linuxtm.repo https://tyrannicalcode.github.io/LinuxTM/rpm/linuxtm.repo
sudo zypper refresh
sudo zypper install linuxtm
```
</details>

<details>
<summary><b>Arch Linux</b> (pacman)</summary>

```sh
curl -fsSL https://tyrannicalcode.github.io/LinuxTM/linuxtm.asc | sudo pacman-key --add -
sudo pacman-key --lsign-key 6E4368A0B9C80930DD5A001ACE0E8B6130783852
printf '\n[linuxtm]\nServer = https://tyrannicalcode.github.io/LinuxTM/arch/$arch\n' | sudo tee -a /etc/pacman.conf
sudo pacman -Syu linuxtm
```
</details>

<details>
<summary><b>Any other distribution</b> (tarball or AppImage)</summary>

Download from the [latest release](https://github.com/TyrannicalCode/LinuxTM/releases/latest):

- **Tarball** (`linuxtm-VERSION-x86_64-linux.tar.gz`): unpack it and run `./install.sh`, or
  `./install.sh --no-root` for an install that needs no administrator rights.
- **AppImage**: make it executable and run it. It needs no install, but runs without the extra
  permissions, so the per-process Network column stays empty.

`SHA256SUMS` on each release lists the checksums.
</details>

<details>
<summary><b>From source</b></summary>

You need Rust 1.85 or newer (`rustup`). On Debian, Ubuntu and Linux Mint, if the build or launch
complains about missing libraries, install them with
`sudo apt install build-essential libxkbcommon-x11-0 libgl1`. Then:

```sh
git clone https://github.com/TyrannicalCode/LinuxTM.git
cd LinuxTM
./install.sh            # asks for your password once, for the extra permissions
```

`./install.sh --no-root` installs to `~/.local/bin` with nothing that needs root.
`./uninstall.sh` removes either kind of install.
</details>

Then open **LinuxTM** from your app menu, or run `linuxtm`.

## Usage

**Ctrl+Shift+Esc:** add a custom keyboard shortcut in your desktop settings (on Cinnamon,
*Keyboard → Shortcuts → Custom Shortcuts*) with the command `linuxtm`. LinuxTM runs as a single
instance, so the shortcut brings the open window to the front.

| Key | Action |
|---|---|
| Ctrl+F | Search |
| Ctrl+N or Alt+N | Run new task |
| Delete or Alt+E | End the selected task |
| Alt+V | Efficiency mode |
| Hold Ctrl | Pause the display |
| Ctrl+Tab, Ctrl+Shift+Tab | Next or previous page |
| ↑ ↓ ← → | Move the selection, collapse or expand a group |
| Enter | Switch to the app (Processes) or open Properties (Details) |
| F5 | Refresh |
| Esc | Clear the search or leave the graph summary view |

Click a column header to sort by it. Usage columns sort highest first, and a second click flips the
order. Double-click a Performance graph for the graph summary view.

Command-line options:

```sh
linuxtm --page details    # open on a page, or switch the open window to it
linuxtm --new-instance    # skip the single-instance check
```

**Tray icon:** a small CPU meter in the system tray (Cinnamon, KDE, XFCE and MATE; GNOME needs the
AppIndicator extension). Hover for CPU and memory, click to open, right-click for more. With
*Hide when minimized* on (X11), the minimized window leaves the taskbar and comes back from the tray.

**Background recorder:** a hidden autostart entry, *LinuxTM background recorder*, does two things:

- *Startup impact:* 60 seconds after each sign-in it measures the CPU time and disk I/O of every
  startup app. Impact is High above 1 s of CPU or 3 MB of disk, Medium above 300 ms or 300 KB,
  otherwise Low.
- *App history:* it then keeps App history going while the window is closed, reading your own
  processes every 10 seconds. It pauses while LinuxTM is open, which records by itself. Turn it off
  with **Settings → Keep recording App history while LinuxTM is closed**.

**Analyze wait chain** (Details, right-click) shows a tree of what a process waits for: a mutex, a
thread it joins, a file lock, a pipe or a child process. Tick processes in it to end them. A chain
that leads back to itself is marked as a possible deadlock.

## Extra permissions

LinuxTM itself never runs as root. The default install (and every package except the AppImage)
adds two narrow things:

| What | How | Unlocks |
|---|---|---|
| File capabilities `cap_sys_ptrace,cap_sys_nice` on the `linuxtm` program, in the *permitted* set only | Nothing is active at start. LinuxTM switches them on only for its background data-collection and action threads, never for the window, and programs it starts get none | Disk usage and details of other users' processes; High and Realtime priority without a password prompt |
| `linuxtm-netd`, a small root service | Runs under a locked-down systemd unit with no network access. It loads a tiny eBPF program on the kernel's socket send and receive tracepoints (Linux 6.4+, kprobes on older kernels) and writes per-process byte totals to `/run/linuxtm/netstats` once a second. More small programs on the kernel's block and writeback tracepoints time disk requests, for `/run/linuxtm/diskstats` | The Network column on Processes, Users and Details, network totals in App history, and Disk as a percentage |

**Settings → Extra permissions** shows which are active. Check the helper with
`systemctl status linuxtm-netd`.

Without them (`./install.sh --no-root` or the AppImage), the Network column shows "—", Disk has no percentages, other
users' disk I/O stays hidden, and priority changes and actions on other users' processes offer
**Retry as administrator**, which runs the matching `kill`, `renice`, `chrt` or `taskset` command
through `pkexec`.

<details>
<summary><b>How priority classes map to Linux</b></summary>

| Class | Linux setting |
|---|---|
| Realtime | `SCHED_RR`, priority 1 |
| High | nice −10 |
| Above normal | nice −5 |
| Normal | nice 0 |
| Below normal | nice 5 |
| Low | nice 19 |
| Efficiency mode | nice 19 + `SCHED_IDLE` |
</details>

## What each page shows

<details>
<summary>Full list of columns, actions and data sources</summary>

| Page | What you get | Where the data comes from |
|---|---|---|
| **Processes** | Apps / Background / System groups, apps expand to their child processes and window titles; CPU, Memory, Disk, Network, GPU, Power usage and Power usage trend with heat shading; optional NPU, NPU engine and Isolation columns; header totals; End task, End process tree, Efficiency mode, Suspend/Resume, Switch to, Go to details, Open file location, Search online, Create dump file, Properties | `/proc`, X11 `_NET_CLIENT_LIST` + `_NET_WM_PID`, `.desktop` entries |
| **Performance** | CPU (overall, NUMA nodes or per logical processor, kernel time shading), Memory (composition bar, committed, cached, swap, speed, slots used, form factor, hardware reserved), each Disk (active time, transfer rate, response time, capacity, system disk, swap), each network adapter (send/receive, IPv4/IPv6, link speed, SSID, signal strength, DNS name), each GPU (four engine graphs with pickers, dedicated and shared memory, temperature, driver version and date, OpenGL and Vulkan versions), NPUs; graph summary window; Copy (Ctrl+C) | `/proc/stat`, `/proc/meminfo`, `/proc/diskstats`, `/proc/net/dev`, `/sys`, SMBIOS (via the helper), NetworkManager, NVML (or `nvidia-smi`), amdgpu sysfs, DRM fdinfo, `/sys/class/accel` |
| **App history** | CPU time, network, metered and non-metered network, downloads, uploads, notifications, disk I/O and launches per app since a date; optionally every process; Delete usage history | Recorded by the window while open and by the background recorder while closed, saved in `~/.local/share/linuxtm/app_history.json` |
| **Startup apps** | Name, publisher (owning package), status, measured startup impact, CPU and disk I/O at startup, running now, disabled time, source, command; Enable/Disable; last firmware (BIOS) time | XDG autostart folders, `systemctl --user`, `systemd-analyze`, the background recorder |
| **Users** | One row per signed-in user with client name, CPU/memory/disk/network/GPU/NPU totals and engines, expandable to their processes; Connect, Disconnect (lock), Sign out, Send message, Manage user accounts; full account names | `loginctl`, `/etc/passwd`, `/proc` |
| **Details** | Every process with 30+ selectable columns (PID, status, user, CPU, private working set, architecture, description, CPU time, threads, handles, base priority, commit size, page faults, I/O counters, network rate and bytes, cgroup, systemd unit, start time, elevated, publisher, package name, isolation, GPU and NPU engine and memory, and more); Set priority, Set affinity, Analyze wait chain, Suspend, Kill, Go to service(s) | `/proc` |
| **Services** | System or per-user systemd services: name, PID, description, status, startup type; Start, Stop, Restart, Enable, Disable, open status in a terminal, Go to details | `systemctl` (polkit asks for your password when needed) |
| **Settings** | Theme (system/light/dark), default start page, update speed (High 0.5 s, Normal 1 s, Low 4 s, Paused), always on top, minimize on use, compact mode, tray icon, hide when minimized, confirm before ending, ask before Efficiency mode, full account names, history for all processes | `~/.config/linuxtm/settings.json` |
</details>

## Known limits

- **Per-process network usage** counts TCP and UDP bytes (IPv4 and IPv6, including loopback) from
  the moment the helper starts, and needs the extra permissions.
- **Per-process GPU usage** comes from DRM fdinfo (amdgpu, Intel i915/xe, nouveau, NVIDIA open
  kernel modules) or, with the proprietary NVIDIA driver, from NVML (`libnvidia-ml`, part of the
  driver), with `nvidia-smi pmon` as a fallback.
- **Wayland** does not let programs list other windows, so on Wayland apps are recognised by their
  `.desktop` entries and "Switch to" may not work. X11 has full support.
- **App history** misses programs that start and end between two readings: 10 seconds while the
  window is closed, one second while it is open (5 seconds when minimized or covered). The file is
  written once a minute, so programs that ended in the minute before you open LinuxTM can be missing too. The AppImage has no background recorder.
- **Disk percent** (Processes, Users) is measured by the helper: how long each process's requests
  kept each disk active. For an app that uses several disks it shows the busiest one. Writes that
  Linux saves up and sends later count for the program that wrote the file, but on
  encrypted disks they can show up under "Linux kernel" instead. Without the helper the column
  stays in MB/s. **Network percent** is of the link speed, and stays in Mbps when no adapter reports one.
- **Shared GPU memory** comes from amdgpu, or from DRM fdinfo (Intel and others). NVIDIA's driver
  does not report any, so that graph stays empty.
- **Analyze wait chain** knows glibc mutexes; locks of other runtimes, D-Bus calls and sockets are
  not followed.
- **Quiet redraws:** LinuxTM redraws only when something on screen changes: static pages, and
  windows that are covered, minimized or on another workspace, update every 5 s.
- **NPU** graphs work for Intel NPUs (`intel_vpu`); other NPUs are listed without a graph. NPU use per
  process works the other way round: AMD's driver (`amdxdna`) reports time and memory, Intel's only
  memory, and only on new kernels, so NPU % shows "—" there. On a PC without an NPU these columns are
  greyed out. They were tested with simulated driver output, not on a real NPU.
- **Isolation** shows Flatpak, Snap, Container, or Sandbox for a process that shut itself in (its own
  PID namespace, or its own user namespace with a system call filter). It does not show AppArmor or
  systemd restrictions of ordinary programs.
- **Cycle** (Details) is each process's share of scheduler run time, since Linux has no per-process
  cycle counter without `perf`.
- **Send message** to another user needs an administrator password, **Browse…** in Run new task
  needs `zenity`, `kdialog` or `yad`, and **Create dump file** needs `gcore` from `gdb`.

## Development

```sh
cargo run -- --page performance
cargo test                                   # the eBPF end-to-end test runs only as root
cargo clippy --all-targets -- -D warnings
```

How releases and the package repositories are built: [packaging/README.md](packaging/README.md).

## License

[MIT](LICENSE). LinuxTM is an independent project and is not affiliated with Microsoft.
