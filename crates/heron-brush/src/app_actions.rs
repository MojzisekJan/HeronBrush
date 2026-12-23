//! Window actions and small dialogs shared by menu entries and keyboard shortcuts.
use crate::{
    dialog, editor::Editor, file_dialog, file_dialog::FileDialog, form, theme, widgets, App,
};

/// File > Open's chooser.
fn model_chooser() -> FileDialog {
    FileDialog::new()
        .id("import-model")
        .set_title(tr("Import model"))
        .add_filter(tr("OBJ and GLB models"), &["obj", "glb"])
}

fn open_chooser() -> FileDialog {
    FileDialog::new()
        .id("open-map")
        .set_title(tr("Open"))
        .add_filter(tr("Quake maps"), &["map"])
}

/// The chooser for a point file (`point`) or a portal file.
fn point_file_chooser(point: bool) -> FileDialog {
    FileDialog::new()
        .id(if point {
            "load-point-file"
        } else {
            "load-portal-file"
        })
        .set_title(tr(if point {
            "Load point file"
        } else {
            "Load portal file"
        }))
        .add_filter(
            tr(if point { "Point files" } else { "Portal files" }),
            if point { &["pts", "lin"] } else { &["prt"] },
        )
}
use editor_core::i18n::{counted, fill, tr};
use eframe::egui;

/// A 2D cursor carries NaN on its unknown depth axis, like paste placement.
fn model_insert_target(
    target: Option<geometry_math::vec::Vec3d>,
    reference: geometry_math::vec::Vec3d,
) -> geometry_math::vec::Vec3d {
    let mut at = target.unwrap_or_else(geometry_math::vec::Vec3d::zero);
    for axis in 0..3 {
        if at[axis].is_nan() {
            at[axis] = reference[axis];
        }
    }
    at
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Undo,
    Redo,
    Copy,
    Cut,
    Paste,
    Delete,
    Duplicate,
    SelectAll,
    /// Every brush joined to the selected ones: a room's walls, a T's stem.
    SelectLoop,
    ActivateTool(editor_core::tool::Tool),
    Measure(usize),
    Guides {
        enabled: bool,
        snap: bool,
    },
    PlaneFromFace,
    PlaneDepth,
    ResetPlane,
    FrameSelection,
    PreviousView,
    HideObjects,
    ToggleIsolation,
    ShowAllObjects,
    SelectSimilar(editor_core::document::FaceSelection),
    Welcome,
    Render,
    Session,
    /// The Entity links window (entity_graph_page.rs).
    EntityGraph,
    Animation,
    UvEditor,
    ShapeSettings,
    Text,
    ImportModel,
    Corner,
    /// The Array window (array_dialog.rs).
    Array,
    /// Cut the selected box into columns of this shape, one grid step across, to sculpt.
    SplitColumns(editor_core::sculpt::ColumnShape),
    MergeColumns,
    /// Merge the selected brushes wherever the outside keeps its shape, whatever their
    /// faces look like.
    JoinBrushes,
    Preferences,
    MatCap(render::matcap::MatCap),
    SectionView,
    Plugins,
    Export,
    Build,
    Updates,
    #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
    GitProject,
    #[cfg(target_arch = "wasm32")]
    Playtest,
    Mcp,
    New,
    Open,
    Save,
    SaveAs,
    Revert,
    GoTo,
    About,
    Manual,
    Repeat,
    ClearRepeat,
    Patches,
    Structural,
    Sync,
    PlaceCamera,
    LoadPoint,
    ReloadPoint,
    UnloadPoint,
    LoadPortal,
    ReloadPortal,
    UnloadPortal,
    /// The 3D view into a window of its own, or back.
    Detach3d,
    SnapGrid,
    ShowGrid,
    PreviewAnimations,
    ShowOmitted,
    /// The grid size, as a power of two.
    GridSize(i32),
    /// Stops the engine live link (its header indicator).
    StopLiveLink,
    /// Shows or hides the inspector column.
    ToggleInspector,
    /// The next view in the pane that has the keyboard (Space).
    NextView,
}

/// `path` with `.map` added when it has no extension, for Save As.
pub fn with_map_extension(mut path: std::path::PathBuf) -> std::path::PathBuf {
    if path.extension().is_none() {
        path.set_extension("map");
    }
    path
}

/// The chooser Save As asks with, which [`saved_as`] takes the in-app answer from.
const SAVE_AS: &str = "save-map-as";

/// Saves the map, asking where first for Save As or a map never saved. Returns whether it
/// was saved; an in-app chooser answers later, through [`saved_as`].
pub fn save(document: &mut editor_core::document::Document, save_as: bool) -> bool {
    save_with_key(document, save_as, SAVE_AS)
}

fn save_with_key(document: &mut editor_core::document::Document, save_as: bool, key: &str) -> bool {
    let chosen = save_as || document.path.is_none();
    if !chosen {
        if document.changed_on_disk() {
            let answer = ask_overwrite(document);
            return overwrite_answered(document, answer, key);
        }
        let result = document.save();
        return finish_save(document, result, false);
    }
    let mut picker = FileDialog::new()
        .id(key)
        .set_title(tr("Save map as"))
        .add_filter(tr("Quake maps"), &["map"]);
    match &document.path {
        Some(path) => {
            if let Some(parent) = path.parent() {
                picker = picker.set_directory(parent);
            }
            if let Some(name) = path.file_name() {
                picker = picker.set_file_name(name.to_string_lossy());
            }
        }
        None => picker = picker.set_file_name(format!("{}.map", document.level_name())),
    }
    let Some(path) = picker.save_file(true) else {
        return false;
    };
    let result = document.save_as(with_map_extension(path));
    finish_save(document, result, true)
}

/// The question whether to replace what another program wrote, by its key in
/// [`file_dialog::question`].
const OVERWRITE: &str = "overwrite-changed-map";

/// Asks what to do with a map file another program has changed. The in-app question
/// answers frames later, through [`overwrite_answer`].
fn ask_overwrite(document: &editor_core::document::Document) -> Option<usize> {
    let message = format!(
        "{}\n{}",
        fill(
            "Another program has changed {} since you opened or last saved it.",
            &[&document.name()]
        ),
        tr("Overwriting it throws those changes away.")
    );
    let answer = file_dialog::question(
        OVERWRITE,
        true,
        tr("Map changed on disk"),
        &message,
        &[tr("Overwrite"), tr("Save as"), tr("Cancel")],
    );
    answer.filter(|_| !file_dialog::in_app())
}

/// Saves as the answer to [`ask_overwrite`] says; `key` names the Save As chooser.
/// Returns whether it saved.
fn overwrite_answered(
    document: &mut editor_core::document::Document,
    answer: Option<usize>,
    key: &str,
) -> bool {
    match answer {
        Some(0) => {
            let result = document.save();
            finish_save(document, result, false)
        }
        Some(1) => save_with_key(document, true, key),
        _ => false,
    }
}

