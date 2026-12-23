//! Text insertion (`text_dialog`) and reviewed corner joins (`corner_join_dialog`), both
//! modal.
use crate::{dialog, editor::Editor, theme, widgets};
use editor_core::canvas::{Canvas, FillRule};
use editor_core::i18n::{tr, translation_key};
use eframe::egui;
use geometry_math::vec::Vec3d;

/// The line under the text preview before anything has been inserted.
const TEXT_HINT: &str = translation_key("A letter is cut into as few brushes as its shape allows.");

pub struct ShapeDialogs {
    pub settings_open: bool,
    settings_status: String,
    settings_geometry_key: Option<(
        editor_core::shape_tool::ShapeParameters,
        geometry_math::bbox::Bbox3d,
        bool,
    )>,
    settings_brushes: Vec<map_model::brush::Brush>,
    settings_preview_error: String,
    settings_zoom: f32,
    settings_pan: egui::Vec2,
    settings_plane: usize,
    pub text_open: bool,
    pub corner_open: bool,
    /// Whether the text dialog was open last frame, so an opening can be told apart.
    text_was_open: bool,
    text: String,
    text_position: [f64; 3],
    height: f64,
    depth: f64,
    /// The text dialog's status line.
    text_status: String,
    corner: Option<editor_core::document::CornerDraft>,
    corner_rounded: bool,
    corner_radius: f64,
    corner_segments: usize,
    corner_inner: bool,
    corner_inner_radius: f64,
    corner_inner_segments: usize,
    corner_concentric: bool,
    corner_wedges: bool,
    corner_preserve_thickness: bool,
    /// Whether the corner's new vertices snap to `corner_grid`, a grid of its own.
    corner_snap: bool,
    /// Carry textures across the joints, on unless the old behaviour is wanted.
    corner_textures: bool,
    corner_grid: f64,
    corner_steps: [[bool; 2]; 4],
    corner_zoom: f32,
    corner_pan: egui::Vec2,
    /// The map's grid when the window opened, drawn under the preview unless the corner
    /// snaps to a grid of its own.
    corner_map_grid: f64,
    /// The corner dialog's error, if any.
    status: String,
    /// Why Join corner over more than two brushes is refused, to draw where.
    corner_refusal: Option<editor_core::document::CornerRefusal>,
    /// Both successful previews and refusals belong to a document revision.
    corner_version: Option<(u64, u64)>,
}
impl Default for ShapeDialogs {
    fn default() -> Self {
        Self {
            settings_open: false,
            settings_status: String::new(),
            settings_geometry_key: None,
            settings_brushes: Vec::new(),
            settings_preview_error: String::new(),
            settings_zoom: 1.0,
            settings_pan: egui::Vec2::ZERO,
            settings_plane: 0,
            text_open: false,
            corner_open: false,
            text_was_open: false,
            text: String::new(),
            text_position: [0.; 3],
            height: 64.0,
            depth: 16.0,
            text_status: tr(TEXT_HINT).to_string(),
            corner: None,
            corner_refusal: None,
            corner_version: None,
            corner_rounded: false,
            corner_radius: 8.0,
            corner_segments: 8,
            corner_inner: false,
            corner_inner_radius: 8.0,
            corner_inner_segments: 8,
            corner_concentric: false,
            corner_wedges: false,
            corner_preserve_thickness: false,
            corner_snap: false,
            corner_textures: true,
            corner_grid: 1.0,
            corner_steps: [[true; 2]; 4],
            corner_zoom: 1.0,
            corner_pan: egui::Vec2::ZERO,
            corner_map_grid: 16.0,
            status: String::new(),
        }
    }
}

/// Where pasted text goes: the paste target, with any coordinate that is not a number
/// taken as zero.
fn text_origin(target: Option<Vec3d>) -> Vec3d {
    target
        .map(|at| {
            let finite = |v: f64| if v.is_finite() { v } else { 0.0 };
            Vec3d::new(finite(at.x()), finite(at.y()), finite(at.z()))
        })
        .unwrap_or_else(Vec3d::zero)
}

impl ShapeDialogs {
    fn corner_rounding(&self) -> editor_core::corner_join::Rounding {
        editor_core::corner_join::Rounding {
            outer: self
                .corner_rounded
                .then_some((self.corner_radius, self.corner_segments)),
            inner: self
                .corner_inner
                .then_some((self.corner_inner_radius, self.corner_inner_segments)),
            concentric: self.corner_concentric
                && self.corner_rounded
                && self.corner_inner
                && !self.corner_wedges,
            wedges: self.corner_wedges,
            preserve_thickness: self.corner_preserve_thickness,
            snap: self.corner_snap.then_some(self.corner_grid),
            textures: self.corner_textures,
        }
    }
    pub fn corner(&mut self, editor: &Editor) {
        self.corner_open = true;
        self.corner_zoom = 1.0;
        self.corner_pan = egui::Vec2::ZERO;
        self.corner_map_grid = editor.grid.borrow().actual_size();
        self.status.clear();
        self.refresh_corner_preview(editor);
        self.refresh_corner_steps(editor);
    }

    fn sync_corner(&mut self, editor: &Editor) -> bool {
        let version = {
            let d = editor.document.borrow();
            (d.generation(), d.revision())
        };
        if self.corner_version == Some(version) {
            return false;
        }
        self.refresh_corner_preview(editor);
        self.refresh_corner_steps(editor);
        true
    }

    /// A new preview for the selection as it is now, and, when the command would be
    /// refused, where.
    fn refresh_corner_preview(&mut self, editor: &Editor) {
        let document = editor.document.borrow();
        self.corner_version = Some((document.generation(), document.revision()));
        self.corner_refusal = None;
        self.corner = match document.preview_corner_join_options(self.corner_rounding()) {
            Ok(draft) => {
                self.status.clear();
                Some(draft)
            }
            Err(error) => {
                self.corner_refusal = document.corner_join_refusal(self.corner_rounding());
                self.status = error;
                None
            }
        };
    }

    /// A new preview for options the user has just changed from `old`. An option the
    /// corner cannot be made with is put back while the ones before it could; once they
    /// could not either, the change stays, so the user can work back to ones that fit.
    fn corner_changed(&mut self, editor: &Editor, old: editor_core::corner_join::Rounding) {
        let result = editor
            .document
            .borrow()
            .preview_corner_join_options(self.corner_rounding());
        match result {
            Ok(draft) => {
                self.corner = Some(draft);
                self.corner_refusal = None;
                self.status.clear();
            }
            Err(error) => {
                if self.corner.is_some() {
                    self.corner_rounded = old.outer.is_some();
                    self.corner_inner = old.inner.is_some();
                    if let Some((r, n)) = old.outer {
                        self.corner_radius = r;
                        self.corner_segments = n;
                    }
                    if let Some((r, n)) = old.inner {
                        self.corner_inner_radius = r;
                        self.corner_inner_segments = n;
                    }
                    self.corner_concentric = old.concentric;
                    self.corner_wedges = old.wedges;
                    self.corner_preserve_thickness = old.preserve_thickness;
                    self.corner_snap = old.snap.is_some();
                    self.corner_textures = old.textures;
                    if let Some(grid) = old.snap {
                        self.corner_grid = grid;
                    }
                } else {
                    self.corner_refusal = editor
                        .document
                        .borrow()
                        .corner_join_refusal(self.corner_rounding());
                }
                self.status = error;
            }
        }
        self.refresh_corner_steps(editor);
    }

    /// The Join corner options, in cards each led by the switch that turns its part on,
    /// then what the corner comes to and why it
    /// cannot be made. Returns whether an option changed.
    fn corner_controls(&mut self, ui: &mut egui::Ui) -> bool {
        use crate::widgets::checkbox;
        use crate::widgets::row;
        let mut changed = false;
        let steps = self.corner_steps;
        crate::widgets::card(ui, "", None, |ui| {
            changed |= ui
                .add_enabled_ui(!self.corner_wedges, |ui| {
                    checkbox(ui, &mut self.corner_rounded, tr("Round outer corner"))
                })
                .inner
                .changed();
            let own_radius = self.corner_rounded
                && !self.corner_wedges
                && !(self.corner_concentric && self.corner_inner);
            ui.add_enabled_ui(own_radius, |ui| {
                row(ui, tr("Radius"), None, |ui| {
                    changed |= corner_number(ui, &mut self.corner_radius, 0.01..=65536.0, steps[0]);
                });
                row(ui, tr("Segments"), None, |ui| {
                    changed |= corner_number(ui, &mut self.corner_segments, 1.0..=64.0, steps[1]);
                });
            });
        });
        ui.add_space(6.0);
        crate::widgets::card(ui, "", None, |ui| {
            changed |= ui
                .add_enabled_ui(!self.corner_wedges, |ui| {
                    checkbox(ui, &mut self.corner_inner, tr("Round inner corner"))
                })
                .inner
                .changed();
            ui.add_enabled_ui(self.corner_inner, |ui| {
                row(ui, tr("Radius"), None, |ui| {
                    changed |=
                        corner_number(ui, &mut self.corner_inner_radius, 0.01..=65536.0, steps[2]);
                });
                row(ui, tr("Segments"), None, |ui| {
                    changed |=
                        corner_number(ui, &mut self.corner_inner_segments, 1.0..=64.0, steps[3]);
                });
            });
        });
        ui.add_space(6.0);
        crate::widgets::card(ui, "", None, |ui| {
            ui.add_enabled_ui(
                self.corner_rounded && self.corner_inner && !self.corner_wedges,
                |ui| {
                    changed |= checkbox(ui, &mut self.corner_concentric, tr("Concentric rounding"))
                        .changed();
                },
            );
            let wedges = checkbox(ui, &mut self.corner_wedges, tr("Full-thickness wedges"));
            changed |= wedges.changed();
            if wedges.changed() && self.corner_wedges {
                self.corner_rounded = true;
                self.corner_inner = true;
            }
            ui.add_enabled_ui(self.corner_wedges, |ui| {
                changed |= checkbox(
                    ui,
                    &mut self.corner_preserve_thickness,
                    tr("Preserve wall thickness"),
                )
                .changed();
            });
            changed |= checkbox(
                ui,
                &mut self.corner_textures,
                tr("Continue textures around corners"),
            )
            .changed();
            changed |= checkbox(ui, &mut self.corner_snap, tr("Snap to grid")).changed();
            ui.add_enabled_ui(self.corner_snap, |ui| {
                row(ui, tr("Grid"), None, |ui| {
                    changed |= crate::tool_rows::rounding_grid(
                        ui,
                        "corner-grid",
                        &mut self.corner_grid,
                        120.0,
                    );
                });
            });
        });
        ui.add_space(6.0);
        let note = if self.corner_wedges {
            "Inner radius and segments define the wedges. Thickness mode offsets the outer facets."
        } else {
            "Outer radius = inner radius + member width. Inner segments apply to both arcs."
        };
        ui.add(egui::Label::new(egui::RichText::new(tr(note)).color(theme::dim())).wrap());
        if let Some(draft) = &self.corner {
            if self.corner_wedges && !self.corner_preserve_thickness {
                let [u, v] = draft.join.axes;
                let a = draft.join.before[0].bounds();
                let b = draft.join.before[1].bounds();
                ui.label(format!(
                    "{}: {:.3} × {:.3}",
                    tr("Outer radii"),
                    b.max[u] - b.min[u] + self.corner_inner_radius,
                    a.max[v] - a.min[v] + self.corner_inner_radius
                ));
            } else if self.corner_rounding().concentric {
                let u = draft.join.axes[0];
                let width =
                    draft.join.before[1].bounds().max[u] - draft.join.before[1].bounds().min[u];
                ui.label(format!(
                    "{}: {:.3}",
                    tr("Outer radius"),
                    width + self.corner_inner_radius
                ));
            }
            // Every join's additions when several are made, not the first join's alone.
            let added = if draft.before_all.len() > 2 {
                draft.after_all.len().saturating_sub(draft.before_all.len())
            } else {
                draft.join.added.len()
            };
            ui.label(format!("{}: {}", tr("Added brushes"), added));
            if draft.join.snapped_away > 0 {
                ui.label(format!(
                    "{}: {}",
                    tr("Left out by the grid"),
                    draft.join.snapped_away
                ));
            }
        }
        if !self.status.is_empty() {
            ui.add(
                egui::Label::new(egui::RichText::new(&self.status).color(theme::error()))
                    .wrap()
                    .selectable(true),
            );
        }
        changed
    }

