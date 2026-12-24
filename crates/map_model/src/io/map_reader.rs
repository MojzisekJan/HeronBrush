//! Reading `.map` files.
//!
//! Reads brace-delimited entities containing key/value properties and optional brush blocks, with
//! one plane-defined face per line.
//!
//! The reader produces a flat list of entities exactly as the file holds them. Turning
//! that into a node tree — resolving the `_tb_layer` and `_tb_group` links the file
//! carries — is a separate step, so that a file that fails to make a valid tree can still
//! be inspected.

use std::fmt;

use geometry_math::vec::{Vec2f, Vec3d};

use super::tokenizer::{SpannedToken, Token, TokenizeError, Tokenizer};
use crate::brush_face::{BrushFace, FaceColor, MaterialName, Rgb};
use crate::map_format::MapFormat;
use crate::uv::{SurfaceAttributes, UvAttributes, UvCoordSystem};
use crate::PropertyText;

/// A `.map` file as read from disk.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MapFile {
    /// The format the faces were read in.
    pub format: MapFormat,
    /// The game named in the `// Game:` header comment, if there was one.
    pub game: Option<String>,
    /// The entities, in file order. The first is the worldspawn.
    pub entities: Vec<Entity>,
    /// Things the reader recovered from rather than failing on.
    pub warnings: Vec<Warning>,
    /// The version of the editor's own notes the file says it carries, from its
    /// `// heron_brush format N` header. `None` for a file that says nothing, which is one from
    /// another editor or from before the header existed.
    pub notes_version: Option<u32>,
}

/// An entity: a set of properties and, for a brush entity, its brushes.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Entity {
    /// The entity's properties, in file order.
    pub properties: Vec<(PropertyText, PropertyText)>,
    /// What this entity is, across saves and across editors. See [`Brush::id`].
    ///
    /// Written the same way, `// heron_brush id <hex>` on the line before the entity opens. A
    /// merge otherwise matches an ordinary entity by its classname and its position
    /// among the others of that classname, so a light added above another makes every
    /// light below it look like a different light.
    pub id: Option<u64>,
    /// The entity's brushes.
    pub brushes: Vec<Brush>,
    /// The Bézier patches on this entity, from `patchDef2` and `patchDef3` blocks.
    pub patches: Vec<Patch>,
    /// The line the entity starts on.
    pub line: usize,
}

impl Entity {
    /// Returns the value of the given property, or `None` if the entity does not have it.
    pub fn property(&self, key: &str) -> Option<&str> {
        self.properties
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// Returns the entity's `classname`, or `None` if it has none.
    #[inline]
    pub fn classname(&self) -> Option<&str> {
        self.property("classname")
    }
}

/// A brush: the convex solid behind a set of face planes.
#[derive(Debug, Clone, Default)]
pub struct Brush {
    /// The brush's faces.
    pub faces: Vec<BrushFace>,
    /// What this brush is, across saves and across editors.
    ///
    /// Written as `// heron_brush id <hex>`, so another tool reads a comment and ignores it.
    /// Without one a three-way merge cannot tell an edited brush from one removed and
    /// one added, and has to guess from how much of the geometry still lines up; with
    /// one it knows, and two people editing different brushes never trouble each other.
    /// `None` for a brush from a file that carries none, which is every file written by
    /// another editor -- one is minted when it reaches the node tree.
    pub id: Option<u64>,
    /// The line the brush starts on.
    pub line: usize,
}

/// Two brushes are the same brush when they have the same faces, whatever line of
/// whatever file each was read from. See [`BrushFace`]'s own equality for why the line
/// is left out.
///
/// The id is left out too, and deliberately: it answers "is this the same brush?" where
/// a merge is asking "has this brush changed?", and folding the two together would make
/// a brush that moved between files unequal to itself.
impl PartialEq for Brush {
    fn eq(&self, other: &Self) -> bool {
        self.faces == other.faces
    }
}

/// A Bézier patch, from a `patchDef2` or `patchDef3` block.
///
/// The control points are stored row by row. Each carries a position and its UV
/// coordinates, which is how the format writes them.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Patch {
    /// The material on the patch.
    pub material_name: String,
    /// The number of control point rows.
    pub rows: usize,
    /// The number of control point columns.
    pub columns: usize,
    /// The control points, row by row.
    pub control_points: Vec<PatchControlPoint>,
    /// What this patch is, across saves and across editors. See [`Brush::id`].
    pub id: Option<u64>,
    /// The line the patch starts on.
    pub line: usize,
    /// Explicit horizontal and vertical steps per piece in patchDef3.
    /// No pair means patchDef2 with tessellation chosen by the renderer.
    #[cfg_attr(feature = "serde", serde(default))]
    pub subdivisions: Option<[u32; 2]>,
    /// Contents, surface flags and value, in file order.
    #[cfg_attr(feature = "serde", serde(default))]
    pub parameters: [f64; 3],
}

/// As for brushes, compare content including tessellation, independently of id and line.
impl PartialEq for Patch {
    fn eq(&self, other: &Self) -> bool {
        self.material_name == other.material_name
            && self.rows == other.rows
            && self.columns == other.columns
            && self.subdivisions == other.subdivisions
            && self.parameters == other.parameters
            && self.control_points == other.control_points
    }
}

/// One control point of a [`Patch`].
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PatchControlPoint {
    /// The control point's position.
    pub position: Vec3d,
    /// The control point's UV coordinates.
    pub uv: Vec2f,
}

/// Something the reader worked around rather than giving up on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    /// What was skipped or assumed.
    pub message: String,
    /// The line it happened on.
    pub line: usize,
}

/// Why a `.map` file could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// The file could not be split into tokens.
    Tokenize(TokenizeError),
    /// The tokens did not form a valid map file.
    Parse {
        /// What was expected and what was found.
        message: String,
        /// The line it happened on.
        line: usize,
    },
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReadError::Tokenize(error) => write!(f, "{error}"),
            ReadError::Parse { message, line } => write!(f, "line {line}: {message}"),
        }
    }
}

impl std::error::Error for ReadError {}

impl From<TokenizeError> for ReadError {
    fn from(error: TokenizeError) -> Self {
        ReadError::Tokenize(error)
    }
}

/// Namespace for editor metadata comments in `.map` files.
pub(crate) const METADATA_MARKER: &str = "heron_brush";

/// Reads a node id from the body of a comment, or `None` if it is not one.
///
/// `heron_brush id <hex>`, written before the brush or patch it names. Hexadecimal because the
/// value is 64 bits with a random prefix and reads shorter that way, and because nothing
/// ever does arithmetic on it.
fn parse_node_id(comment: &str) -> Option<u64> {
    let mut words = comment.split_whitespace();
    if words.next()? != METADATA_MARKER || words.next()? != "id" {
        return None;
    }
    u64::from_str_radix(words.next()?, 16).ok()
}

