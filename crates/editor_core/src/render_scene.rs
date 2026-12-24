//! What the 3D view draws, said without a GPU API: per-object meshes with dirty
//! tracking, fed to a retained renderer as deltas.
//!
//! The GL renderer in `render` takes the whole map as one triangle list and is handed a
//! new one on every change. A retained renderer (`render_wgpu`) keeps one mesh per object
//! instead, and only wants to hear what changed: [`SceneTracker::sync`] tells a
//! [`SceneSink`] which objects appeared, changed, went away, or only changed state
//! (selected, locked). A selection click on a brush is then a few bytes of state, and a
//! drag re-sends only the brushes it moves.
//!
//! The document keeps its preview per node ([`crate::document::SurfaceCache`]) and logs
//! which nodes each rebuild changed, so a sync looks only at those: its cost follows the
//! edit, not the map. Each node's surface carries a stamp that changes with its
//! triangles, so a tracker that fell behind the log (or a new one) compares stamps over
//! the drawn nodes instead -- still without hashing any geometry.

use rustc_hash::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::hash::{Hash, Hasher};

use crate::clip_tool::ClipTool;
use crate::document::{Document, SurfaceCache};
use crate::view3d::{FrameOverlay, Scene3d};
use crate::view_filters::ViewFilters;
use render::Triangle;

/// Names an object across syncs: a node id, with a disambiguator in the high bits for
/// the rare node whose triangles come in more than one run.
pub type ObjectKey = u64;

/// The per-object state a renderer keeps outside the geometry, so changing it does not
/// re-send any vertices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ObjectState {
    /// The whole object is selected (a face selection is carried per triangle instead).
    pub selected: bool,
    /// On a locked layer.
    pub locked: bool,
    /// Not drawn, though kept.
    pub hidden: bool,
    /// Drawn but casts no shadow: an editor-only symbol such as a light's bulb, which
    /// would otherwise shadow the very light it stands for.
    pub shadowless: bool,
}

/// Map units per metre, which light entities' ranges (in engine units) are converted
/// with; the export's default scale.
pub const MAP_UNITS_PER_METRE: f64 = 32.0;

/// A point or spot light from a light entity, in map units and linear light; see
/// [`crate::document::Document::scene_lights`] for how entity keys map onto it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneLight {
    /// The entity's node id: names the light across syncs, so a renderer can keep what it
    /// cached for it (a shadow map).
    pub id: u64,
    /// Where it is.
    pub position: geometry_math::vec::Vec3d,
    /// Linear colour times energy (times pi, as engines scale light energy).
    pub color: [f32; 3],
    /// How far it reaches, in map units: nothing is lit beyond.
    pub range: f32,
    /// The exponent of the falloff with distance in metres (Godot's attenuation): 1 by
    /// default, 2 the physical inverse square; windowed to zero at `range`.
    pub decay: f32,
    /// For a spot light: the way it points (unit), the cosine of the cone's half-angle,
    /// and how sharply it fades towards the rim (Godot's angle attenuation).
    pub spot: Option<([f32; 3], f32, f32)>,
    /// Whether it casts shadows.
    pub shadows: bool,
}

/// Bits a renderer stores per vertex, worked out from a triangle and its object's state:
/// what the object-level state cannot say on its own.
pub mod triangle_flags {
    /// The triangle is tinted as selected although its object is not: a selected face.
    pub const FACE_SELECTED: u32 = 1;
    /// The triangle is not tinted although its object is selected: a painted face, whose
    /// colour is the point.
    pub const NO_TINT: u32 = 2;
    /// The skip material's hatching.
    pub const SKIP: u32 = 4;
}

/// The per-vertex flags of `triangle` in an object whose state says `selected`.
///
/// A painted face carries `NO_TINT` whatever the object's state (it only matters while
/// the object is selected), so selecting a painted brush changes its state, not its
/// vertices.
pub fn flags_of(triangle: &Triangle, selected: bool) -> u32 {
    let mut flags = 0;
    if triangle.selected && !selected {
        flags |= triangle_flags::FACE_SELECTED;
    }
    if triangle.painted || (selected && !triangle.selected) {
        flags |= triangle_flags::NO_TINT;
    }
    if triangle.material == Some(render::SKIP_PREVIEW_MATERIAL) {
        flags |= triangle_flags::SKIP;
    }
    flags
}