    /// The joined corner in one preview filling `ui`, with the brushes as they were drawn
    /// faintly under it and the zoom buttons above. Scrolling zooms, dragging pans and a
    /// double click resets.
    fn corner_preview(&mut self, ui: &mut egui::Ui) {
        let Some(draft) = self.corner.as_ref() else {
            // Refused for several brushes: the selection, and the overlap it is about.
            if let Some(refusal) = &self.corner_refusal {
                ui.label(egui::RichText::new(&refusal.message).color(theme::error()));
                let size = egui::vec2(ui.available_width(), ui.available_height().max(80.0));
                let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                draw_selection(
                    ui,
                    rect,
                    &refusal.brushes,
                    &[],
                    refusal.axes,
                    self.corner_map_grid,
                    refusal.place,
                );
                return;
            }
            ui.centered_and_justified(|ui| {
                ui.label(egui::RichText::new(tr("Select exactly two brushes.")).color(theme::dim()))
            });
            return;
        };
        // More than two brushes selected: the whole selection, even when only one pair
        // of them overlaps, so a brush the command leaves alone shows too. Keyed on the
        // selection rather than on the number of joins, which can be one.
        let whole = draft.before_all.len() > 2;
        if whole {
            let corners = draft.corners;
            ui.label(
                egui::RichText::new(format!("{} {corners}", tr("Corners:"))).color(theme::fg()),
            );
            // The corners left alone and why, so a wall drawn short is found.
            for note in &draft.left {
                ui.add(
                    egui::Label::new(egui::RichText::new(note).color(theme::warning()))
                        .wrap()
                        .selectable(true),
                );
            }
        }
        ui.horizontal(|ui| {
            ui.label(tr("Preview zoom"));
            if ui
                .add_enabled(self.corner_zoom > 0.25, egui::Button::new("−"))
                .clicked()
            {
                self.corner_zoom = (self.corner_zoom / 1.25).max(0.25);
            }
            if ui
                .add_enabled(self.corner_zoom < 32.0, egui::Button::new("+"))
                .clicked()
            {
                self.corner_zoom = (self.corner_zoom * 1.25).min(32.0);
            }
            if ui.button(tr("Reset view")).clicked() {
                self.corner_zoom = 1.0;
                self.corner_pan = egui::Vec2::ZERO;
            }
            ui.label(egui::RichText::new(tr("Grey lines: before the join")).color(theme::dim()));
        });
        let size = egui::vec2(ui.available_width(), ui.available_height().max(80.0));
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::drag());
        if response.hovered() {
            let scroll = ui.input_mut(|i| {
                let delta = i.smooth_scroll_delta.y;
                i.smooth_scroll_delta = egui::Vec2::ZERO;
                delta
            });
            if scroll != 0.0 {
                let old = self.corner_zoom;
                self.corner_zoom = (old * (scroll * 0.005).exp()).clamp(0.25, 32.0);
                let cursor = response.hover_pos().unwrap_or(rect.center()) - rect.center();
                self.corner_pan = cursor - (cursor - self.corner_pan) * (self.corner_zoom / old);
            }
        }
        if response.dragged() {
            self.corner_pan += ui.input(|i| i.pointer.delta());
        }
        if response.double_clicked() {
            self.corner_zoom = 1.0;
            self.corner_pan = egui::Vec2::ZERO;
        }
        let grid = if self.corner_snap {
            self.corner_grid
        } else {
            self.corner_map_grid
        };
        if whole {
            draw_selection_zoomed(
                ui,
                rect,
                &draft.before_all,
                &draft.after_all,
                draft.axes,
                grid,
                None,
                self.corner_zoom,
                self.corner_pan,
            );
        } else {
            draw_join(
                ui,
                rect,
                &draft.join,
                grid,
                self.corner_zoom,
                self.corner_pan,
            );
        }
    }

    fn refresh_corner_steps(&mut self, editor: &Editor) {
        for field in 0..4 {
            for direction in 0..2 {
                let mut options = self.corner_rounding();
                let entry = if field < 2 {
                    &mut options.outer
                } else {
                    &mut options.inner
                };
                let valid = if let Some((radius, segments)) = entry {
                    let delta = if direction == 0 { -1.0 } else { 1.0 };
                    // Down towards a corner that fits, from one that is too large.
                    let shrinks = self.corner.is_none()
                        && direction == 0
                        && (if field % 2 == 0 {
                            *radius > 1.0
                        } else {
                            *segments > 1
                        });
                    if field % 2 == 0 {
                        *radius = (*radius + delta).max(0.01);
                    } else {
                        *segments = (*segments as isize + delta as isize).max(0) as usize;
                    }
                    shrinks || editor.document.borrow().corner_join_fits(options)
                } else {
                    false
                };
                self.corner_steps[field][direction] = valid;
            }
        }
    }

    /// Inserts the text as brushes, grouped under its own name, and says how it went.
    fn insert_text(&mut self, editor: &Editor) {
        if self.text.trim().is_empty() {
            editor.document.borrow_mut().update_text_preview(
                "",
                self.height,
                self.depth,
                Vec3d::zero(),
                &editor.grid.borrow(),
            );
            self.text_status = tr("Type something to insert.").into();
            return;
        }
        let origin = Vec3d::new(
            self.text_position[0],
            self.text_position[1],
            self.text_position[2],
        );
        let mut document = editor.document.borrow_mut();
        let count = if document.has_text_preview() {
            document.update_text_preview(
                &self.text,
                self.height,
                self.depth,
                origin,
                &editor.grid.borrow(),
            );
            document.finish_text_preview(&self.text)
        } else {
            document.insert_text(
                &self.text,
                self.height,
                self.depth,
                origin,
                &editor.grid.borrow(),
            )
        };
        if count == 0 {
            self.text_status =
                tr("Text could not be generated. Check the characters, dimensions and position.")
                    .into();
            return;
        }
        self.text_status = format!("Inserted {count} brushes.");
        self.text_open = false;
    }

    pub fn open_settings(&mut self) {
        self.settings_status.clear();
        self.settings_zoom = 1.0;
        self.settings_pan = egui::Vec2::ZERO;
        self.settings_open = true;
    }

    fn shape_controls(&mut self, ui: &mut egui::Ui, editor: &Editor) {
        egui::ScrollArea::vertical()
            .id_salt("shape-settings-controls")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                crate::tool_rows::shape_controls(ui, &mut editor.shape_parameters.borrow_mut());
                if !self.settings_status.is_empty() {
                    ui.label(egui::RichText::new(&self.settings_status).color(theme::error()));
                }
            });
    }

    fn shape_preview(&mut self, ui: &mut egui::Ui, editor: &Editor) {
        use editor_core::shape_tool;
        use geometry_math::bbox::Bbox3d;
        let document = editor.document.borrow();
        let pending = document.has_shape_preview();
        let parameters = if pending {
            document.shape_preview_parameters().unwrap_or_default()
        } else {
            *editor.shape_parameters.borrow()
        };
        let bounds = document.shape_preview_bounds().unwrap_or_else(|| {
            Bbox3d::new(Vec3d::new(-64.0, -64.0, 0.0), Vec3d::new(64.0, 64.0, 128.0))
        });
        let key = (parameters, bounds, pending);
        if self.settings_geometry_key != Some(key) {
            self.settings_geometry_key = Some(key);
            self.settings_preview_error.clear();
            if pending {
                self.settings_brushes = document.shape_preview_brushes().cloned().collect();
            } else {
                match shape_tool::create_brushes(
                    &document.world_bounds(),
                    &bounds,
                    &parameters,
                    map_model::shapes::DEFAULT_MATERIAL,
                ) {
                    Ok(brushes) => self.settings_brushes = brushes,
                    Err(error) => {
                        self.settings_brushes.clear();
                        self.settings_preview_error = error.to_string();
                    }
                }
            }
        }
        drop(document);
        ui.horizontal_wrapped(|ui| {
            widgets::segmented_choice(
                ui,
                "shape-preview-plane",
                &[(tr("Auto"), ""), ("XY", ""), ("XZ", ""), ("YZ", "")],
                &mut self.settings_plane,
                180.0,
            );
            if ui.button("−").clicked() {
                self.settings_zoom = (self.settings_zoom / 1.25).max(0.25);
            }
            if ui.button("+").clicked() {
                self.settings_zoom = (self.settings_zoom * 1.25).min(32.0);
            }
            if ui.button(tr("Reset view")).clicked() {
                self.settings_zoom = 1.0;
                self.settings_pan = egui::Vec2::ZERO;
            }
        });
        if !pending {
            ui.small(tr("Example preview. Draw the shape to set its size."));
        }
        if !self.settings_preview_error.is_empty() {
            ui.label(egui::RichText::new(&self.settings_preview_error).color(theme::error()));
        }
        let grid = if parameters.snap_to_grid {
            parameters.grid_size
        } else {
            editor.grid.borrow().actual_size()
        };
        ui.small(format!(
            "{}: {} · {}: {}",
            tr("Grid"),
            crate::chrome::grid_label(grid),
            tr("Brushes"),
            self.settings_brushes.len()
        ));
        let size = egui::vec2(ui.available_width(), ui.available_height().max(60.0));
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::drag());
        if response.hovered() {
            let scroll = ui.input_mut(|i| {
                let delta = i.smooth_scroll_delta.y;
                i.smooth_scroll_delta = egui::Vec2::ZERO;
                delta
            });
            if scroll != 0.0 {
                let old = self.settings_zoom;
                self.settings_zoom = (old * (scroll * 0.005).exp()).clamp(0.25, 32.0);
                let cursor = response.hover_pos().unwrap_or(rect.center()) - rect.center();
                self.settings_pan =
                    cursor - (cursor - self.settings_pan) * (self.settings_zoom / old);
            }
        }
        if response.dragged() {
            self.settings_pan += ui.input(|i| i.pointer.delta());
        }
        if response.double_clicked() {
            self.settings_zoom = 1.0;
            self.settings_pan = egui::Vec2::ZERO;
        }
        draw_selection_zoomed(
            ui,
            rect,
            &[],
            &self.settings_brushes,
            shape_preview_axes(&parameters, self.settings_plane),
            grid,
            None,
            self.settings_zoom,
            self.settings_pan,
        );
    }

    fn shape_settings(&mut self, ctx: &egui::Context, editor: &Editor) {
        if !self.settings_open {
            return;
        }
        let before = *editor.shape_parameters.borrow();
        let mut close = false;
        let mut confirm = false;
        let mut cancel = false;
        let pending = editor.document.borrow().has_shape_preview();
        self.settings_open = dialog::show_tool(
            ctx,
            "shape-settings",
            tr("Shape settings"),
            [820.0, 560.0],
            |ui, part| {
                if part == dialog::Part::Actions {
                    let count = if pending { 3.0 } else { 1.0 };
                    let width = ((ui.available_width()
                        - ui.spacing().item_spacing.x * (count - 1.0))
                        / count)
                        .min(110.0);
                    // The strip fills from the right: the step to take last, on the right
                    // as in every dialog, then the ways out.
                    if pending {
                        confirm |= crate::form::accent_button_width(ui, tr("Apply"), width, true)
                            .clicked();
                        cancel |= theme::button(ui, tr("Cancel"), width, true).clicked();
                    }
                    close |= theme::button(ui, tr("Close"), width, true).clicked();
                } else {
                    if ui.available_width() >= 680.0 {
                        let height = ui.available_height();
                        ui.horizontal_top(|ui| {
                            ui.allocate_ui_with_layout(
                                egui::vec2(300.0, height),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| self.shape_controls(ui, editor),
                            );
                            ui.add_space(8.0);
                            ui.vertical(|ui| self.shape_preview(ui, editor));
                        });
                    } else {
                        let height = (ui.available_height() * 0.45).clamp(150.0, 280.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(ui.available_width(), height),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| self.shape_preview(ui, editor),
                        );
                        ui.add_space(8.0);
                        self.shape_controls(ui, editor);
                    }
                }
            },
        ) && !close;
        let parameters = *editor.shape_parameters.borrow();
        if before != parameters {
            self.settings_status.clear();
            let update = editor
                .document
                .borrow_mut()
                .update_shape_preview(parameters);
            if let Err(error) = update {
                self.settings_status = error;
                if let Some(valid) = editor.document.borrow().shape_preview_parameters() {
                    *editor.shape_parameters.borrow_mut() = valid;
                }
            }
        }
        if confirm {
            editor.document.borrow_mut().finish_shape_preview();
        }
        if cancel {
            editor.document.borrow_mut().cancel_shape_preview();
        }
        if before != *editor.shape_parameters.borrow() || confirm || cancel || !self.settings_open {
            ctx.request_repaint_of(egui::ViewportId::ROOT);
            ctx.request_repaint();
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, editor: &Editor) {
        self.shape_settings(ctx, editor);
        let opening = self.text_open && !self.text_was_open;
        if opening {
            // Each opening starts with the hint.
            self.text_status = tr(TEXT_HINT).to_string();
            let origin = text_origin(*editor.paste_target.borrow());
            self.text_position = [origin.x(), origin.y(), origin.z()];
            if !editor.document.borrow_mut().begin_text_preview() {
                self.text_status = tr("Finish the current drag first.").into();
                self.text_open = false;
            }
        }
        if self.text_open {
            let previous = (
                self.text.clone(),
                self.height,
                self.depth,
                self.text_position,
            );
            let mut close = false;
            let mut insert = false;
            let entry_id = egui::Id::unique("text-dialog-entry");
            self.text_open = dialog::show_modal(
                ctx,
                "text",
                tr("Insert 3D text"),
                [600.0, 420.0],
                |ui, part| {
                    if part == dialog::Part::Actions {
                        // Right to left: Insert is the rightmost, the default.
                        insert |= dialog::accent_button(ui, tr("Insert"), true).clicked();
                        close |= dialog::button(ui, tr("Close"), true).clicked();
                        return;
                    }
                    let (escape, enter) = dialog::keys(ui);
                    close |= escape;
                    let response = widgets::row(ui, tr("Text"), None, |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.text)
                                .id(entry_id)
                                .hint_text(tr("SIGN TEXT"))
                                .desired_width(ui.available_width())
                                .margin(crate::widgets::body_entry_margin(ui, 6, 6))
                                .min_size(egui::vec2(0.0, widgets::ROW_HEIGHT))
                                .align(egui::Align2::LEFT_CENTER),
                        )
                    });
                    if opening {
                        response.request_focus();
                    }
                    // Enter in the entry, or with nothing else holding the keyboard, inserts.
                    if enter && (response.lost_focus() || ui.memory(|m| m.focused().is_none())) {
                        insert = true;
                    }
                    widgets::row(ui, tr("Height"), None, |ui| {
                        widgets::spin(ui, &mut self.height, 4.0..=512.0, 4.0, 0)
                    });
                    widgets::row(ui, tr("Depth"), None, |ui| {
                        widgets::spin(ui, &mut self.depth, 1.0..=256.0, 1.0, 0)
                    });
                    widgets::row(ui, tr("Position"), None, |ui| {
                        widgets::axis_spins(
                            ui,
                            "text-position",
                            &mut self.text_position,
                            &["X", "Y", "Z"],
                            -65536.0..=65536.0,
                            editor.grid.borrow().actual_size(),
                            3,
                        )
                    });
                    ui.add_space(4.0);
                    let (rect, _) = ui.allocate_exact_size(
                        egui::vec2(ui.available_width(), 130.0),
                        egui::Sense::hover(),
                    );
                    ui.painter().rect(
                        rect,
                        egui::CornerRadius::same(6),
                        theme::well(),
                        egui::Stroke::new(1.0, theme::border()),
                        egui::StrokeKind::Inside,
                    );
                    text_preview(
                        ui,
                        rect,
                        if self.text.is_empty() {
                            "Heron Brush"
                        } else {
                            &self.text
                        },
                    );
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&self.text_status).color(theme::dim()),
                        )
                        .wrap(),
                    );
                },
            ) && !close;
            if !self.text_open {
                editor.document.borrow_mut().cancel_text_preview();
            } else if insert {
                self.insert_text(editor);
            } else if opening
                || previous
                    != (
                        self.text.clone(),
                        self.height,
                        self.depth,
                        self.text_position,
                    )
            {
                let origin = Vec3d::new(
                    self.text_position[0],
                    self.text_position[1],
                    self.text_position[2],
                );
                let count = editor.document.borrow_mut().update_text_preview(
                    &self.text,
                    self.height,
                    self.depth,
                    origin,
                    &editor.grid.borrow(),
                );
                if !self.text.trim().is_empty() {
                    self.text_status = if count == 0 {
                        tr("Text could not be generated. Check the characters, dimensions and position.").into()
                    } else {
                        tr(TEXT_HINT).into()
                    };
                }
                ctx.request_repaint_of(egui::ViewportId::ROOT);
            }
        } else if self.text_was_open {
            editor.document.borrow_mut().cancel_text_preview();
        }
        self.text_was_open = self.text_open;

        if self.corner_open {
            // Do not accept a click meant for a different preview in the same frame.
            let refreshed = self.sync_corner(editor);
            if refreshed {
                ctx.request_repaint();
            }
            let mut close = false;
            let mut apply = false;
            self.corner_open = dialog::show_modal(
                ctx,
                "corner",
                tr("Join corner"),
                [880.0, 560.0],
                |ui, part| {
                    if part == dialog::Part::Actions {
                        apply |= dialog::accent_button(
                            ui,
                            tr("Apply"),
                            !refreshed && self.corner.is_some(),
                        )
                        .clicked();
                        close |= dialog::button(ui, tr("Cancel"), true).clicked();
                        return;
                    }
                    let (escape, enter) = dialog::keys(ui);
                    close |= escape;
                    apply |= enter && !refreshed && self.corner.is_some();
                    let old_options = self.corner_rounding();
                    let mut changed = false;
                    // Wide, the controls make a column on the left and the preview fills
                    // the right, so the corner stays in sight while a radius changes.
                    // Narrow, the preview goes on top and the controls scroll under it.
                    if ui.available_width() >= CORNER_WIDE {
                        let height = ui.available_height();
                        ui.horizontal_top(|ui| {
                            ui.allocate_ui_with_layout(
                                egui::vec2(CORNER_CONTROLS, height),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    egui::ScrollArea::vertical()
                                        .id_salt("corner-controls")
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| changed |= self.corner_controls(ui));
                                },
                            );
                            ui.add_space(8.0);
                            ui.vertical(|ui| self.corner_preview(ui));
                        });
                    } else {
                        let height = (ui.available_height() * 0.45).clamp(150.0, 300.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(ui.available_width(), height),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| self.corner_preview(ui),
                        );
                        ui.add_space(8.0);
                        egui::ScrollArea::vertical()
                            .id_salt("corner-controls")
                            .auto_shrink([false, false])
                            .show(ui, |ui| changed |= self.corner_controls(ui));
                    }
                    if changed {
                        self.corner_changed(editor, old_options);
                    }
                },
            ) && !close;
            if apply {
                if let Some(revision) = self.corner.as_ref().map(|draft| draft.revision) {
                    let result = editor
                        .document
                        .borrow_mut()
                        .join_corner_options(revision, self.corner_rounding());
                    match result {
                        Ok(()) => self.corner_open = false,
                        Err(error) => {
                            // Apply stays off once the map has moved on.
                            self.status = error;
                            self.corner = None;
                        }
                    }
                }
            }
        }
    }
}

