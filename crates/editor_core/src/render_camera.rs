//! Saved render cameras: the camera entities a map keeps, their settings and lighting,
//! the frame a camera's aspect draws in the 3D view, and writing a render out. The
//! window that renders an image is the frontend's.
use crate::{camera3d::Camera3d, document::Document};
use map_model::node::{self, NodeId};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, path::PathBuf, rc::Rc};
/// Editor-only render camera entity class.
pub const CLASS: &str = crate::document::RENDER_CAMERA_CLASS;
pub const KEY: &str = "_tb_render_settings";
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub width: i32,
    pub height: i32,
    pub samples: u32,
    pub fov: f64,
    pub far: f64,
    pub exposure: f32,
    pub imaging: Imaging,
    pub lens_effects: LensEffects,
    pub sun_elevation: f32,
    pub sun_azimuth: f32,
    pub shadows: bool,
    pub ao: bool,
    pub bloom: bool,
    pub procedural_sky: bool,
    pub lighting: Option<Lighting>,
    pub depth_of_field: bool,
    pub focus_distance: f32,
    pub focus_range: f32,
    pub blur_radius: f32,
    /// How long an animation render runs, in seconds.
    pub video_seconds: f64,
    /// An animation render's frames per second.
    pub video_fps: u32,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            samples: 16,
            fov: 55.,
            far: 32768.,
            exposure: 1.,
            imaging: Imaging::default(),
            lens_effects: LensEffects::default(),
            sun_elevation: 45.,
            sun_azimuth: 135.,
            shadows: true,
            ao: true,
            bloom: false,
            procedural_sky: true,
            lighting: None,
            depth_of_field: false,
            focus_distance: 512.,
            focus_range: 128.,
            blur_radius: 10.,
            video_seconds: 4.,
            video_fps: 25,
        }
    }
}
impl Settings {
    pub fn validated(mut self) -> Self {
        self.lighting = self.lighting.map(Lighting::validated);
        self.imaging = self.imaging.validated();
        self.lens_effects = self.lens_effects.validated().into();
        let finite = |v: f32, fallback| if v.is_finite() { v } else { fallback };
        self.focus_distance = finite(self.focus_distance, 512.).clamp(1., 1000000.);
        self.focus_range = finite(self.focus_range, 128.).clamp(0., 1000000.);
        self.blur_radius = finite(self.blur_radius, 10.).clamp(0., 24.);
        self.width = self.width.clamp(16, 4096);
        self.height = self.height.clamp(16, 4096);
        self.far = (if self.far.is_finite() {
            self.far
        } else {
            32768.
        })
        .clamp(64., 1000000.);
        self.samples = self.samples.clamp(1, 4096);
        self.fov = (if self.fov.is_finite() { self.fov } else { 55. }).clamp(10., 120.);
        self.exposure = if self.exposure.is_finite() {
            self.exposure.clamp(0.1, 5.)
        } else {
            1.0
        };
        self.sun_elevation = finite(self.sun_elevation, 45.).clamp(0., 90.);
        self.sun_azimuth = finite(self.sun_azimuth, 135.).rem_euclid(360.);
        self.video_seconds = if self.video_seconds.is_finite() {
            self.video_seconds.clamp(0.1, 120.)
        } else {
            4.
        };
        self.video_fps = self.video_fps.clamp(1, MAX_VIDEO_FPS);
        self
    }
    pub fn render(&self) -> render::RenderSettings {
        let mut s = crate::render_settings::from_preferences();
        if let Some(lighting) = &self.lighting {
            lighting.apply(&mut s);
        }
        s.depth_of_field = self.depth_of_field.then_some(render::DepthOfField {
            focus_distance: self.focus_distance,
            focus_range: self.focus_range,
            radius: self.blur_radius,
        });
        s.show_axes = false;
        s.realistic_shading = true;
        s.shadows = self.shadows;
        s.ambient_occlusion = self.ao;
        s.bloom = self.bloom;
        s.procedural_sky = self.procedural_sky;
        s.exposure = self.exposure * self.imaging.exposure_ev.exp2();
        s.color_grading = self.imaging.grading();
        s.lens_effects = self.lens_effects.validated();
        s.sun_elevation = self.sun_elevation;
        s.sun_azimuth = self.sun_azimuth;
        s.accumulate = true;
        s.accumulation_samples = self.samples;
        s.antialiasing = true;
        s
    }
}
/// Saved camera values with defaults for maps created before lens effects.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LensEffects {
    pub vignette: f32,
    pub vignette_softness: f32,
    pub grain: f32,
    pub grain_size: f32,
    pub chromatic_aberration: f32,
}

impl LensEffects {
    fn validated(&self) -> render::LensEffects {
        let defaults = render::LensEffects::default();
        let finite = |value: f32, min: f32, max: f32, fallback| {
            if value.is_finite() {
                value.clamp(min, max)
            } else {
                fallback
            }
        };
        render::LensEffects {
            vignette: finite(self.vignette, 0.0, 1.0, defaults.vignette),
            vignette_softness: finite(
                self.vignette_softness,
                0.05,
                1.0,
                defaults.vignette_softness,
            ),
            grain: finite(self.grain, 0.0, 1.0, defaults.grain),
            grain_size: finite(self.grain_size, 1.0, 5.0, defaults.grain_size),
            chromatic_aberration: finite(
                self.chromatic_aberration,
                0.0,
                1.0,
                defaults.chromatic_aberration,
            ),
        }
    }
}

