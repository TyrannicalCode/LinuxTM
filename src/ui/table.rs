//! Shared table pieces: column definitions, sort state, header and column chooser.

use egui::{RichText, Ui};

#[derive(Clone, Copy, Debug)]
pub struct ColumnDef {
    pub id: &'static str,
    pub title: &'static str,
    pub width: f32,
    pub numeric: bool,
    /// First click sorts highest-first (usage columns).
    pub desc_first: bool,
    /// Off and greyed out in the column chooser on a PC without an NPU.
    pub needs_npu: bool,
}

pub const fn col(id: &'static str, title: &'static str, width: f32, numeric: bool) -> ColumnDef {
    ColumnDef { id, title, width, numeric, desc_first: numeric, needs_npu: false }
}

impl ColumnDef {
    /// Sort highest-first on the first click even though the column is not numeric text.
    pub const fn desc(mut self) -> ColumnDef {
        self.desc_first = true;
        self
    }
    /// Sort lowest-first on the first click (ids such as PID).
    pub const fn asc(mut self) -> ColumnDef {
        self.desc_first = false;
        self
    }
    pub const fn needs_npu(mut self) -> ColumnDef {
        self.needs_npu = true;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SortState {
    pub col: &'static str,
    pub desc: bool,
}

impl SortState {
    pub fn new(col: &'static str, desc: bool) -> SortState {
        SortState { col, desc }
    }
    pub fn header_clicked(&mut self, c: &ColumnDef) {
        if self.col == c.id {
            self.desc = !self.desc;
        } else {
            self.col = c.id;
            self.desc = c.desc_first;
        }
    }
    pub fn apply(&self, o: std::cmp::Ordering) -> std::cmp::Ordering {
        if self.desc {
            o.reverse()
        } else {
            o
        }
    }
}

/// Visible column defs in the order of `all`.
pub fn visible<'a>(all: &'a [ColumnDef], ids: &[String]) -> Vec<&'a ColumnDef> {
    visible_with(all, ids, crate::collect::npu::present())
}

fn visible_with<'a>(all: &'a [ColumnDef], ids: &[String], have_npu: bool) -> Vec<&'a ColumnDef> {
    let v: Vec<&ColumnDef> = all.iter().filter(|c| have_npu || !c.needs_npu).filter(|c| ids.iter().any(|i| i == c.id)).collect();
    if v.is_empty() {
        all.iter().take(1).collect()
    } else {
        v
    }
}

/// Column chooser (used as a header context menu and in "Select columns").
pub fn column_menu(ui: &mut Ui, all: &[ColumnDef], ids: &mut Vec<String>) -> bool {
    let mut changed = false;
    let have_npu = crate::collect::npu::present();
    for c in all.iter().skip(1) {
        if c.needs_npu && !have_npu {
            ui.add_enabled(false, egui::Checkbox::new(&mut false, c.title)).on_disabled_hover_text("This PC has no NPU");
            continue;
        }
        let mut on = ids.iter().any(|i| i == c.id);
        if ui.checkbox(&mut on, c.title).changed() {
            changed = true;
            if on {
                ids.push(c.id.to_string());
            } else {
                ids.retain(|i| i != c.id);
            }
        }
    }
    // Keep stable order.
    ids.sort_by_key(|i| all.iter().position(|c| c.id == i).unwrap_or(usize::MAX));
    changed
}

/// Header cell contents: optional total above the title, with the sort arrow.
pub fn header_label(ui: &mut Ui, c: &ColumnDef, sort: &SortState, total: Option<String>) {
    let arrow = if sort.col == c.id { if sort.desc { " ⏷" } else { " ⏶" } } else { "" };
    let layout = if c.numeric { egui::Layout::top_down(egui::Align::Max) } else { egui::Layout::top_down(egui::Align::Min) };
    ui.with_layout(layout, |ui| {
        if let Some(t) = total {
            ui.add(egui::Label::new(RichText::new(t).strong().size(15.0)).selectable(false));
        }
        let mut title = RichText::new(format!("{}{}", c.title, arrow)).small();
        if sort.col == c.id {
            title = title.strong();
        }
        ui.add(egui::Label::new(title).selectable(false));
    });
}