/// Where a retained renderer hears about changes. Calls come in this order within one
/// sync: replace the collection and clear, or just clear, then any mix of `remove`, `upsert` and `set_state`,
/// then `finish`.
pub trait SceneSink {
    /// The material collection was replaced. Indices in later triangles refer to it.
    fn set_materials(&mut self, materials: &[map_model::material::Material]);
    /// Reset for a new material collection. Sinks that can avoid updating
    /// discarded geometry may override this. Preserve the old call order by default.
    fn replace_materials_and_clear(&mut self, materials: &[map_model::material::Material]) {
        self.set_materials(materials);
        self.clear();
    }
    /// Drop every object: the map, the filters or the materials changed wholesale.
    fn clear(&mut self);
    /// An object is gone.
    fn remove(&mut self, key: ObjectKey);
    /// An object is new or its triangles changed. Per-vertex flags come from
    /// [`flags_of`] with `state.selected`.
    fn upsert(&mut self, key: ObjectKey, triangles: &[Triangle], state: ObjectState);
    /// Only an object's state changed.
    fn set_state(&mut self, key: ObjectKey, state: ObjectState);
    /// The point-entity sprites (camera-facing icons) to draw, replacing the last set.
    /// Sent whenever something other than the selection changed; empty while the Entity
    /// models view filter is off.
    fn set_sprites(&mut self, _sprites: &[render::SpriteInstance]) {}
    /// The light entities' point and spot lights, replacing the last set. Sent with the
    /// sprites (whenever something other than the selection changed).
    fn set_lights(&mut self, _lights: &[SceneLight]) {}
    /// The sync is over: a good moment to write to the GPU.
    fn finish(&mut self) {}
}

/// What one sync did, for profiling and tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncStats {
    /// Everything was dropped and sent again.
    pub full: bool,
    /// Objects whose triangles were sent.
    pub upserted: usize,
    /// Objects that went away.
    pub removed: usize,
    /// Objects whose state alone changed.
    pub states: usize,
    /// Triangles sent.
    pub triangles: usize,
}

/// Which pose of the animation preview to show.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pose {
    /// The geometry as saved.
    Rest,
    /// A scrubbed frame, as a fraction of a second.
    Frame(f64),
    /// Playing, at this many seconds.
    Playing(f64),
}

/// What a tracker remembers of one object it sent.
#[derive(Debug, Clone, Copy)]
struct Sent {
    /// The surface's stamp, or 0 for a posed copy (which the rest pose has to replace).
    stamp: u64,
    /// The hash of the per-vertex flags it was sent with.
    flags: u64,
    state: ObjectState,
}

/// Remembers what a [`SceneSink`] was last told, so the next sync can send the difference.
#[derive(Default)]
pub struct SceneTracker {
    generation: Option<u64>,
    materials: Option<u64>,
    filters: Option<ViewFilters>,
    revision: Option<u64>,
    content: Option<u64>,
    /// The entities the lights and sprites were last read from.
    entities: Option<u64>,
    pose: Option<Pose>,
    /// The surfaces' epoch at the last sync: what the document's change log is read from.
    epoch: Option<u64>,
    objects: HashMap<ObjectKey, Sent>,
    /// Objects last sent in an animated pose.
    posed: HashSet<ObjectKey>,
    /// Where the triangles of lights are worked out, kept for its buffer.
    room: Vec<Triangle>,
    /// What the last sync did.
    pub stats: SyncStats,
}

/// An object's key: its node's id. Each drawn node is one object.
fn key_of(node: map_model::node::NodeId) -> ObjectKey {
    node.0
}

impl SceneTracker {
    /// A tracker that has sent nothing yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Forgets everything, so the next sync sends the whole scene (a new device, say).
    pub fn invalidate(&mut self) {
        *self = Self::default();
    }

    /// Brings `sink` up to date with what `document` shows under `filters`, with the
    /// clip tool's preview when `clip` is given. Returns whether anything was sent.
    pub fn sync(
        &mut self,
        document: &Document,
        filters: &ViewFilters,
        clip: Option<&ClipTool>,
        pose: Pose,
        sink: &mut dyn SceneSink,
    ) -> bool {
        self.sync_tool_preview(document, filters, clip, None, pose, sink)
    }