impl Default for LensEffects {
    fn default() -> Self {
        render::LensEffects::default().into()
    }
}

impl From<render::LensEffects> for LensEffects {
    fn from(value: render::LensEffects) -> Self {
        Self {
            vignette: value.vignette,
            vignette_softness: value.vignette_softness,
            grain: value.grain,
            grain_size: value.grain_size,
            chromatic_aberration: value.chromatic_aberration,
        }
    }
}

/// Camera-local display controls. Older maps retain their linear exposure multiplier.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Imaging {
    pub exposure_ev: f32,
    pub temperature: f32,
    pub tint: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub tone_map: Option<crate::preferences::ToneMapper>,
}
impl Default for Imaging {
    fn default() -> Self {
        Self {
            exposure_ev: 0.0,
            temperature: 6500.0,
            tint: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            tone_map: None,
        }
    }
}
impl Imaging {
    pub fn validated(mut self) -> Self {
        for (value, low, high, fallback) in [
            (&mut self.exposure_ev, -10.0, 10.0, 0.0),
            (&mut self.temperature, 2000.0, 12000.0, 6500.0),
            (&mut self.tint, -1.0, 1.0, 0.0),
            (&mut self.contrast, 0.25, 2.0, 1.0),
            (&mut self.saturation, 0.0, 2.0, 1.0),
        ] {
            *value = if value.is_finite() {
                value.clamp(low, high)
            } else {
                fallback
            };
        }
        self
    }
    pub fn grading(&self) -> render::color::ColorGrading {
        use crate::preferences::ToneMapper;
        use render::color::ToneMap;
        render::color::ColorGrading {
            temperature: self.temperature,
            tint: self.tint,
            contrast: self.contrast,
            saturation: self.saturation,
            tone_map: self.tone_map.map(|map| match map {
                ToneMapper::Aces => ToneMap::Aces,
                ToneMapper::Agx => ToneMap::Agx,
                ToneMapper::KhronosNeutral => ToneMap::KhronosNeutral,
                ToneMapper::TonyMcMapface => ToneMap::TonyMcMapface,
            }),
        }
    }
}
fn rgba_matches(width: u32, height: u32, len: usize) -> bool {
    len != 0
        && (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            == Some(len)
}

/// Writes top-first, unassociated scene-linear RGBA pixels to a floating-point OpenEXR.
pub fn write_exr(
    path: &std::path::Path,
    width: u32,
    height: u32,
    pixels: &[f32],
) -> Result<(), String> {
    use image::EncodableLayout as _;
    if !rgba_matches(width, height, pixels.len()) {
        return Err("Invalid HDR image dimensions".into());
    }
    let mut encoded = std::io::Cursor::new(Vec::new());
    image::write_buffer_with_format(
        &mut encoded,
        pixels.as_bytes(),
        width,
        height,
        image::ColorType::Rgba32F,
        image::ImageFormat::OpenExr,
    )
    .map_err(|e| e.to_string())?;
    crate::files::write_atomic(path, encoded.into_inner()).map_err(|e| e.to_string())
}

/// Camera-local environment controls. Older maps inherit editor preferences until saved.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lighting {
    pub sky: [f32; 3],
    pub horizon: [f32; 3],
    pub ground: [f32; 3],
    pub sun: [f32; 3],
    pub sun_intensity: f32,
    pub ambient_intensity: f32,
    pub shadow_softness: f32,
    pub ao_strength: f32,
}
impl Lighting {
    pub fn from_render(s: &render::RenderSettings) -> Self {
        Self {
            sky: s.sky_color,
            horizon: s.horizon_color,
            ground: s.ground_color,
            sun: s.sun_color,
            sun_intensity: s.sun_intensity,
            ambient_intensity: s.ambient_intensity,
            shadow_softness: s.shadow_softness,
            ao_strength: s.ao_strength,
        }
    }
    pub fn validated(mut self) -> Self {
        for color in [
            &mut self.sky,
            &mut self.horizon,
            &mut self.ground,
            &mut self.sun,
        ] {
            for c in color {
                *c = if c.is_finite() { c.clamp(0., 1.) } else { 0. };
            }
        }
        for (value, max) in [
            (&mut self.sun_intensity, 10.),
            (&mut self.ambient_intensity, 3.),
            (&mut self.shadow_softness, 4.),
            (&mut self.ao_strength, 3.),
        ] {
            *value = if value.is_finite() {
                value.clamp(0., max)
            } else {
                1.
            };
        }
        self
    }
    pub fn apply(&self, s: &mut render::RenderSettings) {
        s.sky_color = self.sky;
        s.horizon_color = self.horizon;
        s.ground_color = self.ground;
        s.sun_color = self.sun;
        s.sun_intensity = self.sun_intensity;
        s.ambient_intensity = self.ambient_intensity;
        s.shadow_softness = self.shadow_softness;
        s.ao_strength = self.ao_strength;
    }
    pub fn preset(index: usize) -> (Self, f64, f64) {
        let day = Self {
            sky: [0.34, 0.42, 0.55],
            horizon: [0.62, 0.68, 0.78],
            ground: [0.10, 0.09, 0.08],
            sun: [1., 0.94, 0.84],
            sun_intensity: 3.2,
            ambient_intensity: 0.45,
            shadow_softness: 1.,
            ao_strength: 1.,
        };
        match index {
            1 => (
                Self {
                    sky: [0.24, 0.29, 0.48],
                    horizon: [0.85, 0.46, 0.26],
                    sun: [1., 0.55, 0.24],
                    sun_intensity: 3.8,
                    ambient_intensity: 0.55,
                    shadow_softness: 1.8,
                    ..day
                },
                12.,
                220.,
            ),
            2 => (
                Self {
                    sky: [0.65, 0.69, 0.76],
                    horizon: [0.75, 0.77, 0.80],
                    sun: [0.90, 0.94, 1.],
                    sun_intensity: 0.6,
                    ambient_intensity: 1.2,
                    shadow_softness: 3.,
                    ..day
                },
                60.,
                135.,
            ),
            _ => (day, 45., 135.),
        }
    }
}
// Frame state belongs to a particular viewport, so separate map windows stay independent.
struct Frame {
    // Keep the address unique until this entry is pruned, even after the viewport closes.
    view: std::rc::Weak<RefCell<Camera3d>>,
    settings: Settings,
}
thread_local! {
    static FRAMES: RefCell<std::collections::HashMap<usize,Frame>> = RefCell::new(Default::default());
}
pub fn view_key(view: &Rc<RefCell<Camera3d>>) -> usize {
    Rc::as_ptr(view) as usize
}
pub fn set_frame(view: &Rc<RefCell<Camera3d>>, settings: Option<&Settings>) -> bool {
    FRAMES.with(|frames| {
        let mut frames = frames.borrow_mut();
        let key = view_key(view);
        frames.retain(|_, frame| frame.view.strong_count() != 0);
        if frames.get(&key).map(|frame| &frame.settings) == settings {
            return false;
        }
        if let Some(settings) = settings {
            frames.insert(
                key,
                Frame {
                    view: Rc::downgrade(view),
                    settings: settings.clone(),
                },
            );
        } else {
            frames.remove(&key);
        }
        true
    })
}
/// Output aspect ratio requested for this editor viewport.
pub fn view_aspect(view: &Rc<RefCell<Camera3d>>) -> Option<f64> {
    FRAMES.with(|f| {
        f.borrow()
            .get(&view_key(view))
            .map(|frame| &frame.settings)
            .map(|s| f64::from(s.width) / f64::from(s.height))
    })
}
/// Fit the camera's vertical FOV inside a viewport of any shape without changing framing.
pub fn view_fov(view: &Rc<RefCell<Camera3d>>, width: f64, height: f64) -> Option<f64> {
    FRAMES.with(|f| {
        f.borrow()
            .get(&view_key(view))
            .map(|frame| &frame.settings)
            .map(|s| {
                frame_fov(
                    s.fov,
                    f64::from(s.width) / f64::from(s.height),
                    width,
                    height,
                )
            })
    })
}
/// Applies the selected render camera's image settings while its frame is enabled.
pub fn apply_frame_settings(view: &Rc<RefCell<Camera3d>>, target: &mut render::RenderSettings) {
    FRAMES.with(|frames| {
        if let Some(settings) = frames
            .borrow()
            .get(&view_key(view))
            .map(|frame| &frame.settings)
        {
            let environment = target.environment.clone();
            let probes = target.probes.clone();
            let axes = target.show_axes;
            *target = settings.render();
            target.environment = environment;
            target.probes = probes;
            target.show_axes = axes;
        }
    });
}
pub fn frame_fov(fov: f64, aspect: f64, width: f64, height: f64) -> f64 {
    let (_, _, _, fh) = frame_rect(aspect, width, height);
    (2. * ((fov.to_radians() / 2.).tan() * height.max(1.) / fh.max(1.)).atan()).to_degrees()
}
pub fn frame_rect(aspect: f64, width: f64, height: f64) -> (f64, f64, f64, f64) {
    let w = width.min(height * aspect).max(1.);
    let h = (w / aspect).max(1.);
    ((width - w) / 2., (height - h) / 2., w, h)
}
/// Shade the area outside the output image and show a thin composition frame.
pub fn draw_frame(cr: &mut dyn crate::canvas::Canvas, aspect: f64, width: f64, height: f64) {
    let (x, y, w, h) = frame_rect(aspect, width, height);
    cr.save();
    cr.set_source_rgba(0., 0., 0., 0.62);
    cr.rectangle(0., 0., width, y);
    cr.rectangle(0., y + h, width, height - y - h);
    cr.rectangle(0., y, x, h);
    cr.rectangle(x + w, y, width - x - w, h);
    cr.fill();
    cr.set_source_rgba(0.96, 0.75, 0.32, 0.95);
    cr.set_line_width(1.5);
    cr.rectangle(x + 0.75, y + 0.75, w - 1.5, h - 1.5);
    cr.stroke();
    cr.restore();
}
pub struct Job {
    /// Environment snapshot, so file or map edits cannot contaminate later samples.
    pub environment: Option<render::environment::Environment>,
    pub probes: Option<std::sync::Arc<render::probes::Lighting>>,
    pub path: PathBuf,
    pub hdr: bool,
    pub camera: Camera3d,
    pub settings: Settings,
    pub completed: u32,
    /// The animation being rendered, a whole job's samples per frame; `None` for a still.
    pub video: Option<Video>,
}
impl Job {
    pub fn advance(&mut self) -> bool {
        self.completed += 1;
        self.completed >= self.settings.samples
    }
}
#[derive(Default)]
pub struct Navigation {
    pub target: Option<NodeId>,
    pub pose: Option<[f64; 5]>,
    pub last_move: Option<web_time::Instant>,
    pub dirty: bool,
}
pub fn pose(c: Camera3d) -> [f64; 5] {
    [
        c.position.x(),
        c.position.y(),
        c.position.z(),
        c.yaw,
        c.pitch,
    ]
}
/// Reads a camera's stored settings. A value this build does not know, such as a tone
/// mapper a later one added, leaves that setting at its default and not all of them.
fn stored_settings(text: &str) -> Settings {
    use serde_json::{Map, Value};
    fn readable<T: Default + serde::de::DeserializeOwned>(stored: &Map<String, Value>) -> T {
        let mut kept = Map::new();
        for (key, value) in stored {
            kept.insert(key.clone(), value.clone());
            if T::deserialize(&Value::Object(kept.clone())).is_err() {
                kept.remove(key);
            }
        }
        serde_json::from_value(Value::Object(kept)).unwrap_or_default()
    }
    serde_json::from_str(text).unwrap_or_else(|_| {
        let Ok(Value::Object(stored)) = serde_json::from_str(text) else {
            return Settings::default();
        };
        let mut settings: Settings = readable(&stored);
        if let Some(Value::Object(imaging)) = stored.get("imaging") {
            settings.imaging = readable(imaging);
        }
        if let Some(Value::Object(lens_effects)) = stored.get("lens_effects") {
            settings.lens_effects = readable(lens_effects);
        }
        settings
    })
}
type CameraEntry = (NodeId, Camera3d, Settings);
struct CameraCache {
    key: (u64, u64),
    entries: Vec<(CameraEntry, usize)>,
}