/// Reads a face colour from the body of a comment, or `None` if it is not one.
///
/// `heron_brush color R G B`, `heron_brush gradient R G B R G B ANGLE` and
/// `heron_brush linear|radial ANGLE N (POSITION R G B)×N [ends SX SY EX EY]`, each with an optional trailing
/// alpha from 0 to 255 (absent means opaque), which is what `map_writer::write_face_color`
/// writes.
fn parse_face_color(comment: &str) -> Option<FaceColor> {
    // Surface metadata shares the comment but is not part of the colour payload.
    let mut words = comment
        .split_whitespace()
        .take_while(|word| !matches!(*word, "pbr" | "export_hidden" | "primitive_uv" | "paraxial"));
    if words.next()? != METADATA_MARKER {
        return None;
    }
    let kind = words.next()?;
    if kind == "linear" || kind == "radial" {
        use crate::brush_face::{ColorStop, GradientStops};
        let angle: f32 = words.next()?.parse().ok()?;
        if !angle.is_finite() {
            return None;
        }
        let count: usize = words.next()?.parse().ok()?;
        if !(2..=8).contains(&count) {
            return None;
        }
        let mut stops = Vec::new();
        for _ in 0..count {
            stops.push(ColorStop {
                position: words.next()?.parse().ok()?,
                color: Rgb::new(
                    words.next()?.parse().ok()?,
                    words.next()?.parse().ok()?,
                    words.next()?.parse().ok()?,
                ),
            });
        }
        let mut next = words.next();
        // Where the gradient runs, when it was placed on the face rather than fitted to it.
        let mut ends = None;
        if next == Some("ends") {
            let mut point = || -> Option<[f32; 2]> {
                let p: [f32; 2] = [words.next()?.parse().ok()?, words.next()?.parse().ok()?];
                p.iter().all(|v| v.is_finite()).then_some(p)
            };
            ends = Some(crate::brush_face::GradientEnds {
                start: point()?,
                end: point()?,
            });
            next = words.next();
        }
        let alpha = match next {
            Some(word) => word.parse().ok()?,
            None => 255,
        };
        if words.next().is_some() {
            return None;
        }
        return Some(FaceColor::MultiGradient {
            stops: GradientStops::new(&stops)?,
            radial: kind == "radial",
            angle,
            alpha,
            ends,
        });
    }

    let mut number = || words.next().and_then(|word| word.parse::<f32>().ok());
    let mut rgb = || Some(Rgb::new(number()? as u8, number()? as u8, number()? as u8));

    let base = match kind {
        "color" => FaceColor::solid(rgb()?),
        "gradient" => {
            FaceColor::gradient(rgb()?, rgb()?, number().filter(|angle| angle.is_finite())?)
        }
        _ => return None,
    };
    // One more number on the line is the alpha; none means the face is opaque.
    match number() {
        Some(alpha) => Some(base.with_alpha(alpha.clamp(0.0, 255.0) as u8)),
        None => Some(base),
    }
}

fn parse_primitive_uv(comment: &str) -> Option<Box<[[f64; 3]; 2]>> {
    let mut words = comment.split_whitespace();
    if words.next()? != METADATA_MARKER {
        return None;
    }
    let mut values = words.skip_while(|word| *word != "primitive_uv");
    values.next()?;
    let mut matrix = [[0.; 3]; 2];
    for value in matrix.iter_mut().flatten() {
        let parsed: f64 = values.next()?.parse().ok()?;
        if !parsed.is_finite() {
            return None;
        }
        *value = parsed;
    }
    Some(Box::new(matrix))
}

/// Reads a `.map` file.
///
/// The format is taken from the `// Format:` header comment when there is one, and
/// otherwise guessed from the worldspawn's `mapversion` property and the shape of the
/// first face line. Pass `format` to override both. Doom 3 `Version 2` selects
/// literal strings and restores entity-local brushDef2/brushDef3 planes to world space.
pub fn read_map(source: &str, format: Option<MapFormat>) -> Result<MapFile, ReadError> {
    let mut reader = Reader::new(source, format, false);
    let result = reader.run();
    // The eager lexer reported lexical errors before syntax errors, even later in
    // the file. Drain only on failure to preserve that diagnostic precedence.
    let mut cursor = reader.tokens.into_inner();
    if result.is_err() {
        cursor.finish();
    }
    match cursor.error {
        Some(error) => Err(error.into()),
        None => result,
    }
}

struct TokenCursor<'a> {
    lexer: Tokenizer<'a>,
    pending: std::collections::VecDeque<(SpannedToken<'a>, &'a str)>,
    last_line: usize,
    error: Option<TokenizeError>,
    ended: bool,
}
impl<'a> TokenCursor<'a> {
    fn read_next(&mut self) -> Option<(SpannedToken<'a>, &'a str)> {
        if self.ended {
            return None;
        }
        match self.lexer.next_with_text() {
            Ok(Some(token)) => {
                self.last_line = token.0.line;
                return Some(token);
            }
            Ok(None) => {}
            Err(error) => self.error = Some(error),
        }
        self.ended = true;
        None
    }

    fn peek(&mut self, offset: usize) -> Option<SpannedToken<'a>> {
        while self.pending.len() <= offset {
            let token = self.read_next()?;
            self.pending.push_back(token);
        }
        self.pending.get(offset).map(|entry| entry.0)
    }

    fn finish(&mut self) {
        self.pending.clear();
        while self.read_next().is_some() {}
    }
}

struct Reader<'a> {
    source_len: usize,
    tokens: std::cell::RefCell<TokenCursor<'a>>,
    format: Option<MapFormat>,
    game: Option<String>,
    notes_version: Option<u32>,
    warnings: Vec<Warning>,
    /// Every distinct material name seen so far, so faces that share one share the `Arc`.
    materials: rustc_hash::FxHashSet<MaterialName>,
    /// Whether the deferred brush-primitive UV warning has already been given, so a
    /// map full of `brushDef` brushes warns once rather than once a brush.
    warned_about_primitive_uv: bool,
    literal_strings: bool,
    /// Whether a Standard face line ended with Hexen II's extra number.
    saw_hexen2_value: bool,
}

/// A face's notes: its colour, surface material, export_hidden flag, primitive UV matrix
/// and whether the face is paraxial though its line carries axes.
type FaceNotes = (
    Option<FaceColor>,
    Option<crate::brush_face::SurfaceMaterial>,
    bool,
    Option<Box<[[f64; 3]; 2]>>,
    bool,
);

impl<'a> Reader<'a> {
    fn new(source: &'a str, format: Option<MapFormat>, literal_strings: bool) -> Self {
        Self {
            source_len: source.len(),
            tokens: std::cell::RefCell::new(TokenCursor {
                lexer: Tokenizer::new(source).with_literal_strings(literal_strings),
                // Distinguish Daikatana's three light channels from Heretic II's four.
                pending: std::collections::VecDeque::with_capacity(4),
                last_line: 1,
                error: None,
                ended: false,
            }),
            format,
            game: None,
            notes_version: None,
            warnings: Vec::new(),
            materials: rustc_hash::FxHashSet::default(),
            warned_about_primitive_uv: false,
            literal_strings,
            saw_hexen2_value: false,
        }
    }