/// Takes the answer of the in-app overwrite question. Call every frame.
fn overwrite_answer(document: &mut editor_core::document::Document) {
    let answer = file_dialog::question(OVERWRITE, false, "", "", &[]);
    overwrite_answered(document, answer, SAVE_AS);
}

/// Takes the answer of an in-app Save As chooser and saves there. Returns whether it saved.
/// Call every frame.
pub fn saved_as(document: &mut editor_core::document::Document) -> bool {
    let Some(path) = FileDialog::new().id(SAVE_AS).save_file(false) else {
        return false;
    };
    let result = document.save_as(with_map_extension(path));
    finish_save(document, result, true)
}

#[cfg(not(target_arch = "wasm32"))]
thread_local! {
    /// The exports that follow a save.
    static EXPORTS: std::cell::RefCell<editor_core::export::BackgroundExports> =
        std::cell::RefCell::default();
}

/// Reports the exports on save that have finished. Call every frame.
#[cfg(not(target_arch = "wasm32"))]
pub fn poll_exports(ctx: &eframe::egui::Context) {
    let (done, busy) = EXPORTS.with_borrow_mut(|exports| (exports.poll(), exports.busy()));
    done.into_iter().for_each(report_exports);
    if busy {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

/// Waits for the exports on save still being written. Call before the editor closes.
#[cfg(not(target_arch = "wasm32"))]
pub fn finish_exports() {
    let done = EXPORTS.with_borrow_mut(|exports| exports.finish());
    done.into_iter().for_each(report_exports);
}

#[cfg(not(target_arch = "wasm32"))]
fn report_exports(
    (exports, complaints): (
        Vec<Result<editor_core::export::SavedExport, String>>,
        Vec<String>,
    ),
) {
    for complaint in complaints {
        editor_core::complain!("{complaint}");
    }
    for exported in exports {
        match exported {
            Ok(written) => editor_core::say!(
                "{}",
                fill(
                    "Exported {} to {} ({})",
                    &[
                        written.target.name(),
                        &written.directory.display().to_string(),
                        &counted(written.files, "file"),
                    ]
                )
            ),
            Err(why) => {
                editor_core::complain!("{}", fill("The export on save failed: {}", &[&why]))
            }
        }
    }
}

/// Records and reports a save, and exports on save.
fn finish_save(
    document: &mut editor_core::document::Document,
    result: Result<(), editor_core::document::SaveError>,
    chosen: bool,
) -> bool {
    match result {
        Ok(()) => {
            if let Some(path) = &document.path {
                editor_core::recent_documents::record(path);
                if chosen {
                    editor_core::say!("{}", fill("Saved {}", &[&path.display().to_string()]));
                } else {
                    editor_core::say!("{}", tr("Saved"));
                }
            }
            for warning in document.save_warnings() {
                editor_core::complain!("{warning}");
            }
            // The web build has no folder to write a level into on every save.
            #[cfg(not(target_arch = "wasm32"))]
            EXPORTS.with_borrow_mut(|exports| {
                let path = document.path.as_deref();
                exports.start(
                    document,
                    editor_core::export_settings::Settings::for_map(path),
                );
            });
            true
        }
        Err(error) => {
            editor_core::complain!("{}", fill("Could not save: {}", &[&error.to_string()]));
            false
        }
    }
}

/// What the unsaved-changes prompt says about `document`: the map's name, then that
/// discarded changes are gone.
pub fn unsaved_message(document: &editor_core::document::Document) -> String {
    format!(
        "{} {}\n{}",
        document.name(),
        tr("has changes that are not saved."),
        tr("If you discard them they are gone.")
    )
}

type Document = editor_core::document::Document;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Version(u64, u64, u64);

impl Version {
    pub(crate) fn of(document: &Document) -> Self {
        Self(
            document.generation(),
            document.revision(),
            document.modification_count(),
        )
    }
}

/// One answer resumes one operation, never a later call to the unsaved-changes prompt.
pub(crate) enum LeaveAction {
    Map(Option<std::path::PathBuf>),
    Close,
    Join(String),
    #[cfg(not(target_arch = "wasm32"))]
    Restore(crate::recovery_offer::Orphan),
}

pub(crate) struct LeaveRequest {
    version: Version,
    action: LeaveAction,
    key: String,
    saving: bool,
}

enum Reply {
    Question(Option<usize>),
    SaveAs(Option<std::path::PathBuf>),
}

impl LeaveRequest {
    fn new(document: &Document, action: LeaveAction) -> Self {
        thread_local! {
            static NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        }
        let id = NEXT.with(|next| next.replace(next.get().wrapping_add(1)));
        Self {
            version: Version::of(document),
            action,
            key: format!("unsaved-changes-{id}"),
            saving: false,
        }
    }

    fn poll(pending: &mut Option<Self>, document: &mut Document) -> Option<LeaveAction> {
        let request = pending.as_ref()?;
        let reply = if request.saving {
            Reply::SaveAs(file_dialog::file_reply(&request.key)?)
        } else {
            Reply::Question(file_dialog::question_reply(&request.key)?)
        };
        Self::apply(pending, document, reply)
    }

    fn apply(
        pending: &mut Option<Self>,
        document: &mut Document,
        reply: Reply,
    ) -> Option<LeaveAction> {
        // Consume even on failure. Only waiting for this request's own Save As
        // chooser may put the request back.
        let mut request = pending.take()?;
        if request.version != Version::of(document) {
            editor_core::complain!("{}", tr("Cancelled"));
            return None;
        }
        let proceed = match reply {
            Reply::Question(Some(1)) if !request.saving => true,
            Reply::Question(Some(0)) if !request.saving => {
                if document.path.is_some() {
                    save(document, false)
                } else {
                    if save_with_key(document, false, &request.key) {
                        return Some(request.action);
                    }
                    request.saving = true;
                    *pending = Some(request);
                    return None;
                }
            }
            Reply::SaveAs(Some(path)) if request.saving => {
                let result = document.save_as(with_map_extension(path));
                finish_save(document, result, true)
            }
            _ => false,
        };
        proceed.then_some(request.action)
    }
}

fn ask_leave(document: &Document, key: &str) -> Option<usize> {
    file_dialog::question(
        key,
        true,
        tr("Unsaved changes"),
        &unsaved_message(document),
        &[tr("Save"), tr("Discard"), tr("Cancel")],
    )
}

/// A connection that completed after another edit cannot use the original answer.
pub(crate) fn can_leave_now(document: &mut Document) -> bool {
    if !document.is_modified() {
        return true;
    }
    if file_dialog::in_app() {
        return false;
    }
    match ask_leave(document, "unsaved-changes") {
        Some(0) => save(document, false),
        Some(1) => true,
        _ => false,
    }
}

impl App {
    pub(crate) fn may_leave(&mut self, action: LeaveAction) -> bool {
        if self.leave_retry.is_some() {
            return false;
        }
        let mut document = self.editor.document.borrow_mut();
        if !document.is_modified() || !file_dialog::in_app() {
            return can_leave_now(&mut document);
        }
        let request = LeaveRequest::new(&document, action);
        let _ = ask_leave(&document, &request.key);
        self.leave_retry = Some(request);
        false
    }
}

/// Reads the map at `path`, or says in the console why it cannot be read.
fn open_document(
    path: &std::path::Path,
    bounds: editor_core::world::WorldBounds,
) -> Option<editor_core::document::Document> {
    match editor_core::document::Document::open(path, bounds) {
        Ok(document) => Some(document),
        Err(error) => {
            editor_core::complain!(
                "{}",
                fill(
                    "Could not open {}: {}",
                    &[&path.display().to_string(), &error.to_string()]
                )
            );
            None
        }
    }
}

/// The revert question, by its key in [`file_dialog::question`].
const REVERT: &str = "revert";

/// Asks before Revert throws away unsaved changes, which undo cannot bring back: Revert
/// or Cancel. Returns whether to revert now. An unmodified map needs no question. The
/// in-app question answers frames later, through [`revert_answer`].
pub fn may_revert(document: &editor_core::document::Document) -> bool {
    if !document.is_modified() {
        return true;
    }
    let in_app = file_dialog::in_app();
    let message = format!(
        "{} {}\n{}",
        document.name(),
        tr("has changes that are not saved."),
        tr("Reverting throws them away, and undo cannot bring them back.")
    );
    match file_dialog::question(
        REVERT,
        true,
        tr("Revert to saved map"),
        &message,
        &[tr("Revert"), tr("Cancel")],
    ) {
        _ if in_app => false,
        Some(0) => true,
        _ => false,
    }
}

/// Whether the in-app revert question was just answered Revert. Call every frame.
pub fn revert_answer() -> bool {
    file_dialog::question(REVERT, false, "", "", &[]) == Some(0)
}

/// `Menu/File/Revert`: reads the map again from the file it came from, throwing away
/// everything since the last save; [`may_revert`] asks first. Returns where its
/// materials and definitions came from, or `None` when there was nothing to go back to.
pub fn revert(editor: &Editor) -> Option<editor_core::document_setup::Sources> {
    let path = editor.document.borrow().path.clone();
    let Some(path) = path else {
        editor_core::say!(
            "{}",
            tr("The map has never been saved, so there is nothing to revert to")
        );
        return None;
    };
    let document = open_document(&path, editor.bounds)?;
    editor_core::document_setup::report_warnings(&document);
    let loaded = editor_core::document_setup::load_recovered(document);
    *editor.document.borrow_mut() = loaded.document;
    editor_core::say!("{}", fill("Reverted to {}", &[&path.display().to_string()]));
    Some(loaded.sources)
}

/// Runs a document-only menu command and says what came of it in the console.
pub fn run_document_command(editor: &Editor, action: Action) {
    let mut document = editor.document.borrow_mut();
    match action {
        Action::ReloadPoint => match document.reload_point_file() {
            Some(Ok(points)) => editor_core::say!(
                "{}",
                fill("Read {} from the point file", &[&counted(points, "point")])
            ),
            Some(Err(error)) => editor_core::complain!(
                "{}",
                fill(
                    "Could not read the point file again: {}",
                    &[&error.to_string()]
                )
            ),
            None => editor_core::say!("{}", tr("There is no point file to read again")),
        },
        Action::ReloadPortal => match document.reload_portal_file() {
            Some(Ok(portals)) => editor_core::say!(
                "{}",
                fill(
                    "Read {} from the portal file",
                    &[&counted(portals, "portal")]
                )
            ),
            Some(Err(why)) => editor_core::complain!(
                "{}",
                fill("Could not read the portal file again: {}", &[&why])
            ),
            None => editor_core::say!("{}", tr("There is no portal file to read again")),
        },
        Action::UnloadPoint => document.unload_point_file(),
        Action::UnloadPortal => document.unload_portal_file(),
        Action::ClearRepeat => {
            document.clear_repeatable();
            editor_core::say!("{}", tr("Cleared what Repeat would do"));
        }
        Action::Sync => {
            let synced = document.sync_linked_groups();
            editor_core::say!("{}", fill("Synced {}", &[&counted(synced, "group")]));
        }
        Action::Patches => {
            let made =
                document.convert_selection_to_patches(map_model::face_to_patch::DEFAULT_POINTS);
            if made > 0 {
                editor_core::say!(
                    "{}",
                    fill("Converted the faces to {}", &[&counted(made, "patch")])
                );
            } else {
                editor_core::say!("{}", tr("Select some brush faces first"));
            }
        }
        Action::Structural => {
            let moved = document.make_structural();
            if moved > 0 {
                editor_core::say!(
                    "{}",
                    fill("Moved {} out of their entity", &[&counted(moved, "object")])
                );
            } else {
                editor_core::complain!("{}", tr("Select brushes that are inside a brush entity"));
            }
        }
        _ => {}
    }
}

/// Toggles one of the window-level switches the menus and the grid menu share.
pub fn toggle(editor: &Editor, action: Action) {
    match action {
        Action::SnapGrid => {
            let mut grid = editor.grid.borrow_mut();
            let snap = grid.snap();
            grid.set_snap(!snap);
        }
        Action::ShowGrid => {
            let mut grid = editor.grid.borrow_mut();
            let visible = grid.visible();
            grid.set_visible(!visible);
        }
        Action::PreviewAnimations => {
            let mut filters = editor.filters.borrow_mut();
            filters.preview_motion = !filters.preview_motion;
        }
        Action::ShowOmitted => {
            let mut filters = editor.filters.borrow_mut();
            filters.show_export_hidden = !filters.show_export_hidden;
        }
        Action::GridSize(exponent) => {
            let resized = editor.grid.borrow().with_size(exponent);
            *editor.grid.borrow_mut() = resized;
            // The status line says so, as the number keys do; it showed the size the
            // keys last set otherwise.
            editor_core::say!(
                "{}",
                fill("Grid size {}", &[&resized.actual_size().to_string()])
            );
        }
        _ => {}
    }
}

#[derive(Default)]
pub struct Dialogs {
    plane_depth: bool,
    pub mcp: bool,
    pub go_to: bool,
    pub about: bool,
    pub licences: bool,
    at: [f64; 3],
    delta: [f64; 3],
    line: usize,
    status: String,
}

impl App {
    pub(crate) fn action(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Measure(view) => {
                let generation = self.editor.document.borrow().generation();
                if view == 0 {
                    if let Some(view) = self.perspective_mut() {
                        view.construction.toggle_measure(generation);
                        if view.construction.measuring {
                            editor_core::say!("{}", tr("Click two points for distance; a third measures the angle at the second point. Escape clears."));
                        }
                    }
                } else if let Some(pane) = self.flat.get_mut(view - 1) {
                    pane.measure.toggle_measure(generation);
                    if pane.measure.active() {
                        editor_core::say!("{}", tr("Measure projected distance and angle in this view. Click three points; Escape clears."));
                    }
                }
            }
            Action::Guides { enabled, snap } => {
                editor_core::preferences::edit(|p| {
                    p.smart_guides = enabled;
                    p.smart_guide_snap = snap;
                });
                crate::workflow_widgets::save();
                if enabled {
                    editor_core::say!(
                        "{}",
                        tr("Hold Alt to ignore guides. Grid snapping takes priority.")
                    );
                }
            }
            Action::PlaneFromFace => {
                if let Some(view) = self.perspective_mut() {
                    view.construction.set_from_face(&view.scene);
                    if view.construction.plane_active() {
                        editor_core::say!("{}", tr("Draw with Brush or drag selected objects. Shift constrains movement to a plane axis. Escape returns to world coordinates."));
                    }
                }
            }
            Action::PlaneDepth => self.dialogs.plane_depth = true,
            Action::ResetPlane => {
                if let Some(view) = self.perspective_mut() {
                    view.construction.reset_plane();
                }
                self.dialogs.plane_depth = false;
            }
            Action::ActivateTool(tool) => {
                if *self.editor.tool.borrow() != tool {
                    self.chrome.pick(tool);
                }
            }
            Action::SelectSimilar(mode) => {
                self.editor.document.borrow_mut().select_similar_faces(mode);
            }
            Action::SelectLoop => {
                let count = self.editor.document.borrow_mut().select_loop(None);
                editor_core::say!(
                    "{}",
                    editor_core::i18n::fill(
                        "Selected {}",
                        &[&editor_core::i18n::counted(count, "brush")]
                    )
                );
            }
            Action::FrameSelection
            | Action::PreviousView
            | Action::HideObjects
            | Action::ToggleIsolation
            | Action::ShowAllObjects => {
                use editor_core::input::{Key, Modifiers};
                let (key, shift, alt) = match action {
                    Action::FrameSelection => ('u', false, false),
                    Action::PreviousView => ('u', false, true),
                    Action::HideObjects => ('i', false, true),
                    Action::ShowAllObjects => ('i', true, false),
                    _ => ('i', false, false),
                };
                self.commands.key_pressed_canonical(
                    Key::Letter(key),
                    None,
                    Modifiers {
                        control: true,
                        shift,
                        alt,
                    },
                );
            }
            Action::Undo
            | Action::Redo
            | Action::Copy
            | Action::Cut
            | Action::Paste
            | Action::Delete
            | Action::Duplicate
            | Action::SelectAll => {
                use editor_core::input::{Key, Modifiers};
                if matches!(action, Action::Undo | Action::Redo) {
                    self.cancel_animation_previews();
                }
                let animation_event = match action {
                    Action::Copy => Some(egui::Event::Copy),
                    Action::Cut => Some(egui::Event::Cut),
                    Action::Paste => Some(egui::Event::Paste(String::new())),
                    Action::Duplicate | Action::SelectAll => Some(egui::Event::Key {
                        key: if matches!(action, Action::Duplicate) {
                            egui::Key::D
                        } else {
                            egui::Key::A
                        },
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers {
                            ctrl: true,
                            ..Default::default()
                        },
                    }),
                    Action::Delete | Action::Undo | Action::Redo => Some(egui::Event::Key {
                        key: if matches!(action, Action::Delete) {
                            egui::Key::Delete
                        } else {
                            egui::Key::Z
                        },
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers {
                            ctrl: !matches!(action, Action::Delete),
                            shift: matches!(action, Action::Redo),
                            ..Default::default()
                        },
                    }),
                    _ => None,
                };
                if animation_event
                    .as_ref()
                    .is_some_and(|event| self.animation.key_event(event, &self.editor))
                {
                    return;
                }
                let key = match action {
                    Action::Undo | Action::Redo => Key::Letter('z'),
                    Action::Copy => Key::Letter('c'),
                    Action::Cut => Key::Letter('x'),
                    Action::Paste => Key::Letter('v'),
                    Action::Duplicate => Key::Letter('d'),
                    Action::SelectAll => Key::Letter('a'),
                    _ => Key::Delete,
                };
                self.commands.key_pressed(
                    key,
                    None,
                    Modifiers {
                        control: !matches!(action, Action::Delete),
                        shift: matches!(action, Action::Redo),
                        alt: false,
                    },
                );
            }

            Action::Welcome => self.welcome.open = true,
            Action::Render => self.render_page.open(&self.editor),
            Action::Session => self.session.open = true,
            Action::EntityGraph => self.entity_graph.open = true,
            // A toggle: the menu's check closes it again.
            Action::Animation => {
                self.animation.open = !self.animation.open;
                if !self.animation.open {
                    self.animation.stop_tutorial(&self.editor);
                }
            }
            Action::UvEditor => {
                self.inspector.toggle_uv_window(&self.editor.document);
                if !self.inspector.uv_window_open() {
                    self.window.borrow_mut().inspector_hidden = false;
                }
            }
            Action::ShapeSettings => self.shapes.open_settings(),
            Action::Text => self.shapes.text_open = true,
            Action::ImportModel => {
                if let Some(path) = model_chooser().pick_file(true) {
                    self.import_model_file(&path);
                }
            }
            Action::Corner => self.shapes.corner(&self.editor),
            Action::Array => self.arrays.open(&self.editor),
            Action::SplitColumns(shape) => {
                let cell = self.editor.grid.borrow().actual_size();
                // The Sculpt window's Column shape follows the last one used.
                let mut parameters = editor_core::sculpt::parameters();
                parameters.columns = shape;
                editor_core::sculpt::set_parameters(parameters);
                let result = self
                    .editor
                    .document
                    .borrow_mut()
                    .split_into_columns(cell, shape);
                match result {
                    Ok(count) => {
                        editor_core::say!("{}", fill("Columns: {}", &[&count.to_string()]))
                    }
                    Err(why) => editor_core::say!("{}", tr(why)),
                }
            }
            Action::MergeColumns | Action::JoinBrushes => {
                let joining = action == Action::JoinBrushes;
                let before = self.editor.document.borrow().selection_count();
                let result = if joining {
                    self.editor.document.borrow_mut().join_brushes()
                } else {
                    self.editor.document.borrow_mut().merge_columns()
                };
                let name = if joining {
                    "Join brushes"
                } else {
                    "Merge columns"
                };
                match result {
                    Ok(removed) => editor_core::say!(
                        "{}: {} → {}",
                        tr(name),
                        before,
                        counted(before - removed, "brush")
                    ),
                    Err(why) => editor_core::say!("{}", tr(why)),
                }
            }
            Action::Preferences => self.preferences.open = true,
            Action::Plugins => self.plugins.open(),
            Action::Export => self.exports.open = true,
            Action::MatCap(preset) => {
                editor_core::preferences::edit(|p| p.matcap = preset);
                let path = editor_core::preferences::Preferences::default_path();
                if let Err(why) = editor_core::preferences::current().save(&path) {
                    editor_core::complain!(
                        "{}",
                        fill(
                            "Could not save the preferences to {}: {}",
                            &[&path.display().to_string(), &why.to_string()]
                        )
                    );
                }
            }
            Action::SectionView => {
                let document = self.editor.document.borrow();
                let center = document
                    .selection_bounds()
                    .or_else(|| document.bounds())
                    .map_or_else(geometry_math::vec::Vec3d::zero, |b| b.center());
                let mut filters = self.editor.filters.borrow_mut();
                let enabled = !filters.section.enabled;
                filters.section.set_enabled(enabled, center);
                document.set_pick_section(filters.section);
            }
            Action::Build => self.builds.open = true,
            Action::Updates => self.updates.open = true,
            #[cfg(not(any(target_arch = "wasm32", target_os = "android", target_os = "ios")))]
            Action::GitProject => {
                if self.startup || !editor_core::preferences::pref(|p| p.show_git_tab) {
                    self.git_project.open = true;
                } else {
                    self.welcome.open = false;
                    self.inspector.tab = crate::inspector::Tab::Git;
                    self.window.borrow_mut().inspector_hidden = false;
                }
            }
            #[cfg(target_arch = "wasm32")]
            Action::Playtest => crate::web::open_playtest(),
            Action::Mcp => {
                if self.mcp.is_none() {
                    match editor_core::live_mcp::Server::start() {
                        Ok(server) => self.mcp = Some(server),
                        Err(error) => {
                            editor_core::complain!(
                                "{}",
                                fill(
                                    "The MCP endpoint could not start: {}",
                                    &[&error.to_string()]
                                )
                            )
                        }
                    }
                }
                self.dialogs.mcp = self.mcp.is_some();
            }
            Action::Save | Action::SaveAs => {
                if self.editor.document.borrow().gesture_active() {
                    self.chrome.action = Some(action);
                    return;
                }
                save(
                    &mut self.editor.document.borrow_mut(),
                    matches!(action, Action::SaveAs),
                );
            }
            Action::New => self.open_map(ctx, None),
            Action::Open => {
                if let Some(path) = open_chooser().pick_file(true) {
                    self.open_map(ctx, Some(path));
                }
            }
            Action::Revert => {
                if may_revert(&self.editor.document.borrow()) {
                    self.revert_now();
                }
            }
            Action::GoTo => {
                let p = self.editor.camera.borrow().position;
                self.dialogs.at = [p.x(), p.y(), p.z()];
                self.dialogs.line = 1;
                self.dialogs.go_to = true;
            }
            Action::About => self.dialogs.about = true,
            Action::Manual => self.manual.open = true,
            Action::Repeat => editor_core::commands::repeat_last_commands(
                &self.editor.document,
                self.commands.window.as_ref(),
            ),
            Action::ClearRepeat
            | Action::Patches
            | Action::Structural
            | Action::Sync
            | Action::ReloadPoint
            | Action::ReloadPortal
            | Action::UnloadPoint
            | Action::UnloadPortal => {
                run_document_command(&self.editor, action);
            }
            Action::PlaceCamera => {
                editor_core::render_camera::align_to_view(
                    &mut self.editor.document.borrow_mut(),
                    &self.editor.camera,
                );
            }
            Action::LoadPoint | Action::LoadPortal => {
                let point = matches!(action, Action::LoadPoint);
                if let Some(path) = point_file_chooser(point).pick_file(true) {
                    self.load_point_file(&path, point);
                }
            }
            Action::Detach3d => self.chrome.detach_3d = !self.chrome.detach_3d,
            Action::SnapGrid
            | Action::ShowGrid
            | Action::PreviewAnimations
            | Action::ShowOmitted
            | Action::GridSize(_) => toggle(&self.editor, action),
            Action::StopLiveLink => self.live.stop("Live link stopped"),
            Action::ToggleInspector => self.commands.window.toggle_inspector(),
            Action::NextView => self.commands.window.cycle_layout(),
        }
        ctx.request_repaint();
    }

    /// Inserts a model at the last cursor position, resolving unspecified 2D depth.
    pub(crate) fn import_model_file(&mut self, path: &std::path::Path) {
        let at = model_insert_target(
            *self.editor.paste_target.borrow(),
            self.editor.document.borrow().reference_bounds().center(),
        );
        let at = self.editor.grid.borrow().snap_point(at);
        match self
            .editor
            .document
            .borrow_mut()
            .import_model_copy(path, at)
        {
            Ok(_) => editor_core::say!(
                "{}",
                fill("Imported the model {}", &[&path.display().to_string()])
            ),
            Err(error) => editor_core::complain!("{}", error),
        }
    }

    /// Applies answers from in-app choosers and questions once per frame.
    pub(crate) fn chooser_answers(&mut self, ctx: &egui::Context) {
        if !file_dialog::in_app() {
            return;
        }
        if let Some(path) = open_chooser().pick_file(false) {
            self.open_map(ctx, Some(path));
        }
        if let Some(path) = model_chooser().pick_file(false) {
            self.import_model_file(&path);
        }
        for point in [true, false] {
            if let Some(path) = point_file_chooser(point).pick_file(false) {
                self.load_point_file(&path, point);
            }
        }
        if revert_answer() {
            self.revert_now();
        }
        overwrite_answer(&mut self.editor.document.borrow_mut());
        saved_as(&mut self.editor.document.borrow_mut());
        let reply = LeaveRequest::poll(
            &mut self.leave_retry,
            &mut self.editor.document.borrow_mut(),
        );
        match reply {
            Some(LeaveAction::Map(path)) => self.replace_map_inner(ctx, path, true),
            Some(LeaveAction::Close) => {
                // egui-winit delivers this as a fresh close event on the next frame.
                self.close_once = Some((
                    ctx.cumulative_frame_nr().wrapping_add(1),
                    Version::of(&self.editor.document.borrow()),
                ));
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Some(LeaveAction::Join(target)) => self.session.join_approved(&self.editor, target),
            #[cfg(not(target_arch = "wasm32"))]
            Some(LeaveAction::Restore(orphan)) if self.recovery.offer.first() == Some(&orphan) => {
                self.recovery.offer.remove(0);
                self.restore_copy_inner(ctx, orphan, true);
            }
            #[cfg(not(target_arch = "wasm32"))]
            Some(LeaveAction::Restore(_)) => {}
            None => {}
        }
        if self.pending_map.is_some() && self.leave_retry.is_none() {
            ctx.request_repaint();
        }
    }

    /// Reads the map again from its file, see [`revert`], and starts over what depends on
    /// the document.
    fn revert_now(&mut self) {
        if let Some(sources) = revert(&self.editor) {
            self.cancel_animation_previews();
            *self.commands.sources.borrow_mut() = sources;
            self.autosaver = editor_core::autosave::Autosaver::new(&self.editor.document.borrow());
        }
    }

    /// Loads a point file (`point`) or a portal file over the map.
    fn load_point_file(&mut self, path: &std::path::Path, point: bool) {
        let mut document = self.editor.document.borrow_mut();
        if point {
            match document.load_point_file(path) {
                Ok(0) => editor_core::say!(
                    "{}",
                    fill("{} has no points in it", &[&path.display().to_string()])
                ),
                Ok(points) => editor_core::say!(
                    "{}",
                    fill("Read {} from the point file", &[&counted(points, "point")])
                ),
                Err(error) => editor_core::complain!(
                    "{}",
                    fill(
                        "Could not read {}: {}",
                        &[&path.display().to_string(), &error.to_string()]
                    )
                ),
            }
        } else {
            match document.load_portal_file(path) {
                Ok(portals) => editor_core::say!(
                    "{}",
                    fill(
                        "Read {} from the portal file",
                        &[&counted(portals, "portal")]
                    )
                ),
                Err(why) => editor_core::complain!(
                    "{}",
                    fill(
                        "Could not read {}: {}",
                        &[&path.display().to_string(), &why]
                    )
                ),
            }
        }
    }

    /// Stops the animation gizmos' previews, which an undo or a reload invalidates.
    pub(crate) fn cancel_animation_previews(&mut self) {
        for pane in &mut self.flat {
            pane.animation.cancel();
        }
        if let Some(view) = &mut self.view3d {
            view.animation.cancel();
        }
        if let Some(view) = &mut self.detached {
            view.view.animation.cancel();
        }
    }

    fn open_map(&mut self, ctx: &egui::Context, path: Option<std::path::PathBuf>) {
        self.pending_map = Some(path);
        ctx.request_repaint();
    }

    pub(crate) fn replace_map(&mut self, ctx: &egui::Context, path: Option<std::path::PathBuf>) {
        self.replace_map_inner(ctx, path, false);
    }

    fn replace_map_inner(
        &mut self,
        ctx: &egui::Context,
        path: Option<std::path::PathBuf>,
        approved: bool,
    ) {
        // Read before the current editor goes: document_setup falls back to an empty map on
        // a read error, which is suitable at startup but not for File/Open. The document
        // read here is the one the new editor gets.
        let mut document = match &path {
            Some(path) => match open_document(path, self.editor.bounds) {
                Some(document) => Some(document),
                None => return,
            },
            None => None,
        };
        if !approved {
            self.render_page.finish_navigation(&self.editor);
            let modified = self.editor.document.borrow().is_modified();
            if !self.may_leave(LeaveAction::Map(path.clone())) {
                return;
            }
            // Leaving may have saved the current map over the file read above.
            if modified && !self.editor.document.borrow().is_modified() {
                if let Some(path) = &path {
                    document = open_document(path, self.editor.bounds);
                    if document.is_none() {
                        return;
                    }
                }
            }
        }
        self.swap_in(
            ctx,
            crate::Startup {
                opened: document,
                ..Default::default()
            },
        );
    }

    /// Opens a map restored from its crash recovery copy in place of the current one,
    /// once the current one may go; the copy is offered again otherwise.
    pub(crate) fn restore_copy(
        &mut self,
        ctx: &egui::Context,
        orphan: crate::recovery_offer::Orphan,
    ) {
        self.restore_copy_inner(ctx, orphan, false);
    }

    fn restore_copy_inner(
        &mut self,
        ctx: &egui::Context,
        orphan: crate::recovery_offer::Orphan,
        approved: bool,
    ) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let document = match orphan.restore(self.editor.bounds) {
                Ok(document) => document,
                Err(error) => {
                    editor_core::complain!(
                        "{}",
                        fill(
                            "Could not open {}: {}",
                            &[&orphan.map_file().display().to_string(), &error]
                        )
                    );
                    return;
                }
            };
            if !approved {
                self.render_page.finish_navigation(&self.editor);
                if !self.may_leave(LeaveAction::Restore(orphan.clone())) {
                    self.recovery.offer.insert(0, orphan);
                    return;
                }
            }
            let rest = std::mem::take(&mut self.recovery.offer);
            if self.swap_in(
                ctx,
                crate::Startup {
                    recovered: Some(document),
                    ..Default::default()
                },
            ) {
                self.recovery.adopt(&orphan);
                self.recovery.offer = rest;
                editor_core::say!(
                    "{}",
                    fill(
                        "Restored {} from its recovery copy",
                        &[&orphan.path.as_deref().map_or_else(
                            || tr("Untitled map").to_string(),
                            |path| path.display().to_string()
                        )]
                    )
                );
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (ctx, orphan, approved);
    }

    /// Builds the editor for `startup` and puts it in place of this one, keeping the
    /// window's own state. Returns whether it did.
    fn swap_in(&mut self, ctx: &egui::Context, startup: crate::Startup) -> bool {
        self.editor.remember_camera();
        self.builds.save_edits();
        self.editor.document.borrow().save_material_info();
        match Self::build(ctx, self.gpu.clone(), startup) {
            Ok(mut next) => {
                // A failed open leaves the current document and its backup intact.
                self.recovery.discard();
                next.placed = self.placed && !self.startup;
                next.startup = false;
                next.mcp = self.mcp.take();
                next.instance = self.instance.take();
                #[cfg(target_os = "ios")]
                {
                    next.ios_view = self.ios_view.take();
                }
                next.welcome.open = false;
                next.script = self.script.take();
                next.inspector_width = self.inspector_width;
                next.inspector_share = self.inspector_share;
                next.touch_layout_set = self.touch_layout_set;
                next.window.borrow_mut().inspector_hidden = self.window.borrow().inspector_hidden;
                if let Some(view) = self.view3d.take() {
                    view.destroy();
                }
                if let Some(detached) = self.detached.take() {
                    detached.view.destroy();
                }
                self.live.stop("Map closed");
                self.render_page.destroy();
                *self = next;
                true
            }
            Err(error) => {
                editor_core::complain!("{}", fill("Could not open the editor: {}", &[&error]));
                false
            }
        }
    }

    fn perspective_mut(&mut self) -> Option<&mut crate::View3d> {
        self.view3d
            .as_mut()
            .or_else(|| self.detached.as_mut().map(|d| &mut d.view))
    }

    pub(crate) fn show_dialogs(&mut self, ctx: &egui::Context) {
        if self.dialogs.plane_depth {
            self.dialogs.plane_depth = self
                .perspective_mut()
                .filter(|v| v.construction.plane_active())
                .is_some_and(|view| {
                    let grid = view.scene.grid.borrow().actual_size();
                    let mut close = false;
                    dialog::show(
                        ctx,
                        "plane-depth",
                        tr("Working plane"),
                        [320.0, 122.0],
                        |ui, part| {
                            if part == dialog::Part::Actions {
                                close = dialog::button(ui, tr("Close"), true).clicked();
                            } else {
                                ui.horizontal(|ui| {
                                    ui.label(tr("Brush depth"));
                                    view.construction.edit_depth(ui, grid);
                                });
                            }
                        },
                    ) && !close
                });
        }
        if self.dialogs.mcp {
            let mut stop = false;
            let mut close = false;
            self.dialogs.mcp = dialog::show(ctx, "mcp", "MCP", [480.0, 230.0], |ui, part| {
                if part == dialog::Part::Actions {
                    close = dialog::button(ui, tr("Close"), true).clicked();
                    stop = dialog::button(ui, tr("Stop server"), true).clicked();
                } else if let Some(server) = &self.mcp {
                    ui.horizontal(|ui| {
                        let (dot, _) =
                            ui.allocate_exact_size(egui::vec2(10.0, 16.0), egui::Sense::hover());
                        ui.painter()
                            .circle_filled(dot.center(), 4.0, theme::success());
                        ui.label(egui::RichText::new(tr("MCP active")).font(theme::body_bold()));
                    });
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(tr("Serve for an agent (MCP)")).color(theme::dim()),
                        )
                        .wrap(),
                    );
                    ui.add_space(8.0);
                    let address = server.connection_string();
                    ui.horizontal(|ui| {
                        // Selectable and copyable; anything typed into it is put back.
                        let mut shown = address.clone();
                        ui.add(
                            egui::TextEdit::singleline(&mut shown)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(ui.available_width() - 90.0)
                                .margin(crate::widgets::entry_margin(
                                    ui,
                                    &egui::TextStyle::Monospace.resolve(ui.style()),
                                    8,
                                    8,
                                ))
                                .min_size(egui::vec2(0.0, theme::CONTROL_HEIGHT))
                                .align(egui::Align2::LEFT_CENTER),
                        );
                        if theme::button(ui, tr("Copy"), 80.0, true).clicked() {
                            ui.ctx().copy_text(address);
                        }
                    });
                }
            }) && !close;
            if stop {
                self.mcp = None;
                self.dialogs.mcp = false;
            }
        }
        if self.dialogs.go_to {
            let mut close = false;
            self.dialogs.go_to =
                dialog::show(ctx, "go-to", tr("Go to"), [460.0, 470.0], |ui, part| {
                    if part == dialog::Part::Actions {
                        close = dialog::button(ui, tr("Close"), true).clicked();
                        return;
                    }
                    widgets::card(ui, tr("A point in the world"), None, |ui| {
                        widgets::axis_spins(
                            ui,
                            "go-to-at",
                            &mut self.dialogs.at,
                            &["X", "Y", "Z"],
                            -131_072.0..=131_072.0,
                            1.0,
                            2,
                        );
                        ui.add_space(2.0);
                        if form::button(ui, tr("Move camera there"), true).clicked() {
                            let [x, y, z] = self.dialogs.at;
                            let at = geometry_math::vec::Vec3d::new(x, y, z);
                            self.editor.camera.borrow_mut().position = at;
                            for state in self.editor.cameras.borrow().iter() {
                                let mut state = state.borrow_mut();
                                let plane = state.camera.plane;
                                state.camera.set_center(plane.project(at));
                            }
                        }
                    });
                    ui.add_space(6.0);
                    widgets::card(ui, tr("Move the selection by"), None, |ui| {
                        widgets::axis_spins(
                            ui,
                            "go-to-delta",
                            &mut self.dialogs.delta,
                            &["X", "Y", "Z"],
                            -131_072.0..=131_072.0,
                            1.0,
                            2,
                        );
                        ui.add_space(2.0);
                        if form::button(ui, tr("Move it"), true).clicked() {
                            let [x, y, z] = self.dialogs.delta;
                            let moved = self
                                .editor
                                .document
                                .borrow_mut()
                                .translate_selection(geometry_math::vec::Vec3d::new(x, y, z));
                            self.dialogs.status =
                                tr(if moved { "Moved" } else { "Nothing to move" }).to_owned();
                        }
                    });
                    ui.add_space(6.0);
                    widgets::card(ui, tr("A line of the map file"), None, |ui| {
                        ui.horizontal(|ui| {
                            let mut line = self.dialogs.line as f64;
                            if widgets::spin(ui, &mut line, 1.0..=10_000_000.0, 1.0, 0).changed() {
                                self.dialogs.line = line.round() as usize;
                            }
                            if form::button(ui, tr("Select what is there"), true).clicked() {
                                let selected = self
                                    .editor
                                    .document
                                    .borrow_mut()
                                    .select_by_line(self.dialogs.line);
                                self.dialogs.status = tr(if selected {
                                    "Selected"
                                } else {
                                    "Nothing was read from that line"
                                })
                                .to_owned();
                            }
                        });
                    });
                    if !self.dialogs.status.is_empty() {
                        ui.add_space(4.0);
                        widgets::status(ui, &self.dialogs.status);
                    }
                }) && !close;
        }
        if self.dialogs.about {
            let mut close = false;
            let mut licences = false;
            self.dialogs.about =
                dialog::show(ctx, "about", tr("About"), [460.0, 360.0], |ui, part| {
                    if part == dialog::Part::Actions {
                        close = dialog::button(ui, tr("Close"), true).clicked();
                        return;
                    }
                    licences |= about(ui);
                }) && !close;
            self.dialogs.licences |= licences;
        }
        if self.dialogs.licences {
            let mut close = false;
            self.dialogs.licences = dialog::show(
                ctx,
                "licences",
                tr("Licences and third-party credits"),
                [760.0, 640.0],
                |ui, part| {
                    if part == dialog::Part::Actions {
                        close = dialog::button(ui, tr("Close"), true).clicked();
                        return;
                    }
                    licences(ui);
                },
            ) && !close;
        }
    }
}

