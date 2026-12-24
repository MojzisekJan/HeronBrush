//! A flat view in egui: the core's [`FlatView`] drawn through [`EguiCanvas`], with egui's
//! pointer and keys forwarded to its tools.

use std::cell::RefCell;
use std::rc::Rc;

use editor_core::camera2d::{Camera2d, ViewPlane};
use editor_core::view2d::{DragState, FlatView, Modifiers, Picture, SelectAndMove, ViewportState};
use eframe::egui;

use crate::editor::Editor;
use crate::egui_canvas::{Capture, EguiCanvas};

/// The modifier keys egui reports, as the core reads them. Command stands in for Control
/// on macOS, where it is what the shortcuts use.
pub fn modifiers(ui: &egui::Ui) -> Modifiers {
    ui.input(|i| Modifiers {
        shift: i.modifiers.shift,
        control: i.modifiers.command || i.modifiers.ctrl,
        alt: i.modifiers.alt,
    })
}

/// Counts a primary press as the second of a double click, by the time and distance from
/// the press before it. egui reports a double click only on the frame it is released,
/// which a press handler never sees, so the views count presses themselves.
#[derive(Default)]
pub(crate) struct DoublePress {
    last: Option<(f64, egui::Pos2)>,
}

impl DoublePress {
    /// How long and how far apart two presses may be and still make a double click.
    const DELAY: f64 = 0.4;
    const REACH: f32 = 6.0;

    /// A press at `at` at `time`: whether it is the second of a double click. A third
    /// press starts counting again.
    pub(crate) fn press(&mut self, time: f64, at: egui::Pos2) -> bool {
        let double = self.last.is_some_and(|(then, there)| {
            time - then <= Self::DELAY && there.distance(at) <= Self::REACH
        });
        self.last = if double { None } else { Some((time, at)) };
        double
    }
}

/// One flat pane.
pub struct Pane2d {
    pub(crate) measure: crate::construction::FlatMeasure,
    guides: Option<editor_core::smart_guides::Guides>,
    target_pick: Rc<RefCell<crate::editor::TargetPick>>,
    pub animation: crate::animation_gizmo::Gizmo,
    /// The view's drawing and handlers.
    pub flat: Rc<FlatView>,
    /// The primary-button drag and every tool's drag.
    drag: SelectAndMove,
    /// Where the primary press began, while the button is held.
    pressed_at: Option<egui::Pos2>,
    /// Whether the press held now is the second of a double click.
    double: bool,
    presses: DoublePress,
    paint_stroke: Option<(editor_core::document::MaterialStroke, egui::Pos2)>,
    /// Whether the pointer was over the view last frame.
    hovered: bool,
    /// The modifiers last seen over the view.
    modifiers: Modifiers,
    /// Where a secondary press began, for the right-click menu.
    secondary: Option<egui::Pos2>,
    /// Whether the secondary button has been dragged far enough to pan.
    secondary_panned: bool,
    /// A right-click that stayed put: where, and what it was over.
    pub context_click: Option<(egui::Pos2, editor_core::view2d::Probe)>,
    pub material_paste: Option<editor_core::document::FaceRef>,
    /// The picture of the view's bottom layer, kept between frames.
    pub base: BaseCache,
    /// The edges of the selected brushes, kept the same way.
    pub selected: BaseCache,
    /// The handles of the handle tools, kept the same way.
    pub handles: BaseCache,
    /// The other pictures drawn over it, kept between frames too, by [`Picture`].
    pub pictures: [KeptPicture; 2],
}

/// A flat view's background, grid and unselected brush edges, tessellated once and
/// painted again every frame until something they show changes
/// ([`editor_core::view2d::base_key`], the pane's place and the pixel density): the 3D
/// camera turning, the pointer moving or the selection being dragged leave them alone,
/// and redrawing tens of thousands of edges each frame was most of a big map's frame.
#[derive(Default)]
pub struct BaseCache {
    key: Option<u64>,
    meshes: Vec<std::sync::Arc<egui::Mesh>>,
    /// Where a big mesh of edges is kept between frames, when egui draws with wgpu.
    #[cfg(feature = "wgpu")]
    gpu: Option<crate::kept_lines::KeptLines>,
    /// Which of `meshes` is there. The list holds an empty one in its place.
    #[cfg(feature = "wgpu")]
    on_gpu: Option<usize>,
    /// How many times the picture was drawn afresh, for the tests.
    pub rebuilds: usize,
}

