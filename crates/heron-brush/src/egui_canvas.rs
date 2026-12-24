//! [`Canvas`] on egui's painter, so the views the core draws appear in egui.
//!
//! A path is kept as sub-paths of points in screen space, with the transform at the
//! time of each call applied as Cairo applies it. Strokes become egui lines with the
//! dash pattern, caps and joins applied here; fills become a convex polygon where the
//! path is one convex ring, and otherwise a scanline mesh that honours the fill rule, so
//! even-odd holes stay open. Clips narrow the painter's clip rectangle: exactly for the
//! axis-aligned rectangles the core clips with, to the bounds for any other shape.

use editor_core::canvas::{Canvas, FillRule, LineCap, LineJoin, TextExtents};
use eframe::egui::{self, Color32, Pos2, Rect, Shape, Stroke};

#[derive(Clone)]
struct State {
    /// `x' = a*x + c`, `y' = b*y + d`: translate and scale only, which is all the views
    /// use.
    scale: (f64, f64),
    offset: (f64, f64),
    color: Color32,
    width: f64,
    /// The dash lengths and offset, in user units at the time they were set, as Cairo
    /// keeps them.
    dash: Option<(smallvec::SmallVec<[f64; 4]>, f64)>,
    cap: LineCap,
    join: LineJoin,
    fill_rule: FillRule,
    clip: Rect,
    bold: bool,
}

/// What a capturing canvas recorded, in drawing order: runs of egui shapes, and runs of
/// one-pixel segments it tessellated itself.
#[derive(Default)]
pub struct Capture {
    layers: Vec<Captured>,
    run: LineRun,
    /// The meshes of the picture before, emptied, in its order. Drawn again after a small
    /// change a picture has about the same layers, so each finds its buffers here.
    spare: std::collections::VecDeque<egui::Mesh>,
    /// Whether segments are recorded as shapes too.
    shapes_only: bool,
}

/// The segments drawn so far in one colour and width. Only this test rounds to
/// half-pixels.
#[derive(Default)]
struct Seen {
    /// Both style fields losslessly, including the colour before hairline attenuation.
    style: u64,
    /// Ends that fit in 16 bits a coordinate, as all near the view do. A level has
    /// hundreds of thousands of edges, and most of the time went on reaching this table.
    near: rustc_hash::FxHashSet<u64>,
    far: rustc_hash::FxHashSet<[i32; 4]>,
}

impl Seen {
    /// Whether the segment is new. Which end comes first does not matter.
    fn insert(&mut self, a: (i32, i32), b: (i32, i32)) -> bool {
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        let ends = [a.0, a.1, b.0, b.1];
        let near = ends.iter().try_fold(0u64, |key, &v| {
            Some((key << 16) | u64::from(i16::try_from(v).ok()? as u16))
        });
        match near {
            Some(key) => self.near.insert(key),
            None => self.far.insert(ends),
        }
    }

    fn clear(&mut self) {
        self.near.clear();
        self.far.clear();
    }
}

#[derive(Default)]
struct LineRun {
    /// One per style, of which a picture has a handful.
    seen: Vec<Seen>,
    /// A fixed-size index into the current mesh. Adjacent edges of one brush
    /// often meet at a hairline's middle vertex. A collision just costs a miss.
    centers: [Option<std::num::NonZeroU32>; 32],
}

struct LineBatch<'a> {
    mesh: &'a mut egui::Mesh,
    seen: &'a mut Seen,
    centers: &'a mut [Option<std::num::NonZeroU32>; 32],
    ppp: f32,
    pixel: f32,
    core: f32,
    ink: Color32,
}

impl LineBatch<'_> {
    fn push(&mut self, from: Pos2, to: Pos2) {
        let half = |v: f32| {
            // `round` is a call into the maths library on processors without SSE4.
            let halves = v * self.ppp * 2.0;
            (halves + 0.5f32.copysign(halves)) as i32
        };
        let (a, b) = ((half(from.x), half(from.y)), (half(to.x), half(to.y)));
        if !self.seen.insert(a, b) {
            return;
        }

        // Grow only for visible, distinct lines. Reserving the iterator's upper
        // bound would allocate for the whole map even when zoomed into one corner.
        let along = to - from;
        let length = along.length();
        let pixel = self.pixel;
        // Even a brush much smaller than a pixel should leave a dot.
        let (direction, from, to) = if length < pixel {
            (
                egui::vec2(1.0, 0.0),
                from - egui::vec2(pixel / 2.0, 0.0),
                from + egui::vec2(pixel / 2.0, 0.0),
            )
        } else {
            (along / length, from, to)
        };
        let normal = egui::vec2(-direction.y, direction.x);
        let fade = normal * (self.core + pixel);
        if self.core == 0.0 {
            self.mesh.vertices.reserve(6);
            let [a, b, c] = self.hairline_end(from, fade);
            let [d, e, f] = self.hairline_end(to, fade);
            self.mesh
                .indices
                .extend([a, b, d, b, e, d, b, c, e, c, f, e]);
        } else {
            let inner = normal * self.core;
            let base = self.mesh.vertices.len() as u32;
            let clear = Color32::TRANSPARENT;
            self.mesh.vertices.extend([
                vertex(from + fade, clear),
                vertex(from + inner, self.ink),
                vertex(from - inner, self.ink),
                vertex(from - fade, clear),
                vertex(to + fade, clear),
                vertex(to + inner, self.ink),
                vertex(to - inner, self.ink),
                vertex(to - fade, clear),
            ]);
            self.mesh
                .indices
                .extend([0, 1, 4, 1, 5, 4, 1, 2, 5, 2, 6, 5, 2, 3, 6, 3, 7, 6].map(|i| base + i));
        }
    }

    /// Keep the fade unique to this edge's normal. Share the bright middle only
    /// on an exact match, so the triangle stream is unchanged even on a cache hit.
    fn hairline_end(&mut self, pos: Pos2, fade: egui::Vec2) -> [u32; 3] {
        let hash =
            pos.x.to_bits().wrapping_mul(0x9e37_79b9) ^ pos.y.to_bits().wrapping_mul(0x85eb_ca6b);
        let slot = &mut self.centers[(hash >> 27) as usize];
        let vertices = &mut self.mesh.vertices;
        let a = vertices.len() as u32;
        vertices.push(vertex(pos + fade, Color32::TRANSPARENT));
        let center = match *slot {
            Some(id) if vertices[id.get() as usize] == vertex(pos, self.ink) => id.get(),
            _ => {
                let id = a + 1;
                vertices.push(vertex(pos, self.ink));
                *slot = std::num::NonZeroU32::new(id);
                id
            }
        };
        let b = vertices.len() as u32;
        vertices.push(vertex(pos - fade, Color32::TRANSPARENT));
        [a, center, b]
    }
}

fn vertex(pos: Pos2, color: Color32) -> egui::epaint::Vertex {
    egui::epaint::Vertex {
        pos,
        uv: egui::epaint::WHITE_UV,
        color,
    }
}

enum Captured {
    Shapes(Vec<Shape>),
    Lines(egui::Mesh),
}

impl Capture {
    fn shapes(&mut self) -> &mut Vec<Shape> {
        if !matches!(self.layers.last(), Some(Captured::Shapes(_))) {
            self.spare.pop_front();
            self.layers.push(Captured::Shapes(Vec::new()));
        }
        match self.layers.last_mut() {
            Some(Captured::Shapes(shapes)) => shapes,
            _ => unreachable!("just pushed"),
        }
    }

