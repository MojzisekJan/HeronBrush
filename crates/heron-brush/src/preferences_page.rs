//! The Preferences window, backed by editor_core's typed settings.
//!
//! A sidebar lists the categories under a search field; the chosen category shows its
//! settings as inspector rows in cards, the label on the left and the control on the
//! right, with a reset button at the end of every row whose value is not the default.
//! A change applies at once and is written to the store.
use std::cell::RefCell;

use crate::{colour_picker, dialog, disk_checks::Checks, theme, widgets};
use editor_core::{
    document::Document,
    games::Game,
    i18n::{fill, tr, translation_key},
    preferences::{self, Color, ColorScheme, Keymap, Layout, Preferences},
};
use eframe::egui::{self, Rect, Sense, Stroke};

/// File chooser grants live in the user profile, never in the map.
pub(crate) fn save_local_permissions() {
    if !cfg!(test) {
        if let Err(error) = preferences::current().save(&Preferences::default_path()) {
            editor_core::complain!("Could not save local permissions: {error}");
        }
    }
}

/// One preference row: the `Preferences` field and its label.
type Row = (&'static str, &'static str);
/// A heading and the rows under it. An empty heading draws no title.
type Section = (&'static str, &'static [Row]);

/// The categories after Overview, in sidebar order, with their headings and labels.
const PAGES: [(&str, &[Section]); 8] = [
    (
        translation_key("Git"),
        &[(
            translation_key("Git"),
            &[
                ("git_executable", translation_key("Executable")),
                (
                    "git_local_timeout",
                    translation_key("Local timeout (seconds)"),
                ),
                (
                    "git_network_timeout",
                    translation_key("Network timeout (seconds)"),
                ),
                ("git_history_limit", translation_key("History limit")),
                ("git_preview_kib", translation_key("Preview limit (KiB)")),
                (
                    "git_fetch_minutes",
                    translation_key("Fetch interval (minutes, 0 disables)"),
                ),
                (
                    "git_copy_directory",
                    translation_key("Revision copies folder"),
                ),
                (
                    "git_reserve_mib",
                    translation_key("Free space reserve (MiB)"),
                ),
                (
                    "git_comparison_opacity",
                    translation_key("Comparison opacity"),
                ),
                ("git_added_color", translation_key("Added colour")),
                ("git_removed_color", translation_key("Removed colour")),
                ("git_changed_color", translation_key("Changed colour")),
            ],
        )],
    ),
    (
        translation_key("Games"),
        &[
            (
                translation_key("Game"),
                &[
                    ("game", translation_key("Game")),
                    ("game_path", translation_key("Where it is")),
                    ("game_mods", translation_key("Mods")),
                    ("collab_nickname", translation_key("Collaboration name")),
                    ("collab_color", translation_key("Colour")),
                ],
            ),
            (
                translation_key("Local permissions"),
                &[
                    ("approved_exports", translation_key("Export")),
                    ("approved_materials", translation_key("Materials")),
                ],
            ),
        ],
    ),
    (
        translation_key("View"),
        &[
            (
                translation_key("Window"),
                &[
                    ("show_assets_tab", translation_key("Show Assets tab")),
                    #[cfg(not(any(
                        target_arch = "wasm32",
                        target_os = "android",
                        target_os = "ios"
                    )))]
                    ("show_git_tab", translation_key("Show Git tab")),
                    ("interface_scale", translation_key("Interface scale (%)")),
                    ("map_view_layout", translation_key("Layout")),
                    ("color_scheme", translation_key("Colour scheme")),
                    (
                        "use_system_accent",
                        translation_key("Use system accent colour"),
                    ),
                    ("custom_accent", translation_key("Custom accent colour")),
                    ("language", translation_key("Language")),
                    (
                        "show_simulation_preview_button",
                        translation_key("Show animation preview button"),
                    ),
                ],
            ),
            (
                translation_key("Axes"),
                &[("show_axes", translation_key("Show world axes"))],
            ),
            (
                translation_key("Grid"),
                &[("grid_alpha", translation_key("Grid opacity on faces"))],
            ),
            (
                translation_key("Leak check"),
                &[("leak_check_cell_size", translation_key("Cell size"))],
            ),
            (
                translation_key("Editing"),
                &[
                    ("smart_guides", translation_key("Smart guides in 2D")),
                    ("smart_guide_snap", translation_key("Snap to smart guides")),
                    (
                        "alignment_lock",
                        translation_key("Keep the mapping when a brush moves"),
                    ),
                    (
                        "uv_lock",
                        translation_key("Keep the mapping when a brush turns"),
                    ),
                ],
            ),
        ],
    ),
    (
        translation_key("Colours"),
        &[
            (
                translation_key("The view"),
                &[
                    ("background_color", translation_key("Background")),
                    ("grid_color_2d", translation_key("Grid")),
                    ("x_axis_color", translation_key("X axis")),
                    ("y_axis_color", translation_key("Y axis")),
                    ("z_axis_color", translation_key("Z axis")),
                    ("portal_file_color", translation_key("Portals")),
                    ("point_file_color", translation_key("Leak trace")),
                    ("soft_map_bounds_color", translation_key("Soft map bounds")),
                ],
            ),
            (
                translation_key("Geometry"),
                &[
                    ("face_color", translation_key("Faces")),
                    ("selected_face_color", translation_key("Selected faces")),
                    ("locked_face_color", translation_key("Locked faces")),
                    ("edge_color", translation_key("Edges")),
                    ("selected_edge_color", translation_key("Selected edges")),
                    ("locked_edge_color", translation_key("Locked edges")),
                    (
                        "undefined_entity_color",
                        translation_key("Entity with no definition"),
                    ),
                    (
                        "selection_bounds_color",
                        translation_key("Selection bounds"),
                    ),
                    (
                        "info_overlay_text_color",
                        translation_key("Info overlay text"),
                    ),
                    (
                        "info_overlay_background_color",
                        translation_key("Info overlay background"),
                    ),
                    (
                        "selected_info_overlay_text_color",
                        translation_key("Picked info overlay text"),
                    ),
                    (
                        "selected_info_overlay_background_color",
                        translation_key("Picked info overlay background"),
                    ),
                    (
                        "weak_info_overlay_background_alpha",
                        translation_key("Size label background opacity"),
                    ),
                    ("entity_link_color", translation_key("Entity link")),
                    (
                        "selected_entity_link_color",
                        translation_key("Entity link near the selection"),
                    ),
                    (
                        "kill_entity_link_color",
                        translation_key("Entity link that removes its target"),
                    ),
                    ("group_color", translation_key("Groups")),
                    ("linked_group_color", translation_key("Linked groups")),
                ],
            ),
            (
                translation_key("Handles"),
                &[
                    ("handle_color", translation_key("Handle")),
                    ("selected_handle_color", translation_key("Selected handle")),
                    ("clip_handle_color", translation_key("Clip handle")),
                    ("clip_face_color", translation_key("Clip plane")),
                    ("resize_handle_color", translation_key("Extrude handle")),
                    ("rotate_handle_color", translation_key("Rotate ring")),
                    ("scale_handle_color", translation_key("Scale handle")),
                    ("shear_outline_color", translation_key("Shear outline")),
                ],
            ),
        ],
    ),
    (
        translation_key("Mouse"),
        &[
            (
                translation_key("Looking around"),
                &[
                    ("camera_look_speed", translation_key("Look speed")),
                    (
                        "invert_horizontal_look",
                        translation_key("Invert horizontal look"),
                    ),
                    (
                        "invert_vertical_look",
                        translation_key("Invert vertical look"),
                    ),
                ],
            ),
            (
                translation_key("Panning"),
                &[
                    ("camera_pan_speed", translation_key("Pan speed")),
                    (
                        "invert_horizontal_pan",
                        translation_key("Invert horizontal pan"),
                    ),
                    (
                        "invert_vertical_pan",
                        translation_key("Invert vertical pan"),
                    ),
                    ("invert_mouse_wheel", translation_key("Invert mouse wheel")),
                ],
            ),
            (
                translation_key("Moving"),
                &[
                    ("camera_move_speed", translation_key("Move speed")),
                    (
                        "camera_enable_alt_move",
                        translation_key("Alt + middle-drag moves the camera"),
                    ),
                    (
                        "camera_alt_move_invert",
                        translation_key("Invert that Alt move"),
                    ),
                    ("camera_fly_move_speed", translation_key("Fly speed")),
                    (
                        "camera_move_in_cursor_dir",
                        translation_key("Move towards the pointer"),
                    ),
                    ("camera_fov", translation_key("Field of view")),
                    ("link_2d_cameras", translation_key("Link 2D views")),
                ],
            ),
            (
                translation_key("Handles"),
                &[
                    (
                        "drag_occluded_vertices_2d",
                        translation_key("Move occluded vertices in 2D"),
                    ),
                    ("handle_radius", translation_key("Handle radius")),
                    (
                        "rotate_handle_radius",
                        translation_key("Rotate ring radius"),
                    ),
                ],
            ),
        ],
    ),
    (
        translation_key("Keyboard"),
        &[
            (
                translation_key("Shortcuts"),
                &[("keymap", translation_key("Keymap"))],
            ),
            (
                translation_key("Custom shortcuts"),
                &[("keyboard_bindings", translation_key("Custom shortcuts"))],
            ),
        ],
    ),
    (
        translation_key("Renderer"),
        &[
            (
                "",
                &[
                    ("realistic_shading", translation_key("Realistic shading")),
                    ("selection_outline", translation_key("Outline selection")),
                ],
            ),
            (
                translation_key("Light"),
                &[
                    ("sun_color", translation_key("Sun")),
                    ("sun_elevation", translation_key("Sun elevation")),
                    ("sun_azimuth", translation_key("Sun azimuth")),
                    ("sun_intensity", translation_key("Sun brightness")),
                    ("procedural_sky", translation_key("Procedural sky")),
                    ("sky_color", translation_key("Sky")),
                    ("horizon_color", translation_key("Horizon")),
                    ("ground_color", translation_key("Ground")),
                    (
                        "ambient_intensity",
                        translation_key("Sky and ground brightness"),
                    ),
                    ("exposure", translation_key("Exposure")),
                    ("tone_mapper", translation_key("Tone mapping")),
                    (
                        "dynamic_resolution",
                        translation_key("Dynamic resolution while navigating"),
                    ),
                    (
                        "indirect_occlusion",
                        translation_key("Indirect light occlusion"),
                    ),
                    ("entity_lights", translation_key("Entity lights")),
                    ("texture_memory_mb", translation_key("Texture memory (MB)")),
                ],
            ),
            (
                translation_key("Shadows"),
                &[
                    ("shadows", translation_key("Cast shadows")),
                    ("shadow_map_size", translation_key("Shadow map size")),
                    ("shadow_bias", translation_key("Shadow bias")),
                    ("shadow_softness", translation_key("Shadow softness")),
                    ("contact_shadows", translation_key("Contact shadows")),
                    (
                        "contact_shadow_distance",
                        translation_key("Contact distance"),
                    ),
                    ("contact_shadow_samples", translation_key("Contact samples")),
                ],
            ),
            (
                translation_key("Ambient occlusion"),
                &[
                    (
                        "ambient_occlusion",
                        translation_key("Darken creases and corners"),
                    ),
                    ("ao_radius", translation_key("Radius")),
                    ("ao_strength", translation_key("Strength")),
                ],
            ),
            (
                translation_key("MatCap"),
                &[("matcap", translation_key("Material capture"))],
            ),
            (
                translation_key("Cavity"),
                &[
                    ("cavity", translation_key("Emphasize edges and corners")),
                    ("cavity_radius", translation_key("Radius")),
                    ("cavity_ridge", translation_key("Ridges")),
                    ("cavity_valley", translation_key("Valleys")),
                ],
            ),
            (
                translation_key("Reflections"),
                &[
                    ("reflections", translation_key("Reflect what is on screen")),
                    ("reflection_distance", translation_key("Distance")),
                    ("reflection_samples", translation_key("Samples")),
                    ("reflection_strength", translation_key("Strength")),
                ],
            ),
            (
                translation_key("Bloom"),
                &[
                    ("bloom", translation_key("Let bright surfaces bleed")),
                    ("bloom_threshold", translation_key("Threshold")),
                    ("bloom_intensity", translation_key("Intensity")),
                ],
            ),
            (
                translation_key("Surfaces"),
                &[
                    (
                        "default_roughness",
                        translation_key("Roughness with no material"),
                    ),
                    (
                        "default_metalness",
                        translation_key("Metalness with no material"),
                    ),
                    ("accumulate", translation_key("Keep sampling a still view")),
                    ("accumulation_samples", translation_key("Samples")),
                    ("antialiasing", translation_key("Smooth edges")),
                ],
            ),
        ],
    ),
    (
        translation_key("Updates"),
        &[(
            translation_key("Application updates"),
            &[
                ("update_repository", translation_key("GitHub repository")),
                (
                    "update_on_startup",
                    translation_key("Check for updates on startup"),
                ),
                ("update_prereleases", translation_key("Include prereleases")),
            ],
        )],
    ),
];

