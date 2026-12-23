//! The inspector's Assets tab, over the core's `assets`: the library
//! folders, a filter, a grid of thumbnails, Insert, dragging onto a view, and saving the
//! selection as an asset.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::SystemTime;
use web_time::Instant;

use editor_core::assets::{self, Prefab, Rgba, THUMBNAIL};
use editor_core::document::Document;
use editor_core::grid::Grid;
use editor_core::i18n::{fill, tr};
use eframe::egui;
use geometry_math::vec::Vec3d;

use crate::theme;
use crate::widgets::{self, Dragged};

/// A thumbnail, as far as it has got.
enum Thumbnail {
    /// Being decoded on the worker.
    Loading(u64),
    /// Ready to draw.
    Ready(egui::TextureHandle),
    /// Nothing could be made.
    None,
}

type PreviewPool = crate::pool::Pool<(u64, PathBuf, egui::Context), (u64, PathBuf, Option<Rgba>)>;
const MAX_PENDING: usize = 48;
/// Retain up to 256 decoded results (about 7 MiB at 84² RGBA), or the
/// visible cells if the viewport is larger. In-flight requests are separate.
const MAX_THUMBNAILS: usize = 256;
type Signature = Vec<(PathBuf, Vec<SystemTime>)>;

struct Filtered {
    filter: String,
    favourites: Option<(String, u64)>,
    indices: Rc<Vec<usize>>,
}

/// The Assets tab's own state.
pub struct AssetsPage {
    filter: String,
    favourites_only: bool,
    favourites: editor_core::workflow_library::BrowserFavourites,
    #[cfg(test)]
    grid_viewport: Option<egui::Rect>,
    /// The prefab picked in the grid.
    selected: Option<PathBuf>,
    /// Whether the grid was the last thing clicked, so the arrows and Enter work it.
    grid_focused: bool,
    /// The prefabs found, and what the files looked like when they were found, so the
    /// grid is rebuilt only when files change.
    prefabs: Vec<Prefab>,
    signature: Signature,
    scanned: Option<Instant>,
    /// The folder preference as last handed to a scan, and the folders of it that exist.
    folders: String,
    library: Vec<PathBuf>,
    /// Reads the folders off the UI thread: one may be on a slow or absent drive.
    scans: ScanPool,
    /// The last scan asked for, and the last whose answer was taken.
    scan: u64,
    answered: u64,
    thumbnails: HashMap<PathBuf, (u64, Thumbnail)>,
    frame: u64,
    /// Paths to decode, with the context to wake once each is ready, and the decoded
    /// thumbnails coming back.
    previews: PreviewPool,
    pending: usize,
    generation: u64,
    filtered: Option<Filtered>,
}

type ScanPool = crate::pool::Pool<(u64, String, egui::Context), (u64, Option<Scan>)>;

/// What the asset folders hold.
struct Scan {
    library: Vec<PathBuf>,
    prefabs: Vec<Prefab>,
    signature: Signature,
}

impl Scan {
    /// Reads the folders listed in `folders`, one path per line. The preferences belong to
    /// the UI thread, so this takes the text rather than calling [`assets::folders`].
    fn of(folders: &str) -> Self {
        let library: Vec<PathBuf> = folders
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(PathBuf::from)
            .filter(|path| editor_core::files::is_dir(path))
            .collect();
        let prefabs: Vec<Prefab> = library
            .iter()
            .flat_map(|folder| assets::scan(folder))
            .collect();
        let signature = prefabs
            .iter()
            .map(|prefab| {
                let dates = std::iter::once(prefab.path.clone())
                    .chain(assets::thumbnail_candidates(&prefab.path))
                    .map(|path| assets::modified(&path))
                    .collect();
                (prefab.path.clone(), dates)
            })
            .collect();
        Self {
            library,
            prefabs,
            signature,
        }
    }
}

/// How long the first scan may hold up the frame that asks for it, so the tab does not
/// come up empty for a moment.
const FIRST_SCAN: std::time::Duration = std::time::Duration::from_millis(100);

/// How often the asset folders are looked at again while the tab shows.
const RESCAN_SECS: u64 = 3;