#[cfg(feature = "wgpu")]
impl BaseCache {
    /// Keeps the edges in `lines` instead of handing them to egui every frame.
    pub fn keep_on(&mut self, lines: crate::kept_lines::KeptLines) {
        self.gpu = Some(lines);
        self.key = None;
    }

    /// Takes the kept mesh back into the list, for its buffers.
    fn take_back(&mut self) {
        if let (Some(gpu), Some(at)) = (&self.gpu, self.on_gpu.take()) {
            let mesh = gpu.replace(egui::Mesh::default(), egui::Rect::NOTHING);
            self.meshes[at] = std::sync::Arc::new(mesh);
        }
    }

    /// Moves the biggest mesh to the GPU when it is worth it. Only the meshes at `lines`
    /// are untextured.
    fn keep_biggest(&mut self, lines: &[usize], clip: egui::Rect) {
        let Some(gpu) = &self.gpu else {
            return;
        };
        let vertices = |&at: &usize| self.meshes[at].vertices.len();
        let Some(at) = lines.iter().copied().max_by_key(vertices) else {
            return;
        };
        if vertices(&at) < crate::kept_lines::WORTH_KEEPING || !clip.is_positive() {
            return;
        }
        if let Some(mesh) = std::sync::Arc::into_inner(std::mem::take(&mut self.meshes[at])) {
            gpu.replace(mesh, clip);
            self.on_gpu = Some(at);
        }
    }
}

impl BaseCache {
    /// Paints what was drawn under `key`, or draws it.
    fn show(
        &mut self,
        key: u64,
        painter: &egui::Painter,
        rect: egui::Rect,
        draw: &dyn Fn(&mut dyn editor_core::canvas::Canvas),
    ) {
        if self.key != Some(key) {
            #[cfg(feature = "wgpu")]
            self.take_back();
            let before = Capture::reusing(std::mem::take(&mut self.meshes));
            let mut capture = EguiCanvas::capturing(painter, rect, before);
            draw(&mut capture);
            let clip = painter.clip_rect();
            let ppp = painter.ctx().pixels_per_point();
            let (meshes, _lines) = capture.into_capture().into_meshes(painter.ctx(), clip, ppp);
            self.meshes = meshes;
            #[cfg(feature = "wgpu")]
            self.keep_biggest(&_lines, clip);
            self.key = Some(key);
            self.rebuilds += 1;
        }
        let shape = |(_at, mesh): (usize, &std::sync::Arc<egui::Mesh>)| {
            #[cfg(feature = "wgpu")]
            if let (Some(gpu), true) = (&self.gpu, self.on_gpu == Some(_at)) {
                return gpu.shape();
            }
            egui::Shape::Mesh(mesh.clone())
        };
        painter.extend(self.meshes.iter().enumerate().map(shape));
    }
}

#[cfg(test)]
impl BaseCache {
    pub(crate) fn invalidate(&mut self) {
        self.key = None;
    }
}

/// A part of a flat view as shapes to paint again until it or the view changes.
#[derive(Default)]
pub struct KeptPicture {
    key: Option<u64>,
    shapes: Vec<egui::Shape>,
    /// One of the texts. egui lays it out anew once it has thrown its font texture away,
    /// and then every kept text points at the wrong glyphs.
    text: Option<std::sync::Arc<egui::Galley>>,
    /// Where a big mesh of lines and one of texts are kept, when egui draws with wgpu.
    #[cfg(feature = "wgpu")]
    pub gpu: Option<[crate::kept_lines::KeptLines; 2]>,
    /// How many times the picture was drawn afresh, for the tests.
    pub rebuilds: usize,
}

impl KeptPicture {
    fn texts_are_current(&self, ctx: &egui::Context) -> bool {
        self.text.as_ref().is_none_or(|text| {
            let again = ctx.fonts_mut(|fonts| fonts.layout_job((*text.job).clone()));
            std::sync::Arc::ptr_eq(text, &again)
        })
    }
}

/// The pictures a flat view keeps, seen by the core as their keeper for one frame.
struct KeepBase<'a> {
    cache: &'a mut BaseCache,
    selected: &'a mut BaseCache,
    handles: &'a mut BaseCache,
    pictures: &'a mut [KeptPicture; 2],
    painter: &'a egui::Painter,
    rect: egui::Rect,
}

impl KeepBase<'_> {
    /// `key` with where on the screen the view is.
    fn placed(&self, key: u64) -> u64 {
        use std::hash::{Hash, Hasher};
        let ppp = self.painter.ctx().pixels_per_point();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        key.hash(&mut h);
        for v in [
            self.rect.min.x,
            self.rect.min.y,
            self.rect.max.x,
            self.rect.max.y,
            ppp,
        ] {
            v.to_bits().hash(&mut h);
        }
        h.finish()
    }
}