// The guide pass runs on every redraw, including camera motion. Reuse entity parsing
// while the document is unchanged and consult visibility and selection separately.
fn camera_cache(doc: &Document) -> Rc<CameraCache> {
    thread_local! {
        static CACHE: RefCell<Option<Rc<CameraCache>>> = const { RefCell::new(None) };
    }
    let key = (doc.generation(), doc.content_revision());
    CACHE.with(|cache| {
        if let Some(cached) = cache.borrow().as_ref().filter(|c| c.key == key) {
            return Rc::clone(cached);
        }
        let mut entries = Vec::new();
        node::visit_point_entities(doc.tree_world(), |id, e, layer| {
            if e.classname() != Some(CLASS) {
                return;
            }
            let Some(p) = e.origin() else { return };
            if ![p.x(), p.y(), p.z()].iter().all(|v| v.is_finite()) {
                return;
            }
            let mut angles = e
                .property("angles")
                .unwrap_or_default()
                .split_whitespace()
                .map(|v| {
                    v.parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite())
                        .unwrap_or_default()
                });
            let pitch = -angles
                .next()
                .unwrap_or_default()
                .clamp(-89., 89.)
                .to_radians();
            let yaw = angles.next().unwrap_or_default().to_radians();
            let settings = stored_settings(e.property(KEY).unwrap_or("{}")).validated();
            let camera = Camera3d {
                position: p,
                yaw,
                pitch,
                fov_degrees: settings.fov,
                far: settings.far,
                ..Camera3d::default()
            };
            entries.push(((id, camera, settings), layer));
        });
        let value = Rc::new(CameraCache { key, entries });
        cache.replace(Some(Rc::clone(&value)));
        value
    })
}
pub fn exists(doc: &Document, id: NodeId) -> bool {
    camera_cache(doc)
        .entries
        .iter()
        .any(|(entry, _)| entry.0 == id)
}
pub fn cameras(doc: &Document) -> Vec<(NodeId, Camera3d, Settings)> {
    camera_cache(doc)
        .entries
        .iter()
        .map(|(entry, _)| entry.clone())
        .collect()
}
pub fn active(doc: &Document) -> Option<(NodeId, Camera3d, Settings)> {
    chosen(doc, None)
}
pub fn chosen(doc: &Document, preferred: Option<NodeId>) -> Option<(NodeId, Camera3d, Settings)> {
    let list = &camera_cache(doc).entries;
    list.iter()
        .find(|((id, _, _), _)| doc.selection_ids().contains(id))
        .or_else(|| list.iter().find(|(entry, _)| Some(entry.0) == preferred))
        .or(list.first())
        .map(|(entry, _)| entry.clone())
}
/// Set the selected (or first) render camera from the perspective view, creating it if needed.
/// Render output and lighting settings survive; a visible render frame keeps its lens FOV.
pub fn align_to_view(doc: &mut Document, view: &Rc<RefCell<Camera3d>>) -> NodeId {
    let camera = *view.borrow();
    let previous = active(doc);
    let mut settings = previous.as_ref().map(|v| v.2.clone()).unwrap_or_default();
    settings.fov = FRAMES
        .with(|frames| {
            frames
                .borrow()
                .get(&view_key(view))
                .map(|frame| &frame.settings)
                .map(|s| s.fov)
        })
        .unwrap_or(camera.fov_degrees);
    settings.far = camera.far;
    let settings = settings.validated();
    save_target(doc, previous.map(|v| v.0), camera, &settings)
}
#[cfg(any(test, feature = "test-support"))]
pub fn save(doc: &mut Document, camera: Camera3d, settings: &Settings) -> NodeId {
    save_target(doc, active(doc).map(|v| v.0), camera, settings)
}
pub fn save_target(
    doc: &mut Document,
    previous: Option<NodeId>,
    camera: Camera3d,
    settings: &Settings,
) -> NodeId {
    let current_layer = doc.current_layer();
    let id = doc.run_as_one_edit(|doc| {
        let id = previous.unwrap_or_else(|| doc.create_point_entity(CLASS, camera.position));
        doc.set_entity_property(
            id,
            "origin",
            &format!(
                "{} {} {}",
                camera.position.x(),
                camera.position.y(),
                camera.position.z()
            ),
        );
        doc.set_entity_property(
            id,
            "angles",
            &format!(
                "{} {} 0",
                -camera.pitch.to_degrees(),
                camera.yaw.to_degrees()
            ),
        );
        doc.set_entity_property(
            id,
            KEY,
            &serde_json::to_string(settings).expect("finite render settings"),
        );
        if previous.is_none() {
            let layer = doc
                .layers()
                .iter()
                .find(|l| l.name == "Render cameras" && l.omit_from_export)
                .map(|l| l.index)
                .unwrap_or_else(|| {
                    let n = doc.add_layer("Render cameras");
                    doc.set_layer_omitted(n, true);
                    n
                });
            doc.select_only(id);
            doc.move_selection_to_layer(layer);
        }
        id
    });
    doc.set_current_layer(current_layer);
    id
}
/// Camera frusta drawn only as editing guides, never included in a render.
pub fn guides(doc: &Document, viewer: &Camera3d) -> Vec<(geometry_math::vec::Vec3d, [f32; 4])> {
    let mut lines = Vec::new();
    for ((id, c, s), layer) in &camera_cache(doc).entries {
        if !doc.node_is_drawn(*id, *layer)
            || geometry_math::vec::length(c.position - viewer.position) < 24.
        {
            continue;
        }

        let base = c.position + c.direction() * 32.;
        let h = (s.fov.to_radians() / 2.).tan() * 32. * geometry_math::mat_ext::FRUSTUM_SCALE;
        let w = h * s.width as f64 / s.height as f64;
        let corners = [
            base + c.right() * w + c.up() * h,
            base - c.right() * w + c.up() * h,
            base - c.right() * w - c.up() * h,
            base + c.right() * w - c.up() * h,
        ];
        for i in 0..4 {
            for p in [c.position, corners[i], corners[i], corners[(i + 1) % 4]] {
                lines.push((p, [0.95, 0.7, 0.2, 1.]));
            }
        }
    }
    lines
}
// OpenGL supplies RGBA bottom row first. PNG and GIF output is top-first and opaque.
fn opaque_rgb(width: usize, pixels: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(pixels.len() / 4 * 3);
    for row in pixels.chunks_exact(width * 4).rev() {
        for p in row.as_chunks::<4>().0 {
            rgb.extend_from_slice(&p[..3]);
        }
    }
    rgb
}

