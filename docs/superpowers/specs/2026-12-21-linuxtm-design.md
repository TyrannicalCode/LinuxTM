# LinuxTM — Design Spec

Date: 2026-12-21 · Status: approved for build (user asked for plan-then-build in one go)

## 1. Goal

A native Linux desktop app, written in Rust, that does everything Windows Task Manager does,
tab for tab and action for action, using Linux data sources. It is an original app: own name
("LinuxTM"), own colours, own icons; no Microsoft names, logos, fonts or artwork.

**Reading of the request.** The project is called LinuxTM and the primary target is
Linux Mint (Cinnamon, X11 by default). "Functionally identical Windows Task Manager" is read as
*the same features and workflows, on Linux*. It is not a Windows program and does not run on
Windows.

## 2. Target platform

| Item | Value |
|---|---|
| OS | Linux, kernel ≥ 5.4, systemd ≥ 245 (Mint 21/22, Ubuntu 22.04/24.04, Fedora, Arch) |
| Display | X11 (full features). Wayland: works via XWayland; "Apps" grouping falls back to a heuristic |
| Privileges | Runs as a normal user. Actions that need root use `pkexec` on demand |
| Rust | stable, edition 2021, MSRV 1.85 |
| Binary | single executable `linuxtm`, no runtime services, no daemons |

## 3. Feature map (Windows → LinuxTM)

### 3.1 Window chrome and global
| Windows | LinuxTM |
|---|---|
| Left navigation rail with 7 pages + Settings | Same: Processes, Performance, App history, Startup apps, Users, Details, Services, Settings |
| Search box (filters by name, PID, publisher) | Search box in the header, filters the Processes, Details, Services, Users and Startup pages by name / PID / command line; `Ctrl+F` focuses it |
| "Run new task" | Header button and `Ctrl+N`: dialog with command line + "Run as administrator" (`pkexec`) checkbox |
| "End task" button on the page header | Same, enabled when a row is selected; `Delete` key |
| Efficiency mode | Per-process "Efficiency mode" toggle = nice 19 + `SCHED_IDLE`; leaf icon in Status column |
| Real-time update speed: High / Normal / Low / Paused | Same: 0.5 s / 1 s / 4 s / paused. `F5` = refresh now |
| Always on top, Minimize on use, Default start page, Theme (Light / Dark / System) | Same, in Settings, persisted to `~/.config/linuxtm/settings.json` |
| Compact "fewer details" view | Same: Settings → "Compact mode" shows only the Apps list + End task |
| Ctrl+Shift+Esc | Documented in README: bind it in the desktop's keyboard settings to `linuxtm` (no global hotkey grabbing). Single-instance: a second launch raises the first window |

