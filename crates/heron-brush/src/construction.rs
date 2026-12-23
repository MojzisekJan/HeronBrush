//! View-local measuring and construction planes. Editing still goes through Document.
use crate::theme;
use editor_core::i18n::tr;
use editor_core::{
    construction::{snap_geometry, Measurement, SnapKind, WorkingPlane},
    tool::Tool,
    view3d::Scene3d,
};
use eframe::egui;
use geometry_math::{
    bbox::Bbox3d,
    vec::{self, Vec2d, Vec3d},
};
use map_model::brush::Brush;

#[derive(Default)]
pub struct Construction {
    pub measuring: bool,
    measurement: Measurement,
    plane: Option<WorkingPlane>,
    drag: Option<PlaneDrag>,
    cancel_pending: bool,
    preview: Vec<Brush>,
    height: f64,
    generation: Option<u64>,
    error: Option<String>,
}
struct PlaneDrag {
    generation: u64,
    document: std::rc::Rc<std::cell::RefCell<editor_core::document::Document>>,
    start: Vec3d,
    screen: egui::Pos2,
    draw: bool,
    moved: bool,
    preview_key: Option<(Vec3d, f64)>,
    movement: Option<editor_core::construction::PlaneMove>,
}
impl Construction {
    fn sync_generation(&mut self, generation: u64) {
        if self.generation != Some(generation) {
            *self = Self {
                generation: Some(generation),
                ..Default::default()
            };
        }
    }

    pub fn toggle_measure(&mut self, generation: u64) {
        self.sync_generation(generation);
        self.cancel();
        self.measuring = !self.measuring;
        self.measurement = Measurement::default();
    }

    pub fn plane_active(&self) -> bool {
        self.plane.is_some()
    }

    pub fn set_from_face(&mut self, scene: &Scene3d) {
        self.sync_generation(scene.document.borrow().generation());
        self.cancel();
        let document = scene.document.borrow();
        let Some(face) = document.single_selected_face() else {
            return;
        };
        let plane = document.brush(face.node).and_then(|b| {
            let index = b.source_face_index(face.face)?;
            WorkingPlane::from_face(&b.face_polygon(index)?, b.faces()[index].normal())
        });
        if let Some(plane) = plane {
            self.plane = Some(plane);
            self.height = scene.grid.borrow().actual_size();
            self.measuring = false;
            self.measurement = Measurement::default();
        }
    }

    pub fn reset_plane(&mut self) {
        self.cancel();
        self.plane = None;
    }

    pub fn edit_depth(&mut self, ui: &mut egui::Ui, grid: f64) {
        ui.add(
            egui::DragValue::new(&mut self.height)
                .range(0.125..=16384.0)
                .speed(grid),
        );
    }

