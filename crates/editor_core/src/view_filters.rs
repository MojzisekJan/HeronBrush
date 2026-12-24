//! What the views draw.
//!
//! Map-view visibility options, including filters for tags from the active game configuration.
//!
//! Filters are a view's business, not the document's. The document is asked what to draw
//! and is handed the filters to answer with, rather than holding them: two views could
//! want different answers, and a filter is not something a saved map remembers.

use crate::i18n::{counted, fill, tr, translation_key};
use geometry_math::vec::Vec3d;
use map_model::PropertyText;

/// Which entity links are drawn.
///
/// `Preferences::EntityLinkMode`. A busy map has hundreds of links and drawing them all
/// hides the map behind them; showing only the selection's is what makes them readable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EntityLinkMode {
    /// Every link in the map.
    All,
    /// The links the selection reaches by following links, however many hops away.
    Transitive,
    /// Only the links touching what is selected.
    #[default]
    Connected,
    /// None.
    None,
}

impl EntityLinkMode {
    /// Every mode, in the order the panel lists them.
    pub const ALL: [EntityLinkMode; 4] = [
        EntityLinkMode::All,
        EntityLinkMode::Transitive,
        EntityLinkMode::Connected,
        EntityLinkMode::None,
    ];

    /// The label the panel shows.
    pub fn name(self) -> &'static str {
        match self {
            EntityLinkMode::All => translation_key("All links"),
            EntityLinkMode::Transitive => translation_key("The selection's chain"),
            EntityLinkMode::Connected => translation_key("Near selection"),
            EntityLinkMode::None => translation_key("No links"),
        }
    }
}

/// What the views draw.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewFilters {
    /// Temporary 3D section, never part of map or history data.
    pub section: render::section::Section,
    /// Whether brushes are drawn.
    pub show_brushes: bool,
    /// Whether point entities are drawn.
    pub show_point_entities: bool,
    /// Whether a point entity is drawn as the model its class names, where there is one.
    ///
    /// `View Filter > Toggle show point entity models`. Off draws the box instead, which
    /// is what a class with no model, or one whose file is not on this machine, gets
    /// either way.
    pub show_point_entity_models: bool,
    /// Whether an entity's class is written beside it in the 2D views.
    pub show_entity_classnames: bool,
    /// Whether a group's outline is drawn around what is in it.
    pub show_group_bounds: bool,
    /// Whether Bézier patches are drawn.
    pub show_patches: bool,
    /// Whether a face is drawn with its material or in a flat colour.
    ///
    /// `Preferences::FaceRenderMode`, less the mode that draws nothing at all.
    pub textured_faces: bool,
    /// Debug perspective view: triangle edges, no filled surfaces or textures.
    pub wireframe: bool,
    /// Play continuous brush motion in the perspective view only.
    pub preview_motion: bool,
    pub animation_frame: Option<u32>,
    pub animation_fps: u32,
    pub animation_auto_key: bool,
    pub animation_rotate: bool,
    pub animation_edit_pivot: bool,
    pub onion_frames: u8,
    pub onion_step: u32,
    /// Whether the brushes' edges are drawn over their faces.
    pub show_edges: bool,
    pub show_export_hidden: bool,
    /// Whether a box is drawn around each brush entity's brushes.
    pub show_brush_entity_bounds: bool,
    /// Which entity links are drawn.
    pub entity_links: EntityLinkMode,
}

impl ViewFilters {
    pub fn brush_edges(
        &self,
        brush: &map_model::brush::Brush,
    ) -> Vec<(geometry_math::vec::Vec3d, geometry_math::vec::Vec3d)> {
        let mut edges = Vec::with_capacity(brush.geometry().edges().len());
        edges.extend(self.visible_edges(brush));
        edges
    }

    pub(crate) fn visible_edges(
        self,
        brush: &map_model::brush::Brush,
    ) -> impl Iterator<Item = (Vec3d, Vec3d)> + '_ {
        let geometry = brush.geometry();
        let show_all =
            self.show_export_hidden || !brush.faces().iter().any(|face| face.export_hidden);
        let visible = move |edge| {
            let face = geometry.half_edge(edge).face;
            brush
                .source_face_index(face.index())
                .is_some_and(|source| !brush.faces()[source].export_hidden)
        };
        // A shared edge is drawn once if either adjacent surface is visible.
        geometry
            .edges()
            .iter()
            .zip(brush.iter_edge_positions())
            .filter_map(move |(edge, positions)| {
                (show_all || visible(edge.first) || visible(edge.second)).then_some(positions)
            })
    }

    pub fn geometry_only(mut self) -> Self {
        self.section = Default::default();
        self.animation_frame = None;
        self.animation_fps = 30;
        self.animation_auto_key = false;
        self.animation_rotate = false;
        self.animation_edit_pivot = false;
        self.onion_frames = 0;
        self.onion_step = 5;
        self
    }
}
impl Default for ViewFilters {
    fn default() -> Self {
        Self {
            section: Default::default(),
            show_brushes: true,
            show_point_entities: true,
            show_point_entity_models: true,
            show_entity_classnames: true,
            show_group_bounds: true,
            show_patches: true,
            textured_faces: true,
            wireframe: false,
            preview_motion: false,
            animation_frame: None,
            animation_fps: 30,
            animation_auto_key: false,
            animation_rotate: false,
            animation_edit_pivot: false,
            onion_frames: 0,
            onion_step: 5,
            show_edges: true,
            show_export_hidden: true,
            show_brush_entity_bounds: true,
            entity_links: EntityLinkMode::default(),
        }
    }
}

