//! A guided real edit, not a demonstration that rewrites the user's scene.
use super::*;
use map_model::node::NodeId;
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Step {
    Select,
    FirstKey,
    Time,
    Pose,
    Play,
    Done,
}
const STEPS: [Step; 6] = [
    Step::Select,
    Step::FirstKey,
    Step::Time,
    Step::Pose,
    Step::Play,
    Step::Done,
];
pub(super) struct Tutorial {
    step: Step,
    generation: u64,
    selection: HashSet<NodeId>,
    entity: Option<NodeId>,
    name: String,
    played: bool,
    eligibility: std::cell::Cell<Option<(u64, bool)>>,
    auto_key: bool,
    onion: u8,
    rotate: bool,
    pivot: bool,
    tool: editor_core::tool::Tool,
}
impl Tutorial {
    pub(super) fn at(&self, step: Step) -> bool {
        self.step == step
    }
    pub(super) fn played(&mut self) {
        if self.step == Step::Play {
            self.played = true;
        }
    }
}
impl AnimationPage {
    fn start_tutorial(&mut self, editor: &Editor) {
        self.playing = false;
        let mut filters = editor.filters.borrow_mut();
        self.tutorial = Some(Tutorial {
            step: Step::Select,
            generation: editor.document.borrow().generation(),
            selection: HashSet::new(),
            entity: None,
            name: String::new(),
            played: false,
            eligibility: Default::default(),
            auto_key: filters.animation_auto_key,
            onion: filters.onion_frames,
            rotate: filters.animation_rotate,
            pivot: filters.animation_edit_pivot,
            tool: *editor.tool.borrow(),
        });
        // Object selection is available in map mode. The tutorial does not clear it.
        filters.animation_frame = None;
        filters.animation_auto_key = false;
        *editor.tool.borrow_mut() = editor_core::tool::Tool::Select;
        drop(filters);
        (editor.redraw)();
    }
    pub(crate) fn stop_tutorial(&mut self, editor: &Editor) {
        if let Some(tutorial) = self.tutorial.take() {
            self.playing = false;
            let mut filters = editor.filters.borrow_mut();
            filters.animation_frame = None;
            filters.animation_auto_key = tutorial.auto_key;
            filters.onion_frames = tutorial.onion;
            filters.animation_rotate = tutorial.rotate;
            filters.animation_edit_pivot = tutorial.pivot;
            *editor.tool.borrow_mut() = tutorial.tool;
            drop(filters);
            (editor.redraw)();
        }
    }
    fn tutorial_ready(&self, editor: &Editor) -> bool {
        let (Some(tutorial), Some(draft), Some(state)) = (&self.tutorial, &self.draft, &self.state)
        else {
            return false;
        };
        if editor.document.borrow().in_transaction() || self.pending() {
            return false;
        }
        let first = (0..3).all(|a| state.clip.tracks[a].iter().any(|k| k.time.abs() < 1e-6));
        match tutorial.step {
            Step::Select => {
                let document = editor.document.borrow();
                if let Some((revision, allowed)) = tutorial.eligibility.get() {
                    if revision == document.revision() {
                        return allowed;
                    }
                }
                let brushes = map_model::node::brushes_with_ids(document.tree_world());
                let has_brush = brushes.iter().any(|(id, _)| document.is_selected(*id));
                let has_point = map_model::node::point_entities_by_layer(document.tree_world())
                    .iter()
                    .any(|(id, _, _)| document.is_selected(*id));
                let allowed = has_brush
                    && !has_point
                    && (draft.blank(&document)
                        || tutorial.entity.is_some_and(|id| draft.entity == Some(id)));
                tutorial
                    .eligibility
                    .set(Some((document.revision(), allowed)));
                allowed
            }
            Step::FirstKey => !draft.blank(&editor.document.borrow()) && first,
            Step::Time => {
                first && state.frame >= 1.0 && editor.filters.borrow().animation_frame.is_some()
            }
            Step::Pose | Step::Play => {
                let changed = (0..3).any(|a| {
                    state.clip.tracks[a]
                        .iter()
                        .any(|k| k.time > 0.0 && (k.value - state.clip.sample(a, 0.0)).abs() > 1e-6)
                });
                first && changed && (tutorial.step != Step::Play || tutorial.played)
            }
            Step::Done => true,
        }
    }
    fn tutorial_next(&mut self, editor: &Editor) {
        if !self.tutorial_ready(editor) {
            return;
        }
        let Some(tutorial) = &mut self.tutorial else {
            return;
        };
        let step = tutorial.step;
        if step == Step::Select {
            tutorial.selection = editor.document.borrow().selection_ids().clone();
            tutorial.entity = self.draft.as_ref().and_then(|d| d.entity);
            tutorial.name = self.name.clone();
            if let Some(state) = &mut self.state {
                state.frame = 0.0;
                state.active = 0;
                state.curves = false;
            }
        }
        if step == Step::FirstKey {
            tutorial.entity = self.draft.as_ref().and_then(|d| d.entity);
            tutorial.selection = editor.document.borrow().selection_ids().clone();
            tutorial.name = self.name.clone();
        }
        tutorial.step = match step {
            Step::Select => Step::FirstKey,
            Step::FirstKey => Step::Time,
            Step::Time => Step::Pose,
            Step::Pose => Step::Play,
            _ => Step::Done,
        };
        if step == Step::Time {
            // Explain Auto Key before enabling it, then use the normal editor command.
            self.set_auto_key(true, editor);
            let mut filters = editor.filters.borrow_mut();
            filters.animation_rotate = false;
            filters.animation_edit_pivot = false;
            *editor.tool.borrow_mut() = editor_core::tool::Tool::Select;
        }
        if step == Step::Select {
            self.seek(editor);
        }
    }
    fn tutorial_back(&mut self, editor: &Editor) {
        let Some(tutorial) = &mut self.tutorial else {
            return;
        };
        let index = STEPS.iter().position(|&s| s == tutorial.step).unwrap_or(0);
        tutorial.step = STEPS[index.saturating_sub(1)];
        tutorial.played = false;
        self.playing = false;
        // Back changes the lesson, not history: recorded keys remain normal undoable edits.
        if tutorial.step == Step::Select {
            editor.filters.borrow_mut().animation_frame = None;
        } else {
            if tutorial.step == Step::FirstKey {
                if let Some(state) = &mut self.state {
                    state.frame = 0.0;
                }
            }
            self.seek(editor);
        }
    }
    pub(super) fn tutorial_row(&mut self, ui: &mut egui::Ui, editor: &Editor) {
        if self.tutorial.is_none() {
            if button(
                ui,
                tr("Learn animation"),
                !editor.document.borrow().in_transaction(),
            )
            .clicked()
            {
                self.start_tutorial(editor);
            }
            return;
        }
        let tutorial = self.tutorial.as_ref().unwrap();
        let changed = tutorial.generation != editor.document.borrow().generation()
            || (tutorial.step != Step::Select
                && (self.draft.is_none()
                    || (tutorial.selection != *editor.document.borrow().selection_ids()
                        && !tutorial.entity.is_some_and(|id| {
                            self.draft.as_ref().is_some_and(|d| d.entity == Some(id))
                        }))
                    || (tutorial.entity.is_some()
                        && self
                            .draft
                            .as_ref()
                            .is_some_and(|d| d.entity != tutorial.entity))
                    || (tutorial.entity.is_some() && self.name != tutorial.name)));
        if changed {
            self.stop_tutorial(editor);
            dim(ui, tr("Tutorial stopped because the map, selection or clip changed. Your edits are kept."));
            return;
        }
        let step = tutorial.step;
        let ready = self.tutorial_ready(editor);
        let mut next = false;
        let mut back = false;
        let mut stop = false;
        egui::Frame::new().inner_margin(8).stroke(egui::Stroke::new(1.0, theme::accent())).corner_radius(4.0).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let number = STEPS.iter().position(|s| *s == step).unwrap_or(0) + 1;
                ui.strong(format!("{} · {number}/6", tr("Animation tutorial")));
                back = button(ui, tr("Back"), step != Step::Select).clicked();
                if step != Step::Done {
                    next = button(ui, tr("Next"), ready).clicked();
                }
                stop = button(ui, tr(if step == Step::Done { "Finish tutorial" } else { "End tutorial" }), true).clicked();
            });
            ui.label(match step {
                Step::Select => tr("Select an unanimated brush or a set of brushes in the map, such as a door. Then choose Next. Existing animations are left intact."),
                Step::FirstKey => tr("At frame 0, click Add key. This records the starting position without moving the map geometry."),
                Step::Time => tr("Set Frame to 30, or click a later time on the timeline. Next enables Auto Key: moving the object will record a position key at that time."),
                Step::Pose => tr("Drag the body of the object in a 2D view, away from the pivot and path markers. Auto Key records its new position. Release the mouse, then choose Next."),
                Step::Play => tr("Click Playback to watch your animation. The timeline interpolates between the two positions; the original brush geometry stays in place."),
                Step::Done => tr("Your first animation is ready. Finish returns to map editing. The keys remain editable and are saved with the map; Undo reverses your edits."),
            });
            if step == Step::Pose && !editor.filters.borrow().animation_auto_key {
                if button(ui, tr("Enable Auto Key"), true).clicked() { self.set_auto_key(true, editor); }
            }
            if ready && step != Step::Done { ui.label(egui::RichText::new(tr("Step completed" )).color(theme::accent_text())); }
        });
        if stop {
            self.stop_tutorial(editor);
        } else if back {
            self.tutorial_back(editor);
        } else if next {
            self.tutorial_next(editor);
        }
    }
    pub(super) fn tutorial_at(&self, step: Step) -> bool {
        self.tutorial.as_ref().is_some_and(|t| t.at(step))
    }
}
pub(super) fn highlight(ui: &egui::Ui, response: &egui::Response, active: bool) {
    if active {
        ui.painter().rect_stroke(
            response.rect.expand(2.0),
            3.0,
            egui::Stroke::new(2.0, theme::accent()),
            egui::StrokeKind::Outside,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn setup() -> (Editor, AnimationPage) {
        let ctx = egui::Context::default();
        let editor = Editor::open(&ctx, None);
        let bounds = geometry_math::bbox::Bbox3d::from_scalars(-32., 32.);
        let brush = map_model::shapes::create_cuboid(
            &editor.document.borrow().world_bounds(),
            &bounds,
            "stone",
        )
        .unwrap();
        editor.document.borrow_mut().add_brushes(vec![brush]);
        let mut page = AnimationPage {
            open: true,
            ..Default::default()
        };
        page.sync(&editor);
        page.start_tutorial(&editor);
        (editor, page)
    }
    #[test]
    fn tutorial_requires_real_keys_and_motion_and_keeps_geometry() {
        let (editor, mut page) = setup();
        let bounds = editor.document.borrow().selection_bounds();
        assert!(page.tutorial_ready(&editor));
        page.tutorial_next(&editor);
        assert!(page.tutorial_at(Step::FirstKey));
        assert!(!page.tutorial_ready(&editor));
        page.add_key(&editor);
        assert!(page.tutorial_ready(&editor));
        page.tutorial_next(&editor);
        assert!(!page.tutorial_ready(&editor));
        page.state.as_mut().unwrap().frame = 30.;
        page.seek(&editor);
        assert!(page.tutorial_ready(&editor));
        page.tutorial_next(&editor);
        assert!(editor.filters.borrow().animation_auto_key);
        assert!(!page.tutorial_ready(&editor));
        // Same endpoint is not a motion, even though a second key exists.
        page.add_key(&editor);
        assert!(!page.tutorial_ready(&editor));
        page.state
            .as_mut()
            .unwrap()
            .insert_key(0, 1., 128.)
            .unwrap();
        page.commit(&editor, false);
        assert!(page.tutorial_ready(&editor));
        page.tutorial_next(&editor);
        assert!(!page.tutorial_ready(&editor));
        page.set_playing(true, &editor);
        assert!(page.tutorial_ready(&editor));
        page.tutorial_next(&editor);
        assert!(page.tutorial_at(Step::Done));
        assert_eq!(editor.document.borrow().selection_bounds(), bounds);
        let clip = page.state.as_ref().unwrap().clip.clone();
        page.stop_tutorial(&editor);
        assert_eq!(Draft::read(&editor.document.borrow()).unwrap().clip, clip);
        assert!(editor.filters.borrow().animation_frame.is_none());
        editor.document.borrow_mut().undo();
        assert_ne!(Draft::read(&editor.document.borrow()).unwrap().clip, clip);
    }
    #[test]
    fn back_and_cancel_do_not_rewrite_the_scene_and_restore_settings() {
        let (editor, mut page) = setup();
        let before = editor.document.borrow().to_map_text();
        page.tutorial_next(&editor);
        page.tutorial_back(&editor);
        page.stop_tutorial(&editor);
        assert_eq!(editor.document.borrow().to_map_text(), before);
        assert!(!editor.filters.borrow().animation_auto_key);
        assert!(page.tutorial.is_none());
    }
    #[test]
    fn tutorial_will_not_overwrite_an_existing_animation() {
        let (editor, mut page) = setup();
        page.stop_tutorial(&editor);
        page.add_key(&editor);
        let before = editor.document.borrow().to_map_text();
        page.start_tutorial(&editor);
        assert!(!page.tutorial_ready(&editor));
        page.tutorial_next(&editor);
        assert!(page.tutorial_at(Step::Select));
        page.stop_tutorial(&editor);
        assert_eq!(editor.document.borrow().to_map_text(), before);
    }
    #[test]
    fn tutorial_accepts_real_viewport_pose_drag_as_one_undo() {
        use geometry_math::vec::Vec3d;
        let (editor, mut page) = setup();
        page.tutorial_next(&editor);
        page.add_key(&editor);
        page.tutorial_next(&editor);
        page.state.as_mut().unwrap().frame = 30.;
        page.seek(&editor);
        page.tutorial_next(&editor);
        let before = editor.document.borrow().to_map_text();
        let bounds = editor.document.borrow().selection_bounds();
        let mark = editor.document.borrow().edit_mark();
        let mut gizmo = crate::animation_gizmo::Gizmo::linked(&editor.animation_link);
        let mut camera =
            editor_core::camera2d::Camera2d::new(editor_core::camera2d::ViewPlane::Top, 32768.);
        camera.zoom = 2.;
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800., 600.));
        let p = camera.world_to_screen(Vec3d::new(24., 20., 0.), (800., 600.));
        let from = egui::pos2(p.x() as f32, p.y() as f32);
        let to = from + egui::vec2(128., 0.);
        let ctx = egui::Context::default();
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        for events in [
            vec![egui::Event::PointerMoved(from), button(from, true)],
            vec![egui::Event::PointerMoved(to)],
            vec![button(to, false)],
        ] {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ui| {
                    gizmo.show_2d(
                        ui,
                        rect,
                        &editor.document,
                        &editor.filters,
                        &editor.grid,
                        editor_core::tool::Tool::Select,
                        camera,
                    );
                },
            );
            out.textures_delta.clear();
        }
        page.sync(&editor);
        page.follow_views(&editor);
        assert!(page.tutorial_ready(&editor));
        assert_eq!(editor.document.borrow().edit_mark(), mark + 1);
        assert_eq!(editor.document.borrow().selection_bounds(), bounds);
        editor.document.borrow_mut().undo();
        assert_eq!(editor.document.borrow().to_map_text(), before);
    }

    #[test]
    fn point_entities_do_not_enter_a_brush_animation_lesson() {
        let (editor, mut page) = setup();
        let id = editor
            .document
            .borrow_mut()
            .create_point_entity("light", geometry_math::vec::Vec3d::zero());
        editor.document.borrow_mut().select_only(id);
        page.sync(&editor);
        assert!(!page.tutorial_ready(&editor));
        page.tutorial_next(&editor);
        assert!(page.tutorial_at(Step::Select));
    }

    #[test]
    fn map_replacement_stops_tutorial_without_modifying_new_map() {
        let (editor, mut page) = setup();
        page.tutorial_next(&editor);
        *editor.document.borrow_mut() = editor_core::document::Document::new(Default::default());
        page.sync(&editor);
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| page.tutorial_row(ui, &editor));
        output.textures_delta.clear();
        assert!(page.tutorial.is_none());
        assert!(!editor.document.borrow().has_selection());
        assert!(!editor.filters.borrow().animation_auto_key);
    }
}