    fn lines(&mut self, ppp: f32, width: f32, color: Color32) -> LineBatch<'_> {
        if !matches!(self.layers.last(), Some(Captured::Lines(_))) {
            let mesh = self.spare.pop_front().unwrap_or_default();
            self.layers.push(Captured::Lines(mesh));
            self.run.seen.iter_mut().for_each(Seen::clear);
            self.run.centers.fill(None);
        }
        let Some(Captured::Lines(mesh)) = self.layers.last_mut() else {
            unreachable!("just pushed");
        };
        let pixel = 1.0 / ppp;
        // A subpixel stroke is one pixel wide and fainter, as in egui.
        let (core, ink) = if width < pixel {
            (0.0, color.gamma_multiply(width / pixel))
        } else {
            ((width - pixel) / 2.0, color)
        };
        let style =
            (u64::from(u32::from_le_bytes(color.to_array())) << 32) | u64::from(width.to_bits());
        let LineRun { seen, centers } = &mut self.run;
        let at = seen.iter().position(|s| s.style == style);
        let at = at.unwrap_or_else(|| {
            seen.push(Seen {
                style,
                ..Default::default()
            });
            seen.len() - 1
        });
        LineBatch {
            mesh,
            seen: &mut seen[at],
            centers,
            ppp,
            pixel,
            core,
            ink,
        }
    }

    /// An empty capture that draws into the buffers of `before`, the picture it replaces.
    pub fn reusing(before: Vec<std::sync::Arc<egui::Mesh>>) -> Self {
        let emptied = |mesh: std::sync::Arc<egui::Mesh>| {
            // Still shared only if a frame that showed it is not over.
            let mut mesh = std::sync::Arc::into_inner(mesh).unwrap_or_default();
            // Not the room a much larger picture needed.
            let keep = 2 * mesh.vertices.len();
            mesh.vertices.shrink_to(keep);
            mesh.indices.shrink_to(2 * keep);
            // `Mesh::clear` would give the vertex buffer back.
            mesh.vertices.clear();
            mesh.indices.clear();
            mesh
        };
        Self {
            spare: before.into_iter().map(emptied).collect(),
            ..Default::default()
        }
    }

    /// An empty capture that records everything as shapes.
    pub fn of_shapes() -> Self {
        Self {
            shapes_only: true,
            ..Default::default()
        }
    }

    /// Everything a capture [of shapes](Self::of_shapes) recorded: untextured meshes,
    /// tessellated by egui clipped to `clip`, and the shapes drawn from the font's texture
    /// as they are, since tessellated they hold only while it does not grow.
    pub fn into_picture(
        self,
        ctx: &egui::Context,
        clip: Rect,
        pixels_per_point: f32,
    ) -> (Vec<egui::Mesh>, Vec<egui::epaint::ClippedShape>) {
        let mut textured = Vec::new();
        let mut clipped = Vec::new();
        for layer in self.layers {
            let Captured::Shapes(shapes) = layer else {
                continue;
            };
            for shape in shapes {
                let from_texture =
                    matches!(shape, Shape::Text(_) | Shape::Circle(_) | Shape::Mesh(_));
                let list = if from_texture {
                    &mut textured
                } else {
                    &mut clipped
                };
                list.push(egui::epaint::ClippedShape {
                    clip_rect: clip,
                    shape,
                    transform_after_tessellation: egui::emath::TSTransform::IDENTITY,
                });
            }
        }
        let meshes = ctx
            .tessellate(clipped, pixels_per_point)
            .into_iter()
            .filter_map(|primitive| match primitive.primitive {
                egui::epaint::Primitive::Mesh(mesh) => (!mesh.is_empty()).then_some(mesh),
                egui::epaint::Primitive::Callback(_) => None,
            })
            .collect();
        (meshes, textured)
    }

    /// Everything recorded, as meshes ready to paint in order: the shapes tessellated by
    /// egui clipped to `clip`, the segments as they are. Then which of the meshes are
    /// segments, and so have no texture.
    pub fn into_meshes(
        self,
        ctx: &egui::Context,
        clip: Rect,
        pixels_per_point: f32,
    ) -> (Vec<std::sync::Arc<egui::Mesh>>, Vec<usize>) {
        // Release the potentially large duplicate table before tessellating shapes.
        drop(self.run);
        let (mut out, mut lines) = (Vec::new(), Vec::new());
        for layer in self.layers {
            match layer {
                Captured::Shapes(shapes) => {
                    let clipped = shapes
                        .into_iter()
                        .map(|shape| egui::epaint::ClippedShape {
                            clip_rect: clip,
                            shape,
                            transform_after_tessellation: egui::emath::TSTransform::IDENTITY,
                        })
                        .collect();
                    for primitive in ctx.tessellate(clipped, pixels_per_point) {
                        if let egui::epaint::Primitive::Mesh(mesh) = primitive.primitive {
                            if !mesh.is_empty() {
                                out.push(std::sync::Arc::new(mesh));
                            }
                        }
                    }
                }
                Captured::Lines(mesh) => {
                    if !mesh.is_empty() {
                        lines.push(out.len());
                        out.push(std::sync::Arc::new(mesh));
                    }
                }
            }
        }
        (out, lines)
    }
}

/// The UV panel draws one tiled material. Keep just its current upload.
struct UvTexture {
    key: String,
    size: [u32; 2],
    texture: egui::TextureHandle,
}

#[derive(Default)]
pub(crate) struct UvTextureCache {
    version: [u64; 2],
    tile: Option<UvTexture>,
}

/// An egui painter seen as a [`Canvas`], with the origin at `rect`'s top left.
pub struct EguiCanvas<'a> {
    painter: &'a egui::Painter,
    tiles: Option<&'a mut UvTextureCache>,
    /// Where the drawing goes instead of the painter, for a picture kept between frames.
    capture: Option<std::cell::RefCell<Capture>>,
    /// Physical pixels per point, for the segments a capture tessellates itself.
    pixels_per_point: f32,
    state: State,
    stack: Vec<State>,
    /// The sub-paths, each with whether it is closed.
    paths: Vec<(Points, bool)>,
    current: Option<(f64, f64)>,
    /// The shapes and dashes of the stroke being drawn, kept for the next one.
    strokes: Vec<Shape>,
    dashes: Vec<Points>,
}

impl<'a> EguiCanvas<'a> {
    /// A canvas over `rect` of the painter.
    pub fn new(painter: &'a egui::Painter, rect: Rect) -> Self {
        Self {
            painter,
            tiles: None,
            capture: None,
            pixels_per_point: painter.ctx().pixels_per_point(),
            state: State {
                scale: (1.0, 1.0),
                offset: (f64::from(rect.min.x), f64::from(rect.min.y)),
                color: Color32::BLACK,
                width: 2.0,
                dash: None,
                cap: LineCap::Butt,
                join: LineJoin::Miter,
                fill_rule: FillRule::Winding,
                clip: rect.intersect(painter.clip_rect()),
                bold: false,
            },
            stack: Vec::new(),
            paths: Vec::new(),
            current: None,
            strokes: Vec::new(),
            dashes: Vec::new(),
        }
    }

    /// Invalidate uploads on document or material changes even if the name,
    /// dimensions and memory address are reused by the loader.
    pub(crate) fn for_uv(
        painter: &'a egui::Painter,
        rect: Rect,
        tiles: &'a mut UvTextureCache,
        version: [u64; 2],
    ) -> Self {
        if tiles.version != version {
            tiles.tile = None;
            tiles.version = version;
        }
        let mut canvas = Self::new(painter, rect);
        canvas.tiles = Some(tiles);
        canvas
    }

    /// A canvas over `rect` that records what is drawn instead of painting it; see
    /// [`EguiCanvas::into_capture`].
    pub fn capturing(painter: &'a egui::Painter, rect: Rect, into: Capture) -> Self {
        let mut canvas = Self::new(painter, rect);
        canvas.capture = Some(std::cell::RefCell::new(into));
        canvas
    }