pub fn write_png(
    path: &std::path::Path,
    width: i32,
    height: i32,
    pixels: &[u8],
) -> Result<(), String> {
    if width <= 0 || height <= 0 || !rgba_matches(width as u32, height as u32, pixels.len()) {
        return Err("Invalid image dimensions".into());
    }
    let rgb = opaque_rgb(width as usize, pixels);
    // Encoded in memory and written through `files`, so the web build saves it to the
    // file the user picked or downloads it.
    let mut png = Vec::new();
    image::write_buffer_with_format(
        &mut std::io::Cursor::new(&mut png),
        &rgb,
        width as u32,
        height as u32,
        image::ColorType::Rgb8,
        image::ImageFormat::Png,
    )
    .map_err(|e| e.to_string())?;
    crate::files::write_atomic(path, png).map_err(|e| e.to_string())
}

/// The highest animation frame rate: GIF frame delays are whole hundredths of a second,
/// and most viewers slow anything under two hundredths down.
pub const MAX_VIDEO_FPS: u32 = 50;

/// How long one cycle of the map's longest animation takes, in seconds: what an
/// animation render needs to show it all. `None` when nothing plays on its own.
pub fn animation_length(doc: &Document) -> Option<f64> {
    doc.preview_motions()
        .values()
        .filter_map(crate::motion_preview::Motion::cycle)
        .reduce(f64::max)
}