impl Default for AssetsPage {
    fn default() -> Self {
        // A few workers share the queue, rather than a thread per library entry: drawing
        // a prefab's preview takes milliseconds, and a library of hundreds queued behind
        // one worker took seconds to fill in. Only cells in view ask, and what was drawn
        // before comes back from the disk cache.
        let workers = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 8) / 2);
        let cache = assets::thumbnail_cache_dir();
        let previews = crate::pool::Pool::new(
            "prefab previews",
            workers,
            move |(generation, path, ctx): &(u64, PathBuf, egui::Context)| {
                let image = assets::thumbnail_cached(path, &cache);
                ctx.request_repaint();
                (*generation, path.clone(), image)
            },
            |(generation, path, ctx)| {
                ctx.request_repaint();
                (generation, path, None)
            },
        );
        let scans = crate::pool::Pool::new(
            "prefab folders",
            1,
            |(id, folders, ctx): &(u64, String, egui::Context)| {
                let scan = Scan::of(folders);
                ctx.request_repaint();
                (*id, Some(scan))
            },
            |(id, _, _)| (id, None),
        );
        Self {
            filter: String::new(),
            favourites_only: false,
            favourites: Default::default(),
            #[cfg(test)]
            grid_viewport: None,
            selected: None,
            grid_focused: false,
            prefabs: Vec::new(),
            signature: Vec::new(),
            scanned: None,
            folders: String::new(),
            library: Vec::new(),
            scans,
            scan: 0,
            answered: 0,
            thumbnails: HashMap::new(),
            frame: 0,
            previews,
            pending: 0,
            generation: 0,
            filtered: None,
        }
    }
}