    /// What a capturing canvas recorded.
    pub fn into_capture(self) -> Capture {
        self.capture
            .map(std::cell::RefCell::into_inner)
            .unwrap_or_default()
    }

    /// Paints `shapes`, or records them when capturing.
    fn emit(&self, shapes: impl Iterator<Item = Shape>) {
        match &self.capture {
            Some(capture) => capture.borrow_mut().shapes().extend(shapes),
            None => self.painter().extend(shapes),
        }
    }

    fn emit_one(&self, shape: Shape) {
        match &self.capture {
            Some(capture) => capture.borrow_mut().shapes().push(shape),
            None => {
                self.painter().add(shape);
            }
        }
    }

    /// Tessellate a run of thin lines directly. Check eligibility before pulling
    /// anything from the iterator so the caller can still fall back to paths.
    fn capture_segments(&self, mut points: impl Iterator<Item = (Pos2, Pos2)>, width: f32) -> bool {
        let Some(capture) = &self.capture else {
            return false;
        };
        // Wide enough for the edges of the selection on a screen of two pixels a point.
        // egui would also fade the ends, which shows on a wide line only.
        if width > 4.5 * (1.0 / self.pixels_per_point) || capture.borrow().shapes_only {
            return false;
        }
        // An entirely culled batch must not break up a run of ordinary shapes.
        let Some((from, to)) = points.next() else {
            return true;
        };
        let mut capture = capture.borrow_mut();
        let mut lines = capture.lines(self.pixels_per_point, width, self.state.color);
        lines.push(from, to);
        for (from, to) in points {
            lines.push(from, to);
        }
        true
    }

    fn map(&self, x: f64, y: f64) -> Pos2 {
        Pos2::new(
            (x * self.state.scale.0 + self.state.offset.0) as f32,
            (y * self.state.scale.1 + self.state.offset.1) as f32,
        )
    }

    fn unmap(&self, p: Pos2) -> (f64, f64) {
        (
            (f64::from(p.x) - self.state.offset.0) / self.state.scale.0,
            (f64::from(p.y) - self.state.offset.1) / self.state.scale.1,
        )
    }

    fn mean_scale(&self) -> f64 {
        (self.state.scale.0.abs() + self.state.scale.1.abs()) / 2.0
    }

    fn push_point(&mut self, x: f64, y: f64) {
        let p = self.map(x, y);
        match self.paths.last_mut() {
            Some((points, false)) if self.current.is_some() => points.push(p),
            _ => self.paths.push((sub_path(p), false)),
        }
        self.current = Some((x, y));
    }

    fn arc_to(&mut self, xc: f64, yc: f64, radius: f64, a1: f64, a2: f64, positive: bool) {
        let points = editor_core::canvas::arc_points(xc, yc, radius, a1, a2, positive);
        let count = points.len();
        for (i, (x, y)) in points.enumerate() {
            if i == 0 && self.current.is_none() {
                self.paths.push((sub_path(self.map(x, y)), false));
                self.current = Some((x, y));
            } else {
                self.push_point(x, y);
            }
            if i == 0 {
                if let Some((path, _)) = self.paths.last_mut() {
                    // One more for closing it.
                    path.reserve(count);
                }
            }
        }
    }

    /// Strokes `paths`, adding the shapes to the painter in one go: a flat view strokes
    /// tens of thousands of edges, and adding them one at a time took the context's lock
    /// for each.
    fn stroke_paths(&mut self, paths: impl Iterator<Item = (Points, bool)>) {
        let scale = self.mean_scale();
        let dash = self.state.dash.as_ref().map(|(pattern, offset)| {
            let pattern: Pattern = pattern.iter().map(|d| (d * scale) as f32).collect();
            (pattern, (offset * scale) as f32)
        });
        let mut out = std::mem::take(&mut self.strokes);
        let mut pieces = std::mem::take(&mut self.dashes);
        for (mut points, closed) in paths {
            if points.len() < 2 {
                continue;
            }
            match &dash {
                Some((pattern, offset)) => {
                    if closed {
                        points.push(points[0]);
                    }
                    dash_polyline(&points, pattern, *offset, &mut pieces);
                    for piece in pieces.drain(..) {
                        self.stroke_polyline(&mut out, piece, false);
                    }
                }
                None => self.stroke_polyline(&mut out, points, closed),
            }
        }
        if !out.is_empty() {
            self.emit(out.drain(..));
        }
        self.strokes = out;
        self.dashes = pieces;
    }

    fn painter(&self) -> egui::Painter {
        self.painter.with_clip_rect(self.state.clip)
    }

    fn stroke_width(&self) -> f32 {
        (self.state.width * self.mean_scale()) as f32
    }

    fn font(&self, size: f64) -> egui::FontId {
        if self.state.bold {
            let bold = crate::theme::bold();
            // The bold family exists once the theme has loaded its fonts; plain text
            // stands in before that.
            let loaded = self
                .painter
                .ctx()
                .fonts(|f| f.definitions().families.contains_key(&bold));
            if loaded {
                return egui::FontId::new(size as f32, bold);
            }
        }
        egui::FontId::proportional(size as f32)
    }

    fn galley(&self, text: &str, size: f64) -> std::sync::Arc<egui::Galley> {
        self.painter
            .layout_no_wrap(text.to_string(), self.font(size), self.state.color)
    }

    /// One stroked polyline with the state's caps and joins.
    fn stroke_polyline(&self, out: &mut Vec<Shape>, mut points: Points, closed: bool) {
        let width = self.stroke_width();
        let stroke = Stroke::new(width, self.state.color);
        let half = width / 2.0;
        if points.len() < 2 {
            return;
        }
        if !closed && self.state.cap == LineCap::Square {
            let n = points.len();
            for (end, next) in [(0, 1), (n - 1, n - 2)] {
                let direction = (points[end] - points[next]).normalized();
                if direction.is_finite() {
                    points[end] += direction * half;
                }
            }
        }
        if closed {
            points.push(points[0]);
        }
        let round = |out: &mut Vec<Shape>, at: Pos2| {
            out.push(Shape::circle_filled(at, half, self.state.color))
        };
        if half > 0.75 {
            if self.state.join == LineJoin::Round {
                let interior = if closed {
                    0..points.len() - 1
                } else {
                    1..points.len() - 1
                };
                for i in interior {
                    round(out, points[i]);
                }
            }
            if !closed && self.state.cap == LineCap::Round {
                round(out, points[0]);
                round(out, points[points.len() - 1]);
            }
        }
        // A single segment -- every edge the flat views stroke -- needs no list of its own.
        if let [from, to] = points[..] {
            if self.capture_segments(std::iter::once((from, to)), width) {
                return;
            }
            out.push(Shape::line_segment([from, to], stroke));
        } else {
            out.push(Shape::line(points.into_vec(), stroke));
        }
    }
}

/// The points of a sub-path. The lines, dashes and boxes the flat views draw by the
/// thousand in every frame fit without an allocation.
type Points = smallvec::SmallVec<[Pos2; 5]>;

/// The lengths of a dash pattern.
type Pattern = smallvec::SmallVec<[f32; 8]>;

/// A new sub-path starting at `p`.
fn sub_path(p: Pos2) -> Points {
    smallvec::smallvec![p]
}

/// How far below the top of a laid-out line its baseline sits.
fn baseline(galley: &egui::Galley) -> f32 {
    galley
        .rows
        .first()
        .and_then(|row| row.row.glyphs.first().map(|glyph| row.pos.y + glyph.pos.y))
        .unwrap_or(galley.size().y * 0.8)
}