/// The Overview's cards: the settings most often changed, gathered from the other
/// categories, which the sidebar reaches.
const OVERVIEW: [Section; 4] = [
    (
        translation_key("Appearance"),
        &[
            ("interface_scale", translation_key("Interface scale (%)")),
            ("panel_opacity", translation_key("Panel opacity (%)")),
            ("color_scheme", translation_key("Colour scheme")),
            ("map_view_layout", translation_key("Layout")),
            ("language", translation_key("Language")),
        ],
    ),
    (
        translation_key("Editing"),
        &[
            (
                "drag_occluded_vertices_2d",
                translation_key("Move vertices behind the selected vertex"),
            ),
            (
                "alignment_lock",
                translation_key("Keep the mapping when a brush moves"),
            ),
            (
                "uv_lock",
                translation_key("Keep the mapping when a brush turns"),
            ),
            (
                "recovery_enabled",
                translation_key("Keep crash recovery copies"),
            ),
            (
                "recovery_interval",
                translation_key("Recovery copy interval (s)"),
            ),
        ],
    ),
    (
        translation_key("View"),
        &[
            ("show_axes", translation_key("Show world axes")),
            ("camera_fov", translation_key("Field of view")),
        ],
    ),
    (
        translation_key("Manual"),
        &[
            ("manual_font_size", translation_key("Manual font size")),
            ("manual_show_contents", translation_key("Show contents")),
        ],
    ),
];

/// Fields edited outside Preferences (the export window and the Assets tab). A search
/// finds them too, so nothing in the shared type is out of reach.
const ELSEWHERE: [Section; 4] = [
    (
        translation_key("Export"),
        &[("export_target", translation_key("Engine"))],
    ),
    (
        translation_key("Assets"),
        &[("asset_library", translation_key("Asset library"))],
    ),
    (
        translation_key("Entity"),
        &[("entity_browser_height", translation_key("Height"))],
    ),
    (
        translation_key("Material browser"),
        &[
            (
                "material_browser_hidden_folders",
                translation_key("Texture folders"),
            ),
            ("material_browser_face_height", translation_key("Face")),
            (
                "material_browser_window_height",
                translation_key("UV editor"),
            ),
        ],
    ),
];

/// The sidebar's categories: Overview, then the pages.
const CATEGORIES: usize = PAGES.len() + 1;
/// Where [`search`] files the [`ELSEWHERE`] rows: after the last category.
const ELSEWHERE_PAGE: usize = CATEGORIES;

/// The note under the keymap choice.
const KEYMAP_NOTE: &str =
    "Blender's bindings, as near as a tool-based editor comes to them: G selects \
     and moves, R turns, S scales, E sweeps, Tab and 1/2/3 are the vertex, edge \
     and face tools, K clips, B selects, A selects everything and Alt+A drops it, \
     X deletes, Shift+D duplicates, H hides and Alt+H shows again, Ctrl+Shift+Z \
     redoes. Everything else is the same in both.";

/// The three colour schemes, in the order the chooser lists them.
const COLOR_SCHEMES: [(ColorScheme, &str); 3] = [
    (
        ColorScheme::System,
        translation_key("colour scheme|Follow the desktop"),
    ),
    (ColorScheme::Light, translation_key("colour scheme|Light")),
    (ColorScheme::Dark, translation_key("colour scheme|Dark")),
];

/// The window's size, which fits inside the editor's own 1360x760 window when dialogs are
/// drawn inside it.
const SIZE: [f32; 2] = [940.0, 660.0];
/// The sidebar's width.
const SIDEBAR_WIDTH: f32 = 196.0;
/// The widest a row's control grows.
const CONTROL_MAX: f32 = 280.0;
/// The widest a number grows: a number needs less room than a name.
const SPIN_MAX: f32 = 160.0;
/// The room at a row's end for its reset button, kept whether or not it shows so the
/// controls line up.
const RESET_SLOT: f32 = 24.0;

