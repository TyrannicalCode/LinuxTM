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

LinuxTM shows what is running on your PC and what it uses, and lets you act on it. It has the pages
you know from a classic desktop task manager: Processes, Performance, App history, Startup apps,
Users, Details and Services. It is a native program, written in Rust, that reads Linux's own data and
does less work when nobody is looking.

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

## Features

**Processes**
- Apps, background and system processes in groups. An app opens to show its windows and child processes.
- CPU, memory, disk, network, GPU and power use, with heat shading. The headers show totals. Memory,
  disk and network can show as values or percentages.
- Power use in watts, from the processor's and graphics card's own meters, for example "High (29.8 W)".
- Apps whose window has stopped answering are marked "Not responding".
- Optional columns: type, publisher, PID, process name, command line, GPU engine, NPU, NPU engine,
  isolation and power usage trend (a 2-minute average).
- End task, Switch to, Suspend and Resume, Efficiency mode, Create memory dump file, and Restart for
  desktop panels.

**Performance**
- Live graphs for the CPU, memory and every disk, network adapter, GPU and NPU.
- CPU as one graph, per logical processor or per NUMA node, with or without kernel times.
- GPU engine graphs, dedicated and shared memory, temperature and driver details.
- Memory speed, slots used and form factor. Wi-Fi name and signal strength.
- A graph summary view that shows only the graphs, and Copy for the numbers.

**App history**
- CPU time, disk, network (metered, non-metered, downloads, uploads), notifications and launches per
  app. It keeps recording while the window is closed.

**Startup apps**
- Turn autostart entries and systemd user services on or off, and see the CPU time and disk use each
  one was measured to cost at sign-in.

**Users**
- What each signed-in user uses, down to their processes. Connect, lock, sign out or send a message.

**Details**
- Every process, with 52 columns to choose from.
- End process tree, Kill, Set priority, Set affinity, Analyze wait chain and Go to service.
- Properties with General, Process, Security and Details tabs (also on Processes and Startup apps).

**Services**
- System and user systemd services: start, stop, restart, and enable or disable at boot.
- **Open Services** opens a separate window with each service's details, user, restart rules,
  dependencies and log.

**Everywhere**
- Search, sortable columns and keyboard control. Processes can also be found by publisher or PID.
- Run new task, with administrator rights if you want.
- Light and dark themes, a compact mode, and a tray icon with a CPU meter.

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

**Open it with Ctrl+Shift+Esc:** go to **Settings → Keyboard shortcuts** and press **Open LinuxTM with
Ctrl+Shift+Esc**. The button works on Cinnamon, KDE Plasma, GNOME, Budgie, MATE and Xfce. On other
desktops, and with the AppImage on KDE, add a custom shortcut for LinuxTM in the desktop's keyboard
settings. If LinuxTM is already open, the shortcut brings its window to the front.

| Key | Action |
|---|---|
| Ctrl+F | Search |
| Ctrl+N or Alt+N | Run new task |
| Delete or Alt+E | End the selected task |
| Alt+V | Efficiency mode for the selected process |
| Hold Ctrl | Pause the display |
| Ctrl+Tab, Ctrl+Shift+Tab | Next or previous page |
| ↑ ↓ | Move the selection |
| ← → | Collapse or expand a group (Processes) or a user (Users) |
| Enter | Switch to the app (Processes), expand or collapse a user (Users), open Properties (Details) |
| F5 | Refresh now |
| Esc | Clear the search or leave the graph summary view |

**Columns:** click a header to sort by it, and click again to flip the order. Right-click a header to
choose columns on Processes, Users and Details. NPU columns are greyed out on a PC without an NPU.

**Ending tasks:** End task asks a program to close, and stops it by force if it still runs 3 seconds
later. End process tree and Kill use force at once.

- On Processes, End task acts at once, and on a group it ends every process listed in it.
- Details and Users ask first, unless you turn that off in Settings.
- LinuxTM always asks before it ends a system process. It never ends the first process or parts of the
  kernel, because Linux can't run without them.

**Tray icon:** hover for CPU and memory use, click to open, right-click for more. It works on
Cinnamon, KDE, XFCE and MATE; GNOME needs the AppIndicator extension. On X11, *Hide when minimized*
takes the minimized window off the taskbar.

**Analyze wait chain** (right-click on Details) shows what a process is waiting for: a mutex, a
thread, a file lock, a pipe or a child process. Tick processes in it to end them. A chain that leads
back to itself is marked as a possible deadlock.

**Command line:**

```sh
linuxtm --page details    # open on a page, or switch the open window to it
linuxtm --new-instance    # open a second window
linuxtm --services        # open only the Services window
linuxtm --version
```

### Background recorder

A hidden autostart entry, *LinuxTM background recorder*, runs when you sign in:

- **Startup impact:** for the first 60 seconds it measures the CPU time and disk I/O of each startup
  app. High is above 1 s of CPU or 3 MB of disk, Medium above 300 ms or 300 KB, and Low is the rest.
- **App history:** after that it reads your own processes every 10 seconds, and pauses while a
  LinuxTM window is open. Turn this part off with **Settings → Keep recording App history while
  LinuxTM is closed**.