/// An animated GIF filled in a frame at a time, as an animation render finishes them. The
/// frames go to a file beside the target, which is replaced only by [`Video::finish`].
pub struct Video {
    /// How many frames the animation has.
    pub frames: u32,
    /// How many of them are encoded.
    pub frame: u32,
    fps: u32,
    size: (u16, u16),
    encoder: gif::Encoder<crate::files::AtomicWriter>,
}
impl Video {
    /// An empty GIF for `settings`' output size, length and frame rate, looping forever,
    /// that is going to be saved at `path`.
    pub fn new(settings: &Settings, path: &std::path::Path) -> Result<Self, String> {
        if !(1..=4096).contains(&settings.width)
            || !(1..=4096).contains(&settings.height)
            || !(1..=MAX_VIDEO_FPS).contains(&settings.video_fps)
            || !(settings.video_seconds > 0. && settings.video_seconds <= 120.)
        {
            return Err("Invalid video dimensions, duration or frame rate".into());
        }
        let size = (settings.width as u16, settings.height as u16);
        let file = crate::files::AtomicWriter::create(path).map_err(|e| e.to_string())?;
        let mut encoder =
            gif::Encoder::new(file, size.0, size.1, &[]).map_err(|e| e.to_string())?;
        encoder
            .set_repeat(gif::Repeat::Infinite)
            .map_err(|e| e.to_string())?;
        let frames = (settings.video_seconds * f64::from(settings.video_fps))
            .round()
            .max(1.0) as u32;
        Ok(Self {
            frames,
            frame: 0,
            fps: settings.video_fps,
            size,
            encoder,
        })
    }