impl AssetsPage {
    /// Draws the tab.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        document: &Rc<RefCell<Document>>,
        grid: &Rc<RefCell<Grid>>,
    ) {
        self.favourites.sync(document.borrow().path.as_deref());
        let width = ui.available_width();
        while let Some(answer) = self.scans.try_recv() {
            self.take_scan(answer);
        }
        self.rescan(ui.ctx(), false);
        // The window sleeps while nothing happens; the folders are looked at again
        // every few seconds while the tab shows.
        ui.ctx()
            .request_repaint_after(web_time::Duration::from_secs(RESCAN_SECS));
        self.frame = self.frame.wrapping_add(1);
        while let Some((generation, path, image)) = self.previews.try_recv() {
            self.pending -= 1;
            if !self.waiting_for(&path, generation) {
                continue;
            }
            let thumbnail = match image {
                Some(image) => {
                    let pixels = egui::ColorImage::from_rgba_unmultiplied(
                        [image.width as usize, image.height as usize],
                        &image.pixels,
                    );
                    Thumbnail::Ready(ui.ctx().load_texture(
                        path.display().to_string(),
                        pixels,
                        egui::TextureOptions::LINEAR,
                    ))
                }
                None => Thumbnail::None,
            };
            if let Some((_, entry)) = self.thumbnails.get_mut(&path) {
                *entry = thumbnail;
            }
            ui.ctx().request_repaint();
        }

        let add = theme::button(ui, tr("Add folder"), width, true).clicked();
        if let Some(path) = crate::file_dialog::FileDialog::new()
            .set_title(tr("Asset folder"))
            .pick_folder(add)
        {
            let mut library = assets::folders();
            if !library.contains(&path) {
                library.push(path);
                assets::set_folders(&library);
            }
            self.rescan(ui.ctx(), true);
        }
        let library = self.library.clone();
        if !library.is_empty() {
            widgets::section_noted(
                ui,
                "asset-folders",
                tr("Folders"),
                Some(&library.len().to_string()),
                false,
                |ui| {
                    let items: Vec<(String, String)> = library
                        .iter()
                        .map(|folder| (folder.display().to_string(), folder.display().to_string()))
                        .collect();
                    crate::material_page::removable_list(
                        ui,
                        "asset-folders",
                        &items,
                        tr("Stop using this folder"),
                        |at| {
                            let mut library = library.clone();
                            library.remove(at);
                            assets::set_folders(&library);
                            self.library = library;
                        },
                    );
                },
            );
        }
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 30.0 - ui.spacing().item_spacing.x).max(40.0);
            ui.allocate_ui(egui::vec2(width, widgets::ROW_HEIGHT), |ui| {
                widgets::search(ui, &mut self.filter, tr("Filter assets"));
            });
            ui.toggle_value(&mut self.favourites_only, "★")
                .on_hover_text(tr("Favourites"));
        });

        // Typing only filters what is there: no scans, decoding or map parsing.
        let shown = self.filtered();
        let mut insert = false;
        let mut scroll_to_selected = false;
        let status = (!library.is_empty()).then(|| {
            fill(
                "{} of {} assets shown",
                &[&shown.len().to_string(), &self.prefabs.len().to_string()],
            )
        });
        let gap = ui.spacing().item_spacing.y;
        let status_height = status.as_ref().map_or(0.0, |text| {
            ui.painter()
                .layout(text.clone(), theme::body(), theme::dim(), width)
                .size()
                .y
                + gap
        });
        let footer = 2.0 * (widgets::row_height(ui) + gap) + status_height + 10.0;
        let viewport_height = (ui.available_height() - footer).max(1.0);
        let grid_area = widgets::list(ui, 0.0, |ui| {
            let viewport = egui::ScrollArea::vertical()
                .id_salt("asset-grid")
                .auto_shrink([false, false])
                .max_height(viewport_height)
                .min_scrolled_height(viewport_height)
                .show_viewport(ui, |ui, viewport| {
                    if shown.is_empty() && self.answered != 0 {
                        let text = if library.is_empty() {
                            tr("No folders yet. Add one above.")
                        } else if self.prefabs.is_empty() {
                            tr("No assets")
                        } else {
                            tr("No matching assets")
                        };
                        widgets::empty(ui, text);
                    }

                    ui.set_width(ui.available_width());
                    // The keyboard, while the grid has it: arrows move the pick a cell or a line,
                    // Enter inserts it.
                    let gap = 4.0;
                    let (per_line, cell_width) =
                        widgets::grid_cells(ui.available_width(), THUMBNAIL as f32 + 12.0, gap);
                    let cell = egui::vec2(cell_width, THUMBNAIL as f32 + 30.0);
                    ui.spacing_mut().item_spacing = egui::vec2(gap, gap);
                    if self.grid_focused && ui.memory(|m| m.focused().is_none()) {
                        let step = ui.input(|i| {
                            if i.key_pressed(egui::Key::ArrowLeft) {
                                -1
                            } else if i.key_pressed(egui::Key::ArrowRight) {
                                1
                            } else if i.key_pressed(egui::Key::ArrowUp) {
                                -(per_line as isize)
                            } else if i.key_pressed(egui::Key::ArrowDown) {
                                per_line as isize
                            } else {
                                0
                            }
                        });
                        // Taken here, so the tools' own Enter does not see it too.
                        let enter = self.selected.is_some()
                            && ui.input_mut(|i| {
                                i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                            });
                        if step != 0 {
                            self.step_selection(&shown, step);
                            scroll_to_selected = true;
                        }
                        if enter {
                            insert = true;
                        }
                    }
                    let stride = cell.y + gap;
                    let lines = shown.len().div_ceil(per_line);
                    ui.set_min_height((lines as f32 * stride - gap).max(0.0));
                    if scroll_to_selected {
                        if let Some(at) = shown
                            .iter()
                            .position(|&i| self.selected.as_ref() == Some(&self.prefabs[i].path))
                        {
                            let min =
                                ui.cursor().min + egui::vec2(0.0, (at / per_line) as f32 * stride);
                            ui.scroll_to_rect(egui::Rect::from_min_size(min, cell), None);
                        }
                    }
                    let first = ((viewport.min.y / stride).floor() as usize).min(lines);
                    let end = ((viewport.max.y / stride).ceil() as usize).min(lines);
                    if first > 0 {
                        ui.add_space(first as f32 * stride);
                    }
                    for row in first..end {
                        let line = &shown[row * per_line..((row + 1) * per_line).min(shown.len())];
                        ui.push_id(row, |ui| {
                            ui.horizontal(|ui| {
                                for &index in line {
                                    let prefab = &self.prefabs[index];
                                    let picked = self.selected.as_ref() == Some(&prefab.path);
                                    let (rect, response) = ui.allocate_exact_size(
                                        cell,
                                        widgets::drag_source_sense(ui.ctx()),
                                    );
                                    widgets::paint_list_row(ui, rect, picked, response.hovered());
                                    let image = egui::Rect::from_min_size(
                                        egui::pos2(
                                            rect.center().x - THUMBNAIL as f32 / 2.0,
                                            rect.top() + 4.0,
                                        ),
                                        egui::Vec2::splat(THUMBNAIL as f32),
                                    );
                                    match self.thumbnails.get_mut(&prefab.path).map(|(seen, t)| {
                                        *seen = self.frame;
                                        &*t
                                    }) {
                                        Some(Thumbnail::Ready(texture)) => {
                                            paint_thumbnail(ui.painter(), texture, image)
                                        }
                                        Some(_) => {
                                            ui.painter().rect_filled(
                                                image,
                                                egui::CornerRadius::same(4),
                                                theme::entry(),
                                            );
                                        }
                                        None => {
                                            ui.painter().rect_filled(
                                                image,
                                                egui::CornerRadius::same(4),
                                                theme::entry(),
                                            );
                                            if self.pending < MAX_PENDING {
                                                self.pending += 1;
                                                self.thumbnails.insert(
                                                    prefab.path.clone(),
                                                    (
                                                        self.frame,
                                                        Thumbnail::Loading(self.generation),
                                                    ),
                                                );
                                                self.previews.send((
                                                    self.generation,
                                                    prefab.path.clone(),
                                                    ui.ctx().clone(),
                                                ));
                                                ui.ctx().request_repaint();
                                            }
                                        }
                                    }
                                    let name = egui::Rect::from_min_max(
                                        egui::pos2(rect.left() + 3.0, image.bottom() + 2.0),
                                        egui::pos2(rect.right() - 3.0, rect.bottom()),
                                    );
                                    let (galley, _) = widgets::truncated(
                                        ui,
                                        &prefab.name,
                                        theme::body(),
                                        theme::fg(),
                                        name.width(),
                                    );
                                    ui.painter().galley(
                                        egui::pos2(
                                            name.center().x - galley.size().x / 2.0,
                                            crate::theme::galley_top(
                                                ui.ctx(),
                                                &galley,
                                                name.center().y,
                                            ),
                                        ),
                                        galley,
                                        theme::fg(),
                                    );
                                    let key = prefab.path.to_string_lossy().into_owned();
                                    let star = crate::workflow_widgets::star(
                                        ui,
                                        rect,
                                        &key,
                                        self.favourites.items.assets.contains(&key),
                                    );
                                    if star.clicked() {
                                        self.favourites.toggle(key, true);
                                        crate::workflow_widgets::save();
                                    }
                                    let response =
                                        response.on_hover_text(prefab.path.display().to_string());
                                    // Drag the cell onto a view to drop the prefab there; its thumbnail
                                    // follows the pointer as the drag icon.
                                    if response.drag_started() {
                                        response.dnd_set_drag_payload(Dragged::Prefab(
                                            prefab.path.clone(),
                                        ));
                                    }
                                    if response.dragged() {
                                        if let (Some((_, Thumbnail::Ready(texture))), Some(at)) = (
                                            self.thumbnails.get(&prefab.path),
                                            ui.ctx().pointer_interact_pos(),
                                        ) {
                                            let layer = egui::LayerId::new(
                                                egui::Order::Tooltip,
                                                egui::Id::unique("asset-drag-icon"),
                                            );
                                            let half = THUMBNAIL as f32 / 2.0;
                                            paint_thumbnail(
                                                &ui.ctx().layer_painter(layer),
                                                texture,
                                                egui::Rect::from_center_size(
                                                    at,
                                                    egui::Vec2::splat(half * 2.0),
                                                ),
                                            );
                                        }
                                    }
                                    if (response.clicked() || response.drag_started())
                                        && !star.clicked()
                                    {
                                        self.selected = Some(prefab.path.clone());
                                        self.grid_focused = true;
                                    }
                                    if response.double_clicked() && !star.clicked() {
                                        self.selected = Some(prefab.path.clone());
                                        insert = true;
                                    }
                                }
                            })
                        });
                    }
                });
            #[cfg(test)]
            {
                self.grid_viewport = Some(viewport.inner_rect);
            }
            viewport
        });
        self.trim_thumbnails();
        // The grid keeps the keyboard until a press lands somewhere else.
        if ui.input(|i| {
            i.pointer.any_pressed()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|at| !grid_area.inner_rect.contains(at))
        }) {
            self.grid_focused = false;
        }
        if let Some(status) = status {
            widgets::status(ui, &status);
        }

        let width = ui.available_width();
        let can_insert = self.selected.is_some();
        if theme::button(ui, tr("Insert"), width, can_insert)
            .on_hover_text(tr("Add this asset where the pointer last was"))
            .clicked()
        {
            insert = true;
        }
        if insert {
            self.insert(document, grid);
        }
        let save = theme::button(ui, tr("Save selection as asset"), width, true)
            .on_hover_text(tr("Write the selected brushes to the library as a .map"))
            .clicked();
        self.save_selection(ui.ctx(), document, save);
    }

    fn filtered(&mut self) -> Rc<Vec<usize>> {
        let version = self.favourites_only.then(editor_core::preferences::version);
        if let Some(cache) = &self.filtered {
            let favourites = cache.favourites.as_ref().map(|(project, v)| (project, *v));
            if cache.filter == self.filter
                && favourites == version.map(|v| (&self.favourites.project, v))
            {
                return Rc::clone(&cache.indices);
            }
        }
        let indices = Rc::new(self.shown());
        self.filtered = Some(Filtered {
            filter: self.filter.clone(),
            favourites: version.map(|v| (self.favourites.project.clone(), v)),
            indices: Rc::clone(&indices),
        });
        indices
    }

    /// The prefabs the filter lets through, as indices. A pick the filter hides is
    /// dropped, so nothing hidden stays selected.
    fn shown(&mut self) -> Vec<usize> {
        let query = self.filter.to_lowercase();
        let shown: Vec<usize> = (0..self.prefabs.len())
            .filter(|&i| {
                !self.favourites_only
                    || self
                        .favourites
                        .items
                        .assets
                        .contains(self.prefabs[i].path.to_string_lossy().as_ref())
            })
            .filter(|&i| query.is_empty() || self.prefabs[i].name.to_lowercase().contains(&query))
            .collect();
        if self
            .selected
            .as_ref()
            .is_some_and(|path| !shown.iter().any(|&i| &self.prefabs[i].path == path))
        {
            self.selected = None;
        }
        shown
    }

    /// Moves the pick `step` cells through what is shown, stopping at the ends; with
    /// nothing picked the first cell is.
    fn step_selection(&mut self, shown: &[usize], step: isize) {
        if shown.is_empty() {
            return;
        }
        let at = self
            .selected
            .as_ref()
            .and_then(|path| shown.iter().position(|&i| &self.prefabs[i].path == path));
        let next = match at {
            None => 0,
            Some(at) => {
                let moved = at as isize + step;
                if moved < 0 || moved >= shown.len() as isize {
                    at
                } else {
                    moved as usize
                }
            }
        };
        self.selected = Some(self.prefabs[shown[next]].path.clone());
    }

    /// Asks for the folders to be looked over again when `now`, when the preference names
    /// others, or every few seconds.
    fn rescan(&mut self, ctx: &egui::Context, now: bool) {
        let changed = editor_core::preferences::pref(|p| p.asset_library != self.folders);
        let due = self
            .scanned
            .is_none_or(|at| at.elapsed().as_secs() >= RESCAN_SECS);
        // A folder that takes long to read is not asked for again meanwhile.
        let waiting = self.scan != self.answered;
        if !(now || changed || (due && !waiting)) {
            return;
        }
        let first = self.scanned.is_none();
        self.scanned = Some(Instant::now());
        self.folders = editor_core::preferences::pref(|p| p.asset_library.clone());
        self.scan += 1;
        self.scans
            .send((self.scan, self.folders.clone(), ctx.clone()));
        if first {
            if let Some(answer) = self.scans.recv_within(FIRST_SCAN) {
                self.take_scan(answer);
            }
        }
    }

    /// Takes the answer to the last scan asked for; an earlier one is out of date.
    fn take_scan(&mut self, (id, scan): (u64, Option<Scan>)) {
        if id != self.scan {
            return;
        }
        self.answered = id;
        if let Some(scan) = scan {
            self.library = scan.library;
            self.update_library(scan.prefabs, scan.signature);
        }
    }

    fn update_library(&mut self, all: Vec<Prefab>, signature: Signature) {
        if signature == self.signature {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        self.filtered = None;
        // Keep ready results and pending work for unchanged files only.
        let old: HashMap<_, _> = self
            .signature
            .iter()
            .map(|(path, times)| (path, times))
            .collect();
        let same: std::collections::HashSet<_> = signature
            .iter()
            .filter_map(|(path, times)| (old.get(path) == Some(&times)).then_some(path))
            .collect();
        self.thumbnails.retain(|path, _| same.contains(path));
        self.signature = signature;
        self.prefabs = all;
    }

    fn waiting_for(&self, path: &std::path::Path, generation: u64) -> bool {
        matches!(self.thumbnails.get(path),Some((_,Thumbnail::Loading(at))) if *at==generation)
    }

    fn trim_thumbnails(&mut self) {
        if self.thumbnails.len() <= MAX_THUMBNAILS + self.pending {
            return;
        }
        let mut visible = 0;
        let mut candidates = Vec::new();
        for (path, (seen, entry)) in &self.thumbnails {
            if matches!(entry, Thumbnail::Loading(_)) {
                continue;
            }
            if *seen == self.frame {
                visible += 1;
            } else {
                candidates.push((*seen, path));
            }
        }
        let excess = (candidates.len() + visible)
            .saturating_sub(MAX_THUMBNAILS)
            .min(candidates.len());
        if excess == 0 {
            return;
        }
        candidates.sort_unstable_by_key(|(seen, _)| *seen);
        let expired: Vec<_> = candidates
            .into_iter()
            .take(excess)
            .map(|(_, path)| path.clone())
            .collect();
        for path in expired {
            self.thumbnails.remove(&path);
        }
    }

    /// Inserts the picked prefab where the selection is, or at the origin -- not where the
    /// pointer last hovered a view, which reaching this button means crossing. Dragging a
    /// cell onto a view is how a place is chosen.
    fn insert(&mut self, document: &Rc<RefCell<Document>>, grid: &Rc<RefCell<Grid>>) {
        let Some(path) = self.selected.clone() else {
            return;
        };
        let at = {
            let document = document.borrow();
            let at = document
                .selection_bounds()
                .map_or(Vec3d::zero(), |bounds| bounds.center());
            let at = if (0..3).all(|axis| at[axis].is_finite()) {
                at
            } else {
                Vec3d::zero()
            };
            grid.borrow().snap_point(at)
        };
        assets::insert_prefab_on_grid(&mut document.borrow_mut(), &path, at, &grid.borrow());
    }

    /// Saves the selection as an asset map, where the chooser says; `open` asks where.
    /// Called every frame, since an in-app chooser answers frames later.
    fn save_selection(
        &mut self,
        ctx: &egui::Context,
        document: &Rc<RefCell<Document>>,
        open: bool,
    ) {
        if open && !document.borrow().has_selection() {
            editor_core::complain!("{}", tr("Select something to save as an asset"));
            return;
        }
        let mut dialog = crate::file_dialog::FileDialog::new()
            .id("save-asset")
            .add_filter(tr("Quake maps"), &["map"])
            .set_title(tr("Save asset"))
            .set_file_name("asset.map");
        if let Some(folder) = self.library.first() {
            dialog = dialog.set_directory(folder);
        }
        let Some(mut path) = dialog.save_file(open) else {
            return;
        };
        // Serialize only once, when the chooser has supplied a destination.
        let Some(text) = document.borrow().copy_selection() else {
            editor_core::complain!("{}", tr("Select something to save as an asset"));
            return;
        };
        if path.extension().is_none() {
            path.set_extension("map");
        }
        match editor_core::files::write_atomic(&path, text) {
            Ok(()) => editor_core::say!("{}", fill("Saved {}", &[&path.display().to_string()])),
            Err(error) => editor_core::complain!(
                "{}",
                fill(
                    "Could not save {}: {}",
                    &[&path.display().to_string(), &error.to_string()]
                )
            ),
        }
        self.rescan(ctx, true);
    }
}