thread_local! {
    /// The games found when the window opened: reading every configuration on each frame
    /// would be far too slow.
    static GAMES: RefCell<Vec<Game>> = const { RefCell::new(Vec::new()) };
    /// Whether the Overview is being drawn, whose field of view stops at 120.
    static IN_OVERVIEW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// What a [`field`] call does with the field it names.
enum Action<'a> {
    /// Draws its control.
    Draw(&'a mut egui::Ui),
    /// Puts it back to its value in the defaults.
    Reset(&'a Preferences),
    /// Record only fields changed by Restore, moving the previous values into its undo.
    Restore(&'a Preferences, &'a mut Restore),
    /// Says whether it is at its value in the defaults.
    IsDefault(&'a Preferences, &'a mut bool),
}

/// Does `action` to the field `name`. Returns false for a name that is not a field,
/// which the tests use to catch a typo in the tables.
fn field(settings: &mut Preferences, name: &str, action: Action) -> bool {
    macro_rules! fields {
        ($($f:ident),* $(,)?) => {
            match name {
                $(stringify!($f) => {
                    match action {
                        Action::Draw(ui) => settings.$f.control(ui, name),
                        Action::Reset(defaults) => settings.$f = defaults.$f.clone(),
                        Action::Restore(defaults, undo) => {
                            if settings.$f != defaults.$f {
                                undo.previous.$f = std::mem::replace(&mut settings.$f, defaults.$f.clone());
                                undo.fields.push(stringify!($f));
                            }
                        }
                        Action::IsDefault(defaults, same) => *same = settings.$f.same(&defaults.$f),
                    }
                    true
                })*
                _ => false,
            }
        };
    }
    fields!(
        approved_exports,
        approved_materials,
        update_repository,
        update_on_startup,
        update_prereleases,
        manual_font_size,
        manual_show_contents,
        show_assets_tab,
        show_git_tab,
        git_executable,
        git_local_timeout,
        git_network_timeout,
        git_history_limit,
        git_preview_kib,
        git_fetch_minutes,
        git_copy_directory,
        git_reserve_mib,
        git_comparison_opacity,
        git_added_color,
        git_removed_color,
        git_changed_color,
        show_simulation_preview_button,
        panel_opacity,
        interface_scale,
        color_scheme,
        use_system_accent,
        custom_accent,
        game,
        game_path,
        game_mods,
        export_target,
        map_view_layout,
        language,
        keymap,
        keyboard_bindings,
        material_browser_hidden_folders,
        material_browser_face_height,
        material_browser_window_height,
        entity_browser_height,
        asset_library,
        collab_nickname,
        collab_color,
        show_axes,
        background_color,
        x_axis_color,
        y_axis_color,
        z_axis_color,
        soft_map_bounds_color,
        face_color,
        selected_face_color,
        locked_face_color,
        edge_color,
        selected_edge_color,
        locked_edge_color,
        undefined_entity_color,
        selection_bounds_color,
        info_overlay_text_color,
        info_overlay_background_color,
        selected_info_overlay_text_color,
        selected_info_overlay_background_color,
        weak_info_overlay_background_alpha,
        entity_link_color,
        selected_entity_link_color,
        kill_entity_link_color,
        group_color,
        linked_group_color,
        handle_color,
        selected_handle_color,
        clip_handle_color,
        clip_face_color,
        resize_handle_color,
        rotate_handle_color,
        scale_handle_color,
        shear_outline_color,
        grid_color_2d,
        grid_alpha,
        smart_guides,
        smart_guide_snap,
        camera_look_speed,
        invert_horizontal_look,
        invert_vertical_look,
        camera_pan_speed,
        invert_horizontal_pan,
        invert_vertical_pan,
        camera_move_speed,
        camera_enable_alt_move,
        camera_alt_move_invert,
        camera_fly_move_speed,
        camera_fov,
        camera_move_in_cursor_dir,
        invert_mouse_wheel,
        link_2d_cameras,
        drag_occluded_vertices_2d,
        handle_radius,
        rotate_handle_radius,
        point_file_color,
        portal_file_color,
        leak_check_cell_size,
        alignment_lock,
        uv_lock,
        recovery_enabled,
        recovery_interval,
        realistic_shading,
        selection_outline,
        shadows,
        shadow_map_size,
        shadow_bias,
        shadow_softness,
        contact_shadows,
        contact_shadow_distance,
        contact_shadow_samples,
        ambient_occlusion,
        ao_radius,
        ao_strength,
        matcap,
        cavity,
        cavity_radius,
        cavity_ridge,
        cavity_valley,
        reflections,
        reflection_distance,
        reflection_samples,
        reflection_strength,
        bloom,
        bloom_threshold,
        bloom_intensity,
        exposure,
        tone_mapper,
        dynamic_resolution,
        indirect_occlusion,
        entity_lights,
        texture_memory_mb,
        accumulate,
        accumulation_samples,
        antialiasing,
        procedural_sky,
        sky_color,
        horizon_color,
        ground_color,
        sun_elevation,
        sun_azimuth,
        sun_color,
        sun_intensity,
        ambient_intensity,
        default_roughness,
        default_metalness,
    )
}

/// The defaults as the current colour scheme has them: the view colours that follow the
/// scheme are on its side, so they do not read as changed in the light scheme.
fn scheme_defaults() -> Preferences {
    preferences::scheme_defaults(theme::is_dark())
}

/// Takes the tags and face-flag names of `game` and reloads the entity models after a
/// change: the game is what names the tags, and its path is where a class's model is
/// looked for. With no game the tags stay as they are.
pub fn apply_game(document: &mut Document, game: Option<&Game>) {
    // Keep an open map's format, but apply the same profile as when opening it.
    editor_core::document_setup::apply_game(document, game, true);
    if game.is_none() {
        document.set_merge_groups_on_export(false);
        document.set_writes_default_properties(true);
        document.set_default_uv_scale(None);
    }
    document.load_entity_models();
}

/// One row a search found, with the category and heading it is under.
#[derive(Debug, Clone, Copy)]
struct Hit {
    page: usize,
    heading: &'static str,
    row: Row,
}

struct Restore {
    previous: Preferences,
    fields: Vec<&'static str>,
    until: f64,
}

#[derive(Default)]
pub struct PreferencesPage {
    pub open: bool,
    query: String,
    /// The category in front: 0 is Overview, then the pages.
    page: usize,
    /// Why the store could not be written, after a change that still applies.
    error: String,
    /// Whether the window was open last frame, so the games are read once per opening.
    was_open: bool,
    /// Only the settings actually drawn are eligible for Restore.
    drawn: Vec<&'static str>,
    restored: Option<Restore>,
    /// The preferences in force are not on disk yet: a control is being dragged.
    unsaved: bool,
}

/// Do not publish a stale frame if another callback replaced the preferences.
fn has_changes(version: u64, settings: &Preferences) -> bool {
    version == preferences::version() && preferences::pref(|current| current != settings)
}

/// How long the Undo after a Restore stays, in seconds.
const UNDO_RESTORE: f64 = 10.0;
impl PreferencesPage {
    /// Shows the window while it is open. Returns true when the game or its path changed,
    /// which the caller passes on to the open map with [`apply_game`].
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        if !self.open {
            self.was_open = false;
            self.save_after_drag(false, &Preferences::default_path());
            return false;
        }
        if !self.was_open {
            self.was_open = true;
            GAMES.with(|games| *games.borrow_mut() = editor_core::games::all());
        }
        let version = preferences::version();
        let mut settings = preferences::current();
        let defaults = scheme_defaults();
        let mut close = false;
        let mut restore = false;
        let mut undo = false;
        let now = ctx.input(|i| i.time);
        if self.restored.as_ref().is_some_and(|undo| now > undo.until) {
            self.restored = None;
        }
        // The button says how much it puts back: the page in front, or what a search
        // shows.
        let restore_label = if searching(&self.query) {
            tr("Restore shown settings")
        } else {
            tr("Restore page defaults")
        };
        let offer_undo = self.restored.is_some();
        let embedded = ctx.embed_viewports();
        let mut dragging = false;
        self.drawn.clear();
        self.open = dialog::show(ctx, "preferences", tr("Preferences"), SIZE, |ui, part| {
            if part == dialog::Part::Actions {
                close = dialog::button(ui, tr("Close"), true).clicked();
                // The rest of the strip from the left: the button puts back only the
                // category in front of the user, or the rows a search shows.
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    restore = dialog::button(ui, restore_label, true).clicked();
                    if offer_undo {
                        undo = dialog::button(ui, tr("Undo"), true).clicked();
                    }
                    if !self.error.is_empty() {
                        ui.add_space(8.0);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&self.error).color(theme::error()),
                            )
                            .truncate(),
                        );
                    }
                });
                return;
            }
            // The window may be a viewport of its own, with a pointer of its own.
            dragging = ui.input(|i| i.pointer.any_down());
            self.body(ui, &mut settings, &defaults, embedded);
        }) && !close;
        dragging &= self.open;
        if restore {
            self.restore_shown(&mut settings, &defaults, now);
        } else if undo {
            self.undo_restore(&mut settings, &defaults);
        }
        if offer_undo {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
        // The controls edit only this local copy. Check against the live
        // preferences after drawing, without holding a borrow across UI calls.
        let mut game_changed = false;
        if has_changes(version, &settings) {
            ctx.request_repaint();
            game_changed = self.apply(settings);
        }
        self.save_after_drag(dragging, &Preferences::default_path());
        game_changed
    }

    /// Puts `settings` in force, to be written by the next [`Self::save_after_drag`].
    /// Returns whether the game or its path changed.
    fn apply(&mut self, settings: Preferences) -> bool {
        let game_changed = preferences::pref(|before| {
            before.game != settings.game
                || before.game_path != settings.game_path
                || before.game_mods != settings.game_mods
        });
        preferences::set_current(settings);
        // A view colour put back to its default lands on the scheme's side of it.
        preferences::follow_color_scheme(theme::is_dark());
        self.unsaved = true;
        game_changed
    }

    /// Writes the preferences to `path` when a change is waiting for it. A dragged value
    /// changes on every frame, so while `dragging` nothing is written. A store that cannot
    /// be written does not hold a change back: it applies for this session and the window
    /// says why it will not outlast it.
    fn save_after_drag(&mut self, dragging: bool, path: &std::path::Path) {
        if dragging || !std::mem::take(&mut self.unsaved) {
            return;
        }
        match preferences::pref(|settings| settings.save(path)) {
            Ok(()) => self.error.clear(),
            Err(error) => {
                self.error = fill(
                    "Could not save the preferences to {}: {}",
                    &[&path.display().to_string(), &error.to_string()],
                );
                editor_core::complain!("{}", self.error);
            }
        }
    }

    fn restore_shown(&mut self, settings: &mut Preferences, defaults: &Preferences, now: f64) {
        let mut undo = Restore {
            previous: Preferences::default(),
            fields: Vec::new(),
            until: now + UNDO_RESTORE,
        };
        for &name in &self.drawn {
            field(settings, name, Action::Restore(defaults, &mut undo));
        }
        if !undo.fields.is_empty() {
            self.restored = Some(undo);
        }
    }

    fn undo_restore(&mut self, settings: &mut Preferences, defaults: &Preferences) {
        let Some(undo) = self.restored.take() else {
            return;
        };
        for name in undo.fields {
            // Preserve any edits made since Restore, including changes in other panels.
            let mut unchanged = false;
            field(settings, name, Action::IsDefault(defaults, &mut unchanged));
            if unchanged {
                field(settings, name, Action::Reset(&undo.previous));
            }
        }
    }

    fn body(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Preferences,
        defaults: &Preferences,
        embedded: bool,
    ) {
        // `dialog::show` already keeps the button strip's room out of the body.
        let full = crate::form::body_rect(ui, embedded);
        let height = full.height();
        let side = Rect::from_min_size(
            full.min,
            egui::vec2(SIDEBAR_WIDTH.min(full.width() * 0.4), height),
        );
        let content = Rect::from_min_max(egui::pos2(side.right() + 12.0, full.top()), full.max);
        let hits = if searching(&self.query) {
            search(&self.query)
        } else {
            Vec::new()
        };
        let layout = egui::Layout::top_down(egui::Align::Min);
        let mut side_ui = ui.new_child(egui::UiBuilder::new().max_rect(side).layout(layout));
        self.sidebar(&mut side_ui, &hits);
        let mut content_ui = ui.new_child(egui::UiBuilder::new().max_rect(content).layout(layout));
        content_ui.set_clip_rect(content.intersect(ui.clip_rect()));
        self.content(&mut content_ui, settings, defaults, &hits);
    }

    /// The search field over the list of categories. While searching, each category
    /// says how many of its rows match.
    fn sidebar(&mut self, ui: &mut egui::Ui, hits: &[Hit]) {
        let rect = ui.max_rect();
        ui.painter().rect(
            rect,
            egui::CornerRadius::same(6),
            theme::surface(),
            Stroke::new(1.0, theme::border()),
            egui::StrokeKind::Inside,
        );
        let inner = rect.shrink(6.0);
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            let edit = egui::TextEdit::singleline(&mut self.query)
                .id(egui::Id::unique("preferences-search"))
                .hint_text(tr("Search by name or description"))
                .desired_width(f32::INFINITY)
                .margin(crate::widgets::body_entry_margin(ui, 26, 6))
                .min_size(egui::vec2(0.0, widgets::ROW_HEIGHT));
            let response = ui.add(edit);
            magnifier(ui.painter(), response.rect, theme::dim());
            if response.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.query.clear();
            }
            ui.add_space(6.0);
            let searching = searching(&self.query);
            let mut rows = Vec::with_capacity(CATEGORIES);
            for index in 0..CATEGORIES {
                let count = hits.iter().filter(|hit| hit.page == index).count();
                let selected = !searching && self.page == index;
                let badge = searching.then_some(count);
                let row = category(ui, tr(category_title(index)), selected, badge);
                if row.clicked() {
                    self.page = index;
                    self.query.clear();
                }
                rows.push(row);
            }
            // Up and Down go through the categories while one has the keyboard.
            if let Some(next) = widgets::list_keys(ui, &rows) {
                self.page = next;
                self.query.clear();
            }
        });
    }

    fn content(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Preferences,
        defaults: &Preferences,
        hits: &[Hit],
    ) {
        let salt = if hits.is_empty() && !searching(&self.query) {
            self.page
        } else {
            usize::MAX
        };
        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        ui.spacing_mut().scroll.bar_width = 14.0;
        egui::ScrollArea::vertical()
            .id_salt(("preferences-content", salt))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // The solid scrollbar reserves its own space beside the settings.
                ui.set_max_width(ui.available_width());
                if searching(&self.query) {
                    if hits.is_empty() {
                        ui.add_space(24.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                egui::RichText::new(tr("No matching settings")).color(theme::dim()),
                            )
                        });
                        return;
                    }
                    let mut start = 0;
                    while start < hits.len() {
                        let (page, heading) = (hits[start].page, hits[start].heading);
                        let end = hits[start..]
                            .iter()
                            .position(|hit| hit.page != page || hit.heading != heading)
                            .map_or(hits.len(), |n| start + n);
                        let rows: Vec<Row> = hits[start..end].iter().map(|hit| hit.row).collect();
                        let title = match (page, heading) {
                            (ELSEWHERE_PAGE, heading) => tr(heading).to_string(),
                            (page, "") => tr(category_title(page)).to_string(),
                            (page, heading) => {
                                format!("{}  ›  {}", tr(category_title(page)), tr(heading))
                            }
                        };
                        self.card(ui, &title, &rows, settings, defaults);
                        start = end;
                    }
                    return;
                }
                let title = tr(category_title(self.page));
                ui.label(
                    egui::RichText::new(title)
                        .font(egui::FontId::new(theme::text_size() + 4.0, theme::bold()))
                        .color(theme::fg()),
                );
                ui.add_space(8.0);
                IN_OVERVIEW.set(self.page == 0);
                for (heading, rows) in sections(self.page) {
                    self.card(ui, tr(heading), rows, settings, defaults);
                }
                IN_OVERVIEW.set(false);
            });
    }

    /// A card of rows, with notes under some of them.
    fn card(
        &mut self,
        ui: &mut egui::Ui,
        title: &str,
        rows: &[Row],
        settings: &mut Preferences,
        defaults: &Preferences,
    ) {
        widgets::card(ui, title, None, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for (name, label) in rows.iter().filter(|(name, _)| offered(name)) {
                let enabled = *name != "custom_accent" || !settings.use_system_accent;
                ui.add_enabled_ui(enabled, |ui| {
                    setting_row(ui, settings, defaults, name, label);
                });
                self.drawn.push(name);
                notes(ui, name);
            }
        });
        ui.add_space(10.0);
    }
}