/// The text's silhouette, filled even-odd so letters keep their holes, centred in `rect`.
fn shape_preview_axes(
    parameters: &editor_core::shape_tool::ShapeParameters,
    plane: usize,
) -> [usize; 2] {
    use editor_core::shape_tool::{ShapeKind, StairDirection};
    match plane {
        1 => [0, 1],
        2 => [0, 2],
        3 => [1, 2],
        _ if parameters.kind == ShapeKind::Stairs => match parameters.stair_direction {
            StairDirection::PosX | StairDirection::NegX => [0, 2],
            StairDirection::PosY | StairDirection::NegY => [1, 2],
        },
        _ => match parameters.axis.index() {
            0 => [1, 2],
            1 => [0, 2],
            _ => [0, 1],
        },
    }
}

fn text_preview(ui: &egui::Ui, rect: egui::Rect, text: &str) {
    let outlines = map_model::stylized_text::outlines(text);
    if outlines.is_empty() {
        return;
    }
    let mut bounds = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for p in outlines.iter().flatten() {
        bounds = [
            bounds[0].min(p.x()),
            bounds[1].min(p.y()),
            bounds[2].max(p.x()),
            bounds[3].max(p.y()),
        ];
    }
    let (width, height) = (f64::from(rect.width()), f64::from(rect.height()));
    let scale = ((width - 32.0) / (bounds[2] - bounds[0]).max(0.01))
        .min((height - 32.0) / (bounds[3] - bounds[1]).max(0.01));
    let painter = ui.painter_at(rect);
    let mut cr = crate::egui_canvas::EguiCanvas::new(&painter, rect);
    let c = theme::fg();
    cr.set_source_rgba(
        f64::from(c.r()) / 255.0,
        f64::from(c.g()) / 255.0,
        f64::from(c.b()) / 255.0,
        1.0,
    );
    cr.translate(
        (width - (bounds[2] - bounds[0]) * scale) / 2.0,
        (height - (bounds[3] - bounds[1]) * scale) / 2.0,
    );
    cr.scale(scale, -scale);
    cr.translate(-bounds[0], -bounds[3]);
    for ring in &outlines {
        for (index, p) in ring.iter().enumerate() {
            if index == 0 {
                cr.move_to(p.x(), p.y());
            } else {
                cr.line_to(p.x(), p.y());
            }
        }
        cr.close_path();
    }
    cr.set_fill_rule(FillRule::EvenOdd);
    cr.fill();
}

