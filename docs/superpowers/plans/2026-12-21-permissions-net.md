# Extra Permissions, Per-Process Network and Column Sorting — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Unlock the features that v0.2 could not show without root (other users' disk I/O, realtime priority, per-process network) using narrowly scoped permissions, and make every table column sortable by clicking its header.

**Architecture:** The app binary gets *permitted-only* file capabilities (`cap_sys_ptrace,cap_sys_nice+p`) and raises them into the effective set only on the collector and worker threads. A separate root helper, `linuxtm-netd`, loads a tiny hand-assembled eBPF program that sums socket bytes per process and publishes them once a second in `/run/linuxtm/netstats`, which the collector reads like any `/proc` file. No part of the GUI ever runs as root.

**Tech Stack:** Rust 1.97 (MSRV 1.85), eframe/egui 0.38, libc raw syscalls (`capget`/`capset`, `bpf`, `perf_event_open`). No aya/libbpf/clang (not available, not needed for ~20 instructions).

**Spec:** user request "unlock each feature minus the gpu usage for older drivers" + "allow sorting each row by highest/lowest use"; base design `docs/superpowers/specs/2026-12-21-linuxtm-design.md`.

## Global Constraints

- Never run the GUI as root; never set effective caps on the UI/GL thread.
- File caps: exactly `cap_sys_ptrace,cap_sys_nice+p` on a root-owned `/usr/local/bin/linuxtm` (mode 0755).
- Helper: `/usr/local/libexec/linuxtm-netd`, unit `/etc/systemd/system/linuxtm-netd.service`, output `/run/linuxtm/netstats` (0644), format `tgid tx_bytes rx_bytes\n` per line, first line `# linuxtm-netd 1`.
- Only AF_INET (2) and AF_INET6 (10) traffic counts; `MSG_PEEK` receives do not count.
- GPU usage on older NVIDIA drivers stays out of scope.
- Everything degrades gracefully: no caps → v0.2 behaviour; no helper → Network column shows "—" with a tooltip saying why.
- Installer root steps are default-on with `--no-root` opt-out; uninstaller removes everything it installed.
- No Microsoft names, logos, icons or Segoe fonts.

## Review Focus

- Header click on a table whose body has `Sense::click()`: the header row swallows the click (current bug) → click must sort on every page.
- A pid reused after exit gets another process's byte totals → rates keyed by (pid, starttime), helper prunes dead tgids, first sample after a new key yields 0 not a spike.
- Counter reset (helper restarted, counters smaller than last sample) → rate 0, never negative/huge.
- Kernel without `sock:sock_send_length` (< 6.4) → kprobe fallback; kernel without either → helper exits with a clear log line, app shows "—".
- Stale netstats (helper stopped, file left behind) → treat file older than 5 s as absent.

---

### Task 1: Clickable, sortable headers everywhere

**Files:** Modify `src/ui/table.rs`, `src/ui/{processes,details,services,startup,app_history,users}.rs`

**Interfaces:**
- Produces: `table::header_label(ui, c, &SortState, total: Option<String>)`, `table::header_response(&Response, c, &mut SortState, all, &mut ids) -> bool` (sort on click, column menu on right-click). `ColumnDef.desc_first: bool` (set from `numeric` by `col()`, forced on with `const fn desc(self)`). `SortState::header_clicked` starts at `desc_first`.