/// The about page: the logo, the name and version, the licence, and a button for the
/// credits. Returns whether that button was pressed.
pub fn about(ui: &mut egui::Ui) -> bool {
    ui.vertical_centered(|ui| {
        ui.add_space(8.0);
        let (uri, bytes) = crate::chrome::LOGO;
        ui.add(egui::Image::from_bytes(uri, bytes).fit_to_exact_size(egui::Vec2::splat(72.0)));
        ui.add_space(6.0);
        ui.label(
            egui::RichText::new("Heron Brush")
                .font(egui::FontId::new(theme::text_size() * 1.7, theme::bold())),
        );
        ui.label(
            egui::RichText::new(format!("{} {}", tr("Version"), env!("CARGO_PKG_VERSION")))
                .color(theme::dim()),
        );
        ui.add_space(12.0);
        ui.label(tr("Licensed under GPL-3.0-or-later"));
        ui.add_space(10.0);
        let pressed = ui.button(tr("Licences and third-party credits")).clicked();
        ui.add_space(10.0);
        ui.hyperlink_to(env!("CARGO_PKG_REPOSITORY"), env!("CARGO_PKG_REPOSITORY"));
        pressed
    })
    .inner
}

/// `CREDITS.md`, compiled in: the credits, the derivative-work notice and the third-party
/// licences, shown from the About dialog.
const NOTICE: &str = include_str!("../../../CREDITS.md");

