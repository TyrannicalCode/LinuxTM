# LinuxTM: Windows Task Manager look & behaviour — Plan

**Goal:** Make LinuxTM look and behave like Windows 11 Task Manager while keeping its own name, icon and
fonts (no Microsoft logos, icons, Segoe fonts or branding).

## Tasks
1. **Themes** (`ui/theme.rs`): light = white content, #F3F3F3 nav, near-black text; dark = #202020 content,
   #1C1C1C nav, light text. Accent blue selection pill in the nav. Rows: hover tint, selected row accent tint.
2. **Device colours** (`ui/theme.rs`): CPU blue, Memory purple, Disk green, Network orange-brown, GPU blue;
   kernel time = darker shade of the CPU colour. Graph: thin grid, 1 px border in device colour, light area fill.
3. **Heat map**: yellow → orange ramp (light: #FFF4C4 … #FFB34D; dark: muted amber), applied to CPU, Memory,
   Disk, GPU, Power cells; header shows big total percent above column name.
4. **Page header layout** (`ui/mod.rs`): one row — page title left; command bar right (Run new task,
   End task, Efficiency mode, page actions, "⋯" overflow / View menu). Search box moves to a top title strip
   (app icon + "LinuxTM" left, search centred). Remove the status bar (Windows 11 has none); toasts float.
5. **App icons** (`icons.rs`): resolve `.desktop` `Icon=` through the current icon theme (gsettings /
   `~/.config/gtk-3.0/settings.ini`), hicolor and `/usr/share/pixmaps`; PNG/SVG via egui_extras image loaders;
   letter badge fallback. Generic "gear" glyph for system processes.
6. **Context menus in Windows order**
   - Processes: Expand/Collapse, Switch to, End task, Resource values ▸, Efficiency mode, Create memory dump
     file, Go to details, Open file location, Search online, Properties.
   - Details: End task, End process tree, Efficiency mode, Set priority ▸, Set affinity, Analyze wait chain
     (shows wchan), Suspend/Resume, Create memory dump file, Open file location, Search online, Properties,
     Go to service(s).
7. **Behaviour**
   - Processes "End task" ends immediately (no confirm), like Windows; Details End task / End process tree and
     Users Sign out confirm.
   - Shortcuts: Ctrl+Tab / Ctrl+Shift+Tab cycle pages, Alt+E end task, Delete end task, Ctrl+F search, Ctrl+N run,
     F5 refresh, Enter on a row = Switch to (Processes) / Properties (Details), Alt+1…7 jump to page.
   - Performance: double-click graph toggles summary view; right-click Graph summary view / Change graph to / Copy.
   - Processes: single click on group header collapses; double-click app row expands.
8. **Verify**: tests, clippy, screenshots of light and dark pages.