/// Whether this build has a use for the field: the tone map, entity lights and the
/// texture budget are the wgpu renderer's alone, so a GL build does not show a control that would do nothing.
fn offered(name: &str) -> bool {
    !matches!(
        name,
        "tone_mapper"
            | "dynamic_resolution"
            | "indirect_occlusion"
            | "entity_lights"
            | "texture_memory_mb"
    ) || cfg!(feature = "wgpu")
}

/// Whether `query` asks for a search rather than a category.
fn searching(query: &str) -> bool {
    !query.trim().is_empty()
}

/// A category's sections: the Overview's cards, or a page's.
fn sections(page: usize) -> &'static [Section] {
    match page {
        0 => &OVERVIEW,
        ELSEWHERE_PAGE => &ELSEWHERE,
        n => PAGES[n - 1].1,
    }
}

/// A category's title, untranslated.
fn category_title(page: usize) -> &'static str {
    match page {
        0 => translation_key("Overview"),
        ELSEWHERE_PAGE => "",
        n => PAGES[n - 1].0,
    }
}

/// The rows whose label (English or translated), field name or heading contains
/// `query`, in sidebar order. A field that two categories show is listed once, under its
/// own page rather than the Overview.
fn search(query: &str) -> Vec<Hit> {
    let query = query.trim().to_lowercase();
    let order = (1..CATEGORIES).chain([0, ELSEWHERE_PAGE]);
    let mut found: Vec<Hit> = vec![];
    for page in order {
        for (heading, rows) in sections(page) {
            let heading_hit = !heading.is_empty()
                && (heading.to_lowercase().contains(&query)
                    || tr(heading).to_lowercase().contains(&query));
            for &(name, label) in rows.iter().filter(|(name, _)| offered(name)) {
                let hit = heading_hit
                    || label.to_lowercase().contains(&query)
                    || tr(label).to_lowercase().contains(&query)
                    || name.replace('_', " ").contains(&query);
                if hit && !found.iter().any(|seen| seen.row.0 == name) {
                    found.push(Hit {
                        page,
                        heading,
                        row: (name, label),
                    });
                }
            }
        }
    }
    found.sort_by_key(|hit| hit.page);
    found
}