    fn string(&self, raw: &'a str) -> std::borrow::Cow<'a, str> {
        if self.literal_strings {
            std::borrow::Cow::Borrowed(raw)
        } else {
            super::tokenizer::unescape(raw)
        }
    }

    fn peek(&self) -> Option<SpannedToken<'a>> {
        self.tokens.borrow_mut().peek(0)
    }

    fn line(&self) -> usize {
        self.peek()
            .map(|t| t.line)
            .unwrap_or_else(|| self.tokens.borrow().last_line)
    }

    fn error<T>(&self, message: impl Into<String>) -> Result<T, ReadError> {
        Err(ReadError::Parse {
            message: message.into(),
            line: self.line(),
        })
    }

    fn warn(&mut self, message: impl Into<String>, line: usize) {
        self.warnings.push(Warning {
            message: message.into(),
            line,
        });
    }

    fn advance(&mut self) -> Option<SpannedToken<'a>> {
        self.advance_with_text().map(|entry| entry.0)
    }

    fn advance_with_text(&mut self) -> Option<(SpannedToken<'a>, &'a str)> {
        // Number and punctuation runs do not need a lookahead queue round trip.
        let cursor = self.tokens.get_mut();
        cursor.pending.pop_front().or_else(|| cursor.read_next())
    }

    fn expect(&mut self, expected: &Token) -> Result<(), ReadError> {
        match self.advance() {
            Some(actual) if actual.token == *expected => Ok(()),
            Some(actual) => Err(ReadError::Parse {
                message: format!("expected `{expected}`, found `{}`", actual.token),
                line: actual.line,
            }),
            None => self.error(format!("expected `{expected}`, found end of file")),
        }
    }

    fn expect_number(&mut self) -> Result<f64, ReadError> {
        match self.advance() {
            Some(SpannedToken {
                token: Token::Number(value),
                line,
                ..
            }) => {
                if value.is_finite() {
                    Ok(value)
                } else {
                    Err(ReadError::Parse {
                        message: "expected a finite number".into(),
                        line,
                    })
                }
            }
            Some(actual) => Err(ReadError::Parse {
                message: format!("expected a number, found `{}`", actual.token),
                line: actual.line,
            }),
            None => self.error("expected a number, found end of file"),
        }
    }

    fn expect_f32(&mut self) -> Result<f32, ReadError> {
        let n = self.expect_number()? as f32;
        if !n.is_finite() {
            return self.error("map value exceeds the single-precision range");
        }
        Ok(n)
    }

    // Some tools write the same bit mask as a signed integer, others as unsigned.
    // Casting the float directly to i32 would saturate all high-bit masks at i32::MAX.
    fn read_flag_bits(&mut self) -> Result<i32, ReadError> {
        let bits = self.expect_number()?;
        if bits.fract() != 0. || !(i32::MIN as f64..=u32::MAX as f64).contains(&bits) {
            return self.error("surface flags must be 32-bit integers");
        }
        Ok(bits as i64 as i32)
    }

    /// Reads a material name, interned so that the thousand faces that all name `stone`
    /// share one allocation.
    ///
    /// A material name may look like a number — `128` is a perfectly good name — so
    /// whatever token turns up is taken as text.
    fn expect_material_name(&mut self) -> Result<MaterialName, ReadError> {
        let Some((actual, spelling)) = self.advance_with_text() else {
            return self.error("expected a material name, found end of file");
        };
        let raw = match actual.token {
            Token::Word(_) | Token::Number(_) => std::borrow::Cow::Borrowed(spelling),
            Token::String(name) => self.string(name),
            _ => {
                return Err(ReadError::Parse {
                    message: format!("expected a material name, found `{}`", actual.token),
                    line: actual.line,
                })
            }
        };
        Ok(match self.materials.get(raw.as_ref()) {
            Some(interned) => interned.clone(),
            None => {
                let interned = MaterialName::from(raw.as_ref());
                self.materials.insert(interned.clone());
                interned
            }
        })
    }

    fn run(&mut self) -> Result<MapFile, ReadError> {
        let mut pending_id = self.read_header_comments();
        // Inspect the first non-comment token. Block comments and blank lines can
        // precede Version. Switch modes before reading any quoted idTech4 text.
        if matches!(self.peek().map(|t| t.token), Some(Token::Word("Version"))) {
            self.literal_strings = true;
            self.tokens.get_mut().lexer.set_literal_strings(true);
            let line = self.line();
            self.advance();
            if self.line() != line {
                return self.error("Doom 3 Version requires a number on the same line");
            }
            let version = self.expect_number()?;
            if version != 2.0 {
                return self.error(format!("unsupported Doom 3 map version {version}"));
            }
            pending_id = self.read_header_comments().or(pending_id);
        }

        let mut entities = Vec::new();
        while let Some(next) = self.peek() {
            match next.token {
                Token::OpenBrace => {
                    let mut entity = self.read_entity()?;
                    entity.id = pending_id.take();
                    entities.push(entity);
                }
                Token::Comment(text) => {
                    self.advance();
                    if let Some(id) = parse_node_id(text) {
                        pending_id = Some(id);
                    }
                }
                other => {
                    let message = format!("expected an entity, found `{other}`");
                    let line = next.line;
                    return Err(ReadError::Parse { message, line });
                }
            }
        }

        // Fall back to what the worldspawn says, then to Standard.
        let mut format = self
            .format
            .or_else(|| format_from_worldspawn(&entities))
            .unwrap_or_default();

        // A face carrying the surface-flags trio means a Quake 2 dialect, even when no
        // header said so -- otherwise a save would write the trio under a format that
        // does not have it, and the face attribute editor would stay hidden.
        // The same for Hexen II's number, which says Hexen II when no header did.
        if format == MapFormat::Standard && self.saw_hexen2_value {
            format = MapFormat::Hexen2;
        }

        if !format.has_surface_attributes() && any_face_has_surface_attributes(&entities) {
            format = if format.has_explicit_uv_axes() {
                MapFormat::Quake2Valve
            } else {
                MapFormat::Quake2
            };
        }

        Ok(MapFile {
            notes_version: self.notes_version,
            format,
            game: self.game.take(),
            entities,
            warnings: std::mem::take(&mut self.warnings),
        })
    }

    /// Reads the `// Game:` and `// Format:` comments a `.map` file may carry at the top.
    fn read_header_comments(&mut self) -> Option<u64> {
        let mut pending_id = None;
        while matches!(self.peek().map(|t| t.token), Some(Token::Comment(_))) {
            let Some(SpannedToken {
                token: Token::Comment(text),
                line,
                ..
            }) = self.advance()
            else {
                unreachable!("the peek said it was a comment")
            };
            let text = text.trim();
            if let Some(id) = parse_node_id(text) {
                pending_id = Some(id);
            } else if let Some(game) = text.strip_prefix("Game:") {
                self.game = Some(game.trim().to_string());
            } else if let Some(version) = text
                .strip_prefix(METADATA_MARKER)
                .and_then(|rest| rest.strip_prefix(" format "))
            {
                match version.trim().parse::<u32>() {
                    Ok(version) => {
                        self.notes_version = Some(version);
                        if version > crate::map_format::NOTES_VERSION {
                            self.warn(
                                format!(
                                    "this map was written by a newer Heron Brush \
                                     (notes version {version}, this one reads {}); \
                                     anything it added is not understood here and \
                                     saving will drop it",
                                    crate::map_format::NOTES_VERSION
                                ),
                                line,
                            );
                        }
                    }
                    Err(_) => self.warn(format!("`{version}` is not a version"), line),
                }
            } else if let Some(name) = text.strip_prefix("Format:") {
                match name.trim().parse::<MapFormat>() {
                    // An explicit argument wins over the header.
                    Ok(parsed) => self.format = self.format.or(Some(parsed)),
                    Err(error) => self.warn(error.to_string(), line),
                }
            }
        }
        pending_id
    }

    fn restore_local_planes(
        &mut self,
        entity: &mut Entity,
        local_brushes: &[usize],
    ) -> Result<(), ReadError> {
        if local_brushes.is_empty() {
            return Ok(());
        }
        if entity
            .properties
            .iter()
            .rev()
            .find(|(key, _)| key.eq_ignore_ascii_case("classname"))
            .is_some_and(|(_, value)| value.eq_ignore_ascii_case("worldspawn"))
        {
            return Ok(());
        }
        let origin = entity
            .properties
            .iter()
            .rev()
            .find(|(key, _)| key.eq_ignore_ascii_case("origin"))
            .map(|(_, value)| value.as_str())
            .unwrap_or("0 0 0");
        let mut parts = origin.split_whitespace();
        let mut xyz = [0.; 3];
        for value in &mut xyz {
            *value = parts
                .next()
                .and_then(|v| v.parse::<f64>().ok())
                .filter(|v| v.is_finite())
                .ok_or_else(|| ReadError::Parse {
                    message: "invalid origin for Doom 3 brush entity".into(),
                    line: entity.line,
                })?;
        }
        if parts.next().is_some() {
            return self.error("invalid origin for Doom 3 brush entity");
        }
        let origin = Vec3d::new(xyz[0], xyz[1], xyz[2]);
        let rotated = entity.properties.iter().any(|(key, value)| {
            if key.eq_ignore_ascii_case("rotation") {
                let values: Result<Vec<f64>, _> =
                    value.split_whitespace().map(str::parse).collect();
                return match values {
                    Ok(values) => {
                        values.len() != 9
                            || values
                                .iter()
                                .zip([1., 0., 0., 0., 1., 0., 0., 0., 1.])
                                .any(|(a, b)| !a.is_finite() || (a - b).abs() > 1e-9)
                    }
                    Err(_) => true,
                };
            }
            (key.eq_ignore_ascii_case("angle") || key.eq_ignore_ascii_case("angles"))
                && value
                    .split_whitespace()
                    .any(|v| v.parse::<f64>().ok() != Some(0.))
        });
        if rotated {
            self.warn("Doom 3 brush-entity rotation is preserved as properties but is not applied to the preview", entity.line);
        }
        for &index in local_brushes {
            for face in &mut entity.brushes[index].faces {
                let plane = geometry_math::plane::Plane3d {
                    normal: face.plane.normal,
                    distance: face.plane.distance
                        + geometry_math::vec::dot(face.plane.normal, origin),
                };
                face.points = face.points.map(|p| p + origin);
                if !plane.distance.is_finite()
                    || face
                        .points
                        .iter()
                        .any(|p| (0..3).any(|i| !p[i].is_finite()))
                {
                    return Err(ReadError::Parse {
                        message: "Doom 3 entity origin exceeds finite geometry bounds".into(),
                        line: face.line as usize,
                    });
                }
                face.plane = plane;
                // texMat stays unchanged: Doom 3's GetTextureVectors adds the
                // origin contribution when evaluating a local brush vertex.
            }
        }
        Ok(())
    }

    fn read_entity(&mut self) -> Result<Entity, ReadError> {
        let line = self.line();
        self.expect(&Token::OpenBrace)?;

        let mut entity = Entity {
            line,
            ..Entity::default()
        };
        // An `// heron_brush id` comment names the brush or patch that opens after it, and an
        // `// heron_brush color` there is the colour of every face of it.
        let mut pending_id: Option<u64> = None;
        let mut pending_color: Option<crate::brush_face::FaceColor> = None;
        // A line number is not an identity: local and world-space brushes
        // can share a line, even across entity boundaries.
        let mut local_brushes = Vec::new();

        loop {
            match self.peek().map(|t| t.token) {
                None => return self.error("unterminated entity"),
                Some(Token::CloseBrace) => {
                    self.advance();
                    self.restore_local_planes(&mut entity, &local_brushes)?;
                    return Ok(entity);
                }
                Some(Token::String(_)) => {
                    let Some(SpannedToken {
                        token: Token::String(key),
                        ..
                    }) = self.advance()
                    else {
                        unreachable!("the peek said it was a string")
                    };
                    let key = PropertyText::from(&*self.string(key));
                    if self.literal_strings
                        && (key.eq_ignore_ascii_case("origin")
                            || key.eq_ignore_ascii_case("classname"))
                        && !local_brushes.is_empty()
                    {
                        return self
                            .error("Doom 3 origin and classname must precede local brush blocks");
                    }
                    match self.advance() {
                        Some(SpannedToken {
                            token: Token::String(value),
                            ..
                        }) => entity
                            .properties
                            .push((key, PropertyText::from(&*self.string(value)))),
                        Some(actual) => {
                            return Err(ReadError::Parse {
                                message: format!(
                                    "expected a value for property \"{key}\", found `{}`",
                                    actual.token
                                ),
                                line: actual.line,
                            })
                        }
                        None => return self.error("expected a property value"),
                    }
                }
                Some(Token::OpenBrace) => match self.read_brush_or_patch()? {
                    BrushOrPatch::Brush(mut brush, local) => {
                        if local {
                            local_brushes.push(entity.brushes.len());
                        }
                        brush.id = pending_id.take();
                        // A face that said nothing takes the brush's colour; one that
                        // spoke for itself keeps what it said.
                        if let Some(color) = pending_color.take() {
                            for face in &mut brush.faces {
                                face.color.get_or_insert_with(|| Box::new(color));
                            }
                        }
                        entity.brushes.push(brush);
                    }
                    BrushOrPatch::Patch(mut patch) => {
                        patch.id = pending_id.take();
                        pending_color = None;
                        entity.patches.push(patch);
                    }
                },
                Some(Token::Comment(_)) => {
                    let Some(SpannedToken {
                        token: Token::Comment(text),
                        ..
                    }) = self.advance()
                    else {
                        unreachable!("the peek said it was a comment");
                    };
                    // An id belongs to the block that opens next. Any other comment
                    // between them leaves it alone, so `// heron_brush id ...` followed by the
                    // lineage's own `// brush 0` still reaches the brush.
                    if let Some(id) = parse_node_id(text) {
                        pending_id = Some(id);
                    } else if let Some(color) = parse_face_color(text) {
                        pending_color = Some(color);
                    }
                }
                Some(_) => {
                    let other = self.advance().expect("the peek found a token").token;
                    return self.error(format!("expected a property or a brush, found `{other}`"));
                }
            }
        }
    }

    fn read_brush_or_patch(&mut self) -> Result<BrushOrPatch, ReadError> {
        let line = self.line();
        self.expect(&Token::OpenBrace)?;

        // A brush body starts with `(`; anything else is a keyword naming what kind of
        // block this is.
        if matches!(self.peek().map(|t| t.token), Some(Token::Word(_))) {
            let Some(SpannedToken {
                token: Token::Word(keyword),
                ..
            }) = self.advance()
            else {
                unreachable!("the peek said it was a word")
            };
            return match keyword {
                "patchDef2" => Ok(BrushOrPatch::Patch(self.read_patch(line, false)?)),
                "patchDef3" => Ok(BrushOrPatch::Patch(self.read_patch(line, true)?)),
                // Quake 3's `brushDef` and Doom 3's `brushDef3` give each face a 2x3
                // texture matrix rather than the offset/scale/rotation the other formats
                // use. The matrix is retained until material dimensions are known.
                // `brushDef3` also gives the plane
                // outright rather than three points on it.
                "brushDef" => Ok(BrushOrPatch::Brush(
                    self.read_primitive_brush(line, false)?,
                    false,
                )),
                "brushDef2" | "brushDef3" => Ok(BrushOrPatch::Brush(
                    self.read_primitive_brush(line, true)?,
                    true,
                )),
                other => self.error(format!("unknown block type `{other}`")),
            };
        }

        Ok(BrushOrPatch::Brush(self.read_brush(line)?, false))
    }

    fn read_brush(&mut self, line: usize) -> Result<BrushOrPatch2, ReadError> {
        let mut faces = Vec::new();
        loop {
            match self.peek().map(|t| t.token) {
                None => return self.error("unterminated brush"),
                Some(Token::CloseBrace) => {
                    self.advance();
                    return Ok(Brush {
                        faces,
                        id: None,
                        line,
                    });
                }
                Some(Token::Comment(_)) => {
                    self.advance();
                }
                Some(_) => {
                    let face = self.read_face()?;
                    // Most brushes are boxes. Allocate only after the first valid
                    // face so empty or rejected brushes don't retain six slots.
                    if faces.is_empty() {
                        faces.reserve_exact(6);
                    }
                    faces.push(face);
                }
            }
        }
    }

    /// Reads a `brushDef` or `brushDef3` block: `{ <faces> }` followed by the `}` that
    /// closes the whole `{ brushDef { ... } }`, the way [`Self::read_patch`] does.
    fn read_primitive_brush(
        &mut self,
        line: usize,
        doom3: bool,
    ) -> Result<BrushOrPatch2, ReadError> {
        self.expect(&Token::OpenBrace)?;
        let mut faces = Vec::new();
        loop {
            match self.peek().map(|t| t.token) {
                None => return self.error("unterminated brushDef"),
                Some(Token::CloseBrace) => {
                    self.advance();
                    break;
                }
                Some(Token::Comment(_)) => {
                    self.advance();
                }
                Some(_) => {
                    let face = self.read_primitive_face(doom3)?;
                    if faces.is_empty() {
                        faces.reserve_exact(6);
                    }
                    faces.push(face);
                }
            }
        }
        self.expect(&Token::CloseBrace)?;

        if !faces.is_empty() && !self.warned_about_primitive_uv {
            self.warned_about_primitive_uv = true;
            self.warn(
                "brush-primitive UV matrices (brushDef / brushDef3) are preserved; \
                 texturing uses placeholder alignment until material dimensions are available"
                    .to_string(),
                line,
            );
        }
        Ok(Brush {
            faces,
            id: None,
            line,
        })
    }

    /// Reads one `brushDef` / `brushDef3` face: the plane (three points, or a
    /// `( nx ny nz d )` plane for `brushDef3`), the `( ( a b c ) ( d e f ) )` texture
    /// matrix, the material, and the optional surface-attribute trio. The matrix is kept
    /// on the face as `primitive_uv` -- converting it needs the material's pixel size --
    /// and the face wears the default paraxial alignment until it is resolved.
    fn read_primitive_face(&mut self, doom3: bool) -> Result<BrushFace, ReadError> {
        let line = self.line();

        let points = if doom3 {
            self.expect(&Token::OpenParen)?;
            let normal = Vec3d::new(
                self.expect_number()?,
                self.expect_number()?,
                self.expect_number()?,
            );
            let distance = self.expect_number()?;
            self.expect(&Token::CloseParen)?;
            points_on_plane(normal, distance).ok_or_else(|| ReadError::Parse {
                message: "the brushDef3 face plane has no direction".to_string(),
                line,
            })?
        } else {
            [self.read_point()?, self.read_point()?, self.read_point()?]
        };

        // ( ( a b c ) ( d e f ) ): the two rows of the texture matrix.
        self.expect(&Token::OpenParen)?;
        let mut matrix = [[0.0; 3]; 2];
        for row in &mut matrix {
            self.expect(&Token::OpenParen)?;
            row[0] = self.expect_number()?;
            row[1] = self.expect_number()?;
            row[2] = self.expect_number()?;
            self.expect(&Token::CloseParen)?;
        }
        self.expect(&Token::CloseParen)?;

        let material_name = self.expect_material_name()?;
        let surface_attributes = self.read_optional_surface_attributes()?;

        let plane = geometry_math::plane::from_points(points[0], points[1], points[2]).ok_or_else(
            || ReadError::Parse {
                message: "the three points of the face do not define a plane".to_string(),
                line,
            },
        )?;

        let (color, surface_material, export_hidden, _, _) = self.read_face_notes(line);
        Ok(BrushFace {
            points,
            plane,
            material_name,
            uv_coord_system: UvCoordSystem::Paraxial,
            uv_attributes: UvAttributes::default(),
            surface_attributes,
            color: color.map(Box::new),
            surface_material,
            export_hidden,
            primitive_uv: Some(Box::new(matrix)),
            heretic2_lighting: None,
            line: u32::try_from(line).unwrap_or(u32::MAX),
        })
    }

    fn read_face(&mut self) -> Result<BrushFace, ReadError> {
        let line = self.line();

        let points = [self.read_point()?, self.read_point()?, self.read_point()?];
        let material_name = self.expect_material_name()?;

        // The shape of what follows tells the two dialects apart: Valve 220 opens with a
        // bracketed U axis, Standard goes straight to the offsets.
        let is_valve = matches!(self.peek().map(|t| t.token), Some(Token::OpenBracket));

        let (uv_coord_system, uv_attributes) = if is_valve {
            self.read_valve_uv()?
        } else {
            self.read_standard_uv()?
        };

        // The format is settled by the first face, unless the caller or header said.
        if self.format.is_none() {
            self.format = Some(if is_valve {
                MapFormat::Valve
            } else {
                MapFormat::Standard
            });
        }

        let surface_attributes = self.read_optional_surface_attributes()?;

        // HereticEd follows the flags of a `tall_wall` face with four more numbers, the
        // face's own light. Nothing else writes numbers there.
        let heretic2_lighting = if surface_attributes.is_some() {
            self.read_optional_heretic2_lighting()?
        } else {
            None
        };

        // Hexen II puts one more number at the end of a Standard face line. Nothing else
        // in the lineage leaves a lone number there, so it is taken and let go.
        if surface_attributes.is_none()
            && !is_valve
            && matches!(self.peek().map(|t| t.token), Some(Token::Number(_)))
        {
            self.expect_number()?;
            self.saw_hexen2_value = true;
        }

        let plane = geometry_math::plane::from_points(points[0], points[1], points[2]).ok_or_else(
            || ReadError::Parse {
                message: "the three points of the face do not define a plane".to_string(),
                line,
            },
        )?;

        let (color, surface_material, export_hidden, primitive_uv, paraxial) =
            self.read_face_notes(line);
        // The editor writes a paraxial face's axes into a Valve line, because the dialect
        // has no line without them, and notes that it did.
        let uv_coord_system = if paraxial {
            UvCoordSystem::Paraxial
        } else {
            uv_coord_system
        };

        Ok(BrushFace {
            points,
            plane,
            material_name,
            uv_coord_system,
            uv_attributes,
            surface_attributes,
            color: color.map(Box::new),
            surface_material,
            export_hidden,
            primitive_uv,
            heretic2_lighting,
            line: u32::try_from(line).unwrap_or(u32::MAX),
        })
    }

    fn read_face_notes(&mut self, line: usize) -> FaceNotes {
        // A colour is written as a comment on the face's own line, so that a file with
        // colours in it is still a plain `.map`. Only a comment on that line and carrying
        // the editor's own marker is one; anything else is somebody's note.
        let Some(SpannedToken {
            token: Token::Comment(text),
            line: at,
            ..
        }) = self.peek()
        else {
            return (None, None, false, None, false);
        };
        let mut body = text.split_whitespace();
        if at != line || body.next() != Some(METADATA_MARKER) {
            return (None, None, false, None, false);
        }
        let export_hidden = body.clone().any(|w| w == "export_hidden");
        let paraxial = body.clone().any(|w| w == "paraxial");
        let surface_material = body.position(|w| w == "pbr").and_then(|_| {
            let mut words = body;
            let roughness = words.next()?.parse::<u8>().ok()?.min(100);
            let metallic = words.next()?.parse::<u8>().ok()?.min(100);
            let emission = words
                .next()
                .and_then(|v| v.parse::<u16>().ok())
                .unwrap_or(0)
                .min(800);
            let mut surface = crate::brush_face::SurfaceMaterial {
                roughness,
                metallic,
                emission,
                ..Default::default()
            };
            while let Some(word) = words.next() {
                match word {
                    "coat" => {
                        surface.clearcoat = words
                            .next()
                            .and_then(|v| v.parse::<u8>().ok())
                            .unwrap_or(0)
                            .min(100);
                        surface.coat_roughness = words
                            .next()
                            .and_then(|v| v.parse::<u8>().ok())
                            .unwrap_or(10)
                            .min(100);
                    }
                    "aniso" => {
                        surface.anisotropy = words
                            .next()
                            .and_then(|v| v.parse::<u8>().ok())
                            .unwrap_or(0)
                            .min(100);
                        surface.anisotropy_rotation = (words
                            .next()
                            .and_then(|v| v.parse::<u16>().ok())
                            .unwrap_or(0)
                            % 180) as u8;
                    }
                    "sheen" => {
                        let mut next =
                            || words.next().and_then(|v| v.parse::<u8>().ok()).unwrap_or(0);
                        surface.sheen_color = [next(), next(), next()];
                        surface.sheen_roughness = next().min(100);
                    }
                    _ => {}
                }
            }
            Some(surface)
        });
        let primitive_uv = parse_primitive_uv(text);
        if primitive_uv.is_some() && !self.warned_about_primitive_uv {
            self.warned_about_primitive_uv = true;
            self.warn("brush-primitive UV matrices are preserved; texturing uses placeholder alignment until material dimensions are available", line);
        }
        let color = parse_face_color(text);
        // Consume this face's note. Unknown comments are ignored by read_brush.
        if color.is_some()
            || surface_material.is_some()
            || export_hidden
            || paraxial
            || primitive_uv.is_some()
        {
            self.advance();
        }
        (
            color,
            surface_material,
            export_hidden,
            primitive_uv,
            paraxial,
        )
    }

    fn read_point(&mut self) -> Result<Vec3d, ReadError> {
        self.expect(&Token::OpenParen)?;
        let x = self.expect_number()?;
        let y = self.expect_number()?;
        let z = self.expect_number()?;
        self.expect(&Token::CloseParen)?;
        Ok(Vec3d::new(x, y, z))
    }

    /// Reads `xoff yoff rot xscale yscale`.
    fn read_standard_uv(&mut self) -> Result<(UvCoordSystem, UvAttributes), ReadError> {
        let x_offset = self.expect_f32()?;
        let y_offset = self.expect_f32()?;
        let rotation = self.expect_f32()?;
        let x_scale = self.expect_f32()?;
        let y_scale = self.expect_f32()?;

        Ok((
            UvCoordSystem::Paraxial,
            UvAttributes {
                offset: Vec2f::new(x_offset, y_offset),
                scale: Vec2f::new(x_scale, y_scale),
                rotation,
            },
        ))
    }

    /// Reads `[ ux uy uz uoff ] [ vx vy vz voff ] rot xscale yscale`.
    fn read_valve_uv(&mut self) -> Result<(UvCoordSystem, UvAttributes), ReadError> {
        let (u_axis, u_offset) = self.read_uv_axis()?;
        let (v_axis, v_offset) = self.read_uv_axis()?;
        let rotation = self.expect_f32()?;
        let x_scale = self.expect_f32()?;
        let y_scale = self.expect_f32()?;

        Ok((
            UvCoordSystem::Parallel { u_axis, v_axis },
            UvAttributes {
                offset: Vec2f::new(u_offset, v_offset),
                scale: Vec2f::new(x_scale, y_scale),
                rotation,
            },
        ))
    }

    /// Reads one `[ x y z offset ]` axis.
    fn read_uv_axis(&mut self) -> Result<(Vec3d, f32), ReadError> {
        self.expect(&Token::OpenBracket)?;
        let x = self.expect_number()?;
        let y = self.expect_number()?;
        let z = self.expect_number()?;
        let offset = self.expect_f32()?;
        self.expect(&Token::CloseBracket)?;
        Ok((Vec3d::new(x, y, z), offset))
    }

    /// Reads the `content_flags surface_flags value` trio, if it is there, and the
    /// `r g b` light colour Daikatana may put after it.
    ///
    /// It is optional even within a format that allows it, so this looks ahead rather
    /// than committing: three numbers in a row can only be the trio, since the next thing
    /// otherwise is a `(` starting the next face or a `}` ending the brush.
    fn read_optional_surface_attributes(&mut self) -> Result<Option<SurfaceAttributes>, ReadError> {
        let all_numbers = (0..3).all(|offset| {
            matches!(
                self.tokens.borrow_mut().peek(offset).map(|t| t.token),
                Some(Token::Number(_))
            )
        });
        if !all_numbers {
            return Ok(None);
        }

        let mut surface = SurfaceAttributes {
            content_flags: self.read_flag_bits()?,
            surface_flags: self.read_flag_bits()?,
            value: self.expect_number()? as i32,
            color: None,
        };
        // Daikatana's light colour, exactly three more numbers. Heretic II's tall_wall
        // lighting puts four there, which `read_optional_heretic2_lighting` takes.
        let number_at = |offset: usize| {
            matches!(
                self.tokens.borrow_mut().peek(offset).map(|t| t.token),
                Some(Token::Number(_))
            )
        };
        let colored = (0..3).all(number_at) && !number_at(3);
        if colored {
            // A channel is a byte; anything outside is held to the nearest end.
            let mut channel =
                || -> Result<u8, ReadError> { Ok(self.expect_number()?.clamp(0.0, 255.0) as u8) };
            surface.color = Some([channel()?, channel()?, channel()?]);
        }
        Ok(Some(surface))
    }

    /// Reads Heretic II's four lighting numbers when all four are there.
    fn read_optional_heretic2_lighting(&mut self) -> Result<Option<Box<[f32; 4]>>, ReadError> {
        let all_numbers = (0..4).all(|offset| {
            matches!(
                self.tokens.borrow_mut().peek(offset).map(|t| t.token),
                Some(Token::Number(_))
            )
        });
        if !all_numbers {
            return Ok(None);
        }
        let mut lighting = [0.0; 4];
        for channel in &mut lighting {
            *channel = self.expect_f32()?;
        }
        Ok(Some(Box::new(lighting)))
    }

    fn read_patch_dimension(&mut self) -> Result<usize, ReadError> {
        let value = self.expect_number()?;
        if value < 3.0
            || value.fract() != 0.0
            || value >= usize::MAX as f64
            || (value as usize).is_multiple_of(2)
        {
            return self.error("patch grid dimensions must be odd integers of at least 3");
        }
        Ok(value as usize)
    }

    fn read_patch_steps(&mut self) -> Result<u32, ReadError> {
        let n = self.expect_number()?;
        if !(0.0..=u32::MAX as f64).contains(&n) || n.fract() != 0.0 {
            return self.error("patch subdivisions must be nonnegative integers");
        }
        Ok(n as u32)
    }

    /// Reads a `patchDef2` or `patchDef3` body.
    ///
    /// The dimensions line is `( width height contents flags value )`, with `patchDef3`
    /// adding two subdivision counts after the height.
    fn read_patch(&mut self, line: usize, has_subdivisions: bool) -> Result<Patch, ReadError> {
        self.expect(&Token::OpenBrace)?;
        let material_name = self.expect_material_name()?.to_string();

        self.expect(&Token::OpenParen)?;
        let columns = self.read_patch_dimension()?;
        let rows = self.read_patch_dimension()?;
        let Some(points) = rows.checked_mul(columns) else {
            return self.error("patch grid dimensions overflow");
        };
        // The shortest possible point is "(0 0 0 0 0)".
        if points > self.source_len / 11 {
            return self.error("patch grid is too large for the input");
        }
        let subdivisions = if has_subdivisions {
            Some([self.read_patch_steps()?, self.read_patch_steps()?])
        } else {
            None
        };
        let parameters = [
            self.expect_number()?,
            self.expect_number()?,
            self.expect_number()?,
        ];
        self.expect(&Token::CloseParen)?;

        // Scatter the file's column-major input directly into the row-major
        // control grid. Avoid a vector per column and a second full grid.
        self.expect(&Token::OpenParen)?;
        let mut control_points = Vec::new();
        control_points
            .try_reserve_exact(points)
            .map_err(|_| ReadError::Parse {
                message: "could not allocate the patch control grid".into(),
                line,
            })?;
        control_points.resize(
            points,
            PatchControlPoint {
                position: Vec3d::zero(),
                uv: Vec2f::zero(),
            },
        );
        for column in 0..columns {
            self.expect(&Token::OpenParen)?;
            for row in 0..rows {
                self.expect(&Token::OpenParen)?;
                let x = self.expect_number()?;
                let y = self.expect_number()?;
                let z = self.expect_number()?;
                let u = self.expect_f32()?;
                let v = self.expect_f32()?;
                self.expect(&Token::CloseParen)?;
                control_points[row * columns + column] = PatchControlPoint {
                    position: Vec3d::new(x, y, z),
                    uv: Vec2f::new(u, v),
                };
            }
            self.expect(&Token::CloseParen)?;
        }
        self.expect(&Token::CloseParen)?;
        self.expect(&Token::CloseBrace)?;
        self.expect(&Token::CloseBrace)?;

        Ok(Patch {
            id: None,
            material_name,
            rows,
            columns,
            subdivisions,
            parameters,
            control_points,
            line,
        })
    }
}