    /// The animation time of the next frame, in seconds.
    pub fn time(&self) -> f64 {
        f64::from(self.frame) / f64::from(self.fps)
    }

    /// Encodes the next frame from `pixels`, RGBA with the bottom row first as OpenGL reads
    /// them, and says whether that was the last.
    pub fn push(&mut self, pixels: &[u8]) -> Result<bool, String> {
        let (width, height) = (usize::from(self.size.0), usize::from(self.size.1));
        if pixels.len() != width * height * 4 {
            return Err(format!(
                "frame is {} bytes, not {width} × {height}",
                pixels.len()
            ));
        }
        if self.frame >= self.frames {
            return Err("Video is already complete".into());
        }
        let rgb = opaque_rgb(width, pixels);
        // The palette is chosen per frame; speed 10 is the quantiser's usual trade-off.
        let mut frame = gif::Frame::from_rgb_speed(self.size.0, self.size.1, &rgb, 10);
        // Each frame ends where the frame rate says, so rounding errors do not add up.
        let at = |frame: u32| (f64::from(frame) * 100.0 / f64::from(self.fps)).round() as u16;
        frame.delay = at(self.frame + 1) - at(self.frame);
        self.encoder
            .write_frame(&frame)
            .map_err(|e| e.to_string())?;
        self.frame += 1;
        Ok(self.frame >= self.frames)
    }