/// One setting: its label, its control, and a reset button while it is not the default.
fn setting_row(
    ui: &mut egui::Ui,
    settings: &mut Preferences,
    defaults: &Preferences,
    name: &'static str,
    label: &'static str,
) {
    // The custom shortcuts are a list of their own, across the whole card.
    if name == "keyboard_bindings" {
        ui.push_id(name, |ui| {
            crate::shortcut_editor::section(ui, &mut settings.keyboard_bindings)
        });
        return;
    }
    ui.push_id(name, |ui| {
        widgets::row(ui, tr(label), None, |ui| {
            // Every row's control area is as wide, so the reset buttons after them line up.
            let width = (ui.available_width() - RESET_SLOT).clamp(40.0, CONTROL_MAX);
            let area = Rect::from_min_size(ui.cursor().min, egui::vec2(width, widgets::ROW_HEIGHT));
            let layout = egui::Layout::left_to_right(egui::Align::Center);
            ui.scope_builder(egui::UiBuilder::new().max_rect(area).layout(layout), |ui| {
                field(settings, name, Action::Draw(ui));
            });
            ui.advance_cursor_after_rect(area);
            let mut same = true;
            field(settings, name, Action::IsDefault(defaults, &mut same));
            if !same && reset_button(ui).clicked() {
                field(settings, name, Action::Reset(defaults));
            }
        });
    });
}

type Mounts = (
    Vec<std::path::PathBuf>,
    Option<editor_core::games::BaseFolder>,
);

/// A profile's folder, the game path and the mods.
type MountQuestion = (std::path::PathBuf, String, String);

thread_local! {
    static FOLDERS: RefCell<Checks<String, bool>> = RefCell::new(Checks::new(
        "folder check",
        |path| std::path::Path::new(path).is_dir(),
    ));
    static MOUNTS: RefCell<Checks<MountQuestion, Mounts>> = RefCell::new(Checks::new(
        "mount check",
        |(profile, path, mods): &MountQuestion| {
            // The profile is read again here, since a `Game` stays on its own thread.
            let Ok(game) = editor_core::games::read(&profile.join("GameConfig.cfg")) else {
                return Mounts::default();
            };
            let path = std::path::Path::new(path);
            (
                game.asset_roots(path, mods),
                game.base_folder(path)
                    .filter(|base| !path.as_os_str().is_empty() && base.substituted()),
            )
        },
    ));
}

/// Whether `path` is a folder, as far as is known: one still being looked for is taken to
/// be there.
fn folder_exists(ctx: &egui::Context, path: &str) -> bool {
    FOLDERS
        .with(|checks| {
            checks
                .borrow_mut()
                .get(ctx, path.to_string(), || path.to_string())
        })
        .unwrap_or(true)
}

/// The folders the chosen game mounts, lowest first, and its base folder when another one
/// stands in for it.
fn mounted_folders(ctx: &egui::Context) -> Mounts {
    let (wanted, path, mods) =
        preferences::pref(|p| (p.game.clone(), p.game_path.clone(), p.game_mods.clone()));
    let profile = GAMES.with(|games| {
        games
            .borrow()
            .iter()
            .find(|game| game.name == wanted)
            .map(|game| game.directory.clone())
    });
    let Some(profile) = profile else {
        return Mounts::default();
    };
    MOUNTS
        .with(|checks| {
            checks
                .borrow_mut()
                .get(ctx, format!("{wanted}\n{path}\n{mods}"), || {
                    (profile, path, mods)
                })
        })
        .unwrap_or_default()
}

/// The lines under a row: which game configuration is in force and what a game
/// decides, under the game's path; what the Blender keymap means, under the keymap.
fn notes(ui: &mut egui::Ui, name: &str) {
    let note = |ui: &mut egui::Ui, text: &str| {
        ui.add(egui::Label::new(egui::RichText::new(text).color(theme::dim())).wrap());
    };
    match name {
        "game_path" => {
            let wanted = preferences::pref(|p| p.game.clone());
            let directory = GAMES.with(|games| {
                games
                    .borrow()
                    .iter()
                    .find(|game| game.name == wanted)
                    .map(|game| game.directory.display().to_string())
            });
            ui.add_space(4.0);
            if let Some(directory) = directory {
                note(ui, &directory);
            }
            note(
                ui,
                &format!("{} / {}", tr("Entity definitions"), tr("Materials")),
            );
            ui.add_space(6.0);
        }
        "game_mods" => {
            let (paths, base) = mounted_folders(ui.ctx());
            ui.add_space(4.0);
            note(ui, tr("Project paths"));
            for (i, path) in paths.iter().rev().enumerate() {
                note(ui, &format!("{}. {}", i + 1, path.display()));
            }
            // OpenArena under the Quake 3 profile: baseoa is mounted for the missing
            // baseq3, and saying so here is what tells the user where it came from.
            if let Some(base) = base {
                note(
                    ui,
                    &fill(
                        "The game folder has no {}, so {} is used in its place. Folders named in Mods are mounted over it.",
                        &[&base.configured, &base.mounted],
                    ),
                );
            }
            ui.add_space(6.0);
        }
        "keymap" => {
            ui.add_space(4.0);
            note(ui, KEYMAP_NOTE);
            ui.add_space(2.0);
        }
        _ => {}
    }
}

/// A category in the sidebar: the current one carries the accent, and while searching a
/// count of its matching rows sits at its end.
fn category(
    ui: &mut egui::Ui,
    title: &str,
    selected: bool,
    badge: Option<usize>,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), widgets::ROW_HEIGHT),
        Sense::click(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::ListBoxOption, true, selected, title)
    });
    widgets::row_focus(ui, &response);
    let painter = ui.painter();
    let radius = egui::CornerRadius::same(theme::radius());
    // On macOS the current one is filled with the accent, as System Settings' sidebar is.
    let filled = selected && theme::mac();
    if filled {
        painter.rect_filled(rect, radius, theme::accent());
    } else if selected {
        // WinUI's navigation keeps the current item's fill neutral; the accent is the bar.
        let fill = if theme::win() {
            theme::button_hover()
        } else {
            theme::accent().gamma_multiply(0.22)
        };
        painter.rect_filled(rect, radius, fill);
        let bar = Rect::from_min_size(
            rect.min + egui::vec2(0.0, 6.0),
            egui::vec2(3.0, rect.height() - 12.0),
        );
        painter.rect_filled(bar, egui::CornerRadius::same(2), theme::accent());
    } else if response.hovered() {
        painter.rect_filled(rect, radius, theme::button_hover());
    }
    let empty = badge == Some(0);
    let color = if empty {
        theme::disabled()
    } else if filled {
        theme::on_accent()
    } else if selected || response.hovered() {
        theme::fg()
    } else {
        theme::dim()
    };
    let font = if selected {
        theme::body_bold()
    } else {
        theme::body()
    };
    let galley = painter.layout_no_wrap(title.to_string(), font, color);
    painter.galley(
        egui::pos2(
            rect.min.x + 12.0,
            crate::theme::galley_top(painter.ctx(), &galley, rect.center().y),
        ),
        galley,
        color,
    );
    if let Some(count) = badge.filter(|count| *count > 0) {
        let weak = if filled {
            egui::Color32::from_white_alpha(200)
        } else {
            theme::dim()
        };
        let galley = painter.layout_no_wrap(count.to_string(), theme::body(), weak);
        painter.galley(
            egui::pos2(
                rect.max.x - 10.0 - galley.size().x,
                crate::theme::galley_top(painter.ctx(), &galley, rect.center().y),
            ),
            galley,
            weak,
        );
    }
    response
}

/// A magnifying glass at the start of the search field.
fn magnifier(painter: &egui::Painter, field: Rect, color: egui::Color32) {
    let centre = egui::pos2(field.min.x + 13.0, field.center().y - 1.0);
    painter.circle_stroke(centre, 4.5, Stroke::new(1.5, color));
    painter.line_segment(
        [centre + egui::vec2(3.3, 3.3), centre + egui::vec2(6.5, 6.5)],
        Stroke::new(1.5, color),
    );
}