/// A preview needs a positive scale both to space its grid and to invert the projection.
fn preview_scale(rect: egui::Rect, min: [f64; 2], max: [f64; 2], zoom: f32) -> Option<f64> {
    let width = f64::from(rect.width()) - 32.0;
    let height = f64::from(rect.height()) - 32.0;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let scale = (width / (max[0] - min[0]).max(0.01)).min(height / (max[1] - min[1]).max(0.01))
        * f64::from(zoom);
    (scale.is_finite() && scale > 0.0).then_some(scale)
}

fn draw_join(
    ui: &egui::Ui,
    rect: egui::Rect,
    join: &editor_core::corner_join::Join,
    grid: f64,
    zoom: f32,
    pan: egui::Vec2,
) {
    // The previews sit in a well.
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(6),
        theme::well(),
        egui::Stroke::new(1.0, theme::border()),
        egui::StrokeKind::Inside,
    );
    let [u, v] = join.axes;
    let (min, max) = corner_frame(join);
    let Some(scale) = preview_scale(rect, min, max, zoom) else {
        return;
    };
    let project = |p: geometry_math::vec::Vec3d| {
        egui::pos2(
            rect.center().x + pan.x + ((p[u] - (min[0] + max[0]) / 2.0) * scale) as f32,
            rect.center().y + pan.y - ((p[v] - (min[1] + max[1]) / 2.0) * scale) as f32,
        )
    };
    let painter = ui.painter_at(rect);
    // The grid faintly under it all, doubled until its lines stand at least 8 points
    // apart, so zooming out does not fill the well with lines.
    let mut step = grid.max(1.0 / 64.0);
    while step * scale < 8.0 {
        step *= 2.0;
    }
    let centre = [(min[0] + max[0]) / 2.0, (min[1] + max[1]) / 2.0];
    let at = |x: f32, y: f32| {
        [
            centre[0] + f64::from(x - rect.center().x - pan.x) / scale,
            centre[1] - f64::from(y - rect.center().y - pan.y) / scale,
        ]
    };
    let (low, high) = (at(rect.left(), rect.bottom()), at(rect.right(), rect.top()));
    let line = egui::Stroke::new(1.0, theme::grid().gamma_multiply(0.6));
    let mut k = (low[0] / step).ceil();
    while k * step <= high[0] {
        let x = rect.center().x + pan.x + ((k * step - centre[0]) * scale) as f32;
        painter.vline(x, rect.y_range(), line);
        k += 1.0;
    }
    let mut k = (low[1] / step).ceil();
    while k * step <= high[1] {
        let y = rect.center().y + pan.y - ((k * step - centre[1]) * scale) as f32;
        painter.hline(rect.x_range(), y, line);
        k += 1.0;
    }
    // The brushes as they were, faint and thin, then what the join makes of them.
    for brush in &join.before {
        for (a, b) in brush.edge_positions() {
            painter.line_segment(
                [project(a), project(b)],
                egui::Stroke::new(1.0, theme::dim()),
            );
        }
    }
    for (index, brush) in join.after.iter().chain(&join.added).enumerate() {
        let colour = theme::series(index);
        for (a, b) in brush.edge_positions() {
            painter.line_segment([project(a), project(b)], egui::Stroke::new(2.0, colour));
        }
    }
}

/// [`draw_selection_zoomed`] at zoom 1, unpanned.
fn draw_selection(
    ui: &egui::Ui,
    rect: egui::Rect,
    before: &[map_model::brush::Brush],
    after: &[map_model::brush::Brush],
    axes: [usize; 2],
    grid: f64,
    place: Option<geometry_math::bbox::Bbox3d>,
) {
    draw_selection_zoomed(
        ui,
        rect,
        before,
        after,
        axes,
        grid,
        place,
        1.0,
        egui::Vec2::ZERO,
    );
}

/// A Join corner preview of a whole selection: the brushes as they are, faint, then
/// every piece as the command leaves them, all framed to fit the well, with `place`
/// marked when the command is refused there.
#[allow(clippy::too_many_arguments)]
fn draw_selection_zoomed(
    ui: &egui::Ui,
    rect: egui::Rect,
    before: &[map_model::brush::Brush],
    after: &[map_model::brush::Brush],
    axes: [usize; 2],
    grid: f64,
    place: Option<geometry_math::bbox::Bbox3d>,
    zoom: f32,
    pan: egui::Vec2,
) {
    ui.painter().rect(
        rect,
        egui::CornerRadius::same(6),
        theme::well(),
        egui::Stroke::new(1.0, theme::border()),
        egui::StrokeKind::Inside,
    );
    let [u, v] = axes;
    let Some((min, max)) = selection_frame(before.iter().chain(after), u, v) else {
        return;
    };
    let Some(scale) = preview_scale(rect, min, max, zoom) else {
        return;
    };
    let centre = [(min[0] + max[0]) / 2.0, (min[1] + max[1]) / 2.0];
    let project = |p: geometry_math::vec::Vec3d| {
        egui::pos2(
            rect.center().x + pan.x + ((p[u] - centre[0]) * scale) as f32,
            rect.center().y + pan.y - ((p[v] - centre[1]) * scale) as f32,
        )
    };
    let painter = ui.painter_at(rect);
    let mut step = grid.max(1.0 / 64.0);
    while step * scale < 8.0 {
        step *= 2.0;
    }
    let line = egui::Stroke::new(1.0, theme::grid().gamma_multiply(0.6));
    let world = |x: f32, y: f32| {
        [
            centre[0] + f64::from(x - rect.center().x - pan.x) / scale,
            centre[1] - f64::from(y - rect.center().y - pan.y) / scale,
        ]
    };
    let (low, high) = (
        world(rect.left(), rect.bottom()),
        world(rect.right(), rect.top()),
    );
    let mut k = (low[0] / step).ceil();
    while k * step <= high[0] {
        let x = rect.center().x + pan.x + ((k * step - centre[0]) * scale) as f32;
        painter.vline(x, rect.y_range(), line);
        k += 1.0;
    }
    let mut k = (low[1] / step).ceil();
    while k * step <= high[1] {
        let y = rect.center().y + pan.y - ((k * step - centre[1]) * scale) as f32;
        painter.hline(rect.x_range(), y, line);
        k += 1.0;
    }
    for brush in before {
        for (a, b) in brush.edge_positions() {
            painter.line_segment(
                [project(a), project(b)],
                egui::Stroke::new(1.0, theme::dim()),
            );
        }
    }
    for (index, brush) in after.iter().enumerate() {
        let colour = theme::series(index);
        for (a, b) in brush.edge_positions() {
            painter.line_segment([project(a), project(b)], egui::Stroke::new(2.0, colour));
        }
    }
    if let Some(place) = place {
        let corners = [project(place.min), project(place.max)];
        painter.rect_stroke(
            egui::Rect::from_two_pos(corners[0], corners[1]).expand(3.0),
            egui::CornerRadius::same(2),
            egui::Stroke::new(2.0, theme::error()),
            egui::StrokeKind::Outside,
        );
    }
}

/// The span of `brushes` on axes `u` and `v`, with a margin, for a preview to fit.
fn selection_frame<'a>(
    brushes: impl Iterator<Item = &'a map_model::brush::Brush>,
    u: usize,
    v: usize,
) -> Option<([f64; 2], [f64; 2])> {
    let bounds = brushes
        .map(|b| b.bounds())
        .reduce(|all, b| all.merged(&b))?;
    let pad = (bounds.max[u] - bounds.min[u]).max(bounds.max[v] - bounds.min[v]) * 0.06;
    Some((
        [bounds.min[u] - pad, bounds.min[v] - pad],
        [bounds.max[u] + pad, bounds.max[v] + pad],
    ))
}