/// What a brace-delimited block inside an entity turned out to be.
enum BrushOrPatch {
    Brush(Brush, bool),
    Patch(Patch),
}

/// The alias the brush reader returns, kept separate so its name reads well at the call
/// site.
type BrushOrPatch2 = Brush;

/// Three points on the plane a `brushDef3` face names as `( nx ny nz d )`.
///
/// idTech4 writes the plane as `n . p + d = 0`; normalization must scale `d` too. The three
/// are wound so that [`geometry_math::plane::from_points`] gives `n` back, which is the outward
/// normal -- the same thing a three-point face's winding carries. `None` when the normal
/// is too small to be a direction.
fn points_on_plane(normal: Vec3d, distance: f64) -> Option<[Vec3d; 3]> {
    let length = geometry_math::vec::length(normal);
    if !length.is_finite() || length < 1e-6 || !distance.is_finite() {
        return None;
    }
    let n = normal / length;
    let anchor = n * (-distance / length);

    // Any vector off the normal will do; the axis the normal leans on least is safest.
    let (ax, ay, az) = (n.x().abs(), n.y().abs(), n.z().abs());
    let helper = if ax <= ay && ax <= az {
        Vec3d::new(1.0, 0.0, 0.0)
    } else if ay <= az {
        Vec3d::new(0.0, 1.0, 0.0)
    } else {
        Vec3d::new(0.0, 0.0, 1.0)
    };
    let u = geometry_math::vec::normalize(geometry_math::vec::cross(n, helper));
    let v = geometry_math::vec::cross(n, u); // n, u, v right-handed
    let span = 64.0;
    // `geometry_math::plane::from_points` takes the normal as `cross(p3 - p1, p2 - p1)`, so the
    // second and third points are `v` then `u` for that cross product to come out `n`.
    Some([anchor, anchor + v * span, anchor + u * span])
}