/// The small button that puts a row back to its default: an anticlockwise arrow.
fn reset_button(ui: &mut egui::Ui) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), Sense::click());
    let response = response.on_hover_text(tr("Restore defaults"));
    let painter = ui.painter();
    if response.hovered() {
        painter.rect_filled(
            rect,
            egui::CornerRadius::same(theme::radius()),
            theme::button_hover(),
        );
    }
    let color = if response.hovered() {
        theme::fg()
    } else {
        theme::dim()
    };
    let centre = rect.center();
    let radius = 5.5;
    let start = -std::f32::consts::FRAC_PI_2;
    let points: Vec<egui::Pos2> = (0..=20)
        .map(|i| {
            let angle = start + 1.6 * std::f32::consts::PI * i as f32 / 20.0;
            centre + radius * egui::vec2(angle.cos(), angle.sin())
        })
        .collect();
    painter.add(egui::Shape::line(points, Stroke::new(1.5, color)));
    let tip = centre - egui::vec2(0.0, radius);
    painter.add(egui::Shape::line(
        vec![tip + egui::vec2(3.0, -3.0), tip, tip + egui::vec2(3.0, 3.0)],
        Stroke::new(1.5, color),
    ));
    response
}

/// The width a row's control takes in the space left for it.
fn control_width(ui: &egui::Ui) -> f32 {
    ui.available_width().min(CONTROL_MAX)
}

/// A drop-down over `all`, named by `name`.
fn choose<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    value: &mut T,
    all: &[T],
    name: impl Fn(T) -> String,
) {
    let names: Vec<String> = all.iter().map(|v| name(*v)).collect();
    let borrowed: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut index = all.iter().position(|v| v == value).unwrap_or(0);
    if widgets::dropdown(
        ui,
        ui.scope_id().with("choice"),
        &mut index,
        &borrowed,
        control_width(ui),
    ) {
        *value = all[index];
    }
}

trait Control: PartialEq {
    fn control(&mut self, ui: &mut egui::Ui, field: &str);
    /// Whether this is the value `other`, as far as anyone could tell.
    fn same(&self, other: &Self) -> bool {
        self == other
    }
}
impl Control for bool {
    fn control(&mut self, ui: &mut egui::Ui, _field: &str) {
        widgets::switch(ui, self);
    }
}
impl Control for String {
    fn control(&mut self, ui: &mut egui::Ui, field: &str) {
        let width = control_width(ui);
        match field {
            "approved_materials" | "approved_exports" => {
                let count = serde_json::from_str::<Vec<serde_json::Value>>(self)
                    .map_or(0, |list| list.len());
                ui.label(count.to_string());
                if ui
                    .add_enabled(count > 0, egui::Button::new(tr("Clear")))
                    .clicked()
                {
                    self.clear();
                }
            }
            "material_browser_hidden_folders" => {
                ui.label(tr("Choose folders in the material browser settings"));
                if ui.button(tr("Show all")).clicked() {
                    self.clear();
                }
            }
            "game" => {
                // "None" first, then every game found; a game
                // that is no longer there shows as None.
                GAMES.with(|found| {
                    let games = found.borrow();
                    let mut index = games
                        .iter()
                        .position(|game| game.name == *self)
                        .map_or(0, |at| at + 1);
                    let choices: Vec<_> = games
                        .iter()
                        .map(|game| (game.display_name(), game.icon.as_deref()))
                        .collect();
                    if widgets::game_dropdown(
                        ui,
                        ui.scope_id().with("game"),
                        &mut index,
                        &choices,
                        width,
                    ) {
                        *self = if index == 0 {
                            String::new()
                        } else {
                            games[index - 1].name.clone()
                        };
                    }
                });
            }
            "game_path" | "asset_library" | "git_copy_directory" => {
                let browse = tr("Browse");
                let button = ui.fonts_mut(|f| {
                    f.layout_no_wrap(browse.to_string(), theme::body(), theme::fg())
                        .size()
                        .x
                }) + 24.0;
                // Said at the field rather than when the folder is first needed. The
                // browser build sees no folders to check.
                let missing = !cfg!(target_arch = "wasm32")
                    && !self.is_empty()
                    && !folder_exists(ui.ctx(), self);
                let warning = if missing {
                    crate::chrome::text_width(ui, egui_phosphor::regular::WARNING, theme::icon())
                        + ui.spacing().item_spacing.x
                } else {
                    0.0
                };
                let text_width = (width - button - warning - ui.spacing().item_spacing.x).max(60.0);
                if let Some(text) = widgets::field(
                    ui,
                    ui.scope_id().with("path"),
                    self,
                    tr("Choose"),
                    text_width,
                ) {
                    *self = text;
                }
                let browse = theme::button(ui, browse, button, true).clicked();
                let mut chooser =
                    crate::file_dialog::FileDialog::new().id(&format!("preference-{field}"));
                if field == "game_path" {
                    chooser = chooser.set_title(tr("Where the game's own files are"));
                }
                if let Some(path) = chooser.pick_folder(browse) {
                    *self = path.display().to_string();
                }
                if missing {
                    ui.label(
                        egui::RichText::new(egui_phosphor::regular::WARNING)
                            .font(theme::icon())
                            .color(theme::error()),
                    )
                    .on_hover_text(tr("This folder does not exist"));
                }
            }
            "game_mods" => {
                if let Some(text) =
                    widgets::field(ui, ui.scope_id().with("text"), self, "mod_a;mod_b", width)
                {
                    *self = text;
                }
            }
            // The colour others see this user in; unset, the colour of their place in
            // the session, which the picker starts from. Reset goes back to that.
            "collab_color" => {
                let mut rgb = editor_core::collab::parse_color(self)
                    .unwrap_or_else(|| editor_core::collab::palette_color(0));
                if colour_picker::button(ui, ui.scope_id().with("colour"), &mut rgb, None).changed()
                {
                    *self = colour_picker::hex(rgb, None);
                }
                let shown = if self.is_empty() {
                    "—".to_string()
                } else {
                    self.clone()
                };
                ui.label(
                    egui::RichText::new(shown)
                        .font(egui::FontId::monospace(theme::text_size() * 0.92))
                        .color(theme::dim()),
                );
            }
            "collab_nickname" => {
                let hint = editor_core::collab::default_nickname();
                if let Some(text) =
                    widgets::field(ui, ui.scope_id().with("text"), self, &hint, width)
                {
                    *self = text;
                }
            }
            _ => {
                if let Some(text) = widgets::field(ui, ui.scope_id().with("text"), self, "", width)
                {
                    *self = text;
                }
            }
        }
    }
}
impl Control for f32 {
    fn control(&mut self, ui: &mut egui::Ui, field: &str) {
        let (min, max, step) = number_range(field, IN_OVERVIEW.get());
        // The digits follow the step: 0.0005 needs four, 1 needs none.
        let decimals = if step >= 1.0 {
            0
        } else {
            (-step.log10().floor()) as usize
        };
        // A value outside this row's range (a wider field of view set on the Mouse page)
        // shows at the nearest end and is left alone until the user changes it here.
        let shown = f64::from(*self).clamp(min, max);
        let mut value = shown;
        if widgets::spin_width(
            ui,
            &mut value,
            min..=max,
            step,
            decimals,
            control_width(ui).min(SPIN_MAX),
        )
        .changed()
            && value != shown
        {
            *self = value as f32;
        }
    }
}
impl Control for u32 {
    fn control(&mut self, ui: &mut egui::Ui, field: &str) {
        if field.starts_with("git_") || field == "texture_memory_mb" {
            let (min, max, step) = number_range(field, false);
            let mut value = f64::from(*self);
            if field == "texture_memory_mb" {
                value = value.max(min);
            }
            if widgets::spin_width(
                ui,
                &mut value,
                min..=max,
                step,
                0,
                control_width(ui).min(SPIN_MAX),
            )
            .changed()
            {
                *self = value as u32;
            }
            return;
        }
        // One of a fixed set; a size the list does not have shows
        // as the nearest one above it.
        let sizes: &[u32] = if field == "shadow_map_size" {
            &[512, 1024, 2048, 4096]
        } else {
            &[4, 8, 16, 32, 64]
        };
        let names: Vec<String> = sizes.iter().map(u32::to_string).collect();
        let borrowed: Vec<&str> = names.iter().map(String::as_str).collect();
        let mut index = sizes
            .iter()
            .position(|size| *size >= *self)
            .unwrap_or(sizes.len() - 1);
        if widgets::dropdown(
            ui,
            ui.scope_id().with("size"),
            &mut index,
            &borrowed,
            control_width(ui),
        ) {
            *self = sizes[index];
        }
    }
}
/// A colour's channels as the picker holds them.
fn bytes(colour: &Color) -> ([u8; 3], u8) {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    (
        [byte(colour.r), byte(colour.g), byte(colour.b)],
        byte(colour.a),
    )
}
impl Control for Color {
    fn control(&mut self, ui: &mut egui::Ui, field: &str) {
        let (mut rgb, _) = bytes(self);
        let mut alpha = self.a;
        if field == "custom_accent" {
            alpha = 1.0;
        }
        let editable_alpha = if field == "custom_accent" {
            None
        } else {
            Some(&mut alpha)
        };
        if colour_picker::button(ui, ui.scope_id().with("colour"), &mut rgb, editable_alpha)
            .changed()
        {
            *self = Color::rgba(
                f32::from(rgb[0]) / 255.0,
                f32::from(rgb[1]) / 255.0,
                f32::from(rgb[2]) / 255.0,
                alpha,
            );
        }
        let shown = colour_picker::hex(rgb, (alpha < 1.0).then_some(alpha));
        ui.label(
            egui::RichText::new(shown)
                .font(egui::FontId::monospace(theme::text_size() * 0.92))
                .color(theme::dim()),
        );
    }
    /// Colours are the same when the picker cannot tell them apart.
    fn same(&self, other: &Self) -> bool {
        bytes(self) == bytes(other)
    }
}
impl Control for Keymap {
    fn control(&mut self, ui: &mut egui::Ui, _field: &str) {
        choose(ui, self, &Keymap::ALL, |v| v.name().to_string());
    }
}
impl Control for Layout {
    fn control(&mut self, ui: &mut egui::Ui, _field: &str) {
        choose(ui, self, &Layout::ALL, |v| tr(v.name()).to_string());
    }
}
impl Control for editor_core::i18n::Language {
    fn control(&mut self, ui: &mut egui::Ui, _field: &str) {
        // Following the desktop and every complete language, from `i18n::LANGUAGES`.
        let choices = editor_core::i18n::Language::choices(*self);
        choose(ui, self, &choices, |v| v.name().to_string());
    }
}
impl Control for editor_core::export::Target {
    fn control(&mut self, ui: &mut egui::Ui, _field: &str) {
        choose(ui, self, &editor_core::export::Target::ALL, |v| {
            v.name().to_string()
        });
    }
}
impl Control for preferences::MatCap {
    fn control(&mut self, ui: &mut egui::Ui, _field: &str) {
        choose(ui, self, &preferences::MatCap::ALL, |v| {
            tr(v.name()).to_string()
        });
    }
}
impl Control for preferences::ToneMapper {
    fn control(&mut self, ui: &mut egui::Ui, _field: &str) {
        choose(ui, self, &preferences::ToneMapper::ALL, |v| {
            v.name().to_string()
        });
    }
}
impl Control for ColorScheme {
    fn control(&mut self, ui: &mut egui::Ui, _field: &str) {
        let all = COLOR_SCHEMES.map(|(scheme, _)| scheme);
        choose(ui, self, &all, |v| {
            let name = COLOR_SCHEMES
                .iter()
                .find(|(scheme, _)| *scheme == v)
                .map_or("", |(_, name)| name);
            tr(name).to_string()
        });
    }
}