/// What the Join corner previews show at zoom 1, as (min, max) in the corner's plane: the
/// square where the members meet and every vertex the join moved or made, with room
/// round them, so a small radius is as easy to see as a large one. The members' far ends
/// are left out; zooming out shows them.
fn corner_frame(join: &editor_core::corner_join::Join) -> ([f64; 2], [f64; 2]) {
    let [u, v] = join.axes;
    let a = join.before[0].bounds();
    let b = join.before[1].bounds();
    let mut min = [a.min[u].max(b.min[u]), a.min[v].max(b.min[v])];
    let mut max = [a.max[u].min(b.max[u]), a.max[v].min(b.max[v])];
    let old: Vec<geometry_math::vec::Vec3d> = join
        .before
        .iter()
        .flat_map(|brush| brush.vertex_positions())
        .collect();
    let made = join
        .after
        .iter()
        .chain(&join.added)
        .flat_map(|brush| brush.vertex_positions())
        .filter(|p| {
            !old.iter()
                .any(|o| geometry_math::vec::squared_distance(*o, *p) < 1e-6)
        });
    for p in made {
        min = [min[0].min(p[u]), min[1].min(p[v])];
        max = [max[0].max(p[u]), max[1].max(p[v])];
    }
    let pad = (max[0] - min[0]).max(max[1] - min[1]) * 0.75;
    let whole = (
        [a.min[u].min(b.min[u]), a.min[v].min(b.min[v])],
        [a.max[u].max(b.max[u]), a.max[v].max(b.max[v])],
    );
    (
        [
            (min[0] - pad).max(whole.0[0]),
            (min[1] - pad).max(whole.0[1]),
        ],
        [
            (max[0] + pad).min(whole.1[0]),
            (max[1] + pad).min(whole.1[1]),
        ],
    )
}

/// How wide the Join corner window's body must be for the previews to stand beside the
/// controls rather than above them.
const CORNER_WIDE: f32 = 680.0;

/// The width of the Join corner controls column beside the previews.
const CORNER_CONTROLS: f32 = 340.0;