/// One block of [`NOTICE`] as it is drawn.
#[derive(Debug, PartialEq)]
enum NoticeBlock {
    /// A `#` or `##` heading, with its level.
    Heading(usize, String),
    /// A paragraph or a list item, its wrapped lines joined.
    Paragraph(String),
}

/// Splits Markdown into headings and paragraphs, joining hard-wrapped lines and writing
/// a link `[text](url)` as `text (url)`.
fn notice_blocks(text: &str) -> Vec<NoticeBlock> {
    let mut blocks = Vec::new();
    let mut paragraph = String::new();
    let finish = |paragraph: &mut String, blocks: &mut Vec<NoticeBlock>| {
        if !paragraph.is_empty() {
            blocks.push(NoticeBlock::Paragraph(links_as_text(&std::mem::take(
                paragraph,
            ))));
        }
    };
    for line in text.lines().map(str::trim_end) {
        let level = line.chars().take_while(|&c| c == '#').count();
        if level > 0 && line[level..].starts_with(' ') {
            finish(&mut paragraph, &mut blocks);
            blocks.push(NoticeBlock::Heading(level, line[level..].trim().to_owned()));
        } else if line.is_empty() {
            finish(&mut paragraph, &mut blocks);
        } else {
            if let Some(item) = line.strip_prefix("- ") {
                finish(&mut paragraph, &mut blocks);
                paragraph.push_str("• ");
                paragraph.push_str(item);
                continue;
            }
            if !paragraph.is_empty() {
                paragraph.push(' ');
            }
            paragraph.push_str(line.trim_start());
        }
    }
    finish(&mut paragraph, &mut blocks);
    blocks
}