/// Handle a header cell's response (the one `TableRow::col` returns, which carries the table's
/// click sense): left click sorts, right click opens the column chooser. Returns true when the
/// visible columns changed.
pub fn header_response(resp: &egui::Response, c: &ColumnDef, sort: &mut SortState, all: &[ColumnDef], ids: &mut Vec<String>) -> bool {
    let mut changed = false;
    if resp.hovered() {
        resp.ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.clicked() {
        sort.header_clicked(c);
    }
    resp.context_menu(|ui| {
        ui.label(RichText::new("Columns").strong());
        // Taller than a small window on Details: scroll instead of running off its bottom.
        let max = (ui.ctx().content_rect().bottom() - ui.cursor().top() - 16.0).max(120.0);
        egui::ScrollArea::vertical().max_height(max).show(ui, |ui| changed |= column_menu(ui, all, ids));
    });
    changed
}

/// Convenience for pages with a column chooser: draw and handle one header cell.
pub fn header_col(h: &mut egui_extras::TableRow<'_, '_>, c: &ColumnDef, sort: &mut SortState, total: Option<String>, all: &[ColumnDef], ids: &mut Vec<String>) -> bool {
    let (_, resp) = h.col(|ui| header_label(ui, c, sort, total));
    header_response(&resp, c, sort, all, ids)
}

/// The table of a page whose rows can be clicked, also on the text in them.
pub fn clickable<'a>(ui: &'a mut Ui, id: &str, striped: bool) -> egui_extras::TableBuilder<'a> {
    // By default the text can be marked with the mouse, and so takes the clicks from its row.
    ui.style_mut().interaction.selectable_labels = false;
    egui_extras::TableBuilder::new(ui)
        .id_salt(id)
        .striped(striped)
        .resizable(true)
        .sense(egui::Sense::click())
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
}

/// Cell text aligned for numeric columns.
pub fn cell_text(ui: &mut Ui, numeric: bool, text: impl Into<egui::WidgetText>) {
    let layout = if numeric {
        egui::Layout::right_to_left(egui::Align::Center)
    } else {
        egui::Layout::left_to_right(egui::Align::Center)
    };
    ui.with_layout(layout, |ui| {
        ui.add(egui::Label::new(text).truncate());
    });
}

/// Paint a heat background behind the current cell.
pub fn heat_bg(ui: &mut Ui, frac: f32) {
    let dark = ui.visuals().dark_mode;
    let r = ui.max_rect().expand2(egui::vec2(4.0, 2.0));
    ui.painter().rect_filled(r, 0, super::theme::heat(frac, dark));
}

/// Draws a page without a window, clicks on a text in it with the mouse, and draws it once more.
#[cfg(test)]
pub fn click_on_text(text: &str, button: egui::PointerButton, mut draw: impl FnMut(&mut Ui)) {
    fn find(s: &egui::Shape, text: &str) -> Option<egui::Pos2> {
        match s {
            egui::Shape::Text(t) if t.galley.text() == text => Some(t.visual_bounding_rect().center()),
            egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, text)),
            _ => None,
        }
    }
    let ctx = egui::Context::default();
    let mut frame = |events: Vec<egui::Event>| {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 900.0));
        let out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, &mut draw);
        let at = out.shapes.iter().find_map(|s| find(&s.shape, text));
        out.drop_without_applying_deltas();
        at
    };
    frame(vec![]);
    let pos = frame(vec![]).expect("the text is there");
    let press = |pressed| egui::Event::PointerButton { pos, button, pressed, modifiers: Default::default() };
    for events in [vec![egui::Event::PointerMoved(pos)], vec![press(true)], vec![press(false)], vec![]] {
        frame(events);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn npu_columns_need_an_npu() {
        let all = [col("name", "Name", 100.0, false), col("npu", "NPU", 60.0, true).needs_npu(), col("gpu", "GPU", 60.0, true)];
        let ids = ["name", "npu", "gpu"].map(String::from);
        let shown = |npu| visible_with(&all, &ids, npu).iter().map(|c| c.id).collect::<Vec<_>>();
        assert_eq!(shown(true), ["name", "npu", "gpu"]);
        assert_eq!(shown(false), ["name", "gpu"], "even when saved as shown on another PC");
    }
    #[test]
    fn sort_toggle() {
        let a = col("name", "Name", 100.0, false);
        let b = col("cpu", "CPU", 60.0, true);
        let mut s = SortState::new("name", false);
        s.header_clicked(&a);
        assert!(s.desc);
        s.header_clicked(&a);
        assert!(!s.desc);
        s.header_clicked(&b);
        assert_eq!(s.col, "cpu");
        assert!(s.desc);
        s.header_clicked(&b);
        assert!(!s.desc, "second click flips to lowest first");
        let p = col("power", "Power usage", 100.0, false).desc();
        s.header_clicked(&p);
        assert_eq!(s.col, "power");
        assert!(s.desc, "usage columns start highest first");
    }
}