    pub fn busy(&self) -> bool {
        self.measuring || self.drag.is_some()
    }
    /// Keep a move that cannot yet borrow its document, then retry before input.
    pub(crate) fn cancel(&mut self) {
        self.preview.clear();
        self.cancel_pending = self.drag.as_mut().is_some_and(|drag| !drag.try_cancel());
        if !self.cancel_pending {
            self.drag = None;
        }
    }
    pub fn keys(&mut self, ui: &egui::Ui, hovered: bool) {
        if ui.ctx().egui_wants_keyboard_input() || egui::Popup::is_any_open(ui.ctx()) {
            return;
        }
        let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
        let undo =
            ui.input(|i| (i.modifiers.command || i.modifiers.ctrl) && i.key_pressed(egui::Key::Z));
        if (escape && (hovered || self.drag.is_some()) && (self.busy() || self.plane.is_some()))
            || (undo && self.drag.is_some())
        {
            self.cancel();
            if escape {
                self.measuring = false;
                self.measurement = Measurement::default();
                self.plane = None;
            }
            ui.input_mut(|i| {
                i.events.retain(|e| {
                    !matches!(
                        e,
                        egui::Event::Key {
                            key: egui::Key::Escape | egui::Key::Z,
                            ..
                        }
                    )
                })
            });
        }
        if !ui.input(|i| i.focused) {
            self.cancel();
        }
    }
    /// Returns whether this frame's primary gesture belongs to construction controls.
    pub fn input(
        &mut self,
        ui: &egui::Ui,
        rect: egui::Rect,
        scene: &Scene3d,
        hovered: bool,
        available: bool,
    ) -> bool {
        if self.cancel_pending {
            self.cancel();
            ui.ctx().request_repaint();
            return true;
        }
        let generation = scene.document.borrow().generation();
        self.sync_generation(generation);
        if !available {
            self.cancel();
            return self.cancel_pending;
        }
        let (pointer, pressed, released, down, focused, escape) = ui.input(|i| {
            (
                i.pointer.interact_pos(),
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.pointer.primary_down(),
                i.focused,
                i.key_pressed(egui::Key::Escape),
            )
        });
        if escape && (self.busy() || self.plane.is_some()) && (hovered || self.drag.is_some()) {
            self.cancel();
            self.measuring = false;
            self.measurement = Measurement::default();
            self.plane = None;
            ui.ctx().input_mut(|i| {
                i.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
            });
            return true;
        }
        let tool = *scene.tool.borrow();
        if self.drag.is_some()
            && (!focused || (!down && !released) || !matches!(tool, Tool::Select | Tool::Brush))
        {
            self.cancel();
            // The interrupted move is retained solely for rollback. Do not
            // update it with the last pointer while a reader still holds it.
            if self.cancel_pending {
                ui.ctx().request_repaint();
                return true;
            }
        }
        let Some(pointer) = pointer else {
            return self.busy();
        };
        if !hovered && self.drag.is_none() {
            return false;
        }
        let size = (f64::from(rect.width()), f64::from(rect.height()));
        let local = Vec2d::new(
            f64::from(pointer.x - rect.left()),
            f64::from(pointer.y - rect.top()),
        );
        let camera = *scene.camera.borrow();
        let ray = camera.ray_through(local.x(), local.y(), size.0, size.1);
        if self.measuring {
            let document = scene.document.borrow();
            let hit = document.pick(&ray);
            let polygon = hit
                .as_ref()
                .and_then(|hit| {
                    let brush = document.brush(hit.node)?;
                    brush.face_polygon(brush.source_face_index(hit.face?)?)
                })
                .unwrap_or_default();
            let edges: Vec<_> = polygon
                .iter()
                .copied()
                .zip(polygon.iter().copied().cycle().skip(1))
                .take(polygon.len())
                .collect();
            let fallback = self
                .plane
                .and_then(|p| p.intersect(&ray))
                .or_else(|| {
                    hit.as_ref()
                        .map(|h| ray.origin + ray.direction * h.distance)
                })
                .or_else(|| {
                    WorkingPlane {
                        origin: Vec3d::zero(),
                        u: Vec3d::new(1., 0., 0.),
                        v: Vec3d::new(0., 1., 0.),
                        normal: Vec3d::new(0., 0., 1.),
                    }
                    .intersect(&ray)
                });
            self.measurement.hover = fallback.map(|at| {
                snap_geometry(
                    local,
                    at,
                    &edges,
                    |p| camera.project(p, size.0, size.1),
                    self.plane,
                    &scene.grid.borrow(),
                )
            });
            if pressed {
                if let Some(snap) = self.measurement.hover {
                    self.measurement.click(snap.point);
                }
            }
            return true;
        }
        let Some(plane) = self.plane else {
            return false;
        };
        let Some(at) = plane.intersect(&ray) else {
            return self.drag.is_some();
        };
        // Only drawing a brush uses the snapped point, so only then is the scene picked.
        let drawing = self
            .drag
            .as_ref()
            .map_or(pressed && tool == Tool::Brush, |drag| drag.draw);
        let snapped = if !drawing {
            at
        } else {
            let document = scene.document.borrow();
            let polygon = document
                .pick(&ray)
                .and_then(|hit| {
                    let brush = document.brush(hit.node)?;
                    brush.face_polygon(brush.source_face_index(hit.face?)?)
                })
                .unwrap_or_default();
            let edges: Vec<_> = polygon
                .iter()
                .copied()
                .zip(polygon.iter().copied().cycle().skip(1))
                .take(polygon.len())
                .collect();
            snap_geometry(
                local,
                at,
                &edges,
                |p| camera.project(p, size.0, size.1),
                Some(plane),
                &scene.grid.borrow(),
            )
            .point
        };
        let mods = crate::view2d::modifiers(ui);
        if pressed && self.drag.is_none() {
            let draw = tool == Tool::Brush;
            let moving = tool == Tool::Select
                && !mods.shift
                && scene.document.borrow().pick_selected(&ray).is_some();
            if draw || moving {
                let movement = moving.then(|| {
                    editor_core::construction::PlaneMove::new(
                        &scene.document.borrow(),
                        mods.control,
                    )
                });
                self.drag = Some(PlaneDrag {
                    generation,
                    document: std::rc::Rc::clone(&scene.document),
                    start: if draw { snapped } else { at },
                    screen: pointer,
                    draw,
                    moved: false,
                    preview_key: None,
                    movement,
                });
            }
        }
        let Some(drag) = self.drag.as_mut() else {
            return false;
        };
        if pointer.distance(drag.screen) > editor_core::view3d::DRAG_THRESHOLD as f32 {
            drag.moved = true;
        }
        if drag.moved {
            let mut changed = false;
            let grid = scene.grid.borrow();
            if drag.draw {
                let start = plane.local(drag.start);
                let mut end = plane.local(snapped);
                if mods.shift {
                    let side = (end.x() - start.x()).abs().max((end.y() - start.y()).abs());
                    end[0] = start.x() + (end.x() - start.x()).signum() * side;
                    end[1] = start.y() + (end.y() - start.y()).signum() * side;
                }
                let z = if self.height > 0.0 {
                    self.height
                } else {
                    grid.actual_size()
                };
                let bounds = Bbox3d::new(
                    Vec3d::new(start.x().min(end.x()), start.y().min(end.y()), 0.0),
                    Vec3d::new(start.x().max(end.x()), start.y().max(end.y()), z),
                );
                if drag.preview_key != Some((end, z)) {
                    changed = true;
                    drag.preview_key = Some((end, z));
                    self.error = None;
                    self.preview = if bounds.max.x() - bounds.min.x() > 1e-6
                        && bounds.max.y() - bounds.min.y() > 1e-6
                    {
                        match editor_core::construction::plane_brushes(
                            plane,
                            &scene.document.borrow(),
                            &bounds,
                            &scene.shape_parameters.borrow(),
                        ) {
                            Ok(brushes) => brushes,
                            Err(error) => {
                                self.error = Some(error);
                                Vec::new()
                            }
                        }
                    } else {
                        Vec::new()
                    };
                }
            } else {
                let local = plane.local(at) - plane.local(drag.start);
                let mut delta = Vec3d::new(
                    grid.snap_scalar(local.x()),
                    grid.snap_scalar(local.y()),
                    0.0,
                );
                if mods.shift {
                    if delta.x().abs() > delta.y().abs() {
                        delta[1] = 0.0;
                    } else {
                        delta[0] = 0.0;
                    }
                }
                let delta = plane.world(delta) - plane.origin;
                let mut document = scene.document.borrow_mut();
                if let Some(movement) = &mut drag.movement {
                    let revision = document.revision();
                    movement.update(&mut document, delta);
                    changed = document.revision() != revision;
                }
            }
            if changed {
                (scene.redraw)();
            }
        }
        if released {
            if let Some(error) = self.error.take() {
                editor_core::complain!("Could not draw on the working plane: {error}");
            }
            let mut drag = self.drag.take().unwrap();
            let mut document = scene.document.borrow_mut();
            if drag.draw {
                if drag.moved && !self.preview.is_empty() {
                    document.add_brushes(std::mem::take(&mut self.preview));
                }
            } else if let Some(movement) = drag.movement.take() {
                if drag.moved {
                    movement.finish(&mut document);
                } else {
                    movement.cancel(&mut document);
                }
            }
            drop(document);
            if !drag.draw && !drag.moved {
                scene.click(1, local.x(), local.y(), mods, size);
            }
            (scene.refresh_panels)();
            (scene.redraw)();
        }
        true
    }
    pub fn show(&mut self, ui: &mut egui::Ui, rect: egui::Rect, scene: &Scene3d) {
        let size = (f64::from(rect.width()), f64::from(rect.height()));
        let camera = *scene.camera.borrow();
        let project = |p| {
            camera
                .project(p, size.0, size.1)
                .map(|p| rect.left_top() + egui::vec2(p.x() as f32, p.y() as f32))
        };
        let painter = ui.painter_at(rect);
        if let Some(plane) = self.plane {
            let centre = plane
                .intersect(&camera.ray_through(size.0 * 0.5, size.1 * 0.5, size.0, size.1))
                .unwrap_or(plane.origin);
            let grid = scene.grid.borrow().actual_size();
            let pixels = camera.world_units_per_pixel(centre, size.1).max(0.0) * 12.0;
            let step = grid * 2.0_f64.powf((pixels / grid).max(1.0).log2().ceil());
            for (a, b) in plane.lines(step, centre) {
                if let Some([a, b]) = project_line(&camera, rect, a, b) {
                    painter.line_segment(
                        [a, b],
                        egui::Stroke::new(1.0, theme::accent().gamma_multiply(0.25)),
                    );
                }
            }
            for brush in &self.preview {
                for (a, b) in brush.edge_positions() {
                    if let Some([a, b]) = project_line(&camera, rect, a, b) {
                        painter.line_segment([a, b], egui::Stroke::new(1.5, theme::accent()));
                    }
                }
            }
        }
        if self.measuring {
            paint_measurement(&painter, rect, &self.measurement, project);
        }
        if self.plane.is_some() && !self.measuring {
            painter.text(
                rect.left_bottom() + egui::vec2(8.0, -8.0),
                egui::Align2::LEFT_BOTTOM,
                format!(
                    "{} · {} {} · Esc",
                    tr("Working plane"),
                    tr("Grid"),
                    scene.grid.borrow().actual_size()
                ),
                theme::body(),
                theme::accent(),
            );
        }
    }
}
impl PlaneDrag {
    fn try_cancel(&mut self) -> bool {
        if self.movement.is_none() {
            return true;
        }
        let Ok(mut document) = self.document.try_borrow_mut() else {
            return false;
        };
        if let Some(movement) = self.movement.take() {
            if self.generation == document.generation() {
                movement.cancel(&mut document);
            }
        }
        true
    }
}