impl Canvas for EguiCanvas<'_> {
    fn save(&mut self) {
        self.stack.push(self.state.clone());
    }
    fn restore(&mut self) {
        if let Some(state) = self.stack.pop() {
            self.state = state;
        }
    }
    fn translate(&mut self, x: f64, y: f64) {
        self.state.offset.0 += x * self.state.scale.0;
        self.state.offset.1 += y * self.state.scale.1;
    }
    fn scale(&mut self, x: f64, y: f64) {
        self.state.scale.0 *= x;
        self.state.scale.1 *= y;
    }
    fn new_path(&mut self) {
        self.paths.clear();
        self.current = None;
    }
    fn new_sub_path(&mut self) {
        self.current = None;
    }
    fn move_to(&mut self, x: f64, y: f64) {
        self.paths.push((sub_path(self.map(x, y)), false));
        self.current = Some((x, y));
    }
    fn line_to(&mut self, x: f64, y: f64) {
        if self.current.is_none() {
            self.move_to(x, y);
        } else {
            self.push_point(x, y);
        }
    }
    fn arc(&mut self, xc: f64, yc: f64, radius: f64, angle1: f64, angle2: f64) {
        self.arc_to(xc, yc, radius, angle1, angle2, true);
    }
    fn arc_negative(&mut self, xc: f64, yc: f64, radius: f64, angle1: f64, angle2: f64) {
        self.arc_to(xc, yc, radius, angle1, angle2, false);
    }
    fn rectangle(&mut self, x: f64, y: f64, width: f64, height: f64) {
        self.move_to(x, y);
        self.line_to(x + width, y);
        self.line_to(x + width, y + height);
        self.line_to(x, y + height);
        self.close_path();
    }
    fn close_path(&mut self) {
        if let Some((points, closed)) = self.paths.last_mut() {
            *closed = true;
            let start = points.first().copied();
            self.current = start.map(|p| self.unmap(p));
        }
    }
    fn set_source_rgba(&mut self, r: f64, g: f64, b: f64, a: f64) {
        let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        self.state.color = Color32::from_rgba_unmultiplied(byte(r), byte(g), byte(b), byte(a));
    }
    fn set_line_width(&mut self, width: f64) {
        self.state.width = width;
    }
    fn set_dash(&mut self, dashes: &[f64], offset: f64) {
        // Cairo turns off dashing for an empty pattern and refuses one that is all zero
        // or has a negative length.
        let usable = !dashes.is_empty()
            && dashes.iter().all(|d| *d >= 0.0 && d.is_finite())
            && dashes.iter().any(|d| *d > 0.0);
        self.state.dash =
            usable.then(|| (dashes.into(), if offset.is_finite() { offset } else { 0.0 }));
    }
    fn set_line_cap(&mut self, cap: LineCap) {
        self.state.cap = cap;
    }
    fn set_line_join(&mut self, join: LineJoin) {
        self.state.join = join;
    }
    fn set_fill_rule(&mut self, rule: FillRule) {
        self.state.fill_rule = rule;
    }
    fn stroke_preserve(&mut self) {
        let paths = std::mem::take(&mut self.paths);
        self.stroke_paths(paths.iter().cloned());
        self.paths = paths;
    }
    fn stroke_segments(
        &mut self,
        segments: &mut dyn Iterator<Item = (geometry_math::vec::Vec2d, geometry_math::vec::Vec2d)>,
    ) {
        let width = self.stroke_width();
        if self.paths.is_empty()
            && self.state.dash.is_none()
            && self.state.cap == LineCap::Butt
            && self.capture_segments(
                (&mut *segments)
                    .map(|(from, to)| (self.map(from.x(), from.y()), self.map(to.x(), to.y()))),
                width,
            )
        {
            self.new_path();
        } else {
            for (from, to) in segments {
                self.move_to(from.x(), from.y());
                self.line_to(to.x(), to.y());
            }
            self.stroke();
        }
    }
    fn stroke(&mut self) {
        // The path is not kept, so it is handed over rather than copied.
        let mut paths = std::mem::take(&mut self.paths);
        self.stroke_paths(paths.drain(..));
        self.paths = paths;
        self.new_path();
    }
    fn fill_preserve(&mut self) {
        let rings: Vec<&[Pos2]> = self
            .paths
            .iter()
            .map(|(points, _)| points.as_slice())
            .filter(|p| p.len() >= 3)
            .collect();
        if rings.is_empty() {
            return;
        }
        let color = self.state.color;
        if rings.len() == 1 && is_convex(rings[0]) {
            self.emit_one(Shape::convex_polygon(
                rings[0].to_vec(),
                color,
                Stroke::NONE,
            ));
            return;
        }
        self.emit_one(Shape::mesh(fill_mesh(&rings, self.state.fill_rule, color)));
        // The mesh has hard edges; an opaque fill gets them smoothed by a hairline of its
        // own colour, which the feathered line draws anti-aliased.
        if color.a() == 255 {
            for ring in rings {
                let mut points = ring.to_vec();
                points.push(ring[0]);
                self.emit_one(Shape::line(points, Stroke::new(0.6, color)));
            }
        }
    }
    fn rimmed_disc(&mut self, x: f64, y: f64, radius: f64, fill: [f64; 3], rim: [f64; 3]) {
        // Two discs, which egui has ready in its texture; a ring would be drawn point by
        // point, and a map has tens of thousands of handles.
        let (at, scale) = (self.map(x, y), self.mean_scale());
        for (radius, [r, g, b]) in [(radius + 0.5, rim), (radius - 0.5, fill)] {
            self.set_source_rgb(r, g, b);
            let radius = (radius.max(0.0) * scale) as f32;
            self.emit_one(Shape::circle_filled(at, radius, self.state.color));
        }
        self.new_path();
    }
    fn paint(&mut self) {
        self.emit_one(Shape::rect_filled(self.state.clip, 0.0, self.state.color));
    }
    fn clip(&mut self) {
        let mut bounds = Rect::NOTHING;
        for (points, _) in &self.paths {
            for p in points {
                bounds.extend_with(*p);
            }
        }
        // Exact for a single axis-aligned rectangle, which is every clip the core makes;
        // any other shape clips to its bounds, the nearest egui's rectangle clip comes.
        self.state.clip = self.state.clip.intersect(bounds);
        self.new_path();
    }
    fn paint_tiled_image(
        &mut self,
        key: &str,
        width: u32,
        height: u32,
        pixels: &[u8],
        origin: (f64, f64),
        scale: f64,
    ) {
        self.paint_tiled_image_affine(
            key,
            width,
            height,
            pixels,
            origin,
            [[scale, 0.0], [0.0, scale]],
        );
    }
    fn paint_tiled_image_affine(
        &mut self,
        key: &str,
        width: u32,
        height: u32,
        pixels: &[u8],
        origin: (f64, f64),
        axes: [[f64; 2]; 2],
    ) {
        let Some(inverse) = editor_core::uv_view::invert_2x2(axes) else {
            return;
        };
        if width == 0
            || height == 0
            || (width as usize)
                .checked_mul(height as usize)
                .and_then(|n| n.checked_mul(4))
                != Some(pixels.len())
        {
            return;
        }
        let mut transient = UvTextureCache::default();
        let cache = self.tiles.as_deref_mut().unwrap_or(&mut transient);
        if cache
            .tile
            .as_ref()
            .is_none_or(|t| t.key != key || t.size != [width, height])
        {
            let image =
                egui::ColorImage::from_rgba_unmultiplied([width as usize, height as usize], pixels);
            let options = egui::TextureOptions {
                magnification: egui::TextureFilter::Nearest,
                minification: egui::TextureFilter::Nearest,
                wrap_mode: egui::TextureWrapMode::Repeat,
                ..Default::default()
            };
            cache.tile = Some(UvTexture {
                key: key.to_owned(),
                size: [width, height],
                texture: self.painter.ctx().load_texture(key, image, options),
            });
        }
        let texture = &cache.tile.as_ref().unwrap().texture;
        let clip = self.state.clip;
        let mut mesh = egui::Mesh::with_texture(texture.id());
        for pos in [
            clip.left_top(),
            clip.right_top(),
            clip.right_bottom(),
            clip.left_bottom(),
        ] {
            let (x, y) = self.unmap(pos);
            let (x, y) = (x - origin.0, y - origin.1);
            let u = (inverse[0][0] * x + inverse[0][1] * y) / f64::from(width);
            let v = (inverse[1][0] * x + inverse[1][1] * y) / f64::from(height);
            mesh.vertices.push(egui::epaint::Vertex {
                pos,
                uv: Pos2::new(u as f32, v as f32),
                color: Color32::WHITE,
            });
        }
        mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
        self.emit_one(Shape::mesh(mesh));
    }
    fn clip_extents(&mut self) -> Option<(f64, f64, f64, f64)> {
        let (x0, y0) = self.unmap(self.state.clip.min);
        let (x1, y1) = self.unmap(self.state.clip.max);
        Some((x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)))
    }
    fn set_font_bold(&mut self, bold: bool) {
        self.state.bold = bold;
    }
    fn show_text(&mut self, text: &str, size: f64) {
        let Some((x, y)) = self.current else { return };
        let galley = self.galley(text, size * self.state.scale.1.abs());
        let at = self.map(x, y) - egui::vec2(0.0, baseline(&galley));
        let width = galley.size().x;
        self.emit_one(Shape::galley(at, galley, self.state.color));
        self.current = Some((x + f64::from(width) / self.state.scale.0, y));
        self.paths.clear();
    }
    fn show_text_outlined(&mut self, text: &str, size: f64, outline: [f64; 4], width: f64) {
        let Some((x, y)) = self.current else { return };
        let fill = self.state.color;
        self.set_source_rgba(outline[0], outline[1], outline[2], outline[3]);
        let halo = self.galley(text, size * self.state.scale.1.abs());
        let at = self.map(x, y) - egui::vec2(0.0, baseline(&halo));
        // Cairo strokes the glyph outlines `width` wide, so the halo reaches half of that
        // beyond every edge. Copies of the glyphs stamped round a circle of that radius,
        // and round a smaller one to fill the gaps, give the same band.
        for offset in halo_offsets((width * self.mean_scale() / 2.0) as f32) {
            self.emit_one(Shape::galley(at + offset, halo.clone(), self.state.color));
        }
        self.state.color = fill;
        self.show_text(text, size);
    }
    fn text_extents(&mut self, text: &str, size: f64) -> TextExtents {
        let galley = self.galley(text, size);
        let logical = galley.size();
        let base = f64::from(baseline(&galley));
        // The ink is where the glyphs' meshes are, relative to the layout's top left;
        // blank text has none, as Cairo reports.
        let ink = galley.mesh_bounds;
        let (x_bearing, y_bearing, width, height) = if ink.is_positive() {
            (
                f64::from(ink.min.x),
                f64::from(ink.min.y) - base,
                f64::from(ink.width()),
                f64::from(ink.height()),
            )
        } else {
            (0.0, 0.0, 0.0, 0.0)
        };
        TextExtents {
            x_bearing,
            y_bearing,
            width,
            height,
            x_advance: f64::from(logical.x),
            line_height: f64::from(logical.y),
            baseline: base,
        }
    }
}