## Extra permissions

LinuxTM never runs as root, and its window has only your own rights. The default install, and every
package except the AppImage, adds two small parts that can do more:

| Part | What it unlocks |
|---|---|
| `linuxtm-helper`, a small process that LinuxTM starts for itself | Disk use and details of other users' processes. High and Realtime priority for your own programs without a password |
| `linuxtm-netd`, a root service | Network use per process, disk percentages, power use, and memory speed and slots |

**How `linuxtm-helper` is limited.** The installed `linuxtm` file carries three Linux capabilities:
`cap_dac_read_search` (read any file), `cap_sys_ptrace` (look into other processes) and `cap_sys_nice`
(raise priority). They are broad, so the window does not keep them. Before it loads anything else,
LinuxTM starts the helper, which takes them over, and the window gives them up for good. The helper
answers eight fixed requests about processes, and changes only programs that are your own. It ends when
LinuxTM does. Programs you start from LinuxTM don't get these rights.

**How `linuxtm-netd` is limited.** It runs as a locked-down systemd service with no network access and
takes no input. It loads small eBPF programs that count network bytes and time disk requests, reads the
processor's energy meter once a second, and writes the totals to `/run/linuxtm`.

**Settings → Extra permissions** shows what is active. Check the service with
`systemctl status linuxtm-netd`.

**Without them** (`./install.sh --no-root` or the AppImage) the rest still works, but Network shows "—",
Disk shows only MB/s, and other users' disk use stays hidden. Power usage also shows "—", unless your
PC lets every user read the energy meter. When an action is refused, LinuxTM offers **Retry as
administrator** where that can help, and your system asks for your password.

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

A change reaches every thread of the program. Threads with a scheduling policy of their own, such as
those that play sound, keep it when you set a priority class.
</details>

## Good to know

What Linux, a driver or the desktop limits:

- **Wayland** does not let programs list other windows. Apps are recognised by their `.desktop`
  entries instead, *Switch to* may not work, and *Hide when minimized* does not. X11 has full support.
- **GPU use per process** needs a driver that reports it: amdgpu, Intel i915 or xe, nouveau, or
  NVIDIA's driver through NVML or `nvidia-smi`. NVIDIA's driver reports no shared GPU memory, so
  that graph stays empty.
- **NPU:** the graph works on Intel NPUs only. Per process, AMD's driver reports time and memory,
  and Intel's reports only memory, on new kernels. The per-process columns have been tested with
  simulated driver data, not on a real NPU.

How some numbers are made:

- **Network** counts TCP and UDP bytes, including traffic inside your PC, from when the service
  starts. The percentage is of the link speed.
- **Disk percent** is how long a process kept its busiest disk active. Delayed writes count for the
  program that wrote the file, but on encrypted disks they can show under "Linux kernel".
- **Power usage** is measured, then split by use. A process gets the processor's power (Intel and AMD
  energy counters) times its share of processor time, plus the graphics card's power (NVIDIA, AMD or
  Intel cards) times its share of the card's time. Power used while processors are idle is given to
  nobody, and built-in graphics count as part of the processor. Where nothing is measured, as in most
  virtual machines, the column shows "—". With more than one NVIDIA card, their part is left out. Words such as Low and High follow LinuxTM's own limits.
- **Cycle** (Details) is a process's share of all processor cycles, all its threads included.
- **Not responding** means that a window did not answer for 5 seconds. Only X11 windows that support
  this check can be asked, as most do. On Wayland that covers only X11 programs.
- **Isolation** shows Flatpak, Snap, Container or Sandbox. It does not show AppArmor or systemd
  restrictions on ordinary programs.
- **App history** can miss programs that start and end between two readings, and the last minute
  before you open LinuxTM. The AppImage records only while its window is open.
- **Update speed** is 0.5, 1 or 4 seconds, or paused. While the window is minimized, covered or on
  another workspace, processes are read every 5 seconds. Processes that sleep are not read again at
  every update, so a change made to one from outside LinuxTM can show up to 10 updates late.
- **Analyze wait chain** knows glibc mutexes. It does not follow other kinds of locks, D-Bus calls
  or sockets.

Some features use another program:

| Feature | Needs |
|---|---|
| Create memory dump file | `gcore`, from the `gdb` package |
| Browse… in Run new task | `zenity`, `kdialog` or `yad` |
| Wi-Fi details, metered network | NetworkManager |
| Notification counts in App history | `dbus-monitor` |
| Send message | `notify-send` |
| Actions that ask for a password | `pkexec`, from polkit |
| Startup services, Users, Services | systemd |

Settings are saved in `~/.config/linuxtm`, and history in `~/.local/share/linuxtm`. Memory dumps go to
`~/.local/share/linuxtm/dumps`, which only you can open, because they can hold passwords.

## Development

```sh
cargo run -- --page performance
cargo test                                   # the eBPF end-to-end test runs only as root
cargo clippy --all-targets -- -D warnings
```

Every pull request runs the tests and clippy. [packaging/README.md](packaging/README.md) explains how
releases and the package repositories are built.

## License

[MIT](LICENSE). LinuxTM is an independent project and is not affiliated with Microsoft.