impl editor_core::view2d::BaseKeeper for KeepBase<'_> {
    fn picture(
        &mut self,
        which: Picture,
        key: u64,
        draw: &dyn Fn(&mut dyn editor_core::canvas::Canvas),
    ) {
        let ctx = self.painter.ctx();
        let key = self.placed(key);
        if which == Picture::SelectedBrushes {
            self.selected.show(key, self.painter, self.rect, draw);
            return;
        }
        // Texts and discs come from the font's texture, and move in it as it grows.
        let [width, height] = ctx.fonts(|fonts| fonts.font_image_size());
        let key = key ^ ((width as u64) << 32 | height as u64);
        match which {
            Picture::Handles => {
                self.handles.show(key, self.painter, self.rect, draw);
                return;
            }
            Picture::Entities | Picture::BoundsAndLinks | Picture::SelectedBrushes => {}
        }
        let kept = &mut self.pictures[which as usize];
        if kept.key != Some(key) || !kept.texts_are_current(ctx) {
            let mut canvas = EguiCanvas::capturing(self.painter, self.rect, Capture::of_shapes());
            draw(&mut canvas);
            let clip = self.painter.clip_rect();
            let (meshes, textured) =
                canvas
                    .into_capture()
                    .into_picture(ctx, clip, ctx.pixels_per_point());
            kept.shapes.clear();
            for mesh in meshes {
                #[cfg(feature = "wgpu")]
                if let Some([gpu, _]) = kept.gpu.as_ref().filter(|_| {
                    kept.shapes.is_empty()
                        && clip.is_positive()
                        && mesh.vertices.len() >= crate::kept_lines::WORTH_KEEPING
                }) {
                    gpu.replace(mesh, clip);
                    kept.shapes.push(gpu.shape());
                    continue;
                }
                kept.shapes.push(egui::Shape::mesh(mesh));
            }
            kept.text = textured.iter().find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.clone()),
                _ => None,
            });
            #[cfg(feature = "wgpu")]
            let mut gpu = kept.gpu.as_ref().filter(|_| clip.is_positive());
            for primitive in ctx.tessellate(textured, ctx.pixels_per_point()) {
                let egui::epaint::Primitive::Mesh(mesh) = primitive.primitive else {
                    continue;
                };
                #[cfg(feature = "wgpu")]
                if mesh.texture_id == egui::TextureId::default()
                    && mesh.vertices.len() >= crate::kept_lines::WORTH_KEEPING
                {
                    if let Some([_, gpu]) = gpu.take() {
                        gpu.replace_texts(mesh, clip, ctx.fonts(|fonts| fonts.image()));
                        kept.shapes.push(gpu.shape());
                        continue;
                    }
                }
                kept.shapes.push(egui::Shape::mesh(mesh));
            }
            kept.key = Some(key);
            kept.rebuilds += 1;
        }
        self.painter.extend(kept.shapes.iter().cloned());
    }

    fn base(&mut self, key: u64, draw: &dyn Fn(&mut dyn editor_core::canvas::Canvas)) {
        let key = self.placed(key);
        self.cache.show(key, self.painter, self.rect, draw);
    }
}

impl Pane2d {
    pub fn construction_keys(&mut self, ui: &egui::Ui) {
        self.measure.keys(ui, self.hovered);
    }