- [ ] Test `sort_toggle` extended: `col("power",..,false).desc()` first click → `desc == true`.
- [ ] Use the `Response` returned by `h.col(..)` (it carries the table's click sense) instead of an inner `interact`.
- [ ] Processes: power/powertrend/network get `.desc()`; Users page gets a SortState and sortable User/Status/CPU/Memory/Disk/Network columns.
- [ ] Verify under Xvfb: clicking Memory then Memory again flips order.

### Task 2: Thread-scoped capabilities

**Files:** Modify `src/sys/mod.rs`, `src/collect/mod.rs`, `src/actions.rs`, `src/ui/settings_page.rs`

**Interfaces:**
- Produces: `sys::Caps { ptrace: bool, nice: bool }`, `sys::permitted_caps() -> Caps`, `sys::raise_thread_caps() -> Caps` (copies permitted∩{SYS_PTRACE=19, SYS_NICE=23} into effective for the calling thread via `SYS_capset`, version `_LINUX_CAPABILITY_VERSION_3 = 0x20080522`).
- [ ] Unit test: `parse_cap_hex` on `CapPrm` lines from `/proc/self/status`.
- [ ] Call `raise_thread_caps()` first thing in the collector thread, slow thread and worker thread.
- [ ] Settings → "Extra permissions" status block: caps present, helper running.

### Task 3: netstats parser + rate tracking

**Files:** Create `src/parse/net.rs`; modify `src/parse/mod.rs`, `src/collect/process.rs`, `src/collect/mod.rs`

**Interfaces:**
- Produces: `parse_netstats(&str) -> HashMap<i32, (u64, u64)>`; `ProcSample.net: Option<(u64,u64)>`; `ProcessInfo.net_bps: Option<f64>` (tx+rx bytes/s), `ProcessInfo.net_tx_bps`, `net_rx_bps`; `Snapshot.net_helper: NetHelper { Running, Stale, Missing }`.
- [ ] Tests: comment/blank lines skipped, malformed lines skipped, counter reset → 0 rate.

### Task 4: `linuxtm-netd` helper

**Files:** Create `src/netbpf.rs` (assembler + loader, root-only code paths), `src/bin/linuxtm-netd.rs`, `assets/linuxtm-netd.service`

**Interfaces:**
- Produces: `netbpf::Tracker::open() -> Result<Tracker>`, `Tracker::read() -> Vec<(u32,u64,u64)>`, `Tracker::prune(alive: &HashSet<u32>)`.
- Map: `BPF_MAP_TYPE_HASH`, key u32 tgid, value `{u64 tx; u64 rx}`, 16384 entries.
- Primary attach: tracepoints `sock/sock_send_length`, `sock/sock_recv_length` (field offsets read from tracefs `format`; skip unless family ∈ {2,10}, ret > 0, and for recv `flags & MSG_PEEK == 0`).
- Fallback (kernel < 6.4): kprobes `tcp_sendmsg`/`udp_sendmsg`/`udpv6_sendmsg` (arg3), `tcp_cleanup_rbuf` (arg2), kretprobes `udp_recvmsg`/`udpv6_recvmsg` (rc > 0), via the kprobe PMU.
- Tracefs: `/sys/kernel/tracing`, `/sys/kernel/debug/tracing`, else mount a private tracefs under `/run/linuxtm/tracefs`.
- [ ] Test (root only, skipped otherwise): load + attach, `curl`-free loopback TCP transfer of 1 MiB from the test process, assert own tgid tx ≥ 1 MiB and rx ≥ 1 MiB.
- [ ] Unit test: instruction encoding of a known instruction.

### Task 5: Show network everywhere

**Files:** `src/ui/processes.rs`, `src/ui/details.rs` (Network, Sent, Received columns), `src/ui/users.rs`, `src/app_history.rs` (`net_bytes` with `#[serde(default)]`), `src/ui/app_history.rs`
- [ ] Network column total in header = sum of per-process rates ÷ link speed is not knowable → show total Mbps of all processes like Windows' percent-of-adapter only when one adapter is up with known speed, else rate text.

### Task 6: Installer, uninstaller, docs

**Files:** `install.sh`, `uninstall.sh`, `README.md`
- [ ] `install.sh`: build both binaries; user-local install as before; then (unless `--no-root`) `sudo install -o root -m 0755` to `/usr/local/bin/linuxtm`, `setcap cap_sys_ptrace,cap_sys_nice+p`, helper + unit, `systemctl daemon-reload && systemctl enable --now linuxtm-netd`, remove `~/.local/bin/linuxtm` so the capable copy wins on PATH; desktop entry `Exec=` points at the binary actually installed.
- [ ] `uninstall.sh`: disable/stop service, remove unit, helper, `/usr/local/bin/linuxtm`, `/run/linuxtm`.
- [ ] Full test + clippy `-D warnings`, commit, refresh deliverables.
