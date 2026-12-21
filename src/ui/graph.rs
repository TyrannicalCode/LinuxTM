//! Line/area graphs with a grid, drawn with the painter.

use crate::collect::history::Ring;
use egui::{epaint::Mesh, Color32, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2};

pub struct Series<'a> {
    pub data: &'a Ring,
    pub color: Color32,
    pub fill: bool,
    pub dashed: bool,
}

pub struct Graph<'a> {
    pub series: Vec<Series<'a>>,
    pub max: f32,
    pub grid: bool,
    pub size: Vec2,
    pub border: Color32,
}

impl<'a> Graph<'a> {
    pub fn new(size: Vec2, max: f32, border: Color32) -> Graph<'a> {
        Graph { series: vec![], max, grid: true, size, border }
    }
    pub fn line(mut self, data: &'a Ring, color: Color32, fill: bool) -> Self {
        self.series.push(Series { data, color, fill, dashed: false });
        self
    }
    pub fn dashed(mut self, data: &'a Ring, color: Color32) -> Self {
        self.series.push(Series { data, color, fill: false, dashed: true });
        self
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let (rect, resp) = ui.allocate_exact_size(self.size, Sense::click());
        let p = ui.painter_at(rect);
        let bg = ui.visuals().extreme_bg_color;
        p.rect_filled(rect, 2, bg);
        if self.grid {
            let gc = self.border.gamma_multiply(0.25);
            for i in 1..10 {
                let y = rect.top() + rect.height() * i as f32 / 10.0;
                p.line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)], Stroke::new(1.0, gc));
            }
            for i in 1..20 {
                let x = rect.left() + rect.width() * i as f32 / 20.0;
                p.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0, gc));
            }
        }
        let max = self.max.max(1e-6);
        for s in &self.series {
            let pts = points(rect, s.data, max);
            if pts.len() < 2 {
                continue;
            }
            if s.fill {
                let mut mesh = Mesh::default();
                let fc = s.color.gamma_multiply(0.22);
                for w in pts.windows(2) {
                    let i = mesh.vertices.len() as u32;
                    mesh.colored_vertex(w[0], fc);
                    mesh.colored_vertex(w[1], fc);
                    mesh.colored_vertex(Pos2::new(w[1].x, rect.bottom()), fc);
                    mesh.colored_vertex(Pos2::new(w[0].x, rect.bottom()), fc);
                    mesh.add_triangle(i, i + 1, i + 2);
                    mesh.add_triangle(i, i + 2, i + 3);
                }
                p.add(mesh);
            }
            if s.dashed {
                p.extend(egui::Shape::dashed_line(&pts, Stroke::new(1.2, s.color), 4.0, 3.0));
            } else {
                p.line(pts, Stroke::new(1.5, s.color));
            }
        }
        p.rect_stroke(rect, 2, Stroke::new(1.0, self.border), egui::StrokeKind::Inside);
        resp
    }
}

fn points(rect: Rect, data: &Ring, max: f32) -> Vec<Pos2> {
    let n = Ring::LEN as f32 - 1.0;
    let len = data.len();
    data.iter()
        .enumerate()
        .map(|(i, v)| {
            let slot = (Ring::LEN - len + i) as f32;
            let x = rect.left() + rect.width() * slot / n;
            let y = rect.bottom() - rect.height() * (v / max).clamp(0.0, 1.0);
            Pos2::new(x, y)
        })
        .collect()
}

/// Small preview graph used in the Performance device list.
pub fn sparkline(ui: &mut Ui, data: &Ring, max: f32, color: Color32, size: Vec2) -> Response {
    let mut g = Graph::new(size, max, color);
    g.grid = false;
    g.line(data, color, true).show(ui)
}

/// Round a rate up to a 1-2-5 step for graph scale (minimum 100 KB/s).
pub fn nice_scale(v: f32) -> f32 {
    let v = v.max(100.0 * 1024.0);
    let mag = 10f32.powf(v.log10().floor());
    for m in [1.0, 2.0, 5.0, 10.0] {
        if v <= m * mag {
            return m * mag;
        }
    }
    10.0 * mag
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scales() {
        assert_eq!(nice_scale(1_300_000.0), 2_000_000.0);
        assert_eq!(nice_scale(0.0), 200_000.0);
        assert_eq!(nice_scale(4_000_000.0), 5_000_000.0);
    }
}