    /// A pane showing `plane` of the editor's document.
    pub fn new(editor: &Editor, plane: ViewPlane) -> Self {
        let bounds = editor.bounds;
        let state = Rc::new(RefCell::new(ViewportState {
            camera: Camera2d::new(plane, bounds.half_extent()),
            cursor: None,
            bounds,
            framed_generation: None,
            creating: None,
            creating_elsewhere: None,
            lasso: None,
            scaling: None,
            rotating: false,
            moving: false,
            dragging_handle: None,
            entity_drop: None,
        }));
        editor.cameras.borrow_mut().push(Rc::clone(&state));
        let flat = Rc::new(FlatView {
            state: Rc::clone(&state),
            extrude_preview: Rc::new(RefCell::new(Vec::new())),
            grid: Rc::clone(&editor.grid),
            document: Rc::clone(&editor.document),
            tool: Rc::clone(&editor.tool),
            clip: Rc::clone(&editor.clip),
            handles: Rc::clone(&editor.handles),
            rotate: Rc::clone(&editor.rotate),
            filters: Rc::clone(&editor.filters),
            sweep: Rc::clone(&editor.sweep),
            fillet: Rc::clone(&editor.fillet),
            pending_shape: Rc::clone(&editor.pending_shape),
            cameras: Rc::clone(&editor.cameras),
            paste_target: Rc::clone(&editor.paste_target),
            active_plane: Rc::clone(&editor.active_plane),
            redraw: Rc::clone(&editor.redraw),
            redraw_everywhere: Rc::clone(&editor.redraw),
            refresh_panels: Rc::clone(&editor.refresh_panels),
        });
        let drag = SelectAndMove {
            state,
            grid: Rc::clone(&editor.grid),
            document: Rc::clone(&editor.document),
            shape_parameters: Rc::clone(&editor.shape_parameters),
            tool: Rc::clone(&editor.tool),
            clip: Rc::clone(&editor.clip),
            handles: Rc::clone(&editor.handles),
            rotate: Rc::clone(&editor.rotate),
            fillet: Rc::clone(&editor.fillet),
            pending_shape: Rc::clone(&editor.pending_shape),
            redraw_everywhere: Rc::clone(&editor.redraw),
            sweep: Rc::clone(&editor.sweep),
            refresh_panels: Rc::clone(&editor.refresh_panels),
            redraw: Rc::clone(&editor.redraw),
            focus: Rc::new(|| {}),
            drag: Rc::new(RefCell::new(DragState::default())),
            marquee: Rc::new(RefCell::new(None)),
        };
        Self {
            measure: Default::default(),
            guides: None,
            target_pick: Rc::clone(&editor.target_pick),
            animation: crate::animation_gizmo::Gizmo::linked(&editor.animation_link),
            flat,
            drag,
            pressed_at: None,
            double: false,
            presses: DoublePress::default(),
            paint_stroke: None,
            hovered: false,
            modifiers: Modifiers::default(),
            secondary: None,
            secondary_panned: false,
            context_click: None,
            material_paste: None,
            base: BaseCache::default(),
            selected: BaseCache::default(),
            handles: BaseCache::default(),
            pictures: Default::default(),
        }
    }