/// Where to stamp halo copies of text for an outline reaching `reach` pixels: sixteen
/// directions on the full radius, and eight on half of it when the band is wide enough to
/// show a gap.
fn halo_offsets(reach: f32) -> smallvec::SmallVec<[egui::Vec2; 24]> {
    let reach = reach.max(0.5);
    let ring = |radius: f32, count: usize| {
        (0..count).map(move |i| {
            let angle = std::f32::consts::TAU * i as f32 / count as f32;
            egui::vec2(angle.cos(), angle.sin()) * radius
        })
    };
    let mut offsets: smallvec::SmallVec<[egui::Vec2; 24]> = ring(reach, 16).collect();
    if reach > 1.0 {
        offsets.extend(ring(reach / 2.0, 8));
    }
    offsets
}

/// Cuts a polyline into the pieces a dash pattern keeps on, Cairo's way: the pattern
/// repeats (an odd-length one is read twice, on and off swapping), and starts `offset`
/// into itself. The pieces go in `pieces`, cleared first.
pub(crate) fn dash_polyline(
    points: &[Pos2],
    pattern: &[f32],
    offset: f32,
    pieces: &mut Vec<Points>,
) {
    pieces.clear();
    let mut pattern: Pattern = pattern.iter().map(|d| d.max(0.0)).collect();
    if pattern.len() % 2 == 1 {
        let once = pattern.clone();
        pattern.extend(once);
    }
    let period: f32 = pattern.iter().sum();
    if pattern.is_empty() || !period.is_finite() || period <= 1e-4 || points.len() < 2 {
        pieces.push(points.into());
        return;
    }
    // Where in the pattern the line starts.
    let mut index = 0;
    let mut left = pattern[0];
    let mut skip = offset.rem_euclid(period);
    while skip > 0.0 {
        if skip >= left {
            skip -= left;
            index = (index + 1) % pattern.len();
            left = pattern[index];
        } else {
            left -= skip;
            skip = 0.0;
        }
    }
    let mut piece = Points::new();
    let on = |index: usize| index.is_multiple_of(2);
    if on(index) {
        piece.push(points[0]);
    }
    for pair in points.windows(2) {
        let (mut from, to) = (pair[0], pair[1]);
        let mut length = from.distance(to);
        // Very large projected coordinates can make subtracting a dash
        // smaller than one ULP a no-op. Bound the work on a single path.
        if !length.is_finite() {
            pieces.clear();
            return;
        }
        if length / period * pattern.len() as f32 > 65_536.0 {
            pieces.clear();
            pieces.push(points.into());
            return;
        }
        while length > 0.0 {
            if left > length {
                left -= length;
                if on(index) {
                    piece.push(to);
                }
                length = 0.0;
            } else {
                let at = from + (to - from) * (left / length);
                if on(index) {
                    piece.push(at);
                    if piece.len() >= 2 {
                        pieces.push(std::mem::take(&mut piece));
                    } else {
                        piece.clear();
                    }
                } else {
                    piece.push(at);
                }
                if left > 0.0 && length - left == length || pieces.len() >= 65_536 {
                    pieces.clear();
                    pieces.push(points.into());
                    return;
                }
                length -= left;
                from = at;
                index = (index + 1) % pattern.len();
                left = pattern[index];
            }
        }
    }
    if on(index) && piece.len() >= 2 {
        pieces.push(piece);
    }
}