/// A thumbnail fitted into `rect`, keeping its shape.
fn paint_thumbnail(painter: &egui::Painter, texture: &egui::TextureHandle, rect: egui::Rect) {
    let size = texture.size_vec2();
    let fit = rect.width().min(rect.height()) / size.x.max(size.y);
    let drawn = egui::Rect::from_center_size(rect.center(), size * fit);
    painter.image(
        texture.id(),
        drawn,
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        egui::Color32::WHITE,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(names: &[&str]) -> AssetsPage {
        AssetsPage {
            prefabs: names
                .iter()
                .map(|n| Prefab {
                    name: n.to_string(),
                    path: PathBuf::from(format!("/lib/{n}.map")),
                })
                .collect(),
            // The scan of the folders in the preferences is not wanted here.
            folders: editor_core::preferences::pref(|p| p.asset_library.clone()),
            ..Default::default()
        }
    }

    #[test]
    fn a_scan_reads_the_folders_that_exist_and_an_older_answer_is_dropped() {
        let dir = std::env::temp_dir().join(format!("heron-asset-scan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("crate.map"), "").unwrap();
        std::fs::write(dir.join("notes.txt"), "").unwrap();
        let scan = Scan::of(&format!("{}\n\n/no/such/folder\n", dir.display()));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(scan.library, std::slice::from_ref(&dir));
        assert_eq!(scan.signature.len(), 1);

        let mut page = page(&[]);
        page.scan = 2;
        page.take_scan((1, Some(Scan::of(""))));
        assert_eq!(page.answered, 0, "the second scan is still awaited");
        page.take_scan((2, Some(scan)));
        assert_eq!(page.answered, 2);
        assert_eq!(page.library, [dir]);
        assert_eq!(page.prefabs[0].name, "crate");
        // A scan that failed keeps what the last one found.
        page.scan = 3;
        page.take_scan((3, None));
        assert_eq!(page.prefabs.len(), 1);
        assert_eq!(page.answered, 3);
    }

    #[test]
    fn prefab_previews_survive_other_edits_but_not_their_own_changes() {
        let mut page = page(&[]);
        let a = PathBuf::from("a.map");
        let b = PathBuf::from("b.map");
        let times = vec![SystemTime::UNIX_EPOCH; 4];
        page.update_library(
            vec![],
            vec![(a.clone(), times.clone()), (b.clone(), times.clone())],
        );
        let request = page.generation;
        page.thumbnails
            .insert(a.clone(), (0, Thumbnail::Loading(request)));
        page.thumbnails.insert(b.clone(), (0, Thumbnail::None));
        let mut updated = times.clone();
        updated[2] += std::time::Duration::from_secs(1);
        page.update_library(
            vec![],
            vec![(a.clone(), times), (b.clone(), updated.clone())],
        );
        assert!(page.waiting_for(&a, request));
        assert!(!page.thumbnails.contains_key(&b));
        page.update_library(vec![], vec![(a.clone(), updated)]);
        page.thumbnails
            .insert(a.clone(), (0, Thumbnail::Loading(page.generation)));
        assert!(!page.waiting_for(&a, request));
        assert!(page.waiting_for(&a, page.generation));
    }

    #[test]
    fn thumbnail_eviction_preserves_visible_and_pending_cells() {
        let mut page = page(&[]);
        let ctx = egui::Context::default();
        let texture = ctx.load_texture(
            "old",
            egui::ColorImage::filled([1, 1], egui::Color32::RED),
            egui::TextureOptions::LINEAR,
        );
        let id = texture.id();
        page.frame = 1000;
        for i in 0..MAX_THUMBNAILS + 10 {
            page.thumbnails
                .insert(PathBuf::from(i.to_string()), (i as u64, Thumbnail::None));
        }
        page.thumbnails
            .insert("0".into(), (0, Thumbnail::Ready(texture)));
        page.pending = 1;
        page.thumbnails
            .insert("active".into(), (page.frame, Thumbnail::None));
        page.thumbnails
            .insert("pending".into(), (0, Thumbnail::Loading(0)));
        page.trim_thumbnails();
        assert!(ctx.tex_manager().read().meta(id).is_none());
        assert_eq!(page.thumbnails.len(), MAX_THUMBNAILS + 1);
        for name in ["active", "pending", "11"] {
            assert!(page.thumbnails.contains_key(std::path::Path::new(name)));
        }
        assert!(!page.thumbnails.contains_key(std::path::Path::new("10")));
    }

    #[test]
    fn unchanged_filters_reuse_indices_and_project_switches_refresh_favourites() {
        let mut page = page(&["a", "b"]);
        let full = page.filtered();
        assert!(Rc::ptr_eq(&full, &page.filtered()));
        page.favourites_only = true;
        page.favourites.items.assets.insert("/lib/b.map".into());
        assert_eq!(*page.filtered(), [1]);
        page.favourites.project = "another".into();
        page.favourites.items.assets.clear();
        assert!(page.filtered().is_empty());
        page.favourites_only = false;
        page.filter = "a".into();
        assert_eq!(*page.filtered(), [0]);
    }

    #[test]
    fn grid_fills_the_panel_and_resizes_without_hiding_footer_buttons() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let d = Rc::new(RefCell::new(Document::new(Default::default())));
        let grid = Rc::new(RefCell::new(Grid::default()));
        let mut page = page(&["a"; 120]);
        page.scanned = Some(Instant::now());
        for prefab in &page.prefabs {
            page.thumbnails
                .insert(prefab.path.clone(), (0, Thumbnail::None));
        }
        let mut heights = Vec::new();
        for height in [600.0, 1000.0, 600.0] {
            let mut bottom = 0.0;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(320.0, height),
                    )),
                    ..Default::default()
                },
                |ui| {
                    page.show(ui, &d, &grid);
                    bottom = ui.min_rect().bottom();
                },
            );
            output.textures_delta.clear();
            heights.push(page.grid_viewport.unwrap().height());
            assert!(
                bottom <= height,
                "footer must remain inside panel: {bottom} > {height}"
            );
        }
        assert!(
            heights[1] > 700.0,
            "grid must grow beyond the old 360px cap"
        );
        assert!((heights[1] - heights[0] - 400.0).abs() < 1.0);
        assert!((heights[2] - heights[0]).abs() < 1.0);
    }

    #[test]
    fn hovering_and_starring_a_prefab_does_not_insert_or_select_it() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let doc = Rc::new(RefCell::new(Document::new(Default::default())));
        let grid = Rc::new(RefCell::new(Grid::default()));
        let mut page = page(&["crate"]);
        page.thumbnails
            .insert("/lib/crate.map".into(), (0, Thumbnail::None));
        let before = doc.borrow().edit_mark();
        let draw = |page: &mut AssetsPage, events| {
            page.scanned = Some(Instant::now());
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(320., 600.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    page.show(ui, &doc, &grid);
                },
            );
            output.textures_delta.clear();
            output
        };
        let centre = |out: &egui::FullOutput, label: &str| {
            out.shapes.iter().rev().find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
        };
        draw(&mut page, vec![]);
        let out = draw(&mut page, vec![]);
        assert!(centre(&out, "☆").is_none());
        let caption = centre(&out, "crate").unwrap();
        let hover = draw(&mut page, vec![egui::Event::PointerMoved(caption)]);
        let pos = centre(&hover, "☆").unwrap();
        for pressed in [true, false] {
            draw(
                &mut page,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        let out = draw(&mut page, vec![egui::Event::PointerGone]);
        let filled = centre(&out, "★").unwrap();
        assert!(filled.distance(pos) < 3.);
        assert!(page.favourites.items.assets.contains("/lib/crate.map"));
        assert!(page.selected.is_none());
        assert_eq!(doc.borrow().edit_mark(), before);
    }

    #[test]
    fn favourite_filter_combines_with_search_and_clears_hidden_selection() {
        let mut page = page(&["crate", "barrel", "crate_small"]);
        page.favourites.items.assets.insert("/lib/crate.map".into());
        page.favourites
            .items
            .assets
            .insert("/lib/barrel.map".into());
        page.favourites_only = true;
        assert_eq!(page.shown(), vec![0, 1]);
        page.selected = Some(PathBuf::from("/lib/barrel.map"));
        page.filter = "crate".into();
        assert_eq!(page.shown(), vec![0]);
        assert!(page.selected.is_none());
        page.favourites_only = false;
        assert_eq!(page.shown(), vec![0, 2]);
    }

    #[test]
    fn filtering_out_the_picked_asset_unpicks_it() {
        let mut page = page(&["crate", "barrel", "crate_small"]);
        page.selected = Some(PathBuf::from("/lib/barrel.map"));
        page.filter = "bar".into();
        assert_eq!(page.shown(), vec![1]);
        assert!(page.selected.is_some(), "still shown, still picked");
        page.filter = "crate".into();
        assert_eq!(page.shown(), vec![0, 2]);
        assert_eq!(page.selected, None, "a hidden asset cannot stay picked");
    }

    #[test]
    fn arrows_walk_the_shown_cells_and_stop_at_the_ends() {
        let mut page = page(&["a", "b", "c", "d", "e"]);
        let shown = page.shown();
        page.step_selection(&shown, 1);
        assert_eq!(
            page.selected,
            Some(PathBuf::from("/lib/a.map")),
            "the first arrow picks the first cell"
        );
        page.step_selection(&shown, 3);
        assert_eq!(page.selected, Some(PathBuf::from("/lib/d.map")));
        page.step_selection(&shown, 3);
        assert_eq!(
            page.selected,
            Some(PathBuf::from("/lib/d.map")),
            "no line below"
        );
        page.step_selection(&shown, -1);
        assert_eq!(page.selected, Some(PathBuf::from("/lib/c.map")));
    }
}