    pub fn sync_tool_preview(
        &mut self,
        document: &Document,
        filters: &ViewFilters,
        clip: Option<&ClipTool>,
        fillet: Option<&std::rc::Rc<crate::fillet_tool::SurfacePreview>>,
        pose: Pose,
        sink: &mut dyn SceneSink,
    ) -> bool {
        self.stats = SyncStats::default();
        let filters = filters.geometry_only();
        let generation = document.generation();
        let materials = document.materials_revision();
        let replace_materials =
            self.generation != Some(generation) || self.materials != Some(materials);
        let full = replace_materials || self.filters != Some(filters);
        let revision = document.revision();
        let content = document.content_revision();
        if !full
            && self.revision == Some(revision)
            && self.pose == Some(pose)
            && !matches!(pose, Pose::Playing(_))
        {
            // The clip preview is not part of the revision: let the surfaces say.
            let clip_moved =
                document.with_tool_preview_surfaces(&filters, clip, fillet, |surfaces| {
                    Some(surfaces.epoch()) != self.epoch
                });
            if !clip_moved {
                return false;
            }
        }
        if full {
            if replace_materials {
                sink.replace_materials_and_clear(document.materials().materials());
            } else {
                sink.clear();
            }
            self.objects.clear();
            self.posed.clear();
            self.epoch = None;
            self.stats.full = true;
        }
        let selection = document.selection_ids();
        let pose_moved = self.pose != Some(pose) || matches!(pose, Pose::Playing(_));
        let animate = !matches!(pose, Pose::Rest);
        document.with_tool_preview_surfaces(&filters, clip, fillet, |surfaces| {
            let changes = self.epoch.and_then(|epoch| surfaces.changes_since(epoch));
            // An unchanged timeline and document content leave other motions
            // untouched. The log still covers selection and tool previews.
            let pose_all = pose_moved || self.content != Some(content) || changes.is_none();
            let mut seen = HashSet::default();
            match changes {
                Some(changes) => {
                    for id in changes {
                        if seen.insert(id) {
                            self.visit(surfaces, id, selection, animate, sink);
                        }
                    }
                }
                None => {
                    // Too far behind the log (or never synced): compare every drawn
                    // node's stamp, and drop what is no longer drawn.
                    for &id in surfaces.order() {
                        self.visit(surfaces, id, selection, animate, sink);
                    }
                    // A full upload cleared the sink and both maps already.
                    if !full {
                        let drawn: HashSet<ObjectKey> =
                            surfaces.order().iter().map(|id| key_of(*id)).collect();
                        let gone: Vec<ObjectKey> = self
                            .objects
                            .keys()
                            .filter(|key| !drawn.contains(key))
                            .copied()
                            .collect();
                        for key in gone {
                            self.objects.remove(&key);
                            self.posed.remove(&key);
                            sink.remove(key);
                            self.stats.removed += 1;
                        }
                    }
                }
            }
            // An entity property can stop its children's motion without
            // changing any brush triangles or adding the children to the log.
            if animate && self.content != Some(content) && !self.posed.is_empty() {
                let stopped: Vec<_> = self
                    .posed
                    .iter()
                    .copied()
                    .map(map_model::node::NodeId)
                    .filter(|id| !surfaces.motions().contains_key(id))
                    .collect();
                for id in stopped {
                    self.visit(surfaces, id, selection, false, sink);
                }
            }
            // The animation preview moves only the nodes that have a motion.
            match pose {
                Pose::Rest => {
                    for key in std::mem::take(&mut self.posed) {
                        if let Some(sent) = self.objects.get_mut(&key) {
                            sent.stamp = 0;
                            self.visit(
                                surfaces,
                                map_model::node::NodeId(key),
                                selection,
                                false,
                                sink,
                            );
                        }
                    }
                }
                // A fixed timeline frame can still gain a different selection,
                // geometry or animation, or be sent to a newly cleared sink.
                Pose::Frame(time) | Pose::Playing(time)
                    if pose_moved || self.epoch != Some(surfaces.epoch()) =>
                {
                    let scrubbed = matches!(pose, Pose::Frame(_));
                    let mut triangles = Vec::new();
                    for (id, motion) in surfaces.motions() {
                        if !pose_all && !seen.contains(id) {
                            continue;
                        }
                        let Some(surface) = surfaces.get(*id) else {
                            continue;
                        };
                        triangles.clear();
                        triangles.extend_from_slice(surface.triangles(&mut self.room));
                        crate::motion_preview::pose(&mut triangles, motion, time, scrubbed);
                        let state = ObjectState {
                            selected: selection.contains(id),
                            locked: surface.locked,
                            hidden: false,
                            shadowless: surface.shadowless,
                        };
                        let key = key_of(*id);
                        self.objects.insert(
                            key,
                            Sent {
                                stamp: 0,
                                flags: hash_flags(&triangles, state.selected),
                                state,
                            },
                        );
                        self.posed.insert(key);
                        sink.upsert(key, &triangles, state);
                        self.stats.upserted += 1;
                        self.stats.triangles += triangles.len();
                    }
                }
                _ => {}
            }
            self.epoch = Some(surfaces.epoch());
        });
        let entities = document.entity_revision();
        if full || self.entities != Some(entities) {
            // As the GL path uploads them: with the geometry, and only with entity models
            // on. Not per animation frame or selection click: neither moves an entity.
            sink.set_sprites(&if filters.show_point_entity_models {
                document.sprites()
            } else {
                Vec::new()
            });
            sink.set_lights(&document.scene_lights());
        }
        sink.finish();
        self.generation = Some(generation);
        self.materials = Some(materials);
        self.filters = Some(filters);
        self.revision = Some(revision);
        self.content = Some(content);
        self.entities = Some(entities);
        self.pose = Some(pose);
        true
    }

