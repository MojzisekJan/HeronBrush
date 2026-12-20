//! Clipped, theme-aware orthographic guides.
use editor_core::{camera2d::Camera2d, smart_guides::Guides};
use eframe::egui;
use geometry_math::vec::Vec2d;

pub fn paint(ui: &egui::Ui, rect: egui::Rect, camera: Camera2d, guides: &Guides) {
    let painter = ui.painter_at(rect);
    let size = (f64::from(rect.width()), f64::from(rect.height()));
    let screen = |p: Vec2d| {
        let p = camera.plane_to_screen(p, size);
        rect.min + egui::vec2(p.x() as f32, p.y() as f32)
    };
    let colour = crate::theme::accent().gamma_multiply(0.8);
    let stroke = egui::Stroke::new(1.0, colour);
    for guide in guides.lines.iter().flatten() {
        let a = screen(camera.plane.project(guide.target.bounds.min));
        let b = screen(camera.plane.project(guide.target.bounds.max));
        painter.rect_stroke(
            egui::Rect::from_two_pos(a, b),
            0.0,
            egui::Stroke::new(1.0, colour.gamma_multiply(0.55)),
            egui::StrokeKind::Inside,
        );
        let mut p = camera.center();
        p[guide.axis] = guide.position;
        let p = screen(p);
        let line = if guide.axis == 0 {
            [egui::pos2(p.x, rect.top()), egui::pos2(p.x, rect.bottom())]
        } else {
            [egui::pos2(rect.left(), p.y), egui::pos2(rect.right(), p.y)]
        };
        painter.extend(egui::Shape::dashed_line(&line, stroke, 5.0, 4.0));
    }
}