impl Drop for PlaneDrag {
    fn drop(&mut self) {
        // A final fallback for unwinding. Normal teardown cancels explicitly.
        self.try_cancel();
    }
}
/// Clip grid segments against the near plane before projecting, so moving close
/// to a working surface does not make every line crossing the camera disappear.
fn project_line(
    camera: &editor_core::camera3d::Camera3d,
    rect: egui::Rect,
    mut a: Vec3d,
    mut b: Vec3d,
) -> Option<[egui::Pos2; 2]> {
    let (da, db) = (
        vec::dot(a - camera.position, camera.direction()),
        vec::dot(b - camera.position, camera.direction()),
    );
    let near = camera.near + 1e-6;
    if da < near && db < near {
        return None;
    }
    if da < near {
        a = a + (b - a) * ((near - da) / (db - da));
    } else if db < near {
        b = b + (a - b) * ((near - db) / (da - db));
    }
    let project = |p| {
        camera
            .project(p, f64::from(rect.width()), f64::from(rect.height()))
            .map(|p| rect.left_top() + egui::vec2(p.x() as f32, p.y() as f32))
    };
    Some([project(a)?, project(b)?])
}
fn paint_measurement(
    painter: &egui::Painter,
    rect: egui::Rect,
    measurement: &Measurement,
    project: impl Fn(Vec3d) -> Option<egui::Pos2>,
) {
    let points = measurement.displayed();
    for line in points.windows(2) {
        if let (Some(a), Some(b)) = (project(line[0]), project(line[1])) {
            painter.line_segment([a, b], egui::Stroke::new(2.0, theme::accent()));
        }
    }
    for p in &points {
        if let Some(at) = project(*p) {
            painter.circle_filled(at, 4.0, theme::accent());
        }
    }
    let snap = measurement
        .hover
        .map(|s| match s.kind {
            SnapKind::Grid => tr("Grid"),
            SnapKind::Vertex => tr("Vertex"),
            SnapKind::Edge => tr("Edge"),
        })
        .unwrap_or("");
    let label = format!("{}   {}", measurement.label(), snap);
    let galley = painter.layout_no_wrap(label, theme::body(), theme::fg());
    let at = rect.left_bottom() + egui::vec2(8.0, -8.0 - galley.size().y);
    painter.rect_filled(
        egui::Rect::from_min_size(
            at - egui::vec2(4.0, 4.0),
            galley.size() + egui::vec2(8.0, 8.0),
        ),
        3.0,
        theme::bg().gamma_multiply(0.94),
    );
    painter.galley(at, galley, theme::fg());
}