/// Whether any brush face carried the `content surface value` trio.
fn any_face_has_surface_attributes(entities: &[Entity]) -> bool {
    entities.iter().any(|entity| {
        entity.brushes.iter().any(|brush| {
            brush
                .faces
                .iter()
                .any(|face| face.surface_attributes.is_some())
        })
    })
}

/// Reads the format from the worldspawn's `mapversion`, which is 220 for Valve 220.
fn format_from_worldspawn(entities: &[Entity]) -> Option<MapFormat> {
    let version = entities.first()?.property("mapversion")?;
    (version.trim() == "220").then_some(MapFormat::Valve)
}

#[cfg(test)]
mod streaming_tests {
    use super::*;

    #[test]
    fn material_spelling_survives_numeric_lookahead() {
        let mut reader = Reader::new("0012 +01 1e3", None, false);
        assert_eq!(
            reader.tokens.borrow_mut().peek(2).unwrap().token,
            Token::Number(1000.0)
        );
        for expected in ["0012", "+01", "1e3"] {
            assert_eq!(reader.expect_material_name().unwrap(), expected);
        }
    }

    #[test]
    fn direct_reads_preserve_lookahead_and_utf8_columns() {
        let mut reader = Reader::new("1 2 3 žluť//poznámka\n  4", None, false);
        assert_eq!(reader.expect_number().unwrap(), 1.0);
        assert_eq!(
            reader.tokens.borrow_mut().peek(1).unwrap().token,
            Token::Number(3.0)
        );
        assert_eq!(reader.expect_number().unwrap(), 2.0);
        assert_eq!(reader.expect_number().unwrap(), 3.0);
        assert_eq!(reader.advance().unwrap().token, Token::Word("žluť"));
        assert_eq!(reader.advance().unwrap().column, 13);
        assert_eq!(reader.expect_number().unwrap(), 4.0);
        assert!(reader.advance().is_none());
        assert_eq!(reader.line(), 2);
    }