fn corner_number<T: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    value: &mut T,
    range: std::ops::RangeInclusive<f64>,
    valid: [bool; 2],
) -> bool {
    let before = *value;
    if ui
        .add_enabled(
            valid[0] && value.to_f64() > *range.start(),
            egui::Button::new("−"),
        )
        .clicked()
    {
        *value = T::from_f64((value.to_f64() - 1.0).max(*range.start()));
    }
    let changed = ui
        .add(egui::DragValue::new(value).range(range.clone()))
        .changed();
    if ui
        .add_enabled(
            valid[1] && value.to_f64() + 1.0 <= *range.end(),
            egui::Button::new("+"),
        )
        .clicked()
    {
        *value = T::from_f64(value.to_f64() + 1.0);
    }
    changed || *value != before
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_grid_requires_positive_space_inside_the_margins() {
        let scale = |w, h| {
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h));
            preview_scale(rect, [0.0; 2], [128.0; 2], 1.0)
        };
        for size in [0.0, 28.0, 32.0] {
            assert_eq!(scale(size, 80.0), None);
            assert_eq!(scale(80.0, size), None);
        }
        assert_eq!(scale(36.0, 80.0), Some(0.03125));
        assert_eq!(scale(400.0, 288.0), Some(2.0));
    }

    /// Increment targets in both native styles: an upward chevron on macOS,
    /// or a plus on platforms with separate step buttons.
    fn plus_buttons(output: &egui::FullOutput) -> Vec<egui::Pos2> {
        output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Path(path) if path.points.len() == 3 => {
                    let [a, b, c] = [path.points[0], path.points[1], path.points[2]];
                    ((a.y - c.y).abs() < 0.01 && b.y < a.y && (4.0..20.0).contains(&(c.x - a.x)))
                        .then(|| egui::pos2(b.x, (a.y + b.y) / 2.0))
                }
                egui::Shape::LineSegment { points: [a, b], .. }
                    if (a.x - b.x).abs() < 0.01 && (4.0..20.0).contains(&(b.y - a.y).abs()) =>
                {
                    // A focused GTK entry also paints a vertical text cursor.
                    // Require a horizontal stroke centred on the same point.
                    let centre = egui::pos2(a.x, (a.y + b.y) / 2.0);
                    output
                        .shapes
                        .iter()
                        .any(|other| match &other.shape {
                            egui::Shape::LineSegment { points: [l, r], .. } => {
                                (l.y - r.y).abs() < 0.01
                                    && (4.0..20.0).contains(&(r.x - l.x).abs())
                                    && l.lerp(*r, 0.5).distance(centre) < 0.1
                            }
                            _ => false,
                        })
                        .then_some(centre)
                }
                _ => None,
            })
            .collect()
    }

    fn settings_frame(
        ctx: &egui::Context,
        dialogs: &mut ShapeDialogs,
        editor: &Editor,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 800.0),
                )),
                events,
                ..Default::default()
            },
            |ui| dialogs.show(ui.ctx(), editor),
        );
        output.textures_delta.clear();
        output
    }
    fn settings_click(
        ctx: &egui::Context,
        dialogs: &mut ShapeDialogs,
        editor: &Editor,
        at: egui::Pos2,
    ) {
        settings_frame(
            ctx,
            dialogs,
            editor,
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        settings_frame(
            ctx,
            dialogs,
            editor,
            vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }
    fn settings_text(output: &egui::FullOutput, label: &str) -> egui::Pos2 {
        output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("settings did not show {label}"))
    }

    fn settings_increment(output: &egui::FullOutput, label: &str) -> egui::Pos2 {
        let anchor = settings_text(output, label);
        plus_buttons(output)
            .into_iter()
            .filter(|p| (p.y - anchor.y).abs() < 12.0 && p.x > anchor.x && p.x < anchor.x + 300.0)
            .min_by(|a, b| (a.y - anchor.y).abs().total_cmp(&(b.y - anchor.y).abs()))
            .expect("increment in the labelled control row")
    }

    #[test]
    fn shape_preview_shows_current_geometry_and_reuses_it_without_editing() {
        use editor_core::shape_tool::{ShapeKind, ShapeParameters};
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let editor = Editor::open(&ctx, None);
        for kind in ShapeKind::ALL {
            let p = ShapeParameters {
                kind,
                snap_to_grid: true,
                ..Default::default()
            };
            *editor.shape_parameters.borrow_mut() = p;
            editor
                .document
                .borrow_mut()
                .begin_shape_preview(geometry_math::bbox::Bbox3d::from_scalars(-64.0, 64.0), p)
                .unwrap();
            let before = editor.document.borrow().to_map_text();
            let mut dialogs = ShapeDialogs::default();
            for dark in [false, true] {
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                for _ in 0..2 {
                    let mut output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(320.0, 400.0),
                            )),
                            ..Default::default()
                        },
                        |ui| dialogs.shape_preview(ui, &editor),
                    );
                    output.textures_delta.clear();
                    assert!(output.shapes.len() > 10, "grid and shape were not drawn");
                    assert_eq!(
                        dialogs.settings_brushes.len(),
                        editor.document.borrow().selection_count()
                    );
                    assert!(dialogs
                        .settings_brushes
                        .iter()
                        .all(|b| b.vertices_are_on_grid(1.0)));
                }
            }
            assert_eq!(editor.document.borrow().to_map_text(), before);
            editor.document.borrow_mut().cancel_shape_preview();
        }
    }

    #[test]
    fn shape_settings_places_preview_beside_or_above_controls_to_fit_window() {
        for width in [400.0, 1000.0] {
            let ctx = egui::Context::default();
            ctx.set_embed_viewports(true);
            crate::theme::install(&ctx);
            let editor = Editor::open(&ctx, None);
            let mut dialogs = ShapeDialogs::default();
            dialogs.open_settings();
            for frame in 0..3 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 700.0),
                        )),
                        ..Default::default()
                    },
                    |ui| dialogs.show(ui.ctx(), &editor),
                );
                output.textures_delta.clear();
                if frame == 0 {
                    continue;
                }
                let controls = settings_text(&output, tr("Shape"));
                let preview = settings_text(&output, "XY");
                let close = settings_text(&output, tr("Close"));
                assert!(close.x > 0.0 && close.x < width && close.y < 700.0);
                if width < 680.0 {
                    assert!(preview.y < controls.y);
                } else {
                    assert!(preview.x > controls.x + 200.0);
                }
            }
        }
    }

    #[test]
    fn arch_segment_control_changes_the_actual_number_of_pieces() {
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(true);
        crate::theme::install(&ctx);
        let editor = Editor::open(&ctx, None);
        let parameters = editor_core::shape_tool::ShapeParameters {
            kind: editor_core::shape_tool::ShapeKind::Arch,
            arch_segments: 8,
            ..Default::default()
        };
        *editor.shape_parameters.borrow_mut() = parameters;
        editor
            .document
            .borrow_mut()
            .begin_shape_preview(
                geometry_math::bbox::Bbox3d::from_scalars(-64.0, 64.0),
                parameters,
            )
            .unwrap();
        let mut dialogs = ShapeDialogs::default();
        dialogs.open_settings();
        settings_frame(&ctx, &mut dialogs, &editor, vec![]);
        let output = settings_frame(&ctx, &mut dialogs, &editor, vec![]);
        settings_click(
            &ctx,
            &mut dialogs,
            &editor,
            settings_increment(&output, tr("Segments")),
        );
        assert_eq!(editor.shape_parameters.borrow().arch_segments, 9);
        assert_eq!(editor.shape_parameters.borrow().num_sides, 8);
        assert_eq!(editor.document.borrow().selection_count(), 9);
        assert!(dialogs.settings_status.is_empty());
    }

    #[test]
    fn shape_settings_snap_toggle_updates_selected_arch() {
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(true);
        crate::theme::install(&ctx);
        let editor = Editor::open(&ctx, None);
        let parameters = editor_core::shape_tool::ShapeParameters {
            kind: editor_core::shape_tool::ShapeKind::Arch,
            grid_size: 2.0,
            ..Default::default()
        };
        *editor.shape_parameters.borrow_mut() = parameters;
        editor
            .document
            .borrow_mut()
            .begin_shape_preview(
                geometry_math::bbox::Bbox3d::from_scalars(-64.0, 64.0),
                parameters,
            )
            .unwrap();
        let mut dialogs = ShapeDialogs::default();
        dialogs.open_settings();
        settings_frame(&ctx, &mut dialogs, &editor, vec![]);
        let output = settings_frame(&ctx, &mut dialogs, &editor, vec![]);
        let label = settings_text(&output, tr("Snap to grid"));
        let at = output
            .shapes
            .iter()
            .find_map(|shape| {
                if let egui::epaint::Shape::Rect(rect) = &shape.shape {
                    let centre = rect.rect.center();
                    ((centre.y - label.y).abs() < 5.0
                        && centre.x > label.x
                        && (22.0..60.0).contains(&rect.rect.width())
                        && rect.rect.height() < 36.0)
                        .then_some(centre)
                } else {
                    None
                }
            })
            .expect("snap switch");
        settings_click(&ctx, &mut dialogs, &editor, at);
        assert!(editor.shape_parameters.borrow().snap_to_grid);
        settings_frame(&ctx, &mut dialogs, &editor, vec![]);
        assert!(editor
            .document
            .borrow()
            .shape_preview_brushes()
            .all(|b| b.vertices_are_on_grid(2.0)));
        assert!(dialogs
            .settings_brushes
            .iter()
            .all(|b| b.vertices_are_on_grid(2.0)));
        assert!(dialogs.settings_status.is_empty());
    }

    #[test]
    fn shape_settings_edit_preview_and_close_without_committing_then_cancel() {
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(true);
        crate::theme::install(&ctx);
        let editor = Editor::open(&ctx, None);
        let parameters = editor_core::shape_tool::ShapeParameters {
            kind: editor_core::shape_tool::ShapeKind::Arch,
            ..Default::default()
        };
        *editor.shape_parameters.borrow_mut() = parameters;
        let before = editor.document.borrow().to_map_text();
        editor
            .document
            .borrow_mut()
            .begin_shape_preview(
                geometry_math::bbox::Bbox3d::from_scalars(-64.0, 64.0),
                parameters,
            )
            .unwrap();
        let inserted = editor.document.borrow().to_map_text();
        let mut dialogs = ShapeDialogs::default();
        dialogs.open_settings();
        settings_frame(&ctx, &mut dialogs, &editor, vec![]);
        let output = settings_frame(&ctx, &mut dialogs, &editor, vec![]);
        assert_eq!(editor.document.borrow().to_map_text(), inserted);
        let plus = settings_increment(&output, tr("Thickness:"));
        settings_click(&ctx, &mut dialogs, &editor, plus);
        assert_eq!(editor.shape_parameters.borrow().thickness, 17.0);
        assert_ne!(editor.document.borrow().to_map_text(), inserted);
        assert!(editor.document.borrow().has_shape_preview());
        let output = settings_frame(&ctx, &mut dialogs, &editor, vec![]);
        settings_click(
            &ctx,
            &mut dialogs,
            &editor,
            settings_text(&output, tr("Close")),
        );
        assert!(!dialogs.settings_open);
        assert!(editor.document.borrow().has_shape_preview());
        dialogs.open_settings();
        settings_frame(&ctx, &mut dialogs, &editor, vec![]);
        let output = settings_frame(&ctx, &mut dialogs, &editor, vec![]);
        settings_click(
            &ctx,
            &mut dialogs,
            &editor,
            settings_text(&output, tr("Cancel")),
        );
        assert!(!editor.document.borrow().has_shape_preview());
        assert_eq!(editor.document.borrow().to_map_text(), before);
    }

    #[test]
    fn shape_settings_shell_count_advances_by_four_and_undo_stays_atomic() {
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(true);
        crate::theme::install(&ctx);
        let editor = Editor::open(&ctx, None);
        let before = editor.document.borrow().to_map_text();
        let parameters = editor_core::shape_tool::ShapeParameters {
            kind: editor_core::shape_tool::ShapeKind::HollowSphere,
            sphere_brushes: 20,
            ..Default::default()
        };
        *editor.shape_parameters.borrow_mut() = parameters;
        editor
            .document
            .borrow_mut()
            .begin_shape_preview(
                geometry_math::bbox::Bbox3d::from_scalars(-64.0, 64.0),
                parameters,
            )
            .unwrap();
        let mut dialogs = ShapeDialogs::default();
        dialogs.open_settings();
        settings_frame(&ctx, &mut dialogs, &editor, vec![]);
        for count in [24, 28] {
            let output = settings_frame(&ctx, &mut dialogs, &editor, vec![]);
            let plus = settings_increment(&output, tr("Brushes"));
            settings_click(&ctx, &mut dialogs, &editor, plus);
            assert_eq!(
                editor.shape_parameters.borrow().sphere_brushes,
                count,
                "{}",
                dialogs.settings_status
            );
            assert_eq!(editor.document.borrow().selection_count(), count);
        }
        assert!(editor.document.borrow().has_shape_preview());
        editor.document.borrow_mut().undo().unwrap();
        assert_eq!(editor.document.borrow().to_map_text(), before);
    }

    #[test]
    fn shape_settings_reject_invalid_shell_thickness_and_keep_the_last_preview() {
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(true);
        crate::theme::install(&ctx);
        let editor = Editor::open(&ctx, None);
        let parameters = editor_core::shape_tool::ShapeParameters {
            kind: editor_core::shape_tool::ShapeKind::HollowSphere,
            sphere_thickness: 63.0,
            sphere_brushes: 20,
            ..Default::default()
        };
        *editor.shape_parameters.borrow_mut() = parameters;
        editor
            .document
            .borrow_mut()
            .begin_shape_preview(
                geometry_math::bbox::Bbox3d::from_scalars(-64.0, 64.0),
                parameters,
            )
            .unwrap();
        let inserted = editor.document.borrow().to_map_text();
        let mut dialogs = ShapeDialogs::default();
        dialogs.open_settings();
        settings_frame(&ctx, &mut dialogs, &editor, vec![]);
        let output = settings_frame(&ctx, &mut dialogs, &editor, vec![]);
        let plus = settings_increment(&output, tr("Thickness:"));
        settings_click(&ctx, &mut dialogs, &editor, plus);
        assert_eq!(editor.shape_parameters.borrow().sphere_thickness, 63.0);
        assert!(!dialogs.settings_status.is_empty());
        assert_eq!(editor.document.borrow().to_map_text(), inserted);
        assert!(editor.document.borrow().has_shape_preview());
    }

    #[test]
    fn shape_settings_confirm_keeps_geometry_with_one_undo() {
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(true);
        crate::theme::install(&ctx);
        let editor = Editor::open(&ctx, None);
        let before = editor.document.borrow().to_map_text();
        let parameters = editor_core::shape_tool::ShapeParameters {
            kind: editor_core::shape_tool::ShapeKind::Cone,
            ..Default::default()
        };
        *editor.shape_parameters.borrow_mut() = parameters;
        editor
            .document
            .borrow_mut()
            .begin_shape_preview(
                geometry_math::bbox::Bbox3d::from_scalars(-64.0, 64.0),
                parameters,
            )
            .unwrap();
        let inserted = editor.document.borrow().to_map_text();
        let mut dialogs = ShapeDialogs::default();
        dialogs.open_settings();
        settings_frame(&ctx, &mut dialogs, &editor, vec![]);
        let output = settings_frame(&ctx, &mut dialogs, &editor, vec![]);
        settings_click(
            &ctx,
            &mut dialogs,
            &editor,
            settings_text(&output, tr("Apply")),
        );
        assert!(!editor.document.borrow().has_shape_preview());
        assert_eq!(editor.document.borrow().to_map_text(), inserted);
        editor.document.borrow_mut().undo().unwrap();
        assert_eq!(editor.document.borrow().to_map_text(), before);
    }

    #[test]
    fn shape_settings_all_generators_fit_a_narrow_vertical_form() {
        use editor_core::shape_tool::{ShapeKind, ShapeParameters};
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        for width in [280.0, 456.0] {
            for kind in ShapeKind::ALL {
                let mut parameters = ShapeParameters {
                    kind,
                    hollow: true,
                    ..Default::default()
                };
                let before = parameters;
                let mut occupied = egui::Rect::NOTHING;
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 800.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        crate::tool_rows::shape_controls(ui, &mut parameters);
                        occupied = ui.min_rect();
                    },
                );
                output.textures_delta.clear();
                assert!(
                    occupied.width() <= width + 1.0,
                    "{kind:?} overflowed a {width}px form: {occupied:?}"
                );
                assert_eq!(
                    parameters, before,
                    "drawing settings must preserve every generator's parameters"
                );
            }
        }
    }

    /// The owner's gate, three brushes, all selected; and two of their ids.
    fn gate_editor(ctx: &egui::Context) -> Editor {
        let editor = Editor::open(ctx, None);
        {
            let mut d = editor.document.borrow_mut();
            d.select_all();
            d.delete_selection();
            let world = d.world_bounds();
            for (min, max) in [
                (
                    Vec3d::new(-128.0, -16.0, 0.0),
                    Vec3d::new(-112.0, 0.0, 144.0),
                ),
                (Vec3d::new(80.0, -16.0, 0.0), Vec3d::new(96.0, 0.0, 144.0)),
                (
                    Vec3d::new(-128.0, -16.0, 128.0),
                    Vec3d::new(96.0, 0.0, 144.0),
                ),
            ] {
                d.add_brushes(vec![map_model::shapes::create_cuboid(
                    &world,
                    &geometry_math::bbox::Bbox3d { min, max },
                    "stone",
                )
                .unwrap()]);
            }
            d.select_all();
        }
        editor
    }

    /// Every face of a set of brushes, as sorted rounded corners, to compare results.
    fn shapes(brushes: &[map_model::brush::Brush]) -> Vec<Vec<[i64; 3]>> {
        let mut out: Vec<Vec<[i64; 3]>> = brushes
            .iter()
            .flat_map(|b| (0..b.faces().len()).filter_map(move |i| b.face_polygon(i)))
            .map(|polygon| {
                let mut corners: Vec<[i64; 3]> = polygon
                    .iter()
                    .map(|p| [0, 1, 2].map(|a| (p[a] * 1000.0).round() as i64))
                    .collect();
                corners.sort();
                corners
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn corner_preview_updates_once_when_selected_brushes_move_without_changing_ids() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let editor = gate_editor(&ctx);
        let mut dialogs = ShapeDialogs::default();
        dialogs.corner(&editor);
        let ids = editor.document.borrow().selection_ids().clone();
        let geometry = shapes(&dialogs.corner.as_ref().unwrap().before_all);
        assert!(!dialogs.sync_corner(&editor));
        assert!(editor
            .document
            .borrow_mut()
            .translate_selection(Vec3d::new(32., 0., 0.)));
        assert_eq!(&ids, editor.document.borrow().selection_ids());
        assert!(dialogs.sync_corner(&editor));
        assert!(!dialogs.sync_corner(&editor));
        let draft = dialogs.corner.as_ref().unwrap();
        assert_ne!(geometry, shapes(&draft.before_all));
        assert_eq!(draft.revision, editor.document.borrow().revision());
        editor.document.borrow_mut().clear_selection();
        assert!(dialogs.sync_corner(&editor));
        assert!(dialogs.corner.is_none());
        assert!(!dialogs.sync_corner(&editor));
    }

    #[test]
    fn the_corner_preview_shows_every_join_of_a_larger_selection() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let editor = gate_editor(&ctx);
        let mut dialogs = ShapeDialogs::default();
        dialogs.corner(&editor);
        let draft = dialogs.corner.as_ref().expect("a preview");
        assert_eq!(draft.corners, 2);
        assert_eq!(draft.before_all.len(), 3);
        assert_eq!(draft.after_all.len(), 3);
        // Looked at across the gate, not from above.
        assert_eq!(draft.axes, [0, 2]);
        // The preview is what Apply makes.
        let previewed = shapes(&draft.after_all);
        let revision = draft.revision;
        editor
            .document
            .borrow_mut()
            .join_corner_options(revision, dialogs.corner_rounding())
            .unwrap();
        let made: Vec<map_model::brush::Brush> =
            map_model::node::brushes(editor.document.borrow().tree_world())
                .into_iter()
                .cloned()
                .collect();
        assert_eq!(previewed, shapes(&made));
        // Drawn headless without trouble, with every piece inside the well.
        editor.document.borrow_mut().undo();
        dialogs.refresh_corner_preview(&editor);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.set_min_size(egui::vec2(400.0, 300.0));
            dialogs.corner_preview(ui);
        });
        output.textures_delta.clear();
        assert!(!output.shapes.is_empty());
    }

    /// The colours of the thick lines a preview drew: one per piece after the join.
    fn piece_colours(ctx: &egui::Context, dialogs: &mut ShapeDialogs) -> Vec<egui::Color32> {
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.set_min_size(egui::vec2(400.0, 300.0));
            dialogs.corner_preview(ui);
        });
        output.textures_delta.clear();
        let mut colours: Vec<egui::Color32> = Vec::new();
        for clipped in &output.shapes {
            if let egui::Shape::LineSegment { stroke, .. } = &clipped.shape {
                if stroke.width >= 2.0 && !colours.contains(&stroke.color) {
                    colours.push(stroke.color);
                }
            }
        }
        colours
    }

    #[test]
    fn three_brushes_with_one_overlap_preview_all_three() {
        // As the owner had it: two brushes meet at a corner and a third stands apart.
        // The window opens the way the Join corner action opens it.
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let editor = Editor::open(&ctx, None);
        {
            let mut d = editor.document.borrow_mut();
            d.select_all();
            d.delete_selection();
            let world = d.world_bounds();
            for (min, max) in [
                (
                    Vec3d::new(-128.0, -16.0, 0.0),
                    Vec3d::new(-112.0, 0.0, 144.0),
                ),
                (
                    Vec3d::new(-128.0, -16.0, 128.0),
                    Vec3d::new(32.0, 0.0, 144.0),
                ),
                (Vec3d::new(80.0, -16.0, 0.0), Vec3d::new(96.0, 0.0, 144.0)),
            ] {
                d.add_brushes(vec![map_model::shapes::create_cuboid(
                    &world,
                    &geometry_math::bbox::Bbox3d { min, max },
                    "stone",
                )
                .unwrap()]);
            }
            d.select_all();
        }
        let mut dialogs = ShapeDialogs::default();
        assert!(
            dialogs.corner_rounding().textures,
            "textures run on round corners unless turned off"
        );
        dialogs.corner(&editor);
        let draft = dialogs.corner.as_ref().expect("a preview");
        assert_eq!(draft.corners, 1);
        assert_eq!(draft.after_all.len(), 3, "the brush apart is in the result");
        // Each piece in a colour of its own: with two colours the left post and the beam
        // came out alike and, meeting at their mitre, read as one brush.
        assert_eq!(
            piece_colours(&ctx, &mut dialogs).len(),
            3,
            "and in the picture"
        );
        let edges: usize = draft_edges(&dialogs);
        assert_eq!(
            thick_segments(&ctx, &mut dialogs),
            edges,
            "every edge drawn"
        );
        // Joined, the three only touch: the window says nothing overlaps and still
        // draws all three.
        let revision = editor.document.borrow().revision();
        editor.document.borrow_mut().join_corner(revision).unwrap();
        editor.document.borrow_mut().select_all();
        dialogs.refresh_corner_preview(&editor);
        assert!(dialogs.corner.is_none());
        let refusal = dialogs
            .corner_refusal
            .as_ref()
            .expect("why nothing is joined");
        assert_eq!(
            refusal.message,
            "None of the selected brushes overlap another."
        );
        assert_eq!(refusal.brushes.len(), 3);
        let outlines: usize = refusal
            .brushes
            .iter()
            .map(|b| b.edge_positions().len())
            .sum();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.set_min_size(egui::vec2(400.0, 300.0));
            dialogs.corner_preview(ui);
        });
        output.textures_delta.clear();
        let thin = output
            .shapes
            .iter()
            .filter(|c| {
                matches!(&c.shape, egui::Shape::LineSegment { stroke, .. }
                    if stroke.color == theme::dim())
            })
            .count();
        assert_eq!(thin, outlines, "all three outlined");
    }

    fn draft_edges(dialogs: &ShapeDialogs) -> usize {
        dialogs
            .corner
            .as_ref()
            .unwrap()
            .after_all
            .iter()
            .map(|b| b.edge_positions().len())
            .sum()
    }

    fn thick_segments(ctx: &egui::Context, dialogs: &mut ShapeDialogs) -> usize {
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.set_min_size(egui::vec2(400.0, 300.0));
            dialogs.corner_preview(ui);
        });
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .filter(|c| {
                matches!(&c.shape, egui::Shape::LineSegment { stroke, .. } if stroke.width >= 2.0)
            })
            .count()
    }

    /// The editor with one of the owner's maps open, everything selected, as they had
    /// it when they opened Join corner.
    fn owner_map(ctx: &egui::Context, name: &str, text: &str) -> Editor {
        let dir = std::env::temp_dir().join(format!("heron-rooms-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        let editor = Editor::open(ctx, Some(path));
        editor.document.borrow_mut().select_all();
        editor
    }

    /// The texts the preview wrote.
    fn preview_texts(ctx: &egui::Context, dialogs: &mut ShapeDialogs) -> Vec<String> {
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.set_min_size(egui::vec2(400.0, 300.0));
            dialogs.corner_preview(ui);
        });
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_owners_rooms_join_every_corner_through_the_window() {
        for (name, text, walls) in [
            (
                "four_walls.map",
                include_str!("../tests/data/four_walls.map"),
                4,
            ),
            (
                "ten_brushes.map",
                include_str!("../tests/data/ten_brushes.map"),
                10,
            ),
        ] {
            for (rounded, inner) in [(false, false), (false, true), (true, false), (true, true)] {
                let ctx = egui::Context::default();
                crate::theme::install(&ctx);
                let editor = owner_map(&ctx, name, text);
                let before = editor.document.borrow().to_map_text();
                let mut dialogs = ShapeDialogs {
                    corner_rounded: rounded,
                    corner_radius: 6.0,
                    corner_segments: 3,
                    corner_inner: inner,
                    corner_inner_radius: 8.0,
                    corner_inner_segments: 4,
                    ..Default::default()
                };
                dialogs.corner(&editor);
                let draft = dialogs.corner.as_ref().unwrap_or_else(|| {
                    panic!("{name}: {}", dialogs.status);
                });
                // A room is a loop: as many corners as walls.
                assert_eq!(draft.corners, walls, "{name}");
                assert_eq!(draft.axes, [0, 1], "seen from above");
                assert_eq!(draft.before_all.len(), walls);
                assert!(draft.left.is_empty(), "{:?}", draft.left);
                let previewed = shapes(&draft.after_all);
                let revision = draft.revision;
                let pieces = draft.after_all.len();
                let edges = draft_edges(&dialogs);
                assert_eq!(
                    thick_segments(&ctx, &mut dialogs),
                    edges,
                    "every wall drawn"
                );
                assert_eq!(piece_colours(&ctx, &mut dialogs).len(), 6.min(pieces));
                let label = format!("{} {walls}", tr("Corners:"));
                assert!(preview_texts(&ctx, &mut dialogs).contains(&label));
                // Apply, as the window's button does.
                editor
                    .document
                    .borrow_mut()
                    .join_corner_options(revision, dialogs.corner_rounding())
                    .unwrap();
                let made: Vec<map_model::brush::Brush> =
                    map_model::node::brushes(editor.document.borrow().tree_world())
                        .into_iter()
                        .cloned()
                        .collect();
                assert_eq!(
                    previewed,
                    shapes(&made),
                    "{name}: the preview is what Apply makes"
                );
                editor.document.borrow_mut().undo();
                assert_eq!(
                    editor.document.borrow().to_map_text(),
                    before,
                    "one undo step"
                );
            }
        }
    }

    #[test]
    fn walls_of_different_heights_join_through_the_window() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let editor = Editor::open(&ctx, None);
        {
            let mut d = editor.document.borrow_mut();
            d.select_all();
            d.delete_selection();
            let world = d.world_bounds();
            for (min, max) in [
                (Vec3d::new(0.0, 0.0, 0.0), Vec3d::new(128.0, 16.0, 128.0)),
                (Vec3d::new(0.0, 0.0, 0.0), Vec3d::new(16.0, 128.0, 96.0)),
            ] {
                d.add_brushes(vec![map_model::shapes::create_cuboid(
                    &world,
                    &geometry_math::bbox::Bbox3d { min, max },
                    "stone",
                )
                .unwrap()]);
            }
            d.select_all();
        }
        let before = editor.document.borrow().to_map_text();
        let mut dialogs = ShapeDialogs::default();
        dialogs.corner(&editor);
        let draft = dialogs
            .corner
            .as_ref()
            .unwrap_or_else(|| panic!("{}", dialogs.status));
        assert_eq!(
            draft.after_all.len(),
            3,
            "the higher wall's top stays apart"
        );
        let previewed = shapes(&draft.after_all);
        let revision = draft.revision;
        editor
            .document
            .borrow_mut()
            .join_corner_options(revision, dialogs.corner_rounding())
            .unwrap();
        let made: Vec<map_model::brush::Brush> =
            map_model::node::brushes(editor.document.borrow().tree_world())
                .into_iter()
                .cloned()
                .collect();
        assert_eq!(previewed, shapes(&made));
        editor.document.borrow_mut().undo();
        assert_eq!(editor.document.borrow().to_map_text(), before);
    }

    #[test]
    fn shared_half_steps_are_accepted_in_the_window() {
        // Adjacent wedges have the same half-step contacts on the unit grid.
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let editor = owner_map(
            &ctx,
            "ten_brushes.map",
            include_str!("../tests/data/ten_brushes.map"),
        );
        let before = editor.document.borrow().to_map_text();
        let mut dialogs = ShapeDialogs {
            corner_rounded: true,
            corner_radius: 8.0,
            corner_segments: 8,
            corner_inner: true,
            corner_inner_radius: 15.0,
            corner_inner_segments: 6,
            corner_wedges: true,
            corner_preserve_thickness: true,
            corner_snap: true,
            corner_grid: 1.0,
            ..Default::default()
        };
        dialogs.corner(&editor);
        assert_eq!(
            dialogs
                .corner
                .as_ref()
                .expect("shared contacts fit")
                .corners,
            10
        );
        assert!(dialogs.corner_refusal.is_none());
        assert_eq!(editor.document.borrow().to_map_text(), before);
    }

    #[test]
    fn roundings_that_run_into_each_other_are_refused_in_the_window() {
        // Both corners of this gate fit without snapping. At grid 32 the wedges
        // overlap in the lintel, so show the cause and highlight the short wall.
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let editor = gate_editor(&ctx);
        let before = editor.document.borrow().to_map_text();
        let mut dialogs = ShapeDialogs {
            corner_inner: true,
            corner_inner_radius: 15.0,
            corner_inner_segments: 6,
            corner_grid: 32.0,
            ..Default::default()
        };
        dialogs.corner(&editor);
        assert!(dialogs.corner.is_some());
        dialogs.corner_snap = true;
        dialogs.corner(&editor);
        assert!(dialogs.corner.is_none(), "nothing to apply");
        let refusal = dialogs.corner_refusal.as_ref().expect("why, and where");
        assert!(refusal.message.contains("would overlap along the brush at"));
        assert!(refusal.place.is_some(), "the short wall marked");
        let texts = preview_texts(&ctx, &mut dialogs);
        assert!(
            texts.iter().any(|t| t.contains("snapped to the grid")),
            "{texts:?}"
        );
        assert_eq!(editor.document.borrow().to_map_text(), before);
    }

    #[test]
    fn a_room_corner_that_only_touches_is_named_in_the_window() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let editor = owner_map(
            &ctx,
            "ten_brushes_first_drawn.map",
            include_str!("../tests/data/ten_brushes_first_drawn.map"),
        );
        let mut dialogs = ShapeDialogs::default();
        dialogs.corner(&editor);
        let draft = dialogs.corner.as_ref().expect("nine corners to join");
        assert_eq!(draft.corners, 9);
        assert_eq!(draft.before_all.len(), 10);
        assert_eq!(draft.left.len(), 1);
        let texts = preview_texts(&ctx, &mut dialogs);
        assert!(
            texts
                .iter()
                .any(|t| t.starts_with("At (-128 136 64)") && t.contains("only touch")),
            "{texts:?}"
        );
    }

    #[test]
    fn the_corner_preview_follows_the_selection_and_shows_where_a_refusal_is() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let editor = gate_editor(&ctx);
        let mut dialogs = ShapeDialogs::default();
        dialogs.corner(&editor);
        assert_eq!(dialogs.corner.as_ref().unwrap().corners, 2);
        // Down to two brushes: the one-corner preview, as before.
        let ids: Vec<_> = map_model::node::brushes_with_ids(editor.document.borrow().tree_world())
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        {
            let mut d = editor.document.borrow_mut();
            d.select_only(ids[0]);
            d.toggle_selected(ids[2]);
        }
        dialogs.refresh_corner_preview(&editor);
        assert_eq!(dialogs.corner.as_ref().unwrap().corners, 1);
        // A fourth member in the left corner: refused, with the corner marked.
        {
            let mut d = editor.document.borrow_mut();
            let world = d.world_bounds();
            d.add_brushes(vec![map_model::shapes::create_cuboid(
                &world,
                &geometry_math::bbox::Bbox3d {
                    min: Vec3d::new(-128.0, -96.0, 128.0),
                    max: Vec3d::new(-112.0, 0.0, 144.0),
                },
                "stone",
            )
            .unwrap()]);
            d.select_all();
        }
        dialogs.refresh_corner_preview(&editor);
        assert!(dialogs.corner.is_none());
        let refusal = dialogs.corner_refusal.as_ref().expect("why it is refused");
        let place = refusal.place.expect("where");
        assert!(
            place.min.x() <= -112.0 && place.max.z() >= 128.0,
            "{place:?}"
        );
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.set_min_size(egui::vec2(400.0, 300.0));
            dialogs.corner_preview(ui);
        });
        output.textures_delta.clear();
    }

    #[test]
    fn corner_steps_disable_geometry_limits_and_segment_endpoints() {
        let ctx = egui::Context::default();
        crate::theme::install(&ctx);
        let editor = Editor::open(&ctx, None);
        {
            let mut d = editor.document.borrow_mut();
            d.select_all();
            d.delete_selection();
            let world = d.world_bounds();
            for max in [Vec3d::new(128.0, 16.0, 8.0), Vec3d::new(16.0, 96.0, 8.0)] {
                d.add_brushes(vec![map_model::shapes::create_cuboid(
                    &world,
                    &geometry_math::bbox::Bbox3d {
                        min: Vec3d::zero(),
                        max,
                    },
                    "stone",
                )
                .unwrap()]);
            }
            d.select_all();
        }
        let mut dialogs = ShapeDialogs {
            corner_rounded: true,
            corner_radius: 16.0,
            corner_segments: 1,
            ..Default::default()
        };
        // A radius kept from a wider corner can be brought down a step at a time.
        dialogs.corner_radius = 20.0;
        dialogs.corner(&editor);
        assert!(dialogs.corner.is_none());
        assert_eq!(dialogs.corner_steps[0], [true, false]);
        let old = dialogs.corner_rounding();
        dialogs.corner_radius = 19.0;
        dialogs.corner_changed(&editor, old);
        assert!(dialogs.corner.is_none() && !dialogs.status.is_empty());
        assert_eq!(dialogs.corner_radius, 19.0);
        let old = dialogs.corner_rounding();
        dialogs.corner_radius = 16.0;
        dialogs.corner_changed(&editor, old);
        assert!(dialogs.corner.is_some() && dialogs.status.is_empty());
        // One that fits is not given up for one that does not.
        let old = dialogs.corner_rounding();
        dialogs.corner_radius = 20.0;
        dialogs.corner_changed(&editor, old);
        assert!(dialogs.corner.is_some());
        assert_eq!(dialogs.corner_radius, 16.0);
        dialogs.corner(&editor);
        assert!(dialogs.corner.is_some());
        assert_eq!(
            dialogs.corner_steps[0],
            [true, false],
            "radius is bounded by actual member width"
        );
        assert_eq!(dialogs.corner_steps[1], [false, true]);
        dialogs.corner_segments = 64;
        dialogs.refresh_corner_steps(&editor);
        assert_eq!(dialogs.corner_steps[1], [true, false]);
        dialogs.corner_wedges = true;
        dialogs.corner_inner = true;
        dialogs.corner_inner_radius = 79.0;
        dialogs.corner_inner_segments = 8;
        dialogs.refresh_corner_steps(&editor);
        assert_eq!(
            dialogs.corner_steps[2],
            [true, false],
            "wedges must retain positive straight tails"
        );
    }

    #[test]
    fn a_paste_target_that_is_not_a_number_lands_on_zero() {
        let at = text_origin(Some(Vec3d::new(f64::NAN, 32.0, f64::INFINITY)));
        assert_eq!((at.x(), at.y(), at.z()), (0.0, 32.0, 0.0));
        assert_eq!(text_origin(None), Vec3d::zero());
    }

    #[test]
    fn every_opening_starts_with_the_hint_and_empty_text_is_refused() {
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(true);
        crate::theme::install(&ctx);
        let editor = Editor::open(&ctx, None);
        let mut dialogs = ShapeDialogs::default();
        let frame = |dialogs: &mut ShapeDialogs| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                dialogs.show(ui.ctx(), &editor)
            });
            output.textures_delta.clear();
        };
        dialogs.text_open = true;
        frame(&mut dialogs);
        assert_eq!(dialogs.text_status, tr(TEXT_HINT));
        dialogs.insert_text(&editor);
        assert_eq!(dialogs.text_status, tr("Type something to insert."));
        dialogs.text = "HI".into();
        dialogs.insert_text(&editor);
        assert!(dialogs.text_status.starts_with("Inserted"));
        assert!(editor.document.borrow().selection_count() > 0);
        dialogs.text_open = false;
        frame(&mut dialogs);
        dialogs.text_open = true;
        frame(&mut dialogs);
        assert_eq!(
            dialogs.text_status,
            tr(TEXT_HINT),
            "the status starts afresh"
        );
    }
    #[test]
    fn typing_previews_text_in_the_map_and_escape_cancels_it() {
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(true);
        crate::theme::install(&ctx);
        let editor = Editor::open(&ctx, None);
        let before = editor.document.borrow().to_map_text();
        let mark = editor.document.borrow().edit_mark();
        let mut dialogs = ShapeDialogs {
            text_open: true,
            ..Default::default()
        };
        let mut frame = |events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| dialogs.show(ui.ctx(), &editor),
            );
            output.textures_delta.clear();
        };
        frame(vec![]);
        frame(vec![egui::Event::Text("HI".into())]);
        assert!(editor.document.borrow().has_text_preview());
        assert_ne!(editor.document.borrow().to_map_text(), before);
        assert_eq!(editor.document.borrow().edit_mark(), mark);
        frame(vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert!(!dialogs.text_open);
        assert!(!editor.document.borrow().has_text_preview());
        assert_eq!(editor.document.borrow().to_map_text(), before);
    }
    #[test]
    fn enter_confirms_preview_and_one_undo_restores_the_map() {
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(true);
        crate::theme::install(&ctx);
        let editor = Editor::open(&ctx, None);
        let before = editor.document.borrow().to_map_text();
        let mark = editor.document.borrow().edit_mark();
        let mut dialogs = ShapeDialogs {
            text_open: true,
            ..Default::default()
        };
        let mut frame = |events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| dialogs.show(ui.ctx(), &editor),
            );
            output.textures_delta.clear();
        };
        frame(vec![]);
        frame(vec![egui::Event::Text("O8Á".into())]);
        assert!(editor.document.borrow().has_text_preview());
        frame(vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert!(!dialogs.text_open);
        assert!(!editor.document.borrow().has_text_preview());
        assert_eq!(editor.document.borrow().edit_mark(), mark + 1);
        editor.document.borrow_mut().undo();
        assert_eq!(editor.document.borrow().to_map_text(), before);
    }
}