### 3.2 Processes
- Groups **Apps** (process owns a top-level window), **Background processes** (everything else of the
  current user plus other users' non-kernel processes), **System processes** ("Windows processes"
  equivalent: kernel threads' parents, PID 1, processes owned by root under `system.slice` / `init.scope`).
- Apps are grouped by executable into an expandable row (e.g. "Firefox (12)") whose metrics are the
  sum of its children; children are listed when expanded.
- Columns (toggle via right-click on header): Name, Type, Status, Publisher (package name), PID,
  Process name, Command line, CPU, Memory, Disk, Network, GPU, GPU engine, Power usage,
  Power usage trend.
- Heat colouring of the CPU / Memory / Disk / Network / GPU cells, intensity proportional to share of the
  total. Column headers show the system total ("37% CPU").
- Right-click menu: Expand/Collapse, Switch to (raise window, X11), End task, End process tree,
  Efficiency mode, Resource values → Memory/Disk/Network as Values or Percents, Provide feedback (omitted),
  Create memory dump file (`gcore` if installed, greyed out otherwise), Go to details, Open file location,
  Search online (opens browser with the process name), Properties.
- Status column shows Suspended (state T), Efficiency mode, Zombie.
- Per-process **Network** is not available to unprivileged code on Linux without eBPF; the column
  is present and shows "—" with a tooltip that says why. Disk is `/proc/<pid>/io` read+write bytes/s
  (own processes; others need root → "—").
- Per-process **GPU** comes from DRM `fdinfo` (`drm-engine-*` keys; amdgpu, i915, xe, nouveau, msm,
  panfrost and NVIDIA open modules ≥ 560); "—" where the driver does not expose it.
- Power usage: derived classification from CPU + GPU share (Very low / Low / Moderate / High / Very high),
  like Windows' estimate; trend uses the 2-minute average.

### 3.3 Performance
Left list of devices with sparkline previews; right pane shows the selected device.
- **CPU**: utilisation graph (60 s), toggle overall / logical processors (one small graph per core),
  kernel-time shading (system+irq share). Stats: Utilisation, Speed (avg of `scaling_cur_freq`),
  Base speed (`base_frequency` or `cpuinfo_max_freq`), Processes, Threads, Handles (= open file
  descriptors system-wide from `/proc/sys/fs/file-nr`), Up time, Sockets, Cores, Logical processors,
  Virtualisation (vmx/svm flag), L1/L2/L3 cache (`/sys/devices/system/cpu/cpu0/cache`). Model name in header.
- **Memory**: in-use graph, memory composition bar (In use / Modified (Dirty) / Standby (Cached) / Free),
  In use (Compressed = zswap), Available, Committed (Committed_AS / CommitLimit), Cached,
  Paged pool / Non-paged pool → "Kernel slab reclaimable / unreclaimable", Swap used/total.
  Speed / slots / form factor only if `/sys/firmware/dmi` exposes it; otherwise hidden.
- **Disk N (sdX/nvmeXnY)**: active time % graph, transfer rate graph (read vs write), Active time,
  Avg response time, Read speed, Write speed, Capacity, Formatted, System disk (contains `/`),
  Page file (contains active swap), Type (SSD/HDD from `queue/rotational`, NVMe), model.
- **Ethernet / Wi-Fi (per interface, not lo)**: throughput graph (send vs receive, auto-scaled),
  Send, Receive, Adapter name, Connection type, IPv4, IPv6, link speed, SSID (via `iw`/nmcli if present).
- **GPU N**: utilisation graph, dedicated memory graph; Utilisation, Dedicated memory, Shared memory,
  Driver version, Temperature. Sources: amdgpu sysfs (`gpu_busy_percent`, `mem_info_vram_*`),
  NVIDIA via `nvidia-smi --query-gpu` (run on its own thread every 2 s), Intel i915/xe via
  `fdinfo` sums. Hidden if no GPU is found.
- Right-click on graph: Graph summary view (small borderless always-on-top window with the stats list),
  Copy (copies the stats text to the clipboard), Change graph to (Overall / Logical processors).
- "Open Resource Monitor" link replaced by "Copy diagnostics".

### 3.4 App history
- Table: Name, CPU time, Network (—, same limitation), Metered network (—), Tiles (dropped),
  Disk I/O total. Columns extend with "Launches".
- LinuxTM keeps its own history: every sample adds per-app CPU time and disk bytes, keyed by app name,
  saved every 60 s and on exit to `~/.local/share/linuxtm/app_history.json`.
- Header text "Resource usage since <date> for current user account". "Delete usage history" link resets it.
- Only accumulates while LinuxTM runs; the page states this.

### 3.5 Startup apps
- Sources: XDG autostart (`~/.config/autostart`, `$XDG_CONFIG_DIRS/autostart`, default `/etc/xdg/autostart`)
  plus enabled `systemd --user` units (`systemctl --user list-unit-files --state=enabled`).
- Columns: Name, Publisher (`dpkg -S`/`rpm -qf` owner package of the Exec binary, cached), Status
  (Enabled/Disabled), Startup impact (from `systemd-analyze --user blame` when present, else "Not measured"),
  Source (Autostart file / systemd user unit), Command.
- Enable/Disable: for XDG, write/modify the user copy in `~/.config/autostart/<id>.desktop` setting
  `Hidden=` and `X-GNOME-Autostart-enabled=` (Cinnamon and GNOME both honour these). For units,
  `systemctl --user enable|disable`.
- Header "Last BIOS time: X s" from `systemd-analyze` firmware time when reported.
- Right-click: Enable/Disable, Open file location, Search online, Properties.

### 3.6 Users
- One row per logged-in user (from `loginctl list-sessions`, falling back to UIDs that own processes
  with a login session), expandable to that user's processes.
- Columns: User, Status, ID (session), Session (seat/tty), Client name (remote host), CPU, Memory, Disk,
  Network, GPU.
- Actions: Disconnect (`loginctl lock-session`), Sign out (`loginctl terminate-session`, confirmation
  dialog), Send message (wall/notify — dropped), Manage user accounts (opens the desktop's users settings
  via `cinnamon-settings users` / `gnome-control-center user-accounts` if present).

### 3.7 Details
- Flat table of every process. Default columns: Name, PID, Status, User name, CPU, Memory (private
  working set = RSS anon + swap-less private), Architecture, Description.
- All other columns selectable via "Select columns": PPID, CPU time, Command line, Image path, Threads,
  Handles (fd count), Priority (class name), Base priority (nice), Session ID, Working set (RSS),
  Peak working set (VmHWM), Commit size (VmSize), Shared memory, Page faults, I/O reads, I/O writes,
  I/O read bytes, I/O write bytes, cgroup, Start time, UAC virtualisation (dropped), Elevated (euid==0).
- Right-click: End task, End process tree, Set priority (Realtime/High/Above normal/Normal/
  Below normal/Low), Set affinity, Suspend/Resume (Analyze wait chain replaced by "Show wait channel"
  = `/proc/<pid>/wchan`), Efficiency mode, Create dump file, Open file location, Search online,
  Properties, Go to service(s).
- Priority mapping: Realtime = `SCHED_RR` prio 1 (needs root), High = nice −10, Above normal = −5,
  Normal = 0, Below normal = 5, Low = 19. Raising priority or touching another user's process falls
  back to `pkexec renice`/`pkexec chrt`/`pkexec kill` after a confirmation dialog.
- Confirm dialog on End process ("Do you want to end <name>?"), same as Windows.

### 3.8 Services
- System services from `systemctl list-units --type=service --all` merged with
  `systemctl list-unit-files --type=service` (so disabled/unloaded services show too).
- Columns: Name, PID (MainPID, from `/proc/*/cgroup` mapping), Description, Status
  (Running / Stopped / Failed / Starting…), Group (Startup type: enabled/disabled/static/masked).
- Right-click: Start, Stop, Restart, Enable, Disable, Open Services (launches a terminal with
  `systemctl status`), Search online, Go to details (selects its PID in Details).
- Actions run `systemctl <verb> <unit>` on a worker thread; polkit shows its own password prompt.
- Toggle in the header between System and User (`--user`) services.

## 4. Non-functional
- Idle cost: ≤ 2 % of one core at Normal speed with ~500 processes; memory ≤ 80 MB RSS.
- UI never blocks: collection on a background thread, every external command on a worker thread.
- Every reader tolerates missing files, permission errors and processes vanishing mid-read (shows "—").
- No `unsafe` outside `src/sys/` thin libc wrappers.
- All parsing logic is pure functions over `&str` with fixture tests.

## 5. Out of scope (v1)
Process icons (initials badge instead), per-process network, "Provide feedback", "Send message",
Windows-only columns (UAC virtualisation, Data Execution Prevention), GPU engine breakdown beyond
"3D/Video/Compute" names reported by fdinfo, translations.