    #[test]
    fn both_lighting_dialects_fit_the_initial_lookahead_and_share_materials() {
        let source = "( 0 0 0 ) ( 0 1 0 ) ( 0 0 1 ) 0012 0 0 0 1 1 0 1 2 3 4 5\n\
                      ( 0 0 0 ) ( 0 1 0 ) ( 0 0 1 ) \"0012\" 0 0 0 1 1 0 1 2 3 4 5 6\n}";
        let mut reader = Reader::new(source, None, false);
        let capacity = reader.tokens.borrow().pending.capacity();
        let first = reader.read_face().unwrap();
        let second = reader.read_face().unwrap();
        assert_eq!(first.surface_attributes.unwrap().color, Some([3, 4, 5]));
        assert!(first.heretic2_lighting.is_none());
        assert_eq!(second.surface_attributes.unwrap().color, None);
        assert_eq!(second.heretic2_lighting.as_deref(), Some(&[3., 4., 5., 6.]));
        assert_eq!(reader.advance().unwrap().token, Token::CloseBrace);
        assert_eq!(reader.materials.len(), 1);
        assert_eq!(first.material_name, "0012");
        assert!(std::ptr::eq(
            first.material_name.as_str(),
            second.material_name.as_str()
        ));
        assert_eq!(reader.tokens.borrow().pending.capacity(), capacity);
    }