/// `[text](url)` as `text (url)`; anything else as it is.
fn links_as_text(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let Some((label, url, after)) = rest[open + 1..]
            .split_once("](")
            .and_then(|(label, tail)| tail.split_once(')').map(|(url, after)| (label, url, after)))
        else {
            break;
        };
        out.push_str(&rest[..open]);
        out.push_str(label);
        out.push_str(" (");
        out.push_str(url);
        out.push(')');
        rest = after;
    }
    out.push_str(rest);
    out
}

/// The credits window's page: [`NOTICE`], scrolled.
fn licences(ui: &mut egui::Ui) {
    let size = theme::text_size();
    egui::ScrollArea::vertical()
        .id_salt("licences-body")
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                for block in notice_blocks(NOTICE) {
                    match block {
                        NoticeBlock::Heading(level, text) => {
                            ui.add_space(size * 0.6);
                            let scale = if level == 1 { 1.5 } else { 1.15 };
                            ui.label(egui::RichText::new(text).size(size * scale).strong());
                            ui.add_space(size * 0.3);
                        }
                        NoticeBlock::Paragraph(text) => {
                            ui.label(crate::manual_page::inline(ui.style(), &text, size));
                            ui.add_space(size * 0.5);
                        }
                    }
                }
            });
        });
}