/// A mesh covering what `rings` enclose under `rule`, built from the trapezoids between
/// consecutive edge crossings on every band of the scanline sweep. Handles holes,
/// several outlines and self-crossing rings alike.
pub(crate) fn fill_mesh(rings: &[&[Pos2]], rule: FillRule, color: Color32) -> egui::Mesh {
    struct Edge {
        top: Pos2,
        bottom: Pos2,
        winding: i32,
    }
    impl Edge {
        fn x_at(&self, y: f32) -> f32 {
            let span = self.bottom.y - self.top.y;
            self.top.x + (self.bottom.x - self.top.x) * ((y - self.top.y) / span)
        }
    }
    let mut edges = Vec::new();
    for ring in rings {
        for i in 0..ring.len() {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            if !(a.is_finite() && b.is_finite()) || (a.y - b.y).abs() < 1e-6 {
                continue;
            }
            let (top, bottom, winding) = if a.y < b.y { (a, b, 1) } else { (b, a, -1) };
            edges.push(Edge {
                top,
                bottom,
                winding,
            });
        }
    }
    // The bands run between every vertex height and every height where two edges cross,
    // so inside a band the edges keep their order.
    let mut ys: Vec<f32> = edges.iter().flat_map(|e| [e.top.y, e.bottom.y]).collect();
    if edges.len() <= 1500 {
        for i in 0..edges.len() {
            for j in i + 1..edges.len() {
                let (p, q) = (&edges[i], &edges[j]);
                let low = p.top.y.max(q.top.y);
                let high = p.bottom.y.min(q.bottom.y);
                if high - low <= 1e-4 {
                    continue;
                }
                let (d0, d1) = (p.x_at(low) - q.x_at(low), p.x_at(high) - q.x_at(high));
                if d0 * d1 < 0.0 {
                    ys.push(low + (high - low) * (d0 / (d0 - d1)));
                }
            }
        }
    }
    ys.sort_by(f32::total_cmp);
    ys.dedup_by(|a, b| (*a - *b).abs() < 1e-4);
    edges.sort_by(|a, b| a.top.y.total_cmp(&b.top.y));

    let mut mesh = egui::Mesh::default();
    let mut active: Vec<usize> = Vec::new();
    let mut next = 0;
    let mut crossings: Vec<(f32, f32, f32, i32)> = Vec::new();
    for band in ys.windows(2) {
        let (y0, y1) = (band[0], band[1]);
        if y1 - y0 < 1e-4 {
            continue;
        }
        let middle = (y0 + y1) / 2.0;
        while next < edges.len() && edges[next].top.y < middle {
            active.push(next);
            next += 1;
        }
        active.retain(|&i| edges[i].bottom.y > middle);
        crossings.clear();
        crossings.extend(active.iter().map(|&i| {
            let e = &edges[i];
            (e.x_at(middle), e.x_at(y0), e.x_at(y1), e.winding)
        }));
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut winding = 0;
        let mut left: Option<(f32, f32)> = None;
        for &(_, x0, x1, w) in &crossings {
            winding += w;
            let inside = match rule {
                FillRule::Winding => winding != 0,
                FillRule::EvenOdd => winding % 2 != 0,
            };
            match (inside, left) {
                (true, None) => left = Some((x0, x1)),
                (false, Some((l0, l1))) => {
                    let base = mesh.vertices.len() as u32;
                    for p in [
                        Pos2::new(l0, y0),
                        Pos2::new(x0, y0),
                        Pos2::new(x1, y1),
                        Pos2::new(l1, y1),
                    ] {
                        mesh.colored_vertex(p, color);
                    }
                    mesh.add_triangle(base, base + 1, base + 2);
                    mesh.add_triangle(base, base + 2, base + 3);
                    left = None;
                }
                _ => {}
            }
        }
    }
    mesh
}

#[cfg(test)]
fn cross(o: Pos2, a: Pos2, b: Pos2) -> f32 {
    (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x)
}