    /// Sends what changed about one node: its triangles, its state, or that it is gone.
    fn visit(
        &mut self,
        surfaces: &SurfaceCache,
        id: map_model::node::NodeId,
        selection: &HashSet<map_model::node::NodeId>,
        animate: bool,
        sink: &mut dyn SceneSink,
    ) {
        let key = key_of(id);
        let Some(surface) = surfaces.get(id) else {
            if self.objects.remove(&key).is_some() {
                self.posed.remove(&key);
                sink.remove(key);
                self.stats.removed += 1;
            }
            return;
        };
        if animate && surfaces.motions().contains_key(&id) {
            // Upload the posed mesh directly, without first sending the rest pose.
            return;
        }
        // The object may have lost its animation while the timeline was paused.
        self.posed.remove(&key);
        let state = ObjectState {
            selected: selection.contains(&id),
            locked: surface.locked,
            hidden: false,
            shadowless: surface.shadowless,
        };
        let triangles = surface.triangles(&mut self.room);
        let flags = hash_flags(triangles, state.selected);
        match self.objects.get_mut(&key) {
            Some(sent) if sent.stamp == surface.stamp && sent.flags == flags => {
                if sent.state != state {
                    sent.state = state;
                    sink.set_state(key, state);
                    self.stats.states += 1;
                }
            }
            _ => {
                self.objects.insert(
                    key,
                    Sent {
                        stamp: surface.stamp,
                        flags,
                        state,
                    },
                );
                sink.upsert(key, triangles, state);
                self.stats.upserted += 1;
                self.stats.triangles += triangles.len();
            }
        }
    }
}

/// The hash of an object's per-vertex flags, so a selection change can tell a moved face
/// selection (which changes them) from a plain state change.
fn hash_flags(triangles: &[Triangle], selected: bool) -> u64 {
    let mut hasher = rustc_hash::FxHasher::default();
    for triangle in triangles {
        flags_of(triangle, selected).hash(&mut hasher);
    }
    hasher.finish()
}

/// Everything a backend needs for one frame besides the geometry, from
/// [`Scene3d::prepare_frame`].
pub struct PreparedFrame {
    /// The render settings from the preferences.
    pub settings: render::RenderSettings,
    /// The tools' handles and guides; empty while an animation plays.
    pub overlay: FrameOverlay,
    /// Wireframe instead of shaded.
    pub wireframe: bool,
    /// An animation is playing, so another frame is wanted.
    pub playing: bool,
    /// [`crate::view3d::frame_key`] of this frame.
    pub frame_key: u64,
    /// [`crate::view3d::picture_key`] of this frame.
    pub picture_key: u64,
    /// The world's bounds, for the axes.
    pub world_bounds: geometry_math::bbox::Bbox3d,
}

impl Scene3d {
    /// Whether an animation preview is playing, which wants a frame every frame.
    pub fn playing(&self) -> bool {
        let filters = self.filters.borrow();
        filters.animation_frame.is_none()
            && filters.preview_motion
            && !self.preview_mesh.borrow().motions.is_empty()
    }