#[cfg(test)]
mod notice_tests {
    use super::*;

    #[test]
    fn the_notice_reads_as_headings_and_joined_paragraphs() {
        let blocks = notice_blocks(
            "# Title\n\nOne line\nwrapped, see [the site](https://x.y).\n\n## Fonts\n- a\n- b\n",
        );
        assert_eq!(
            blocks,
            [
                NoticeBlock::Heading(1, "Title".into()),
                NoticeBlock::Paragraph("One line wrapped, see the site (https://x.y).".into()),
                NoticeBlock::Heading(2, "Fonts".into()),
                NoticeBlock::Paragraph("• a".into()),
                NoticeBlock::Paragraph("• b".into()),
            ]
        );
        // The bundled notice has content, and it keeps the licences it must.
        let notice = notice_blocks(NOTICE);
        assert!(notice.len() > 5);
        assert!(NOTICE.contains("GNU General Public License"));
    }
}

#[cfg(test)]
mod model_placement_tests {
    use super::model_insert_target;
    use geometry_math::vec::Vec3d;

    #[test]
    fn flat_view_depth_uses_reference_without_moving_cursor_axes() {
        let reference = Vec3d::new(10., 20., 30.);
        for axis in 0..3 {
            let mut target = Vec3d::new(64., 96., 128.);
            target[axis] = f64::NAN;
            let resolved = model_insert_target(Some(target), reference);
            for i in 0..3 {
                assert_eq!(
                    resolved[i],
                    if i == axis { reference[i] } else { target[i] }
                );
            }
        }
        assert_eq!(model_insert_target(None, reference), Vec3d::zero());
        assert_eq!(
            model_insert_target(Some(Vec3d::new(1., 2., 3.)), reference),
            Vec3d::new(1., 2., 3.)
        );
    }
}