fn is_convex(points: &[Pos2]) -> bool {
    let points = if points.len() > 1 && points.first() == points.last() {
        &points[..points.len() - 1]
    } else {
        points
    };
    let n = points.len();
    if n < 3 {
        return false;
    }
    let mut sign = 0.0f32;
    // Equal turn signs alone admit stars and rings wound twice. For a convex
    // ring the direction of its edges makes one turn, crossing the boundary
    // between the two angular half-planes exactly twice, in either orientation.
    let upper = |v: egui::Vec2| v.y > 0.0 || (v.y == 0.0 && v.x >= 0.0);
    let mut transitions = 0;
    for i in 0..n {
        let a = points[(i + 1) % n] - points[i];
        let b = points[(i + 2) % n] - points[(i + 1) % n];
        if a == egui::Vec2::ZERO || !a.is_finite() {
            return false;
        }
        if upper(a) != upper(b) {
            transitions += 1;
        }
        let turn = a.x * b.y - a.y * b.x;
        if !turn.is_finite() || (turn == 0.0 && a.dot(b) < 0.0) {
            return false;
        }
        if turn != 0.0 {
            if sign == 0.0 {
                sign = turn.signum();
            } else if sign != turn.signum() {
                return false;
            }
        }
    }
    sign != 0.0 && transitions == 2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dashed(points: &[Pos2], pattern: &[f32], offset: f32) -> Vec<Points> {
        // What an earlier line left behind does not matter.
        let mut pieces = vec![Points::new()];
        dash_polyline(points, pattern, offset, &mut pieces);
        pieces
    }

    #[test]
    fn affine_texture_mesh_maps_all_four_clip_corners_after_rotation_and_shear() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 300.0))),
                ..Default::default()
            },
            |ui| {
                let painter = ui.painter().clone();
                let mut canvas = EguiCanvas::new(
                    &painter,
                    Rect::from_min_size(egui::pos2(20.0, 10.0), egui::vec2(160.0, 120.0)),
                );
                canvas.translate(3.0, 7.0);
                canvas.scale(1.5, 0.75);
                canvas.paint_tiled_image_affine(
                    "affine-test",
                    2,
                    2,
                    &[255; 16],
                    (11.0, -7.0),
                    [[1.2, 0.3], [-0.4, 2.0]],
                );
            },
        );
        let mesh = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Mesh(mesh) if mesh.vertices.len() == 4 => Some(mesh),
                _ => None,
            })
            .expect("texture quad");
        for v in &mesh.vertices {
            let (u, w) = (f64::from(v.uv.x) * 2.0, f64::from(v.uv.y) * 2.0);
            let x = 23.0 + (11.0 + 1.2 * u + 0.3 * w) * 1.5;
            let y = 17.0 + (-7.0 - 0.4 * u + 2.0 * w) * 0.75;
            assert!(
                (x - f64::from(v.pos.x)).abs() < 0.0001 && (y - f64::from(v.pos.y)).abs() < 0.0001
            );
        }
        output.textures_delta.clear();
    }

    /// Whether a point is covered by one of the mesh's triangles.
    fn covered(mesh: &egui::Mesh, p: Pos2) -> bool {
        mesh.indices.chunks(3).any(|t| {
            let [a, b, c] = [0, 1, 2].map(|i| mesh.vertices[t[i] as usize].pos);
            let (d1, d2, d3) = (cross(a, b, p), cross(b, c, p), cross(c, a, p));
            let negative = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
            let positive = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
            !(negative && positive)
        })
    }

    fn square(c: f32, half: f32, clockwise: bool) -> Vec<Pos2> {
        let mut ring = vec![
            Pos2::new(c - half, c - half),
            Pos2::new(c + half, c - half),
            Pos2::new(c + half, c + half),
            Pos2::new(c - half, c + half),
        ];
        if !clockwise {
            ring.reverse();
        }
        ring
    }

    #[test]
    fn even_odd_fill_of_a_ring_leaves_the_hole_empty() {
        let (outer, inner) = (square(50.0, 40.0, true), square(50.0, 15.0, true));
        let mesh = fill_mesh(&[&outer, &inner], FillRule::EvenOdd, Color32::WHITE);
        assert!(
            covered(&mesh, Pos2::new(15.0, 50.0)),
            "the band of the ring is filled"
        );
        assert!(covered(&mesh, Pos2::new(50.0, 80.0)));
        assert!(
            !covered(&mesh, Pos2::new(50.0, 50.0)),
            "the hole stays open"
        );
        assert!(!covered(&mesh, Pos2::new(95.0, 50.0)), "nothing outside");
    }

    #[test]
    fn nonzero_fill_needs_the_hole_wound_the_other_way() {
        let (outer, same, opposite) = (
            square(50.0, 40.0, true),
            square(50.0, 15.0, true),
            square(50.0, 15.0, false),
        );
        let filled = fill_mesh(&[&outer, &same], FillRule::Winding, Color32::WHITE);
        assert!(covered(&filled, Pos2::new(50.0, 50.0)));
        let holed = fill_mesh(&[&outer, &opposite], FillRule::Winding, Color32::WHITE);
        assert!(!covered(&holed, Pos2::new(50.0, 50.0)));
        assert!(covered(&holed, Pos2::new(15.0, 50.0)));
    }

    #[test]
    fn a_self_crossing_star_follows_the_rule() {
        // A pentagram: its centre is wound twice.
        let star: Vec<Pos2> = (0..5)
            .map(|i| {
                let angle =
                    std::f32::consts::TAU * (i as f32 * 2.0) / 5.0 - std::f32::consts::FRAC_PI_2;
                Pos2::new(50.0 + 40.0 * angle.cos(), 50.0 + 40.0 * angle.sin())
            })
            .collect();
        assert!(!is_convex(&star));
        for winding in [true, false] {
            let square = square(50., 40., winding);
            assert!(is_convex(&square));
            assert!(!is_convex(&square.repeat(2)));
        }
        let ctx = egui::Context::default();
        for (rule, filled) in [(FillRule::EvenOdd, false), (FillRule::Winding, true)] {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let mut canvas = EguiCanvas::new(
                    ui.painter(),
                    Rect::from_min_size(Pos2::ZERO, egui::vec2(100., 100.)),
                );
                canvas.set_fill_rule(rule);
                canvas.move_to(star[0].x.into(), star[0].y.into());
                for p in &star[1..] {
                    canvas.line_to(p.x.into(), p.y.into());
                }
                canvas.close_path();
                canvas.fill_preserve();
            });
            output.textures_delta.clear();
            let mesh = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Mesh(mesh) => Some(mesh),
                    _ => None,
                })
                .expect("star requires a scanline fill");
            assert_eq!(covered(mesh, Pos2::new(50., 52.)), filled);
        }
        assert!(!covered(
            &fill_mesh(&[&star], FillRule::EvenOdd, Color32::WHITE),
            Pos2::new(50.0, 52.0)
        ));
        assert!(covered(
            &fill_mesh(&[&star], FillRule::Winding, Color32::WHITE),
            Pos2::new(50.0, 52.0)
        ));
    }

    #[test]
    fn dashes_use_the_whole_pattern_and_the_offset() {
        let line = [Pos2::new(0.0, 0.0), Pos2::new(20.0, 0.0)];
        let pieces = dashed(&line, &[4.0, 2.0, 1.0, 3.0], 0.0);
        let spans: Vec<(f32, f32)> = pieces.iter().map(|p| (p[0].x, p[p.len() - 1].x)).collect();
        assert_eq!(
            spans,
            vec![(0.0, 4.0), (6.0, 7.0), (10.0, 14.0), (16.0, 17.0)]
        );
        let shifted = dashed(&line, &[4.0, 2.0], 3.0);
        assert_eq!(
            (shifted[0][0].x, shifted[0][1].x),
            (0.0, 1.0),
            "three units into the first dash"
        );
        assert_eq!(shifted[1][0].x, 3.0);
        // An odd pattern repeats with on and off swapped.
        let odd = dashed(&line, &[3.0], 0.0);
        assert_eq!(odd.len(), 4);
        assert_eq!((odd[1][0].x, odd[1][1].x), (6.0, 9.0));
    }

    #[test]
    fn dashes_continue_round_corners() {
        let corner = [
            Pos2::new(0.0, 0.0),
            Pos2::new(3.0, 0.0),
            Pos2::new(3.0, 3.0),
        ];
        let pieces = dashed(&corner, &[5.0, 1.0], 0.0);
        assert_eq!(
            pieces[0][..],
            [
                Pos2::new(0.0, 0.0),
                Pos2::new(3.0, 0.0),
                Pos2::new(3.0, 2.0)
            ]
        );
    }

    #[test]
    fn the_halo_surrounds_the_text_evenly() {
        let offsets = halo_offsets(2.0);
        assert_eq!(offsets.len(), 24);
        let longest = offsets.iter().map(|o| o.length()).fold(0.0, f32::max);
        assert!((longest - 2.0).abs() < 1e-4);
        let sum = offsets.iter().fold(egui::Vec2::ZERO, |a, b| a + *b);
        assert!(sum.length() < 1e-3, "no side is favoured");
    }

    #[test]
    fn extreme_projected_lines_do_not_expand_into_millions_of_dashes() {
        let points = [Pos2::ZERO, Pos2::new(1.0e12, 0.0)];
        assert_eq!(
            dashed(&points, &[1., 2.], 0.),
            vec![Points::from(&points[..])]
        );
    }

    fn draw_tile(
        ctx: &egui::Context,
        cache: &mut UvTextureCache,
        key: &str,
        version: [u64; 2],
        pixels: &[u8],
    ) -> egui::TextureId {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let mut canvas = EguiCanvas::for_uv(ui.painter(), ui.max_rect(), cache, version);
            canvas.paint_tiled_image(key, 2, 2, pixels, (0.0, 0.0), 1.0);
        });
        output.textures_delta.clear();
        cache.tile.as_ref().unwrap().texture.id()
    }

    #[test]
    fn reloading_uv_pixels_or_switching_documents_replaces_the_upload() {
        let ctx = egui::Context::default();
        let mut cache = UvTextureCache::default();
        let mut pixels = [255; 16];
        let first = draw_tile(&ctx, &mut cache, "stone", [1, 1], &pixels);
        assert_eq!(first, draw_tile(&ctx, &mut cache, "stone", [1, 1], &pixels));
        pixels[7] = 0;
        let reload = draw_tile(&ctx, &mut cache, "stone", [1, 2], &pixels);
        assert_ne!(first, reload);
        assert_ne!(
            reload,
            draw_tile(&ctx, &mut cache, "stone", [2, 2], &pixels)
        );
    }

    #[test]
    fn browsing_uv_materials_retains_only_the_current_upload() {
        let ctx = egui::Context::default();
        let mut cache = UvTextureCache::default();
        let mut previous = draw_tile(&ctx, &mut cache, "stone", [1, 1], &[255; 16]);
        let manager = ctx.tex_manager();
        let live = manager.read().num_allocated();
        for n in 0..64 {
            let current = draw_tile(&ctx, &mut cache, &n.to_string(), [1, 1], &[255; 16]);
            assert_ne!(previous, current);
            assert!(manager.read().meta(previous).is_none());
            assert_eq!(manager.read().num_allocated(), live);
            previous = current;
        }
        drop(cache);
        assert_eq!(manager.read().num_allocated(), live - 1);
    }

    #[test]
    fn text_extents_report_the_ink_not_the_line() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let painter = ui.painter().clone();
            let mut canvas = EguiCanvas::new(
                &painter,
                Rect::from_min_size(Pos2::ZERO, egui::vec2(100.0, 100.0)),
            );
            let dot = canvas.text_extents(".", 20.0);
            let line = canvas.text_extents("Hg", 20.0);
            assert!(
                dot.height < line.height,
                "a full stop is inked lower than a line"
            );
            assert!(
                dot.y_bearing > line.y_bearing,
                "and starts nearer the baseline"
            );
            assert!(line.y_bearing < 0.0);
            assert!(line.width <= line.x_advance + 1.0);
            let blank = canvas.text_extents(" ", 20.0);
            assert_eq!(blank.width, 0.0);
            assert!(blank.x_advance > 0.0);
        });
        output.textures_delta.clear();
    }
}

#[cfg(test)]
mod streamed_segment_tests {
    use super::*;
    use geometry_math::vec::Vec2d;