    #[test]
    fn plane_errors_still_report_the_face_line_and_reason() {
        let points = "( 0 0 0 ) ( 1 0 0 ) ( 2 0 0 )";
        let normal = "\n\n( 0 0 0 0 )";
        let standard = format!("\n\n{points} stone 0 0 0 1 1");
        let primitive = format!("\n\n{points} ( ( 1 0 0 ) ( 0 1 0 ) ) stone");
        for error in [
            Reader::new(&standard, None, false).read_face().unwrap_err(),
            Reader::new(&primitive, None, false)
                .read_primitive_face(false)
                .unwrap_err(),
        ] {
            assert_eq!(
                error,
                ReadError::Parse {
                    message: "the three points of the face do not define a plane".into(),
                    line: 3,
                }
            );
        }
        assert_eq!(
            Reader::new(normal, None, false)
                .read_primitive_face(true)
                .unwrap_err(),
            ReadError::Parse {
                message: "the brushDef3 face plane has no direction".into(),
                line: 3,
            }
        );
    }

    #[test]
    fn lookahead_keeps_at_most_four_tokens() {
        let source = "( 1 2 3 ) // comment\n".repeat(100);
        let reader = Reader::new(&source, None, false);
        let mut cursor = reader.tokens.into_inner();
        let mut count = 0;
        while cursor.peek(0).is_some() {
            cursor.peek(3);
            assert!(cursor.pending.len() <= 4);
            cursor.pending.pop_front();
            count += 1;
        }
        assert_eq!(count, 600);
        assert!(cursor.error.is_none());
    }