    /// Lays the pane out in `rect`: input first, then the drawing.
    pub fn show(&mut self, ui: &mut egui::Ui, rect: egui::Rect) {
        let plane = self.flat.state.borrow().camera.plane;
        let response = ui.interact(
            rect,
            ui.scope_id().with(("view2d", plane.name())),
            egui::Sense::click_and_drag(),
        );
        let viewport = (f64::from(rect.width()), f64::from(rect.height()));
        let local = |p: egui::Pos2| (f64::from(p.x - rect.min.x), f64::from(p.y - rect.min.y));
        let modifiers = modifiers(ui);

        // The primary button: the press begins the drag at once, so a click that never
        // moves still selects.
        let (pressed, released, pointer, press_origin, moved, time) = ui.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_released(),
                i.pointer.interact_pos(),
                i.pointer.press_origin(),
                pointer_moved(i),
                i.time,
            )
        });
        let cancelled = crate::touch::cancelled(ui.ctx(), plane_view(plane));
        let picking = self.target_pick.borrow().source.is_some();
        if picking && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.target_pick.borrow_mut().source = None;
        }
        if picking && response.hovered() && ui.input(|i| i.pointer.primary_pressed()) {
            if let Some(at) = pointer {
                let (x, y) = local(at);
                self.target_pick.borrow_mut().picked = Some(self.flat.pick_node(x, y, viewport));
            }
        }
        if self.pressed_at.is_some()
            && ui.input(|i| {
                !i.focused || (!i.pointer.primary_down() && !i.pointer.primary_released())
            })
        {
            if cancelled {
                self.drag.cancel();
            } else {
                // An ordinary focus loss commits the movement so far.
                self.drag.lose();
            }
            self.pressed_at = None;
            self.paint_stroke = None;
        }
        let measuring = self.measure.input(
            ui,
            rect,
            &self.flat,
            response.hovered(),
            !picking
                && self.pressed_at.is_none()
                && self.flat.filters.borrow().animation_frame.is_none(),
        );
        if pressed
            && !cancelled
            && !measuring
            && !egui::Popup::is_any_open(ui.ctx())
            && !picking
            && response.hovered()
            && self.flat.filters.borrow().animation_frame.is_none()
        {
            // Where the button went down, not where the pointer is by the time the frame
            // runs: a slow frame can carry the first motion along with the press.
            if let Some(at) = press_origin.or(pointer) {
                let (x, y) = local(at);
                let double = self.presses.press(time, at);
                self.double = double;
                // The press is a click about a face first, then the start of a drag.
                self.paint_stroke = None;
                if *self.flat.tool.borrow() == editor_core::tool::Tool::Paint && !modifiers.shift {
                    let mut stroke = self.flat.document.borrow().begin_material_stroke();
                    self.flat.paint_material_stroke_at(
                        if double { 2 } else { 1 },
                        x,
                        y,
                        viewport,
                        &mut stroke,
                    );
                    self.paint_stroke = Some((stroke, at));
                } else {
                    self.flat
                        .face_click(if double { 2 } else { 1 }, x, y, modifiers, viewport);
                }
                // A double click with the Clip tool puts the clip plane on the face
                // (`ClipToolController`), so it does not also add a point.
                let clip_face = double && *self.flat.tool.borrow() == editor_core::tool::Tool::Clip;
                if !clip_face {
                    self.drag.begin(x, y, modifiers, viewport);
                    self.guides = if self.drag.drag.borrow().mode
                        == editor_core::view2d::DragMode::Moving
                        && editor_core::preferences::pref(|p| p.smart_guides)
                    {
                        self.flat.document.borrow().alignment_guides(
                            self.flat.state.borrow().camera,
                            viewport,
                            &self.flat.filters.borrow(),
                        )
                    } else {
                        None
                    };
                }
                self.pressed_at = Some(at);
            }
        }
        if let (Some(origin), Some(at)) = (self.pressed_at, pointer) {
            let delta = at - origin;
            let moving_objects =
                self.drag.drag.borrow().mode == editor_core::view2d::DragMode::Moving;
            if moved || (moving_objects && (released || modifiers != self.modifiers)) {
                if let Some((stroke, last)) = self.paint_stroke.as_mut() {
                    let steps = ((last.distance(at) / 3.0).ceil() as usize).clamp(1, 128);
                    for n in 1..=steps {
                        let point = last.lerp(at, n as f32 / steps as f32);
                        let (x, y) = local(point);
                        self.flat
                            .paint_material_stroke_at(1, x, y, viewport, stroke);
                    }
                    *last = at;
                }
                self.drag.update_guided(
                    f64::from(delta.x),
                    f64::from(delta.y),
                    modifiers,
                    viewport,
                    self.guides.as_mut(),
                );
            }
            if released {
                self.drag
                    .end(f64::from(delta.x), f64::from(delta.y), modifiers, viewport);
                // The second click of a double click, let go where it was pressed:
                // `SelectionTool::mouseDoubleClick`.
                if self.double && delta.length() < editor_core::view2d::DRAG_THRESHOLD as f32 {
                    let (x, y) = local(origin);
                    self.flat.double_click(x, y, modifiers, viewport);
                }
                self.double = false;
                self.pressed_at = None;
                self.paint_stroke = None;
            }
        } else if released {
            self.pressed_at = None;
            self.paint_stroke = None;
        }
        if self.pressed_at.is_some()
            && ui.input(|i| i.key_pressed(egui::Key::Escape))
            && self.drag.escape()
        {
            self.pressed_at = None;
        }

        // A right-click that stays put opens the menu, `MapViewBase::showPopupMenu`.
        if ui.input(|i| i.pointer.button_pressed(egui::PointerButton::Secondary))
            && response.hovered()
        {
            self.secondary = pointer;
            self.secondary_panned = false;
        }
        // Dragged further than a shaking click, the right button pans (`CameraTool2D`).
        if let (Some(from), Some(at)) = (self.secondary, pointer) {
            self.secondary_panned |= from.distance(at) > 4.0;
            if self.secondary_panned && response.dragged_by(egui::PointerButton::Secondary) {
                let delta = response.drag_delta();
                self.flat.pan(f64::from(delta.x), f64::from(delta.y));
            }
        }
        if ui.input(|i| i.pointer.button_released(egui::PointerButton::Secondary)) {
            let panned = std::mem::take(&mut self.secondary_panned);
            if let (Some(from), Some(at)) = (self.secondary.take(), pointer) {
                if from.distance(at) <= 4.0 && !panned {
                    let (x, y) = local(at);
                    self.context_click = Some((at, self.flat.probe(x, y, viewport)));
                }
            }
        }

        // A class or a prefab dragged from a browser: the landing box follows the pointer,
        // and letting go puts it there.
        let hovering = response.dnd_hover_payload::<crate::widgets::Dragged>();
        let classname = hovering.as_deref().and_then(|dragged| match dragged {
            crate::widgets::Dragged::Class(name) => Some(name.clone()),
            crate::widgets::Dragged::Prefab(_) => None,
        });
        match (pointer, classname) {
            (Some(at), Some(name)) => {
                let (x, y) = local(at);
                self.flat.entity_drag_over(Some(&name), x, y, viewport);
            }
            _ => self.flat.entity_drag_leave(),
        }
        if let (Some(dropped), Some(at)) = (
            response.dnd_release_payload::<crate::widgets::Dragged>(),
            pointer,
        ) {
            let (x, y) = local(at);
            match &*dropped {
                crate::widgets::Dragged::Class(name) => {
                    self.flat.drop_entity(name, x, y, viewport);
                }
                crate::widgets::Dragged::Prefab(path) => {
                    self.flat.drop_prefab(path, x, y, viewport);
                }
            }
        }

        // The middle button pans.
        if response.dragged_by(egui::PointerButton::Middle) {
            let delta = response.drag_delta();
            self.flat.pan(f64::from(delta.x), f64::from(delta.y));
        }

        if response.clicked_by(egui::PointerButton::Middle)
            && !picking
            && !modifiers.shift
            && !modifiers.control
            && !modifiers.alt
            && self.flat.filters.borrow().animation_frame.is_none()
        {
            if let Some(at) = pointer {
                let (x, y) = local(at);
                self.material_paste = self.flat.face_under_pointer(x, y, viewport);
            }
        }

        // Two fingers pan and pinch (crate::touch).
        if let Some(motion) = crate::touch::take_motion(ui.ctx(), plane_view(plane)) {
            self.flat
                .pan(f64::from(motion.pan.x), f64::from(motion.pan.y));
            let (x, y) = local(motion.centre);
            self.flat.zoom_about(f64::from(motion.zoom), x, y, viewport);
        }

        // The wheel zooms about the pointer, one step a notch. The tools count a step
        // up as negative, egui as positive.
        if response.hovered() {
            let steps: Vec<f32> = ui.input(|i| {
                i.events
                    .iter()
                    .filter_map(|event| match event {
                        egui::Event::MouseWheel { delta, .. } if delta.y != 0.0 => Some(delta.y),
                        _ => None,
                    })
                    .collect()
            });
            let at = pointer.map(local);
            for step in steps {
                let dy = -f64::from(step.signum());
                let taken =
                    at.is_some_and(|(x, y)| self.flat.scroll_with(dy, modifiers, x, y, viewport));
                if !taken {
                    self.flat.scroll(dy, viewport);
                }
            }
        }

        // The pointer over the view, and the modifiers changing under a still pointer.
        if response.hovered() {
            if let Some(at) = ui.input(|i| i.pointer.hover_pos()) {
                if moved || !self.hovered {
                    let (x, y) = local(at);
                    self.flat.motion(x, y, modifiers, viewport);
                } else if modifiers != self.modifiers {
                    self.flat.modifiers_changed(modifiers, viewport);
                }
            }
            self.hovered = true;
        } else if self.hovered {
            self.hovered = false;
            self.flat.leave();
        }
        self.modifiers = modifiers;

        let painter = ui.painter_at(rect);
        let mut canvas = EguiCanvas::new(&painter, rect);
        let mut keeper = KeepBase {
            cache: &mut self.base,
            selected: &mut self.selected,
            handles: &mut self.handles,
            pictures: &mut self.pictures,
            painter: &painter,
            rect,
        };
        self.flat
            .draw_keeping_base(&mut canvas, Some(&mut keeper), viewport);
        let camera = self.flat.state.borrow().camera;
        let tool = *self.flat.tool.borrow();
        self.animation.show_2d(
            ui,
            rect,
            &self.flat.document,
            &self.flat.filters,
            &self.flat.grid,
            tool,
            camera,
        );
        if self.pressed_at.is_none()
            || self.drag.drag.borrow().mode != editor_core::view2d::DragMode::Moving
        {
            self.guides = None;
        }
        if let Some(guides) = &self.guides {
            crate::guide_overlay::paint(ui, rect, camera, guides);
        }
        self.measure.show(ui, rect, &self.flat);
    }
}