#[cfg(test)]
mod leave_tests {
    use super::*;

    #[test]
    fn discard_does_not_authorize_another_operation_after_an_open_failure() {
        let mut document = Document::new(Default::default());
        let path =
            std::env::temp_dir().join(format!("heron-missing-map-{}.map", std::process::id()));
        let mut pending = Some(LeaveRequest::new(
            &document,
            LeaveAction::Map(Some(path.clone())),
        ));
        let answer = LeaveRequest::apply(&mut pending, &mut document, Reply::Question(Some(1)));
        assert!(matches!(answer, Some(LeaveAction::Map(Some(p))) if p == path));
        assert!(Document::open(&path, Default::default()).is_err());
        assert!(pending.is_none());
        assert!(LeaveRequest::poll(&mut pending, &mut document).is_none());
        let mut next = Some(LeaveRequest::new(&document, LeaveAction::Map(None)));
        assert!(LeaveRequest::apply(&mut next, &mut document, Reply::Question(Some(2))).is_none());
    }

    #[test]
    fn discard_cannot_follow_an_edit_or_a_document_replacement() {
        let mut document = Document::new(Default::default());
        for replace in [false, true] {
            let mut pending = Some(LeaveRequest::new(&document, LeaveAction::Close));
            if replace {
                document = Document::new(Default::default());
            } else {
                document.mark_changed();
            }
            assert!(
                LeaveRequest::apply(&mut pending, &mut document, Reply::Question(Some(1)))
                    .is_none()
            );
            assert!(pending.is_none());
        }
    }