    /// [`Scene3d::render_kept`] for a retained renderer: syncs `sink` through `tracker`
    /// and builds the overlay, for a frame `width` by `height` logical pixels at `scale`.
    /// Leaves the drawing to the caller.
    pub fn prepare_frame(
        &self,
        tracker: &mut SceneTracker,
        sink: &mut dyn SceneSink,
        width: f64,
        height: f64,
        scale: i32,
    ) -> PreparedFrame {
        let settings = self.begin_frame(width, height);
        let document = self.document.borrow();
        let filters = *self.filters.borrow();
        let clip_state =
            (*self.tool.borrow() == crate::tool::Tool::Clip).then(|| self.clip.borrow().clone());

        let key = (document.generation(), document.revision());
        let fillet_preview = self.fillet_surface_preview(&document, width, height);
        if tracker.content != Some(document.content_revision())
            || tracker.generation != Some(key.0)
            || tracker.filters != Some(filters.geometry_only())
        {
            document.with_tool_preview_surfaces(
                &filters,
                clip_state.as_ref(),
                fillet_preview.as_ref(),
                |surfaces| {
                    let motions = surfaces.motions();
                    self.preview_motions.borrow_mut().clone_from(motions);
                    // The retained backend only needs to know whether a motion exists.
                    let mut mesh = self.preview_mesh.borrow_mut();
                    mesh.motions.clear();
                    if let Some(motion) = motions.values().next() {
                        mesh.motions.push((0..0, motion.clone()));
                    }
                },
            );
        }
        let playing = filters.animation_frame.is_none()
            && filters.preview_motion
            && !self.preview_mesh.borrow().motions.is_empty();
        document.animation_preview_time(playing);
        let pose = if let Some(frame) = filters.animation_frame {
            Pose::Frame(f64::from(frame) / f64::from(filters.animation_fps.max(1)))
        } else if playing {
            Pose::Playing(document.animation_preview_time(true))
        } else {
            Pose::Rest
        };
        tracker.sync_tool_preview(
            &document,
            &filters,
            clip_state.as_ref(),
            fillet_preview.as_ref(),
            pose,
            sink,
        );

        let mut overlay = self.build_overlay_with_preview(
            &document,
            width,
            height,
            playing,
            fillet_preview.as_deref(),
        );
        if playing {
            overlay.points.clear();
            overlay.guides.clear();
            overlay.kept_points = Default::default();
            overlay.kept = Default::default();
            overlay.kept_at = 0;
        }
        let (w, h) = (
            (width * f64::from(scale)).round() as i32,
            (height * f64::from(scale)).round() as i32,
        );
        let mut frame_key = crate::view3d::frame_key(
            &self.camera.borrow(),
            key,
            &filters,
            w,
            h,
            &overlay.points,
            &overlay.guides,
            overlay.kept_versions(),
        );
        // Include temporary surface changes even when map revision and guide lines match.
        if let Some(epoch) = tracker.epoch {
            frame_key ^= epoch.rotate_left(29);
        }
        let picture_key =
            crate::view3d::picture_key(frame_key, &settings, document.materials_revision());
        PreparedFrame {
            settings,
            overlay,
            wireframe: filters.wireframe,
            playing,
            frame_key,
            picture_key,
            world_bounds: document.world_bounds(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Log {
        material_uploads: usize,
        first_x: HashMap<ObjectKey, f64>,
        cleared: usize,
        upserts: Vec<ObjectKey>,
        upserted_states: Vec<ObjectState>,
        removes: Vec<ObjectKey>,
        states: Vec<(ObjectKey, ObjectState)>,
        lights: Vec<Vec<SceneLight>>,
    }

    impl SceneSink for Log {
        fn set_materials(&mut self, _: &[map_model::material::Material]) {
            self.material_uploads += 1;
        }
        fn clear(&mut self) {
            self.cleared += 1;
        }
        fn remove(&mut self, key: ObjectKey) {
            self.removes.push(key);
        }
        fn upsert(&mut self, key: ObjectKey, triangles: &[Triangle], state: ObjectState) {
            if let Some(triangle) = triangles.first() {
                self.first_x.insert(key, triangle.positions[0].x());
            }
            self.upserts.push(key);
            self.upserted_states.push(state);
        }
        fn set_state(&mut self, key: ObjectKey, state: ObjectState) {
            self.states.push((key, state));
        }
        fn set_lights(&mut self, lights: &[SceneLight]) {
            self.lights.push(lights.to_vec());
        }
    }

    fn two_brushes() -> Document {
        let mut document = Document::new(crate::world::WorldBounds::default());
        for (min, max) in [([0, 0, 0], [64, 64, 64]), ([128, 0, 0], [192, 64, 64])] {
            crate::mcp::call_tool(
                &mut document,
                &mut crate::mcp::Collab::default(),
                "add_shape",
                &serde_json::json!({"kind":"cuboid","min":min,"max":max}),
            )
            .unwrap();
        }
        document.clear_selection();
        document
    }

    /// A CPU-only profile of the same retained update path used by the viewport.
    /// The sink records uploads without measuring GPU or window-system time.
    #[test]
    #[ignore = "set HERON_PROFILE_MAP to the map to measure"]
    fn profile_selection_pipeline() {
        use std::{hint::black_box, time::Instant};
        let path = std::env::var("HERON_PROFILE_MAP").expect("HERON_PROFILE_MAP");
        let mut document = Document::open(path, Default::default()).unwrap();
        let filters = ViewFilters::default();
        let ids = document
            .selectable_brushes()
            .into_iter()
            .map(|(id, _)| id)
            .take(32)
            .collect::<Vec<_>>();
        assert!(ids.len() > 1, "need two selectable brushes");
        let mut tracker = SceneTracker::new();
        tracker.sync(&document, &filters, None, Pose::Rest, &mut Log::default());
        black_box(document.edges());
        eprintln!(
            "brushes {} triangles {} debug_assertions {}",
            document.brush_count(),
            tracker.stats.triangles,
            cfg!(debug_assertions)
        );
        let mut times = Vec::new();
        let mut uploads = 0;
        for &id in &ids {
            let start = Instant::now();
            document.select_only(id);
            let selected = start.elapsed();
            let start = Instant::now();
            tracker.sync(&document, &filters, None, Pose::Rest, &mut Log::default());
            let retained = start.elapsed();
            uploads += tracker.stats.triangles;
            let start = Instant::now();
            black_box(document.preview_mesh(&filters));
            let copied = start.elapsed();
            let start = Instant::now();
            black_box(document.edges());
            let edges = start.elapsed();
            let start = Instant::now();
            black_box(document.materials_in_use());
            times.push([selected, retained, copied, edges, start.elapsed()]);
        }
        for (i, label) in ["select", "retained", "copy", "edges", "used"]
            .iter()
            .enumerate()
        {
            times.sort_unstable_by_key(|row| row[i]);
            eprintln!(
                "{label} median {:?} p95 {:?}",
                times[times.len() / 2][i],
                times[(times.len() * 95).div_ceil(100) - 1][i]
            );
        }
        eprintln!("selection uploaded {uploads} triangles");

        // Compare the two staging paths on the same warm cache, alternating order.
        document.with_preview_surfaces(&filters, None, |surfaces| {
            let mut staging = surfaces.triangles();
            let mut samples = [Vec::new(), Vec::new()];
            for i in 0..32 {
                for path in [i % 2, 1 - i % 2] {
                    let start = Instant::now();
                    if path == 0 {
                        black_box(surfaces.mesh().0);
                    } else {
                        surfaces.copy_into(&mut staging, None);
                        black_box(&staging);
                    }
                    samples[path].push(start.elapsed());
                }
            }
            for (label, mut times) in ["with_owners", "reuse"].into_iter().zip(samples) {
                times.sort_unstable();
                eprintln!("{label} median {:?}", times[times.len() / 2]);
            }
        });
    }

    #[test]
    fn switching_maps_with_equal_material_revisions_uploads_the_new_collection() {
        let first = two_brushes();
        let second = two_brushes();
        assert_eq!(first.materials_revision(), second.materials_revision());
        let mut tracker = SceneTracker::new();
        let mut log = Log::default();
        for document in [&first, &second, &second] {
            tracker.sync(
                document,
                &ViewFilters::default(),
                None,
                Pose::Rest,
                &mut log,
            );
        }
        assert_eq!(log.material_uploads, 2);
        assert_eq!(log.cleared, 2);
        let mut filters = ViewFilters::default();
        filters.show_point_entity_models = !filters.show_point_entity_models;
        tracker.sync(&second, &filters, None, Pose::Rest, &mut log);
        assert_eq!(log.material_uploads, 2);
        assert_eq!(log.cleared, 3);
    }

    #[test]
    fn selecting_a_static_brush_does_not_resend_paused_motion() {
        let mut doc = two_brushes();
        let static_id = doc.selectable_brushes()[1].0;
        doc.select_only(doc.selectable_brushes()[0].0);
        doc.create_brush_entity("func_shuttle").unwrap();
        doc.clear_selection();
        let mut tracker = SceneTracker::new();
        let filters = ViewFilters::default();
        let frame = Pose::Frame(0.5);
        let mut initial = Log::default();
        tracker.sync(&doc, &filters, None, frame, &mut initial);
        assert_eq!(initial.upserts.len(), 2);
        assert_eq!(tracker.posed.len(), 1);
        doc.select_only(static_id);
        let mut log = Log::default();
        tracker.sync(&doc, &filters, None, frame, &mut log);
        assert_eq!(tracker.stats.triangles, 0);
        assert_eq!(log.states.len(), 1);
        assert_eq!(log.states[0].0, static_id.0);
        assert!(log.states[0].1.selected);
    }

    #[test]
    fn paused_frame_follows_selection_filter_changes_and_removed_animation() {
        let mut doc = two_brushes();
        let id = doc.selectable_brushes()[0].0;
        doc.select_only(id);
        let entity = doc.create_brush_entity("func_shuttle").unwrap();
        doc.clear_selection();
        let id = *doc.preview_motions().keys().next().unwrap();
        let key = id.0;
        let mut tracker = SceneTracker::new();
        let mut filters = ViewFilters::default();
        let frame = Pose::Frame(0.5);
        let mut log = Log::default();
        tracker.sync(&doc, &filters, None, Pose::Rest, &mut log);
        let rest = log.first_x[&key];
        tracker.sync(&doc, &filters, None, frame, &mut log);
        let posed = log.first_x[&key];
        assert_ne!(posed, rest);

        doc.select_only(id);
        let mut log = Log::default();
        tracker.sync(&doc, &filters, None, frame, &mut log);
        assert!(
            log.states
                .iter()
                .any(|(k, state)| *k == key && state.selected)
                || log
                    .upserts
                    .iter()
                    .zip(&log.upserted_states)
                    .any(|(k, state)| *k == key && state.selected)
        );

        filters.textured_faces = !filters.textured_faces;
        tracker.sync(&doc, &filters, None, frame, &mut log);
        assert_eq!(log.first_x[&key], posed);
        doc.set_entity_property_on(&[entity], "start_on", "0");
        assert!(doc.preview_motions().is_empty());
        tracker.sync(&doc, &filters, None, frame, &mut log);
        assert_eq!(log.first_x[&key], rest);
        doc.undo();
        tracker.sync(&doc, &filters, None, frame, &mut log);
        assert_eq!(log.first_x[&key], posed);
        tracker.sync(&doc, &filters, None, Pose::Rest, &mut log);
        assert_eq!(log.first_x[&key], rest);
    }

    #[test]
    fn the_first_sync_sends_everything_and_the_next_nothing() {
        let document = two_brushes();
        let mut tracker = SceneTracker::new();
        let mut log = Log::default();
        assert!(tracker.sync(
            &document,
            &ViewFilters::default(),
            None,
            Pose::Rest,
            &mut log
        ));
        assert_eq!(log.cleared, 1);
        assert_eq!(log.upserts.len(), 2);
        let mut again = Log::default();
        assert!(!tracker.sync(
            &document,
            &ViewFilters::default(),
            None,
            Pose::Rest,
            &mut again
        ));
        assert!(again.upserts.is_empty() && again.states.is_empty());
    }

    #[test]
    fn a_light_bulb_is_sent_shadowless_and_brushes_are_not() {
        // The bulb stands where the light is: drawn into the shadow maps it would shadow
        // its own light (and throw a sun shadow onto nearby walls).
        let mut document = two_brushes();
        let light = document
            .create_point_entity("light", geometry_math::vec::Vec3d::new(32.0, -96.0, 32.0));
        let start = document.create_point_entity(
            "info_player_start",
            geometry_math::vec::Vec3d::new(160.0, -96.0, 32.0),
        );
        document.clear_selection();
        let mut tracker = SceneTracker::new();
        let mut log = Log::default();
        tracker.sync(
            &document,
            &ViewFilters::default(),
            None,
            Pose::Rest,
            &mut log,
        );
        let state_of = |id: map_model::node::NodeId| {
            let at = log.upserts.iter().position(|key| *key == key_of(id));
            log.upserted_states[at.expect("sent")]
        };
        assert!(state_of(light).shadowless);
        assert!(!state_of(start).shadowless);
        for (id, _) in document.selectable_brushes() {
            assert!(!state_of(id).shadowless);
        }
        // Selecting the light keeps it shadowless.
        document.select_only(light);
        let mut again = Log::default();
        tracker.sync(
            &document,
            &ViewFilters::default(),
            None,
            Pose::Rest,
            &mut again,
        );
        let sent: Vec<ObjectState> = again
            .states
            .iter()
            .map(|(_, state)| *state)
            .chain(again.upserted_states.iter().copied())
            .collect();
        assert!(!sent.is_empty());
        assert!(
            sent.iter().all(|state| state.selected && state.shadowless),
            "{sent:?}"
        );
    }

    #[test]
    fn selecting_a_brush_sends_only_its_state() {
        let mut document = two_brushes();
        let mut tracker = SceneTracker::new();
        tracker.sync(
            &document,
            &ViewFilters::default(),
            None,
            Pose::Rest,
            &mut Log::default(),
        );
        let id = document.selectable_brushes()[0].0;
        document.select_only(id);
        let mut log = Log::default();
        tracker.sync(
            &document,
            &ViewFilters::default(),
            None,
            Pose::Rest,
            &mut log,
        );
        assert_eq!(log.cleared, 0);
        assert!(log.upserts.is_empty(), "{:?}", log.upserts);
        assert_eq!(log.states.len(), 1);
        assert!(log.states[0].1.selected);
    }

    #[test]
    fn lights_are_sent_again_only_when_an_entity_may_have_changed() {
        let by = geometry_math::vec::Vec3d::new(16.0, 0.0, 0.0);
        let mut document = two_brushes();
        let light = document
            .create_point_entity("light", geometry_math::vec::Vec3d::new(32.0, -96.0, 32.0));
        let mut tracker = SceneTracker::new();
        let mut sync = |document: &Document| {
            let mut log = Log::default();
            let filters = ViewFilters::default();
            tracker.sync(document, &filters, None, Pose::Rest, &mut log);
            log.lights
        };
        let first = sync(&document);
        assert_eq!(first[0].len(), 1);

        let brush = document.selectable_brushes()[0].0;
        document.select_only(brush);
        assert!(document.translate_selection(by));
        assert!(sync(&document).is_empty());

        document.select_nodes(&[brush, light]).unwrap();
        assert!(document.translate_selection(by));
        let moved = sync(&document);
        assert_eq!(moved[0][0].position, first[0][0].position + by);
        document.undo();
        assert_eq!(sync(&document)[0][0].position, first[0][0].position);

        document.select_only(light);
        document.hide_selection();
        assert!(sync(&document)[0].is_empty());
    }

    #[test]
    fn moving_a_brush_resends_only_that_brush() {
        let mut document = two_brushes();
        let mut tracker = SceneTracker::new();
        tracker.sync(
            &document,
            &ViewFilters::default(),
            None,
            Pose::Rest,
            &mut Log::default(),
        );
        let id = document.selectable_brushes()[0].0;
        document.select_only(id);
        document.translate_selection(geometry_math::vec::Vec3d::new(16.0, 0.0, 0.0));
        let mut log = Log::default();
        tracker.sync(
            &document,
            &ViewFilters::default(),
            None,
            Pose::Rest,
            &mut log,
        );
        assert_eq!(log.cleared, 0);
        assert_eq!(log.upserts.len(), 1);
        assert!(log.removes.is_empty());
    }

    #[test]
    fn selecting_a_painted_brush_sends_only_state() {
        // The crate's faces are painted.
        let path = format!("{}/../../assets/crate.map", env!("CARGO_MANIFEST_DIR"));
        let mut document = Document::open(&path, crate::world::WorldBounds::default()).unwrap();
        let mut tracker = SceneTracker::new();
        let filters = ViewFilters::default();
        tracker.sync(&document, &filters, None, Pose::Rest, &mut Log::default());
        let id = document.selectable_brushes()[0].0;
        document.select_only(id);
        let mut log = Log::default();
        tracker.sync(&document, &filters, None, Pose::Rest, &mut log);
        assert_eq!(tracker.stats.upserted, 0, "{:?}", tracker.stats);
        assert_eq!(tracker.stats.states, 1);
    }

    #[test]
    fn the_clip_preview_resends_the_cut_brush_and_puts_it_back() {
        let mut document = two_brushes();
        let mut tracker = SceneTracker::new();
        let filters = ViewFilters::default();
        tracker.sync(&document, &filters, None, Pose::Rest, &mut Log::default());
        let id = document.selectable_brushes()[0].0;
        document.select_only(id);
        tracker.sync(&document, &filters, None, Pose::Rest, &mut Log::default());
        let mut clip = ClipTool::new();
        clip.set_face([
            geometry_math::vec::Vec3d::new(32.0, 0.0, 0.0),
            geometry_math::vec::Vec3d::new(32.0, 64.0, 0.0),
            geometry_math::vec::Vec3d::new(32.0, 0.0, 64.0),
        ]);
        let mut log = Log::default();
        assert!(tracker.sync(&document, &filters, Some(&clip), Pose::Rest, &mut log));
        assert_eq!((log.cleared, log.upserts.len()), (0, 1));
        let mut log = Log::default();
        assert!(tracker.sync(&document, &filters, None, Pose::Rest, &mut log));
        assert_eq!((log.cleared, log.upserts.len()), (0, 1));
    }

    #[test]
    fn fillet_preview_sends_only_changed_surfaces_and_clears_on_tool_exit() {
        let mut document = two_brushes();
        let id = document.selectable_brushes()[0].0;
        document.select_only(id);
        let filters = ViewFilters::default();
        let mut tracker = SceneTracker::new();
        tracker.sync(&document, &filters, None, Pose::Rest, &mut Log::default());
        let edge = document.brush(id).unwrap().edge_positions()[0];
        let mut cache = crate::fillet_tool::PreviewCache::default();
        let settings = crate::fillet_tool::FilletParameters::default();
        let preview = cache.get(&document, vec![edge], settings).unwrap();
        assert!(std::rc::Rc::ptr_eq(
            &preview,
            &cache.get(&document, vec![edge], settings).unwrap()
        ));
        let mut log = Log::default();
        assert!(tracker.sync_tool_preview(
            &document,
            &filters,
            None,
            Some(&preview),
            Pose::Rest,
            &mut log
        ));
        assert_eq!((log.cleared, log.upserts.len()), (0, 1));
        assert!(!tracker.sync_tool_preview(
            &document,
            &filters,
            None,
            Some(&preview),
            Pose::Rest,
            &mut Log::default()
        ));
        let revised = cache
            .get(
                &document,
                vec![edge],
                crate::fillet_tool::FilletParameters {
                    radius: 12.0,
                    ..settings
                },
            )
            .unwrap();
        let mut log = Log::default();
        assert!(tracker.sync_tool_preview(
            &document,
            &filters,
            None,
            Some(&revised),
            Pose::Rest,
            &mut log
        ));
        assert_eq!(log.upserts.len(), 1);
        let mut log = Log::default();
        assert!(tracker.sync(&document, &filters, None, Pose::Rest, &mut log));
        assert_eq!(log.upserts.len(), 1);
        assert!(cache
            .get(
                &document,
                vec![edge],
                crate::fillet_tool::FilletParameters {
                    radius: 10000.0,
                    ..settings
                }
            )
            .is_none());
    }

    #[test]
    fn a_tracker_behind_the_log_compares_stamps_and_sends_only_the_difference() {
        let mut document = two_brushes();
        let filters = ViewFilters::default();
        let mut behind = SceneTracker::new();
        behind.sync(&document, &filters, None, Pose::Rest, &mut Log::default());
        let id = document.selectable_brushes()[0].0;
        document.select_only(id);
        // Many edits the tracker never sees, so the log no longer reaches back to it.
        for _ in 0..3000 {
            document.translate_selection(geometry_math::vec::Vec3d::new(1.0, 0.0, 0.0));
            document.with_preview_surfaces(&filters, None, |_| ());
        }
        let mut log = Log::default();
        behind.sync(&document, &filters, None, Pose::Rest, &mut log);
        assert_eq!(log.cleared, 0);
        // The moved brush, with its new state; the other one is as it was.
        assert_eq!(log.upserts, vec![id.0]);
        assert!(log.states.is_empty() && log.removes.is_empty());
    }
}