/// The view number the layout and the touch gestures know a flat view by.
fn plane_view(plane: ViewPlane) -> usize {
    match plane {
        ViewPlane::Top => 1,
        ViewPlane::Front => 2,
        ViewPlane::Side => 3,
    }
}

/// Whether the pointer moved since the last frame. egui's `is_moving` needs three samples
/// within a tenth of a second, so below about 20 frames a second it stays false through
/// a whole drag and the drag never moves anything; the frame's own delta does not.
pub fn pointer_moved(input: &egui::InputState) -> bool {
    input.pointer.delta() != egui::Vec2::ZERO
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        }
    }

    fn triangles(
        ctx: &egui::Context,
        shapes: Vec<egui::epaint::ClippedShape>,
    ) -> Vec<(Vec<egui::epaint::Vertex>, Vec<u32>)> {
        ctx.tessellate(shapes, 1.0)
            .into_iter()
            .filter_map(|clipped| match clipped.primitive {
                egui::epaint::Primitive::Mesh(m) => Some((m.vertices, m.indices)),
                egui::epaint::Primitive::Callback(_) => None,
            })
            .collect()
    }

    /// Keeping a picture changes nothing about what is drawn but that the texts come last.
    #[test]
    fn a_kept_picture_has_the_triangles_of_a_drawn_one() {
        use editor_core::view2d::{BaseKeeper, Picture};
        editor_core::preferences::set_current(Default::default());
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let draw = |canvas: &mut dyn editor_core::canvas::Canvas| {
            for (at, name) in [(100.0, "light"), (300.0, "info_player_start")] {
                canvas.set_source_rgba(1.0, 0.5, 0.0, 1.0);
                canvas.set_line_width(1.0);
                canvas.rectangle(at, at, 40.0, 30.0);
                canvas.stroke();
                editor_core::entity_icons::draw(canvas, name, at, at, 20.0);
                canvas.set_dash(&[4.0, 4.0], 0.0);
                canvas.rectangle(at - 9.0, at - 9.0, 60.0, 60.0);
                canvas.stroke();
                canvas.set_dash(&[], 0.0);
                canvas.move_to(at, at - 3.0);
                canvas.show_text(name, 10.0);
            }
        };
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let sorted = |kept: bool| {
            let output = ctx.run_ui(input(), |ui| {
                let painter = ui.painter_at(rect);
                if kept {
                    KeepBase {
                        cache: &mut Default::default(),
                        selected: &mut Default::default(),
                        handles: &mut Default::default(),
                        pictures: &mut Default::default(),
                        painter: &painter,
                        rect,
                    }
                    .picture(Picture::Entities, 1, &draw);
                } else {
                    draw(&mut EguiCanvas::new(&painter, rect));
                }
            });
            let mut corners: Vec<_> = triangles(&ctx, output.shapes)
                .iter()
                .flat_map(|(vertices, indices)| indices.iter().map(|i| vertices[*i as usize]))
                .map(|v| {
                    let place = [v.pos.x, v.pos.y, v.uv.x, v.uv.y].map(f32::to_bits);
                    (place, v.color.to_array())
                })
                .collect();
            corners.sort_unstable();
            corners
        };
        sorted(false);
        let drawn = sorted(false);
        assert!(drawn.len() > 500);
        assert!(drawn == sorted(true));
    }

    /// A flat view that keeps its pictures draws what a fresh pane draws, after every kind
    /// of change: a drag of the selection (which keeps the bottom layer), selecting, an
    /// edit of an unselected brush, undo and redo, hiding a layer, a colour preference,
    /// edits of entities and groups, and new fonts.
    #[test]
    fn the_kept_flat_view_picture_is_never_stale() {
        editor_core::preferences::set_current(Default::default());
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(true);
        crate::theme::install(&ctx);
        let editor = Editor::open(&ctx, None);
        *editor.document.borrow_mut() = editor_core::document::Document::open(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/crate.map"),
            Default::default(),
        )
        .unwrap();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut pane = Pane2d::new(&editor, ViewPlane::Top);
        let frame = |pane: &mut Pane2d| {
            let mut output = ctx.run_ui(input(), |ui| pane.show(ui, rect));
            output.textures_delta.clear();
            triangles(&ctx, output.shapes)
        };
        let check = |pane: &mut Pane2d, what: &str| {
            let kept = frame(pane);
            let mut fresh = Pane2d::new(&editor, ViewPlane::Top);
            fresh.flat.state.borrow_mut().camera = pane.flat.state.borrow().camera;
            fresh.flat.state.borrow_mut().framed_generation =
                pane.flat.state.borrow().framed_generation;
            assert!(
                kept == frame(&mut fresh),
                "the kept picture is stale after {what}"
            );
        };
        frame(&mut pane);
        frame(&mut pane);
        assert_eq!(
            pane.base.rebuilds, 1,
            "an unchanged view draws its picture once"
        );
        let ids: Vec<_> = map_model::node::brushes_with_ids(editor.document.borrow().tree_world())
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert!(ids.len() >= 2, "the sample has brushes to move");

        editor.document.borrow_mut().select_only(ids[0]);
        check(&mut pane, "selecting");
        let rebuilds = pane.base.rebuilds;
        editor
            .document
            .borrow_mut()
            .translate_selection(geometry_math::vec::Vec3d::new(16.0, 0.0, 0.0));
        check(&mut pane, "moving the selection");
        assert_eq!(
            pane.base.rebuilds, rebuilds,
            "moving the selection keeps the picture"
        );

        editor.document.borrow_mut().select_only(ids[1]);
        editor
            .document
            .borrow_mut()
            .translate_selection(geometry_math::vec::Vec3d::new(0.0, 32.0, 0.0));
        editor.document.borrow_mut().clear_selection();
        check(&mut pane, "moving another brush");
        editor.document.borrow_mut().undo();
        check(&mut pane, "undo");
        editor.document.borrow_mut().redo();
        check(&mut pane, "redo");
        editor.document.borrow_mut().set_layer_hidden(0, true);
        check(&mut pane, "hiding a layer");
        editor.document.borrow_mut().set_layer_hidden(0, false);
        editor_core::preferences::edit(|p| {
            p.edge_color = editor_core::preferences::Color::rgb(1.0, 0.0, 0.0)
        });
        check(&mut pane, "changing the edge colour");
        editor.grid.borrow_mut().increase();
        check(&mut pane, "changing the grid");

        let at = geometry_math::vec::Vec3d::new(64.0, 32.0, 0.0);
        let light = editor
            .document
            .borrow_mut()
            .create_point_entity("light", at);
        check(&mut pane, "adding an entity");
        let button = editor
            .document
            .borrow_mut()
            .create_point_entity("info_null", geometry_math::vec::Vec3d::zero());
        editor.document.borrow_mut().select_only(light);
        check(&mut pane, "selecting an entity");
        let made = pane.pictures[0].rebuilds;
        frame(&mut pane);
        assert_eq!(pane.pictures[0].rebuilds, made, "nothing changed");
        editor.document.borrow_mut().select_all();
        check(&mut pane, "selecting everything");
        let made = pane.selected.rebuilds;
        assert!(made > 0, "the selection is kept while it stays still");
        frame(&mut pane);
        assert_eq!(pane.selected.rebuilds, made, "nothing changed");
        editor.document.borrow_mut().select_only(light);
        editor.document.borrow_mut().translate_selection(at);
        check(&mut pane, "moving an entity");
        editor
            .document
            .borrow_mut()
            .set_entity_property(button, "target", "lamp");
        editor
            .document
            .borrow_mut()
            .set_entity_property(light, "targetname", "lamp");
        check(&mut pane, "linking entities");
        editor.document.borrow_mut().select_all();
        editor.document.borrow_mut().group_selection("group");
        check(&mut pane, "grouping");
        editor.document.borrow_mut().translate_selection(at);
        check(&mut pane, "moving a group");
        editor.document.borrow_mut().undo();
        check(&mut pane, "undoing the move of a group");
        editor.filters.borrow_mut().show_group_bounds = false;
        check(&mut pane, "hiding the outlines of groups");
        editor.filters.borrow_mut().show_entity_classnames ^= true;
        check(&mut pane, "showing or hiding the names of entities");
        editor.filters.borrow_mut().show_entity_classnames ^= true;
        frame(&mut pane);
        let made = pane.pictures[0].rebuilds;
        ctx.set_fonts(egui::FontDefinitions::default());
        check(&mut pane, "new fonts");
        assert!(pane.pictures[0].rebuilds > made || pane.pictures[0].text.is_none());

        *editor.tool.borrow_mut() = editor_core::tool::Tool::Vertex;
        check(&mut pane, "taking the vertex tool");
        let made = pane.handles.rebuilds;
        assert!(made > 0, "the handles are kept");
        frame(&mut pane);
        assert_eq!(pane.handles.rebuilds, made, "nothing changed");
        let corner = editor.handles.borrow().handles()[0].position;
        editor.handles.borrow_mut().select(corner, false);
        check(&mut pane, "picking a corner");
        editor.handles.borrow_mut().select_all();
        check(&mut pane, "picking every corner");
        editor.document.borrow_mut().translate_selection(at);
        check(&mut pane, "moving what the handles are on");
        *editor.tool.borrow_mut() = editor_core::tool::Tool::Face;
        check(&mut pane, "taking the face tool");
        ctx.set_fonts(egui::FontDefinitions::default());
        check(&mut pane, "new fonts with handles");
    }
}