    #[test]
    fn cancellation_and_dismissal_consume_only_the_request_that_asked() {
        let mut document = Document::new(Default::default());
        for reply in [
            Reply::SaveAs(None),
            Reply::Question(None),
            Reply::Question(Some(2)),
        ] {
            let mut request = LeaveRequest::new(&document, LeaveAction::Map(None));
            request.saving = matches!(reply, Reply::SaveAs(_));
            let other = LeaveRequest::new(&document, LeaveAction::Close);
            assert_ne!(request.key, other.key);
            let mut pending = Some(request);
            assert!(LeaveRequest::apply(&mut pending, &mut document, reply).is_none());
            assert!(pending.is_none());
        }
    }

    #[test]
    fn only_overwrite_replaces_what_another_program_wrote() {
        let folder =
            std::env::temp_dir().join(format!("heron-changed-on-disk-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("level.map");
        let mut document = Document::new(Default::default());
        document.save_as(&path).unwrap();
        std::fs::write(&path, "theirs").unwrap();
        assert!(document.changed_on_disk());
        for answer in [Some(2), None] {
            assert!(!overwrite_answered(&mut document, answer, SAVE_AS));
            assert_eq!(std::fs::read(&path).unwrap(), b"theirs");
        }
        assert!(overwrite_answered(&mut document, Some(0), SAVE_AS));
        assert_ne!(std::fs::read(&path).unwrap(), b"theirs");
        assert!(!document.changed_on_disk());
        let _ = std::fs::remove_dir_all(&folder);
    }
}