/// One entity aiming at another.
#[derive(Debug, Clone, PartialEq)]
pub struct EntityLink {
    /// Where the link starts, at the entity doing the targeting.
    pub from: Vec3d,
    /// Where it ends, at the entity being targeted.
    pub to: Vec3d,
    /// Whether either end is selected, which is what `Connected` keeps.
    pub touches_selection: bool,
    /// Whether the selection reaches either end by following links, which is what
    /// `Transitive` keeps. A link that touches the selection reaches it too.
    pub reaches_selection: bool,
    /// The targeting key the link is made by (`target`, `killtarget2`, ...).
    pub key: PropertyText,
    /// The name it aims at.
    pub name: PropertyText,
}

impl EntityLink {
    /// Whether the link removes what it aims at (`killtarget`) rather than firing it,
    /// which the views draw in their own colour.
    pub fn kills(&self) -> bool {
        self.key
            .trim_end_matches(|c: char| c.is_ascii_digit())
            .eq_ignore_ascii_case("killtarget")
    }

    /// What the views write by a link that touches the selection: `killtarget → lamp`.
    pub fn label(&self) -> String {
        format!("{} → {}", self.key, self.name)
    }
}

impl EntityLinkMode {
    /// Whether a link is drawn under this mode, `getLinks`' choice of visitor.
    pub fn shows(self, link: &EntityLink) -> bool {
        match self {
            EntityLinkMode::All => true,
            EntityLinkMode::Transitive => link.reaches_selection,
            EntityLinkMode::Connected => link.touches_selection,
            EntityLinkMode::None => false,
        }
    }
}

/// Tells the console what turning a tag on or off did.
pub fn report_tag_outcome(name: &str, outcome: Option<crate::document::TagOutcome>) {
    use crate::document::TagOutcome;
    match outcome {
        Some(TagOutcome::Changed(0)) => {
            crate::say!("{}", fill("The selection already matches \"{}\"", &[name]))
        }
        Some(TagOutcome::Changed(count)) => {
            crate::say!(
                "{}",
                fill("Changed {} for \"{}\"", &[&counted(count, "face"), name])
            )
        }
        Some(TagOutcome::Ambiguous { used, changed }) => {
            crate::say!(
                "{}",
                fill(
                    "\"{}\" matches several materials. Put \"{}\" on {}",
                    &[name, &used, &counted(changed, "face")]
                )
            )
        }
        Some(TagOutcome::NoMaterial) => {
            crate::complain!("{}", fill("No loaded material matches \"{}\"", &[name]))
        }
        Some(TagOutcome::NoSelection) => {
            crate::complain!("{}", tr("Select some faces or brushes first"))
        }
        Some(TagOutcome::Unsupported) | None => {
            crate::complain!("{}", fill("\"{}\" cannot be changed from here", &[name]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wireframe_emits_shared_edges_once_and_hides_only_fully_hidden_edges() {
        use geometry_math::bbox::Bbox3d;
        let cube = map_model::shapes::create_cuboid(
            &Bbox3d::from_scalars(-256., 256.),
            &Bbox3d::from_scalars(-32., 32.),
            "stone",
        )
        .unwrap();
        let mut filters = ViewFilters {
            show_export_hidden: false,
            ..Default::default()
        };
        assert_eq!(filters.brush_edges(&cube).len(), 12);
        let mut faces = cube.faces().to_vec();
        faces[0].export_hidden = true;
        let brush = cube.with_exact_face_attributes(&faces).unwrap();
        assert_eq!(filters.brush_edges(&brush).len(), 12);
        for face in &mut faces {
            face.export_hidden = true;
        }
        faces[0].export_hidden = false;
        let brush = cube.with_exact_face_attributes(&faces).unwrap();
        assert_eq!(filters.brush_edges(&brush).len(), 4);
        filters.show_export_hidden = true;
        assert_eq!(filters.brush_edges(&brush).len(), 12);
    }

    #[test]
    fn everything_is_drawn_until_something_is_turned_off() {
        let filters = ViewFilters::default();
        assert!(filters.show_brushes);
        assert!(filters.show_point_entities);
        assert!(filters.show_point_entity_models);
        assert!(filters.show_entity_classnames);
        assert!(filters.show_group_bounds);
        assert!(filters.show_patches);
    }

    #[test]
    fn links_start_out_showing_only_what_is_selected() {
        // A busy map has hundreds, and all of them at once hides the map behind them.
        assert_eq!(
            ViewFilters::default().entity_links,
            EntityLinkMode::Connected
        );
    }

    #[test]
    fn every_link_mode_has_a_label() {
        for mode in EntityLinkMode::ALL {
            assert!(!mode.name().is_empty());
        }
    }
}