#[derive(Default)]
pub struct FlatMeasure {
    active: bool,
    measurement: Measurement,
    generation: Option<u64>,
}
impl FlatMeasure {
    pub fn active(&self) -> bool {
        self.active
    }

    pub fn toggle_measure(&mut self, generation: u64) {
        *self = Self {
            active: self.generation != Some(generation) || !self.active,
            generation: Some(generation),
            measurement: Measurement::default(),
        };
    }

    pub fn keys(&mut self, ui: &egui::Ui, hovered: bool) {
        if self.active
            && hovered
            && !ui.ctx().egui_wants_keyboard_input()
            && !egui::Popup::is_any_open(ui.ctx())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.active = false;
            self.measurement = Measurement::default();
        }
    }
    pub fn input(
        &mut self,
        ui: &egui::Ui,
        rect: egui::Rect,
        flat: &editor_core::view2d::FlatView,
        hovered: bool,
        available: bool,
    ) -> bool {
        let generation = flat.document.borrow().generation();
        if self.generation != Some(generation) {
            *self = Self {
                generation: Some(generation),
                ..Default::default()
            };
        }
        if !available {
            return false;
        }
        let Some(pointer) = ui.input(|i| i.pointer.interact_pos()) else {
            return false;
        };
        if !self.active || !hovered {
            return false;
        }
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.active = false;
            self.measurement = Measurement::default();
            return true;
        }
        let local = Vec2d::new(
            f64::from(pointer.x - rect.left()),
            f64::from(pointer.y - rect.top()),
        );
        let viewport = (f64::from(rect.width()), f64::from(rect.height()));
        let camera = flat.state.borrow().camera;
        let snap = editor_core::view2d::measurement_snap(
            &flat.document.borrow(),
            &flat.filters.borrow(),
            camera,
            viewport,
            local,
            &flat.grid.borrow(),
        );
        self.measurement.hover = Some(snap);
        if ui.input(|i| i.pointer.primary_pressed()) {
            self.measurement.click(snap.point);
        }
        true
    }
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        rect: egui::Rect,
        flat: &editor_core::view2d::FlatView,
    ) {
        if self.active {
            let camera = flat.state.borrow().camera;
            let viewport = (f64::from(rect.width()), f64::from(rect.height()));
            paint_measurement(&ui.painter_at(rect), rect, &self.measurement, |p| {
                let p = camera.world_to_screen(p, viewport);
                Some(rect.left_top() + egui::vec2(p.x() as f32, p.y() as f32))
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use editor_core::{document::Document, view3d::Scene3dParts};
    use std::{cell::RefCell, rc::Rc};
    fn scene() -> Scene3d {
        let mut document = Document::new(Default::default());
        let brush = map_model::shapes::create_cuboid(
            &document.world_bounds(),
            &Bbox3d::new(Vec3d::new(-128., -128., -16.), Vec3d::new(0., 0., 0.)),
            "stone",
        )
        .unwrap();
        document.add_brushes(vec![brush]);
        Scene3d::new(Scene3dParts {
            document: Rc::new(RefCell::new(document)),
            tool: Default::default(),
            handles: Default::default(),
            rotate: Default::default(),
            camera: Default::default(),
            fillet: Default::default(),
            pending_shape: Default::default(),
            shape_parameters: Default::default(),
            clip: Default::default(),
            assemble: Default::default(),
            grid: Default::default(),
            filters: Default::default(),
            sweep: Default::default(),
            paste_target: Default::default(),
            refresh_panels: Rc::new(|| {}),
            redraw: Rc::new(|| {}),
            render: Rc::new(|| {}),
            focus: Rc::new(|| {}),
        })
    }
    fn rect() -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 600.))
    }
    fn point(scene: &Scene3d, world: Vec3d) -> egui::Pos2 {
        let p = scene.camera.borrow().project(world, 800., 600.).unwrap();
        egui::pos2(p.x() as f32, p.y() as f32)
    }
    fn frame(c: &mut Construction, scene: &Scene3d, ctx: &egui::Context, events: Vec<egui::Event>) {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(rect()),
                events,
                ..Default::default()
            },
            |ui| {
                c.input(ui, rect(), scene, true, true);
            },
        );
        output.textures_delta.clear();
    }
    fn button(at: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }
    #[test]
    fn former_toolbar_area_is_available_to_the_view() {
        let scene = scene();
        let mut construction = Construction::default();
        let at = egui::pos2(rect().right() - 34.0, rect().top() + 14.0);
        let mut output = egui::Context::default().run_ui(
            egui::RawInput {
                screen_rect: Some(rect()),
                events: vec![egui::Event::PointerMoved(at), button(at, true)],
                ..Default::default()
            },
            |ui| assert!(!construction.input(ui, rect(), &scene, true, true)),
        );
        output.textures_delta.clear();
    }

    #[test]
    fn plane_commands_use_the_selected_face_and_grid_then_restore_world_coordinates() {
        let scene = scene();
        let mut c = Construction::default();
        c.set_from_face(&scene);
        assert!(!c.plane_active());
        let node = *scene
            .document
            .borrow()
            .selection_ids()
            .iter()
            .next()
            .unwrap();
        scene
            .document
            .borrow_mut()
            .select_face_only(editor_core::document::FaceRef { node, face: 0 });
        c.toggle_measure(scene.document.borrow().generation());
        c.set_from_face(&scene);
        assert!(c.plane_active());
        assert!(!c.measuring);
        assert_eq!(c.height, scene.grid.borrow().actual_size());
        c.reset_plane();
        assert!(!c.plane_active());
    }

    #[test]
    fn flat_measure_toggle_targets_only_one_pane_and_survives_a_new_map() {
        let mut panes = [FlatMeasure::default(), FlatMeasure::default()];
        panes[1].toggle_measure(1);
        assert!(!panes[0].active() && panes[1].active());
        panes[1].measurement.click(Vec3d::zero());
        panes[1].toggle_measure(2);
        assert!(panes[1].active());
        assert!(panes[1].measurement.points.is_empty());
        panes[1].toggle_measure(2);
        assert!(!panes[1].active());
    }

    #[test]
    fn measurement_clicks_do_not_change_selection_or_history() {
        let scene = scene();
        let ctx = egui::Context::default();
        let mut c = Construction::default();
        c.toggle_measure(scene.document.borrow().generation());
        let before = scene.document.borrow().to_map_text();
        let mark = scene.document.borrow().edit_mark();
        let selection = scene.document.borrow().selection_ids().clone();
        for p in [Vec3d::new(-100., -100., 0.), Vec3d::new(-20., -100., 0.)] {
            let at = point(&scene, p);
            frame(
                &mut c,
                &scene,
                &ctx,
                vec![egui::Event::PointerMoved(at), button(at, true)],
            );
            frame(&mut c, &scene, &ctx, vec![button(at, false)]);
        }
        assert_eq!(c.measurement.points.len(), 2);
        assert_eq!(scene.document.borrow().edit_mark(), mark);
        assert_eq!(scene.document.borrow().to_map_text(), before);
        assert_eq!(scene.document.borrow().selection_ids(), &selection);
    }
    #[test]
    fn drawing_on_plane_creates_one_undoable_brush() {
        let scene = scene();
        let ctx = egui::Context::default();
        *scene.tool.borrow_mut() = Tool::Brush;
        let plane = WorkingPlane::from_face(
            &[
                Vec3d::zero(),
                Vec3d::new(1., 0., 0.),
                Vec3d::new(1., 1., 0.),
            ],
            Vec3d::new(0., 0., 1.),
        )
        .unwrap();
        let mut c = Construction {
            generation: Some(scene.document.borrow().generation()),
            plane: Some(plane),
            height: 16.,
            ..Default::default()
        };
        let a = point(&scene, Vec3d::new(32., 32., 0.));
        let b = point(&scene, Vec3d::new(96., 96., 0.));
        let mark = scene.document.borrow().edit_mark();
        frame(
            &mut c,
            &scene,
            &ctx,
            vec![egui::Event::PointerMoved(a), button(a, true)],
        );
        frame(&mut c, &scene, &ctx, vec![egui::Event::PointerMoved(b)]);
        assert!(!c.preview.is_empty());
        frame(&mut c, &scene, &ctx, vec![button(b, false)]);
        assert_eq!(scene.document.borrow().edit_mark(), mark + 1);
        assert_eq!(
            map_model::node::brushes_with_ids(scene.document.borrow().tree_world()).len(),
            2
        );
        scene.document.borrow_mut().undo();
        assert_eq!(
            map_model::node::brushes_with_ids(scene.document.borrow().tree_world()).len(),
            1
        );
    }
    #[test]
    fn escape_is_consumed_before_global_selection_shortcuts() {
        let scene = scene();
        let ctx = egui::Context::default();
        let mut c = Construction {
            generation: Some(scene.document.borrow().generation()),
            measuring: true,
            ..Default::default()
        };
        let selected = scene.document.borrow().selection_ids().clone();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(rect()),
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| {
                c.keys(ui, true);
                assert!(!ui.input(|i| i.key_pressed(egui::Key::Escape)));
            },
        );
        output.textures_delta.clear();
        assert!(!c.measuring);
        assert_eq!(scene.document.borrow().selection_ids(), &selected);
    }
    fn moving(scene: &Scene3d) -> Construction {
        let mut movement =
            editor_core::construction::PlaneMove::new(&scene.document.borrow(), false);
        movement.update(&mut scene.document.borrow_mut(), Vec3d::new(32., 0., 0.));
        let generation = scene.document.borrow().generation();
        Construction {
            generation: Some(generation),
            drag: Some(PlaneDrag {
                generation,
                document: std::rc::Rc::clone(&scene.document),
                start: Vec3d::zero(),
                screen: egui::Pos2::ZERO,
                draw: false,
                moved: true,
                preview_key: None,
                movement: Some(movement),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn cancellation_keeps_the_move_until_the_document_is_available() {
        let scene = scene();
        let before = scene.document.borrow().to_map_text();
        let mut c = moving(&scene);
        let held = scene.document.borrow();
        c.cancel();
        assert!(held.in_transaction());
        assert!(c.cancel_pending);
        drop(held);
        frame(&mut c, &scene, &egui::Context::default(), vec![]);
        assert!(!c.busy());
        assert!(!scene.document.borrow().in_transaction());
        assert_eq!(scene.document.borrow().to_map_text(), before);
    }

    #[test]
    fn missing_release_does_not_resume_a_move_while_cancellation_is_deferred() {
        let scene = scene();
        let ctx = egui::Context::default();
        let before = scene.document.borrow().to_map_text();
        let mut c = moving(&scene);
        c.plane = WorkingPlane::from_face(
            &[
                Vec3d::zero(),
                Vec3d::new(1., 0., 0.),
                Vec3d::new(1., 1., 0.),
            ],
            Vec3d::new(0., 0., 1.),
        );
        let at = point(&scene, Vec3d::new(32., 32., 0.));
        let held = scene.document.borrow();
        let preview = held.to_map_text();
        frame(&mut c, &scene, &ctx, vec![egui::Event::PointerMoved(at)]);
        assert!(c.cancel_pending);
        assert_eq!(held.to_map_text(), preview);
        drop(held);
        frame(&mut c, &scene, &ctx, vec![]);
        assert!(!c.busy());
        assert!(!scene.document.borrow().in_transaction());
        assert_eq!(scene.document.borrow().to_map_text(), before);
    }

    #[test]
    fn dropping_the_view_cancels_an_unfinished_plane_move() {
        let scene = scene();
        let before = scene.document.borrow().to_map_text();
        let c = moving(&scene);
        drop(c);
        assert_eq!(scene.document.borrow().to_map_text(), before);
        assert!(!scene.document.borrow().in_transaction());
    }
    #[test]
    fn grid_lines_crossing_the_camera_are_clipped_instead_of_disappearing() {
        let camera = editor_core::camera3d::Camera3d::default();
        let a = camera.position - camera.direction() * 10.;
        let b = camera.position + camera.direction() * 100. + Vec3d::new(0., 0., 10.);
        assert!(project_line(&camera, rect(), a, b).is_some());
        assert!(project_line(&camera, rect(), a, a - Vec3d::new(0., 0., 1.)).is_none());
    }
    #[test]
    fn opening_a_map_discards_view_local_construction_state() {
        let scene = scene();
        let ctx = egui::Context::default();
        let mut c = Construction {
            generation: Some(scene.document.borrow().generation()),
            measuring: true,
            ..Default::default()
        };
        c.measurement.click(Vec3d::zero());
        *scene.document.borrow_mut() = Document::new(Default::default());
        frame(&mut c, &scene, &ctx, vec![]);
        assert!(!c.measuring);
        assert!(c.measurement.points.is_empty());
        assert!(c.plane.is_none());
    }
}
