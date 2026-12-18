//! Compact alignment controls and clipped, theme-aware orthographic guides.
use editor_core::{
    camera2d::{Camera2d, ViewPlane},
    i18n::tr,
    preferences,
    smart_guides::Guides,
};
use eframe::egui;
use geometry_math::vec::Vec2d;

pub fn controls(ui: &egui::Ui, rect: egui::Rect, plane: ViewPlane) -> bool {
    let at = egui::pos2((rect.right() - 180.0).max(rect.left()), rect.top() + 4.0);
    let response = egui::Area::new(ui.scope_id().with(("smart-guides", plane.name())))
        .fixed_pos(at)
        .movable(false)
        .order(egui::Order::Foreground)
        .show(ui.ctx(), |ui| {
            egui::Frame::new()
                .fill(crate::theme::bg().gamma_multiply(0.94))
                .corner_radius(3.0)
                .show(ui, |ui| {
                    ui.menu_button(tr("Guides"), |ui| {
                        let (enabled, snap) =
                            preferences::pref(|p| (p.smart_guides, p.smart_guide_snap));
                        for (label, active, snapping) in [
                            (tr("Off"), false, false),
                            (tr("Guides only"), true, false),
                            (tr("Guides and snapping"), true, true),
                        ] {
                            if ui
                                .selectable_label(
                                    enabled == active && (!active || snap == snapping),
                                    label,
                                )
                                .clicked()
                            {
                                preferences::edit(|p| {
                                    p.smart_guides = active;
                                    p.smart_guide_snap = snapping;
                                });
                                crate::workflow_widgets::save();
                                ui.close();
                            }
                        }
                        ui.separator();
                        ui.label(tr(
                            "Hold Alt to ignore guides. Grid snapping takes priority.",
                        ));
                    });
                });
        })
        .response;
    response.rect.contains(
        ui.input(|i| i.pointer.hover_pos())
            .unwrap_or(egui::Pos2::ZERO),
    ) || egui::Popup::is_any_open(ui.ctx())
}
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