    #[test]
    fn reversed_edges_deduplicate_without_aliasing_width_and_color() {
        let mut capture = Capture::default();
        let a = Pos2::new(0.0, 0.0);
        let b = Pos2::new(3.0, 0.0);
        let black = Color32::BLACK;
        let green = Color32::from_rgb(0, 1, 0);
        let other_width = f32::from_bits(1.0_f32.to_bits() + 2);
        // A collision with the previous XOR key.
        let old_key =
            |c: Color32, w: f32| u32::from_le_bytes(c.to_array()) ^ w.to_bits().rotate_left(7);
        assert_eq!(old_key(black, 1.0), old_key(green, other_width));
        let mut lines = capture.lines(1.0, 1.0, black);
        lines.push(a, b);
        for _ in 0..10_000 {
            lines.push(b, a);
        }
        lines.push(b, Pos2::new(0.24, 0.0));
        assert_eq!(lines.seen.near.len(), 1);
        assert!(lines.seen.near.capacity() < 100);
        assert_eq!(lines.mesh.vertices.len(), 6);
        assert_eq!(lines.mesh.indices.len(), 12);
        let mut lines = capture.lines(1.0, other_width, green);
        lines.push(a, b);
        assert_eq!(lines.seen.near.len(), 1);
        assert_eq!(lines.mesh.vertices.len(), 14);
        assert_eq!(lines.mesh.indices.len(), 30);
        assert_eq!(lines.mesh.vertices[7].color, green);
        capture.shapes().push(Shape::Noop);
        let mut lines = capture.lines(1.0, 1.0, black);
        lines.push(a, b);
        assert_eq!(lines.mesh.vertices.len(), 6);
        assert_eq!(lines.mesh.indices.len(), 12);
    }

    #[test]
    fn far_and_near_segments_are_told_apart() {
        let mut seen = Seen::default();
        let ends = [-70_000, -32_769, -32_768, -1, 0, 1, 32_767, 32_768, 70_000];
        let points: Vec<_> = ends.iter().flat_map(|&x| ends.map(|y| (x, y))).collect();
        for (i, &a) in points.iter().enumerate() {
            for &b in &points[i..] {
                assert!(seen.insert(a, b), "{a:?} {b:?}");
            }
        }
        for &a in &points {
            assert!(points.iter().all(|&b| !seen.insert(a, b)));
        }
    }

    #[test]
    fn a_picture_drawn_into_old_buffers_is_the_same() {
        let ctx = egui::Context::default();
        let clip = Rect::from_min_size(Pos2::ZERO, egui::vec2(100.0, 100.0));
        let draw = |mut capture: Capture, lines: usize| {
            for (width, color) in [(1.0, Color32::BLACK), (2.0, Color32::RED)] {
                let mut batch = capture.lines(1.0, width, color);
                for i in 0..lines {
                    let y = i as f32;
                    batch.push(Pos2::new(0.0, y), Pos2::new(9.0, y));
                }
            }
            capture.into_meshes(&ctx, clip, 1.0).0
        };
        let small = draw(Capture::default(), 3);
        let large = draw(Capture::default(), 500);
        let kept = large[0].vertices.as_ptr();
        let again = draw(Capture::reusing(large), 3);
        assert_eq!(again[0].vertices.as_ptr(), kept);
        assert_eq!(again, small);
        // A picture still on screen is left alone.
        let held = again.clone();
        assert_eq!(draw(Capture::reusing(again), 3), held);
    }

    #[test]
    fn shared_hairline_centers_preserve_every_triangle() {
        let mut capture = Capture::default();
        let mut expected = Vec::new();
        let a = Pos2::new(0., 0.);
        let b = Pos2::new(3., 0.);
        let c = Pos2::new(3., 3.);
        let d = Pos2::new(0., 3.);
        let near = Pos2::new(0.1, 3.);
        for (start, end, normal, color) in [
            (a, b, egui::vec2(0., 1.), Color32::BLACK),
            (b, c, egui::vec2(-1., 0.), Color32::BLACK),
            (c, d, egui::vec2(0., -1.), Color32::BLACK),
            (
                near,
                Pos2::new(0.1, 6.),
                egui::vec2(-1., 0.),
                Color32::BLACK,
            ),
            (a, b, egui::vec2(0., 1.), Color32::WHITE),
        ] {
            capture.lines(1., 1., color).push(start, end);
            let clear = Color32::TRANSPARENT;
            let row = [
                vertex(start + normal, clear),
                vertex(start, color),
                vertex(start - normal, clear),
                vertex(end + normal, clear),
                vertex(end, color),
                vertex(end - normal, clear),
            ];
            expected.extend([0, 1, 3, 1, 4, 3, 1, 2, 4, 2, 5, 4].map(|i| row[i]));
        }
        let [Captured::Lines(mesh)] = capture.layers.as_slice() else {
            panic!("expected a single mesh");
        };
        assert!(mesh.vertices.len() < 5 * 6);
        let actual: Vec<_> = mesh
            .indices
            .iter()
            .map(|&i| mesh.vertices[i as usize])
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn streamed_segments_match_legacy_meshes_including_style_fallbacks() {
        let ctx = egui::Context::default();
        let rect = Rect::from_min_size(Pos2::new(20., 10.), egui::vec2(640., 480.));
        let segments = [
            (Vec2d::new(4., 8.), Vec2d::new(140., 12.)),
            (Vec2d::new(140., 12.), Vec2d::new(4., 8.)),
            (Vec2d::new(10., 20.), Vec2d::new(10.01, 20.)),
            (Vec2d::new(-4., 30.), Vec2d::new(64., 40.)),
            (Vec2d::zero(), Vec2d::zero()),
        ];
        for ppp in [1., 2.] {
            ctx.set_pixels_per_point(ppp);
            for width in [0.3, 1., 2., 4.] {
                for cap in [LineCap::Butt, LineCap::Square, LineCap::Round] {
                    for dashed in [false, true] {
                        for pending in [false, true] {
                            let render = |streamed| {
                                let mut meshes = Vec::new();
                                let mut output = ctx.run_ui(
                                    egui::RawInput {
                                        screen_rect: Some(rect),
                                        ..Default::default()
                                    },
                                    |ui| {
                                        let painter = ui.painter_at(rect);
                                        let mut canvas = EguiCanvas::capturing(
                                            &painter,
                                            rect,
                                            Capture::default(),
                                        );
                                        canvas.translate(3.5, -2.25);
                                        canvas.scale(0.8, 1.2);
                                        canvas.set_source_rgba(0.2, 0.4, 0.8, 0.6);
                                        canvas.set_line_width(width);
                                        canvas.set_line_cap(cap);
                                        if dashed {
                                            canvas.set_dash(&[3., 2.], 1.5);
                                        }
                                        if pending {
                                            canvas.move_to(4., 10.);
                                            canvas.line_to(40., 10.);
                                        }
                                        if streamed {
                                            canvas.stroke_segments(&mut segments.into_iter());
                                        } else {
                                            for (a, b) in segments {
                                                canvas.move_to(a.x(), a.y());
                                                canvas.line_to(b.x(), b.y());
                                            }
                                            canvas.stroke();
                                        }
                                        assert!(canvas.paths.is_empty());
                                        assert!(canvas.current.is_none());
                                        meshes = canvas
                                            .into_capture()
                                            .into_meshes(&ctx, rect, ctx.pixels_per_point())
                                            .0;
                                    },
                                );
                                output.textures_delta.clear();
                                meshes
                            };
                            let (legacy, streamed) = (render(false), render(true));
                            assert_eq!(
                                legacy.len(),
                                streamed.len(),
                                "ppp {ppp}, width {width}, cap {cap:?}, dash {dashed}, pending {pending}"
                            );
                            for (a, b) in legacy.iter().zip(&streamed) {
                                assert_eq!(a.vertices, b.vertices);
                                assert_eq!(a.indices, b.indices);
                                assert_eq!(a.texture_id, b.texture_id);
                            }
                        }
                    }
                }
            }
        }
    }
}