    /// Puts the finished GIF at its path.
    pub fn finish(self) -> Result<(), String> {
        let file = self.encoder.into_inner().map_err(|e| e.to_string())?;
        file.commit().map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_unknown_setting_leaves_the_others_as_they_were_saved() {
        let mut settings = Settings {
            width: 800,
            samples: 64,
            fov: 70.0,
            ..Default::default()
        };
        settings.imaging.contrast = 1.5;
        settings.lens_effects.vignette = 0.5;
        let mut stored = serde_json::to_value(&settings).unwrap();
        stored["imaging"]["tone_map"] = "FromALaterVersion".into();
        stored["height"] = "tall".into();
        assert_eq!(stored_settings(&stored.to_string()), settings);
        let text = serde_json::to_string(&settings).unwrap();
        assert_eq!(stored_settings(&text), settings);
        assert_eq!(stored_settings("not settings"), Settings::default());
    }

    #[test]
    fn invalid_frames_are_refused_and_rgba_rows_are_flipped() {
        let path = std::path::Path::new("");
        assert!(write_exr(path, u32::MAX, u32::MAX, &[]).is_err());
        assert!(write_png(path, -1, 2, &[]).is_err());
        assert!(write_png(path, 2, 1, &[0; 7]).is_err());
        assert_eq!(opaque_rgb(1, &[1, 2, 3, 4, 5, 6, 7, 8]), [5, 6, 7, 1, 2, 3]);
        assert!(Video::new(
            &Settings {
                width: 0,
                ..Default::default()
            },
            std::path::Path::new("unused.gif")
        )
        .is_err());
        assert!(Video::new(
            &Settings {
                video_fps: 0,
                ..Default::default()
            },
            std::path::Path::new("unused.gif")
        )
        .is_err());
        let bad = Settings {
            focus_distance: f32::NAN,
            blur_radius: f32::NAN,
            far: f64::INFINITY,
            fov: f64::NAN,
            sun_azimuth: f32::INFINITY,
            ..Default::default()
        }
        .validated();
        assert_eq!(bad, Settings::default().validated());
    }

    #[test]
    fn saving_the_first_camera_undoes_its_layer_in_the_same_step() {
        let mut doc = Document::new(Default::default());
        let before = doc.to_map_text();
        let id = save_target(&mut doc, None, Camera3d::default(), &Settings::default());
        let saved = doc.to_map_text();
        assert!(exists(&doc, id));
        assert!(doc
            .layers()
            .iter()
            .any(|layer| layer.name == "Render cameras" && layer.omit_from_export));
        doc.undo().unwrap();
        assert_eq!(doc.to_map_text(), before);
        doc.redo().unwrap();
        assert_eq!(doc.to_map_text(), saved);
    }

    #[test]
    fn updating_a_camera_keeps_a_renamed_layer() {
        let mut doc = Document::new(Default::default());
        let id = save_target(&mut doc, None, Camera3d::default(), &Settings::default());
        let index = doc
            .layers()
            .iter()
            .find(|layer| layer.name == "Render cameras")
            .unwrap()
            .index;
        assert!(doc.rename_layer(index, "Studio"));
        let count = doc.layers().len();
        let settings = Settings {
            width: 800,
            ..Default::default()
        };
        save_target(&mut doc, Some(id), Camera3d::default(), &settings);
        assert_eq!(doc.layers().len(), count);
        assert_eq!(chosen(&doc, Some(id)).unwrap().2.width, 800);
    }
    #[test]
    fn camera_guides_follow_edits_visibility_and_document_changes() {
        let mut doc = Document::new(Default::default());
        let viewer = Camera3d::default();
        assert!(guides(&doc, &viewer).is_empty());
        let mut camera = viewer;
        camera.position = viewer.position + viewer.direction() * 64.;
        let id = save(&mut doc, camera, &Settings::default());
        let first = camera_cache(&doc);
        assert_eq!(guides(&doc, &viewer).len(), 16);
        assert!(Rc::ptr_eq(&first, &camera_cache(&doc)));
        doc.select_only(id);
        assert_eq!(doc.hide_selection(), 1);
        assert!(guides(&doc, &viewer).is_empty());
        assert!(exists(&doc, id));
        assert!(active(&Document::new(Default::default())).is_none());
    }

    /// An animation render has as many frames as its length and rate say, each shown for
    /// its share of the length, and loops.
    #[test]
    fn a_video_holds_every_frame_at_its_rate() {
        let settings = Settings {
            width: 32,
            height: 16,
            video_seconds: 1.0,
            video_fps: 30,
            ..Settings::default()
        }
        .validated();
        let folder = std::env::temp_dir().join(format!("heron-render-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("video.gif");
        std::fs::write(&path, "before").unwrap();
        drop(Video::new(&settings, &path).unwrap());
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        let mut video = Video::new(&settings, &path).unwrap();
        assert_eq!(video.frames, 30);
        let mut last = false;
        while !last {
            assert_eq!(video.time(), f64::from(video.frame) / 30.0);
            let shade = (video.frame * 8) as u8;
            last = video
                .push(&[shade, 0, 255 - shade, 255].repeat(32 * 16))
                .unwrap();
        }
        assert!(
            video.push(&[0; 4]).is_err(),
            "a frame of the wrong size is refused"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"before");
        video.finish().unwrap();
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut decoder = options
            .read_info(std::fs::File::open(&path).unwrap())
            .unwrap();
        assert_eq!((decoder.width(), decoder.height()), (32, 16));
        assert_eq!(decoder.repeat(), gif::Repeat::Infinite);
        let mut delays = Vec::new();
        while let Some(frame) = decoder.read_next_frame().unwrap() {
            delays.push(frame.delay);
        }
        assert_eq!(delays.len(), 30);
        assert_eq!(delays.iter().map(|d| u32::from(*d)).sum::<u32>(), 100);
        let _ = std::fs::remove_dir_all(folder);
    }

    /// The motion lab demo plays a 16 s ping-pong and a 12 s loop on its own: an animation
    /// render is 16 s long, and its frames move those brushes.
    #[test]
    fn an_animation_render_poses_the_map() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../demos/motion_lab/motion_lab.map");
        let doc = Document::open(&path, crate::world::WorldBounds::default()).unwrap();
        assert_eq!(animation_length(&doc), Some(16.0));
        let corners = |triangles: Vec<render::Triangle>| {
            triangles
                .iter()
                .map(|t| format!("{:?}", t.positions))
                .collect::<Vec<_>>()
        };
        let rest = corners(doc.render_triangles());
        assert_eq!(corners(doc.render_triangles_at(Some(0.0))), rest);
        let moved = corners(doc.render_triangles_at(Some(4.0)));
        assert_eq!(moved.len(), rest.len());
        assert_ne!(moved, rest);
    }

    /// One cycle of each kind of motion, and none for one that waits for a trigger.
    #[test]
    fn motions_report_their_cycle() {
        use crate::motion_preview::Motion;
        use geometry_math::vec::Vec3d;
        let rotate = Motion::Rotate {
            pivot: Vec3d::new(0., 0., 0.),
            axis: Vec3d::new(0., 0., 1.),
            speed: -90.,
        };
        assert_eq!(rotate.cycle(), Some(4.0));
        let shuttle = Motion::Shuttle {
            direction: Vec3d::new(1., 0., 0.),
            travel: 128.,
            speed: 64.,
            wait: 0.5,
        };
        assert_eq!(shuttle.cycle(), Some(5.0));
        let track = std::sync::Arc::new(
            crate::keyframe_animation::Track::parse("0 0 0 0 0 0 0; 1.5 0 0 64 0 0 0", "pingpong")
                .unwrap(),
        );
        let pivot = Vec3d::new(0., 0., 0.);
        assert_eq!(
            Motion::Keyframes {
                autoplay: true,
                pivot,
                track: track.clone()
            }
            .cycle(),
            Some(3.0)
        );
        assert_eq!(
            Motion::Keyframes {
                autoplay: false,
                pivot,
                track
            }
            .cycle(),
            None
        );
    }
}

#[cfg(test)]
mod imaging_tests {
    use super::*;
    #[test]
    fn old_cameras_retain_exposure_and_new_controls_round_trip_with_the_map() {
        let old: Settings = serde_json::from_str(r#"{"exposure":1.75}"#).unwrap();
        assert_eq!(old.render().exposure, 1.75);
        assert_eq!(old.imaging, Imaging::default());
        assert_eq!(old.render().lens_effects, render::LensEffects::default());
        let mut settings = old;
        settings.imaging = Imaging {
            exposure_ev: 2.0,
            temperature: 4200.0,
            tint: 0.1,
            contrast: 1.2,
            saturation: 0.7,
            tone_map: Some(crate::preferences::ToneMapper::KhronosNeutral),
        };
        settings.lens_effects = LensEffects {
            vignette: 0.75,
            vignette_softness: 0.5,
            grain: 0.4,
            grain_size: 2.5,
            chromatic_aberration: 0.25,
        };
        assert_eq!(settings.render().exposure, 7.0);
        assert_eq!(settings.render().lens_effects.grain, 0.4);
        let mut document = Document::new(Default::default());
        let id = save(&mut document, Camera3d::default(), &settings);
        let path =
            std::env::temp_dir().join(format!("heron-camera-imaging-{}.map", std::process::id()));
        std::fs::write(&path, document.to_map_text()).unwrap();
        let reopened = Document::open(&path, Default::default()).unwrap();
        let (_, _, saved) = chosen(&reopened, Some(id)).unwrap();
        assert_eq!(saved, settings);
        assert!(!crate::validation::validate(&reopened).iter().any(|issue| {
            issue.node == Some(id)
                && matches!(issue.kind, "quotation mark in property" | "unknown class")
        }));
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn camera_frames_keep_color_settings_independent_and_restore_editor_defaults() {
        let first = Rc::new(RefCell::new(Camera3d::default()));
        let second = Rc::new(RefCell::new(Camera3d::default()));
        let mut settings = Settings::default();
        settings.imaging.exposure_ev = 2.0;
        settings.imaging.saturation = 0.3;
        set_frame(&first, Some(&settings));
        let mut result = crate::render_settings::from_preferences();
        apply_frame_settings(&first, &mut result);
        assert_eq!(result.exposure, 4.0);
        assert_eq!(result.color_grading.saturation, 0.3);
        let mut untouched = crate::render_settings::from_preferences();
        let before = untouched.clone();
        apply_frame_settings(&second, &mut untouched);
        assert_eq!(untouched, before);
        set_frame(&first, None);
        apply_frame_settings(&first, &mut untouched);
        assert_eq!(untouched, before);
    }
    #[test]
    fn invalid_color_settings_are_sanitized_and_exr_preserves_hdr_alpha_and_row_order() {
        let invalid = Imaging {
            exposure_ev: f32::NAN,
            temperature: f32::INFINITY,
            tint: 9.0,
            contrast: -1.0,
            saturation: 9.0,
            ..Default::default()
        }
        .validated();
        assert_eq!(invalid.exposure_ev, 0.0);
        assert_eq!(invalid.temperature, 6500.0);
        assert_eq!(invalid.tint, 1.0);
        assert_eq!(invalid.contrast, 0.25);
        assert_eq!(invalid.saturation, 2.0);
        let path =
            std::env::temp_dir().join(format!("heron-hdr-output-{}.exr", std::process::id()));
        let pixels = vec![
            8.0, 2.0, 0.5, 1.0, 0.2, 0.3, 0.4, 0.5, 0.1, 4.0, 0.1, 1.0, 0.0, 0.0, 0.0, 0.0,
        ];
        assert!(write_exr(&path, 2, 2, &pixels[..8]).is_err());
        write_exr(&path, 2, 2, &pixels).unwrap();
        let decoded = image::open(&path).unwrap().into_rgba32f();
        assert_eq!(decoded.dimensions(), (2, 2));
        for (actual, expected) in decoded.into_raw().iter().zip(pixels) {
            assert!((actual - expected).abs() < 0.001);
        }
        std::fs::remove_file(path).unwrap();
    }
}