    #[test]
    fn later_lexical_errors_still_take_precedence_over_syntax_errors() {
        for source in ["unexpected\n\"unterminated", "unexpected\n/* unterminated"] {
            let expected = super::super::tokenizer::tokenize(source).unwrap_err();
            assert_eq!(read_map(source, None), Err(ReadError::Tokenize(expected)));
        }
        assert!(matches!(
            read_map("unexpected", None),
            Err(ReadError::Parse { line: 1, .. })
        ));
    }

    #[test]
    fn streaming_matches_eager_tokens_and_spans_in_both_string_modes() {
        let source =
            "// header\n{ \"name\" \"žluťoučký\" ( 1 -2 .5 ) [ 0 1 0 ] /* ignored */ stone }";
        for literal in [false, true] {
            let mut lexer = Tokenizer::new(source).with_literal_strings(literal);
            let mut expected = Vec::new();
            while let Some(token) = lexer.next_token().unwrap() {
                expected.push(token);
            }
            let reader = Reader::new(source, None, literal);
            let mut cursor = reader.tokens.into_inner();
            for token in expected {
                cursor.peek(2);
                assert_eq!(cursor.peek(0), Some(token));
                cursor.pending.pop_front();
            }
            assert_eq!(cursor.peek(0), None);
            assert!(cursor.error.is_none());
        }
    }
}