/// A number's range and step.
fn number_range(field: &str, overview: bool) -> (f64, f64, f64) {
    match field {
        "grid_alpha" => (0.0, 1.0, 0.05),
        "recovery_interval" => (5.0, 600.0, 5.0),
        "leak_check_cell_size" => (1.0, 64.0, 1.0),
        "weak_info_overlay_background_alpha" => (0.0, 1.0, 0.05),
        "camera_look_speed" => (0.05, 2.0, 0.05),
        "camera_pan_speed" => (0.05, 2.0, 0.05),
        "camera_move_speed" => (0.05, 4.0, 0.05),
        "camera_fly_move_speed" => (0.1, 10.0, 0.05),
        // The Overview stops at 120, the Mouse page at 140.
        "camera_fov" if overview => (30.0, 120.0, 1.0),
        "camera_fov" => (30.0, 140.0, 1.0),
        "handle_radius" => (1.0, 16.0, 0.5),
        "rotate_handle_radius" => (8.0, 512.0, 1.0),
        "sun_elevation" => (-89.0, 89.0, 1.0),
        "sun_azimuth" => (0.0, 360.0, 1.0),
        "sun_intensity" => (0.0, 20.0, 0.1),
        "ambient_intensity" => (0.0, 8.0, 0.05),
        "exposure" => (0.05, 8.0, 0.05),
        "shadow_bias" => (0.0, 0.02, 0.0005),
        "shadow_softness" => (0.0, 4.0, 0.1),
        "contact_shadow_distance" => (1.0, 128.0, 1.0),
        "contact_shadow_samples" => (2.0, 48.0, 1.0),
        "ao_radius" => (1.0, 256.0, 1.0),
        "ao_strength" => (0.0, 4.0, 0.05),
        "cavity_radius" => (1.0, 12.0, 0.5),
        "cavity_ridge" | "cavity_valley" => (0.0, 2.0, 0.05),
        "reflection_distance" => (16.0, 4096.0, 16.0),
        "reflection_samples" => (4.0, 96.0, 1.0),
        "reflection_strength" => (0.0, 2.0, 0.05),
        "bloom_threshold" => (0.0, 8.0, 0.05),
        "bloom_intensity" => (0.0, 2.0, 0.05),
        "default_roughness" => (0.0, 1.0, 0.05),
        "default_metalness" => (0.0, 1.0, 0.05),
        "material_browser_face_height" | "material_browser_window_height" => (120.0, 1200.0, 10.0),
        "entity_browser_height" => (80.0, 1200.0, 10.0),
        "texture_memory_mb" => (16.0, f64::from(u32::MAX), 16.0),
        "git_local_timeout" => (1.0, 600.0, 1.0),
        "git_network_timeout" => (10.0, 3600.0, 10.0),
        "git_history_limit" => (1.0, 1000.0, 10.0),
        "git_preview_kib" => (1.0, 16384.0, 64.0),
        "git_fetch_minutes" => (0.0, 1440.0, 1.0),
        "git_reserve_mib" => (128.0, 65536.0, 128.0),
        "git_comparison_opacity" => (0.0, 1.0, 0.05),
        "manual_font_size" => (10.0, 28.0, 1.0),
        "panel_opacity" => (80.0, 100.0, 1.0),
        "interface_scale" => (
            theme::INTERFACE_SCALE.0 as f64,
            theme::INTERFACE_SCALE.1 as f64,
            5.0,
        ),
        _ => (0.0, 1000.0, 0.05),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use editor_core::games::{Tag, TagRule};

    /// Every table row names a real field, and every field is somewhere a user can reach.
    #[test]
    fn tables_name_real_fields_and_cover_them_all() {
        let mut settings = Preferences::default();
        let defaults = Preferences::default();
        let rows: Vec<Row> = (0..=ELSEWHERE_PAGE)
            .flat_map(sections)
            .flat_map(|(_, rows)| rows.iter().copied())
            .collect();
        for (name, _) in &rows {
            assert!(
                field(&mut settings, name, Action::Reset(&defaults)),
                "{name} is not a field"
            );
        }
        // Every field of the store is in a table: the store writes one `key=value` line
        // per field after its version line, and the tables name as many distinct fields.
        let mut names: Vec<&str> = rows.iter().map(|(name, _)| *name).collect();
        // The store also preserves desktop-only settings on mobile and web.
        #[cfg(any(target_arch = "wasm32", target_os = "android", target_os = "ios"))]
        names.push("show_git_tab");
        // Project trust and hook policy are edited in the Git panel, not as raw JSON.
        names.extend([
            "git_trusted_projects",
            "git_no_hooks_projects",
            "workflow_library",
        ]);
        names.sort_unstable();
        names.dedup();
        let store =
            std::env::temp_dir().join(format!("heron-brush-prefs-count-{}", std::process::id()));
        defaults.save(&store).unwrap();
        let stored = std::fs::read_to_string(&store).unwrap().lines().count() - 1;
        let _ = std::fs::remove_file(&store);
        assert_eq!(names.len(), stored, "a preference has no row");
        let titles: Vec<&str> = (0..CATEGORIES).map(category_title).collect();
        assert_eq!(
            titles,
            [
                "Overview", "Git", "Games", "View", "Colours", "Mouse", "Keyboard", "Renderer",
                "Updates"
            ]
        );
    }

    /// Search finds by label, heading or field name, lists a field once under its own page,
    /// and leaves out what does not match.
    #[test]
    fn search_filters_rows() {
        let names = |query: &str| {
            search(query)
                .into_iter()
                .map(|hit| hit.row.0)
                .collect::<Vec<_>>()
        };
        let shadow = names("shadow");
        for wanted in [
            "shadows",
            "shadow_map_size",
            "shadow_bias",
            "contact_shadows",
        ] {
            assert!(shadow.contains(&wanted), "{wanted} missing from {shadow:?}");
        }
        assert!(!shadow.contains(&"camera_fov"));
        // A heading finds the rows under it whatever they are called.
        assert!(names("bloom").contains(&"bloom_threshold"));
        // Shown by the Overview and by View, found once, under View.
        let axes = search("world axes");
        assert_eq!(
            axes.iter().filter(|hit| hit.row.0 == "show_axes").count(),
            1
        );
        assert_eq!(
            axes.iter()
                .find(|hit| hit.row.0 == "show_axes")
                .map(|hit| hit.page),
            (0..CATEGORIES).find(|page| category_title(*page) == "View")
        );
        assert!(names("asset").contains(&"asset_library"));
        assert!(names("no such setting").is_empty());
    }

    /// The window draws only what a search finds, and a category's rows otherwise.
    #[test]
    fn the_window_draws_the_rows_a_search_finds() {
        preferences::set_current(Preferences::default());
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(true);
        theme::install(&ctx);
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1360.0, 2000.0),
            )),
            ..Default::default()
        };
        let mut page = PreferencesPage {
            open: true,
            query: "shadow".into(),
            ..Default::default()
        };
        for _ in 0..2 {
            ctx.run_ui(input(), |ui| {
                page.show(ui.ctx());
            })
            .textures_delta
            .clear();
        }
        let found: Vec<&str> = search("shadow").into_iter().map(|hit| hit.row.0).collect();
        assert_eq!(page.drawn, found);
        page.query.clear();
        page.page = (0..CATEGORIES)
            .find(|page| category_title(*page) == "Colours")
            .unwrap();
        for _ in 0..2 {
            ctx.run_ui(input(), |ui| {
                page.show(ui.ctx());
            })
            .textures_delta
            .clear();
        }
        assert!(page.drawn.contains(&"face_color") && !page.drawn.contains(&"shadows"));
        assert_eq!(
            preferences::current(),
            Preferences::default(),
            "drawing changed a preference"
        );
    }

    /// Choosing a game gives the map its tags and face-flag names.
    #[test]
    fn changing_the_game_reapplies_its_tags() {
        let tag = |name: &str| Tag {
            name: name.into(),
            rule: TagRule::Material,
            pattern: format!("{name}*"),
            transparent: false,
        };
        let mut game = Game {
            name: "Example".into(),
            icon: None,
            search_path: None,
            search_path_alternatives: Vec::new(),
            directory: std::env::temp_dir(),
            formats: Vec::new(),
            definitions: Vec::new(),
            materials_root: None,
            materials_excludes: Vec::new(),
            materials_palette: None,
            materials_attribute: None,
            clip_material: None,
            skip_material: None,
            brush_tags: vec![tag("trigger")],
            face_tags: vec![tag("clip"), tag("skip")],
            surface_flag_names: vec!["light".into(), "slick".into()],
            content_flag_names: vec!["solid".into()],
            merge_groups_on_export: false,
            default_uv_scale: None,
            entity_scale: None,
            builtin_entities: false,
            set_default_properties: false,
        };
        let mut document = Document::new(Default::default());
        apply_game(&mut document, Some(&game));
        let (brush, face) = document.tags();
        assert_eq!((brush, face), (&game.brush_tags[..], &game.face_tags[..]));
        assert_eq!(document.surface_flag_names(), &game.surface_flag_names[..]);
        assert_eq!(document.content_flag_names(), &game.content_flag_names[..]);

        let fgd =
            std::env::temp_dir().join(format!("heron-game-switch-{}.fgd", std::process::id()));
        std::fs::write(
            &fgd,
            "@PointClass size(-8 -8 -8, 8 8 8) = lamp : \"A lamp\" [\nstyle(integer) : \"Style\" : 1\n]\n",
        )
        .unwrap();
        let loaded = document.load_definitions(&fgd);
        std::fs::remove_file(fgd).unwrap();
        loaded.unwrap();
        for writes in [false, true, false] {
            game.set_default_properties = writes;
            apply_game(&mut document, Some(&game));
            document.create_point_entity("lamp", geometry_math::vec::Vec3d::zero());
            let entity = document.selected_entity().unwrap().1;
            assert_eq!(entity.property("style"), writes.then_some("1"));
        }
        apply_game(&mut document, None);
        document.create_point_entity("lamp", geometry_math::vec::Vec3d::zero());
        let entity = document.selected_entity().unwrap().1;
        assert_eq!(entity.property("style"), Some("1"));
    }

    /// A store that cannot be written still lets the change apply, says why, and a game
    /// change is reported so the map is brought up to date.
    #[test]
    fn a_change_applies_even_when_the_store_cannot_be_written() {
        preferences::set_current(Preferences::default());
        let blocker =
            std::env::temp_dir().join(format!("heron-brush-prefs-blocker-{}", std::process::id()));
        std::fs::write(&blocker, "a file where a directory should be").unwrap();
        let mut page = PreferencesPage::default();
        let mut after = preferences::current();
        after.game = "Quake".into();
        assert!(page.apply(after));
        page.save_after_drag(false, &blocker.join("preferences"));
        assert_eq!(preferences::pref(|p| p.game.clone()), "Quake");
        assert!(
            page.error.contains("Could not save the preferences"),
            "{}",
            page.error
        );
        let mut again = preferences::current();
        again.show_axes = !again.show_axes;
        assert!(!page.apply(again));
        let _ = std::fs::remove_file(&blocker);
        preferences::set_current(Preferences::default());
    }

    /// A dragged value applies at once and is written once, when the button goes up.
    #[test]
    fn a_dragged_value_is_saved_when_the_drag_ends() {
        let path = std::env::temp_dir().join(format!("heron-prefs-drag-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut page = PreferencesPage::default();
        let mut settings = preferences::current();
        settings.show_axes = !settings.show_axes;
        page.apply(settings.clone());
        assert_eq!(preferences::pref(|p| p.show_axes), settings.show_axes);
        page.save_after_drag(true, &path);
        assert!(!path.exists());
        page.save_after_drag(false, &path);
        assert!(path.exists());
        std::fs::remove_file(&path).unwrap();
        page.save_after_drag(false, &path);
        assert!(!path.exists(), "nothing has changed since");
        preferences::set_current(Preferences::default());
    }

    #[test]
    fn only_a_changed_current_preferences_frame_is_published() {
        let saved = preferences::current();
        let mut frame = saved.clone();
        let version = preferences::version();
        assert!(!has_changes(version, &frame));
        frame.show_axes = !frame.show_axes;
        assert!(has_changes(version, &frame));
        preferences::edit(|p| p.game = "another profile".into());
        assert!(!has_changes(version, &frame));
        preferences::set_current(saved);
    }

    #[test]
    fn restoring_visible_settings_and_undo_preserve_unrelated_changes() {
        let defaults = Preferences::default();
        let mut settings = Preferences {
            texture_memory_mb: 3072,
            camera_fov: 105.0,
            show_axes: !defaults.show_axes,
            ..defaults.clone()
        };
        let mut page = PreferencesPage {
            drawn: vec!["camera_fov", "show_axes", "alignment_lock"],
            ..Default::default()
        };
        page.restore_shown(&mut settings, &defaults, 0.0);
        assert_eq!(settings.texture_memory_mb, 3072);
        assert_eq!(settings.camera_fov, defaults.camera_fov);
        assert_eq!(settings.show_axes, defaults.show_axes);
        settings.texture_memory_mb = 2048;
        settings.camera_fov = 77.0;
        settings.alignment_lock = !defaults.alignment_lock;
        page.undo_restore(&mut settings, &defaults);
        assert_eq!(settings.texture_memory_mb, 2048);
        assert_eq!(settings.camera_fov, 77.0);
        assert_ne!(settings.alignment_lock, defaults.alignment_lock);
        assert_ne!(settings.show_axes, defaults.show_axes);
        assert!(page.restored.is_none());
    }

    #[test]
    fn texture_budget_shows_the_actual_mib_value() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        for budget in [16, 512, Preferences::default().texture_memory_mb, 3072] {
            let mut value = budget;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                value.control(ui, "texture_memory_mb");
            });
            output.textures_delta.clear();
            assert_eq!(value, budget);
            assert!(
                output.shapes.iter().any(|shape| match &shape.shape {
                    egui::Shape::Text(text) => {
                        let digits: String = text
                            .galley
                            .text()
                            .chars()
                            .filter(char::is_ascii_digit)
                            .collect();
                        digits == budget.to_string()
                    }
                    _ => false,
                }),
                "missing budget {budget} MiB"
            );
        }
    }

    /// Rows whose ranges are easy to get wrong keep the intended ones.
    #[test]
    fn number_rows_keep_their_ranges() {
        assert_eq!(number_range("panel_opacity", false), (80.0, 100.0, 1.0));
        assert_eq!(number_range("manual_font_size", true), (10.0, 28.0, 1.0));
        assert_eq!(number_range("camera_fov", true).1, 120.0);
        assert_eq!(number_range("camera_fov", false).1, 140.0);
    }
}
