//! Shared debounced engine live publishing. The build and its file writes run on one
//! worker thread per link, off the UI thread.
//!
//! The frontend calls [`LiveLink::tick`] every 100 ms and shows [`LiveLink::status`]; it
//! hears about each change through [`LiveLink::set_observer`].
use crate::{
    document::Document,
    export::{Options, Target},
    files::same_contents,
};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex, PoisonError,
    },
};
use web_time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MANIFEST: &str = ".heron-brush-live.json";
const ADDON: &str = "addons/heron_brush_live";
thread_local! {
    static ACTIVE_PROJECTS: RefCell<std::collections::HashSet<PathBuf>> = RefCell::new(Default::default());
}

pub struct Prepared {
    pub files: Vec<(PathBuf, Vec<u8>)>,
    pub meshes: Vec<String>,
    pub scene: String,
    pub warnings: Vec<String>,
}
/// What a published update leaves for the UI thread: its revision and the warnings.
type Published = (String, Vec<String>);

/// Work for a link's own thread.
type Job = Box<dyn FnOnce() + Send>;

/// One thread for as long as the link runs, since the image caches it fills are kept per
/// thread. It ends once the sender is dropped and the job at hand is done.
fn spawn_worker() -> mpsc::Sender<Job> {
    let (send, jobs) = mpsc::channel::<Job>();
    std::thread::spawn(move || {
        for job in jobs {
            job();
        }
    });
    send
}

/// Runs `prepare` with the UI thread's preferences, which are kept per thread like the
/// console. What it complains about joins the warnings, for the UI thread to show.
fn on_worker(
    preferences: crate::preferences::Preferences,
    prepare: impl FnOnce() -> Result<Prepared, String>,
) -> Result<Prepared, String> {
    crate::preferences::set_current(preferences);
    crate::console::take_complaints();
    let result = prepare();
    let complaints = crate::console::take_complaints();
    result.map(|mut prepared| {
        for complaint in complaints {
            if !prepared.warnings.contains(&complaint) {
                prepared.warnings.push(complaint);
            }
        }
        prepared
    })
}

/// Only one update at a time writes into a project, also right after a restarted link.
static PUBLISHING: Mutex<()> = Mutex::new(());

/// What a link and its worker agree on about the files in the project.
#[derive(Default)]
struct Publication {
    /// Set when the link stops. No manifest is written after that.
    stopped: AtomicBool,
    /// The revision of the manifest this link wrote last. A failed build leaves it: the
    /// earlier manifest still belongs to this link until replaced or stopped.
    owned: Mutex<Option<String>>,
}

impl Publication {
    fn check(&self) -> Result<(), String> {
        if self.stopped.load(Ordering::SeqCst) {
            Err("Live link stopped".into())
        } else {
            Ok(())
        }
    }
}

/// What the header indicator says about a running link.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Waiting,
    Syncing,
    Connected,
    Error,
}

struct State {
    generation: u64,
    source: String,
    root: PathBuf,
    options: Options,
    settings: scene_export::settings::Settings,
    observed: u64,
    observed_materials: u64,
    environment_stamp: Option<(PathBuf, u64, Option<std::time::SystemTime>)>,
    environment_check: Instant,
    published_materials: Option<u64>,
    dirty: bool,
    changed: Instant,
    first_change: Instant,
    last_text: Option<Arc<String>>,
    publication: Arc<Publication>,
    worker: mpsc::Sender<Job>,
    published: String,
    pending: Option<mpsc::Receiver<Result<Published, String>>>,
    defold_pending: Option<mpsc::Receiver<Result<String, String>>>,
    defold_synced: String,
    defold_retry: Instant,
}

/// Told about every change to a live link's status.
type Observer = Box<dyn Fn(&LiveLink)>;

pub struct LiveLink {
    document: Weak<RefCell<Document>>,
    state: RefCell<Option<State>>,
    message: RefCell<String>,
    phase: std::cell::Cell<Phase>,
    engine: std::cell::Cell<Target>,
    defold_hot_reload: std::cell::Cell<bool>,
    /// The frontend's indicator and status labels, told about every change.
    observer: RefCell<Option<Observer>>,
    /// Whether the status changed since the observer last heard. The observer is told
    /// only once no borrow of the state is held, since it reads the state back.
    changed: std::cell::Cell<bool>,
}

/// What the frontend shows of a live link.
pub struct Status {
    /// The last thing the link said.
    pub message: String,
    /// The header indicator's label, `None` while no link runs.
    pub indicator: Option<String>,
}

pub fn project(options: &Options) -> Result<PathBuf, String> {
    if options.target == Target::Flax {
        return crate::flax_live::project(options);
    }
    if options.target == Target::Defold {
        return crate::defold_live::project(options);
    }
    if options.target == Target::Unity {
        return crate::unity_live::project(options);
    }
    if options.directory.is_empty() {
        return Err("Export this map to a Godot project first, then start the live link.".into());
    }
    let directory = Path::new(&options.directory)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let root = if options.project_dir.is_empty() {
        scene_export::materials::find_project_root(&directory)
            .ok_or("The export folder must be inside a Godot project.")?
    } else {
        PathBuf::from(&options.project_dir)
            .canonicalize()
            .map_err(|e| e.to_string())?
    };
    if !root.join("project.godot").is_file() || !directory.starts_with(&root) {
        return Err("Choose an export folder inside the Godot project.".into());
    }
    Ok(root)
}

pub fn install(root: &Path) -> Result<(), String> {
    for (name, bytes) in [
        (
            "plugin.cfg",
            include_bytes!("godot_live/plugin.cfg").as_slice(),
        ),
        (
            "plugin.gd",
            include_bytes!("godot_live/plugin.gd").as_slice(),
        ),
    ] {
        let path = root.join(ADDON).join(name);
        // Do not replace a user's locally modified addon without an explicit update flow.
        if path.exists() && std::fs::read(&path).map_err(|e| e.to_string())? != bytes {
            return Err(format!(
                "{} already exists with different contents. Move it aside before installing this version.",
                path.display()
            ));
        }
    }
    std::fs::create_dir_all(root.join(ADDON)).map_err(|e| e.to_string())?;
    for (name, bytes) in [
        (
            "plugin.cfg",
            include_bytes!("godot_live/plugin.cfg").as_slice(),
        ),
        (
            "plugin.gd",
            include_bytes!("godot_live/plugin.gd").as_slice(),
        ),
    ] {
        atomic_write(&root.join(ADDON).join(name), bytes).map_err(|e| e.to_string())?;
    }
    Ok(())
}

impl LiveLink {
    pub fn new(document: &Rc<RefCell<Document>>) -> Rc<Self> {
        Rc::new(Self {
            document: Rc::downgrade(document),
            state: RefCell::new(None),
            message: RefCell::new("Live link stopped".into()),
            phase: std::cell::Cell::new(Phase::Waiting),
            engine: std::cell::Cell::new(Target::Godot),
            defold_hot_reload: std::cell::Cell::new(false),
            observer: RefCell::new(None),
            changed: std::cell::Cell::new(false),
        })
    }
    /// Hands every change of [`Self::status`] to `observer`.
    pub fn set_observer(&self, observer: impl Fn(&LiveLink) + 'static) {
        *self.observer.borrow_mut() = Some(Box::new(observer));
    }
    /// What to show: the message, and the indicator's label while a link runs.
    pub fn status(&self) -> Status {
        let phase = match self.phase.get() {
            Phase::Waiting => "waiting",
            Phase::Syncing => "syncing",
            Phase::Connected => "connected",
            Phase::Error => "error",
        };
        Status {
            indicator: self
                .state
                .borrow()
                .is_some()
                .then(|| format!("{}: {phase}", self.engine.get().name())),
            message: self.message.borrow().clone(),
        }
    }
    /// Whether the Defold link hot-reloads the running game.
    pub fn defold_hot_reload(&self) -> bool {
        self.defold_hot_reload.get()
    }
    /// Sets whether the Defold link hot-reloads the running game.
    pub fn set_defold_hot_reload(&self, on: bool) {
        self.defold_hot_reload.set(on);
    }
    /// Installs the engine addon into the target's project, reporting the outcome.
    pub fn install_addon(&self, target: Target) {
        // The map's own project profile, as the export window and a save use.
        let map = self
            .document
            .upgrade()
            .and_then(|document| document.borrow().path.clone());
        let options = crate::export_settings::Settings::for_map(map.as_deref()).for_target(target);
        let result = project(&options).and_then(|root| match target {
            Target::Flax => crate::flax_live::install(&root),
            Target::Unity => crate::unity_live::install(&root),
            Target::Defold => {
                let document = self.document.upgrade();
                let borrowed = document.as_ref().map(|d| d.borrow());
                crate::defold_addon::install(&root, &options, borrowed.as_deref())
            }
            _ => install(&root),
        });
        match result {
            Ok(())=>self.say(match target {
                Target::Flax=>"Addon installed. Let Flax compile, then choose Tools > Heron Brush: attach live map.",
                Target::Unity=>"Addon installed. Open Window > Heron Brush > Live Link in Unity.",
                Target::Defold=>"Addon installed. In Defold reload editor scripts, then open Project > Heron Brush: Settings. Add heron_brush/controller.go to your game collection for managed level reload.",
                _=>"Addon installed. Enable Heron Brush Live in Godot → Project Settings → Plugins.",
            }),
            Err(e)=>self.say(e),
        }
        self.notify();
    }
    /// Starts the link, or says why it cannot.
    pub fn start_or_say(&self, target: Target) {
        if let Err(e) = self.start(target) {
            self.say(e);
        }
        self.notify();
    }
    /// Reports where the running link stands.
    fn report(&self, phase: Phase, message: impl Into<String>) {
        if self.phase.replace(phase) != phase {
            self.changed.set(true);
        }
        self.say(message);
    }
    /// Says something that leaves a running link where it stands.
    fn say(&self, message: impl Into<String>) {
        let message = message.into();
        if *self.message.borrow() == message {
            return;
        }
        *self.message.borrow_mut() = message;
        self.changed.set(true);
    }
    /// Tells the observer about a change, once nothing is borrowed.
    fn notify(&self) {
        if self.changed.replace(false) {
            if let Some(observer) = self.observer.borrow().as_ref() {
                observer(self);
            }
        }
    }
    fn start(&self, target: Target) -> Result<(), String> {
        if let Some(state) = self.state.borrow().as_ref() {
            return if state.options.target == target {
                Ok(())
            } else {
                Err("Stop the active live link before switching engines.".into())
            };
        }
        self.engine.set(target);
        let doc = self.document.upgrade().ok_or("Map closed")?;
        let doc = doc.borrow();
        let profile = crate::export_settings::Settings::for_map(doc.path.as_deref());
        profile.validate()?;
        let mut options = profile.for_target(target);
        let root = project(&options)?;
        if target == Target::Defold {
            options = crate::defold_addon::live_options(&root, &options)?;
        }
        if !options.valid_scale() {
            return Err("Units per metre must be finite and greater than zero".into());
        }
        if ACTIVE_PROJECTS.with(|active| active.borrow().contains(&root)) {
            return Err(format!("This {} project already has a live link from another map window. Stop that link first.", target.name()));
        }
        if target != Target::Defold
            && if target == Target::Flax {
                !crate::flax_live::installed(&root)
            } else if target == Target::Unity {
                !crate::unity_live::installed(&root)
            } else {
                !root.join(ADDON).join("plugin.cfg").is_file()
            }
        {
            return Err(format!("Install the {} addon first.", target.name()));
        }
        // Dedicated output keeps live previews away from final exports and hand-edited scenes.
        let folder = root.join(match target {
            Target::Unity => "Assets/HeronBrushLive",
            Target::Defold => crate::defold_live::FOLDER,
            Target::Flax => crate::flax_live::FOLDER,
            _ => "heron_brush_live",
        });
        if target == Target::Defold {
            crate::defold_live::claim_folder(&root)?;
        }
        if target == Target::Flax {
            crate::flax_live::claim_folder(&root)?;
        }
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        options.directory = folder.to_string_lossy().into();
        options.name = if matches!(target, Target::Defold | Target::Flax) {
            crate::defold_live::NAME.into()
        } else {
            doc.level_name()
        };
        options.project_dir = root.to_string_lossy().into_owned();
        let settings = options.settings(&folder);
        let now = Instant::now();
        let source = doc
            .path
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("unsaved:{}:{}", std::process::id(), doc.generation()));
        ACTIVE_PROJECTS.with(|active| {
            active.borrow_mut().insert(root.clone());
        });
        *self.state.borrow_mut() = Some(State {
            generation: doc.generation(),
            source,
            root,
            options,
            settings,
            observed: doc.content_revision(),
            observed_materials: doc.materials_revision(),
            environment_stamp: environment_stamp(&doc),
            environment_check: now,
            published_materials: None,
            dirty: true,
            changed: now,
            first_change: now,
            last_text: None,
            publication: Arc::default(),
            worker: spawn_worker(),
            published: String::new(),
            pending: None,
            defold_pending: None,
            defold_synced: String::new(),
            defold_retry: now,
        });
        self.report(
            Phase::Syncing,
            format!("Building initial map for {}", target.name()),
        );
        self.changed.set(true);
        Ok(())
    }
    pub fn stop(&self, message: &str) {
        if let Some(state) = self.state.borrow_mut().take() {
            ACTIVE_PROJECTS.with(|active| {
                active.borrow_mut().remove(&state.root);
            });
            // The worker writes a manifest only while it holds this lock and the link runs,
            // so the one found here is the last.
            state.publication.stopped.store(true, Ordering::SeqCst);
            let owned = state
                .publication
                .owned
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let path = state.root.join(MANIFEST);
            if let Ok(bytes) = std::fs::read(&path) {
                if serde_json::from_slice::<serde_json::Value>(&bytes)
                    .ok()
                    .is_some_and(|v| {
                        owned.as_ref().is_some_and(|owned| {
                            v["source"] == state.source
                                && v["revision"].as_str() == Some(owned.as_str())
                        })
                    })
                {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
        self.say(message);
        self.changed.set(true);
        self.notify();
    }
    /// Publishes pending changes and reads the engine's acknowledgements. Call every 100 ms.
    pub fn tick(&self) {
        self.tick_inner();
        self.notify();
    }
    fn tick_inner(&self) {
        let Some(document) = self.document.upgrade() else {
            self.stop("Map closed");
            return;
        };
        let Ok(doc) = document.try_borrow() else {
            return;
        };
        let mut borrow = self.state.borrow_mut();
        let Some(state) = borrow.as_mut() else {
            return;
        };
        if doc.generation() != state.generation {
            drop(borrow);
            self.stop("Map changed — start the live link again for this map.");
            return;
        }
        let now = Instant::now();
        let mut environment_changed = false;
        if state.options.target == Target::Flax && now >= state.environment_check {
            state.environment_check = now + Duration::from_millis(500);
            let stamp = environment_stamp(&doc);
            environment_changed = stamp != state.environment_stamp;
            state.environment_stamp = stamp;
            if environment_changed {
                state.last_text = None;
            }
        }
        if environment_changed
            || doc.content_revision() != state.observed
            || doc.materials_revision() != state.observed_materials
        {
            state.observed = doc.content_revision();
            state.observed_materials = doc.materials_revision();
            state.changed = now;
            if !state.dirty {
                state.first_change = now;
                state.dirty = true;
            }
        }
        if let Some(receiver) = &state.pending {
            match receiver.try_recv() {
                Ok(result) => {
                    state.pending = None;
                    match result {
                        Ok((revision, warnings)) => {
                            state.published = revision;
                            let message = if state.options.target == Target::Defold {
                                format!("Defold files published. {}", warnings.join("; "))
                            } else if warnings.is_empty() {
                                format!("Sent — waiting for the {} addon", self.engine.get().name())
                            } else {
                                format!(
                                    "Sent to {}. {}",
                                    self.engine.get().name(),
                                    warnings.join("; ")
                                )
                            };
                            self.report(Phase::Waiting, message);
                        }
                        Err(e) => {
                            state.published.clear();
                            if state.options.target == Target::Defold
                                && e.contains("already being published")
                            {
                                state.dirty = true;
                                state.changed = now;
                                state.first_change = now;
                                state.last_text = None;
                                self.report(
                                    Phase::Waiting,
                                    "Defold is publishing another batch. Retrying automatically.",
                                );
                            } else {
                                self.report(Phase::Error, format!("{} live link failed: {e}. Edit the map or restart the link to retry.", self.engine.get().name()));
                            }
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    state.pending = None;
                    state.published.clear();
                    // The thread went down with its job. The next change needs another.
                    state.worker = spawn_worker();
                    self.report(
                        Phase::Error,
                        format!(
                            "{} builder stopped. Restart the link to retry.",
                            self.engine.get().name()
                        ),
                    );
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if state.options.target == Target::Defold {
            if let Some(receiver) = &state.defold_pending {
                match receiver.try_recv() {
                    Ok(result) => {
                        state.defold_pending = None;
                        match result {
                            Ok(message) => {
                                state.defold_synced = state.published.clone();
                                self.report(Phase::Connected, message);
                            }
                            Err(error) => {
                                state.defold_retry = now + Duration::from_secs(3);
                                self.report(
                                    Phase::Error,
                                    format!(
                                        "Defold live link failed: {error} Retrying automatically."
                                    ),
                                );
                            }
                        }
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        state.defold_pending = None;
                        state.defold_retry = now + Duration::from_secs(3);
                        self.report(
                            Phase::Error,
                            "Defold refresh worker stopped. Retrying automatically.",
                        );
                    }
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
            if state.pending.is_none()
                && state.defold_pending.is_none()
                && !state.published.is_empty()
                && state.published != state.defold_synced
                && now >= state.defold_retry
            {
                let root = state.root.clone();
                let hot_reload = self.defold_hot_reload.get();
                let (send, receive) = mpsc::channel();
                state.defold_pending = Some(receive);
                std::thread::spawn(move || {
                    let _ = send.send(crate::defold_live::refresh(&root, hot_reload));
                });
            }
        }
        if state.pending.is_none()
            && state.defold_pending.is_none()
            && state.dirty
            && ready(now, state.changed, state.first_change)
        {
            state.dirty = false;
            let text = doc.to_map_text();
            if Some(&text) != state.last_text.as_deref()
                || state.published_materials != Some(state.observed_materials)
            {
                state.published_materials = Some(state.observed_materials);
                let text = Arc::new(text);
                state.last_text = Some(Arc::clone(&text));
                let (classes, warnings) = crate::export::entity_classes(&doc);
                let settings = state.settings.clone();
                let materials = doc.materials().clone();
                let world_bounds = doc.world_bounds();
                let snapshot = (state.options.target == Target::Flax)
                    .then(|| doc.export_snapshot(&state.root.join("unsaved.map")));
                // Imported models need the document to bring in their geometry, as an
                // ordinary export does; the thread rebuilds one from a snapshot.
                let imported = (state.options.target == Target::Godot
                    && text.contains("_heron_model"))
                .then(|| doc.export_snapshot(&state.root.join("unsaved.map")));
                let options = state.options.clone();
                let root = state.root.clone();
                let (send, receive) = mpsc::channel();
                state.pending = Some(receive);
                self.report(
                    Phase::Syncing,
                    format!("Building changes for {}", self.engine.get().name()),
                );
                let preferences = crate::preferences::current();
                let publication = Arc::clone(&state.publication);
                let source = state.source.clone();
                let job = move || {
                    let result = on_worker(preferences, || {
                        if let Some(snapshot) = snapshot {
                            return crate::flax_live::prepare_document(snapshot, &options, &root);
                        }
                        imported
                            .map(Document::from_export_snapshot)
                            .transpose()
                            .and_then(|document| {
                                prepare_painted_with(
                                    &text,
                                    &world_bounds,
                                    &materials,
                                    &classes,
                                    &settings,
                                    &options,
                                    &root,
                                    document.as_ref(),
                                )
                            })
                    })
                    .and_then(|mut prepared| {
                        prepared.warnings.extend(warnings);
                        publish_for(prepared, &root, &source, &publication)
                    });
                    let _ = send.send(result);
                };
                // Without a worker the receiver reports a stopped builder.
                let _ = state.worker.send(Box::new(job));
            }
        }
        if state.options.target != Target::Defold
            && state.pending.is_none()
            && !state.published.is_empty()
        {
            if let Ok(bytes) = std::fs::read(state.root.join(".heron-brush-live-status.json")) {
                if let Ok(ack) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    if ack["source"] != state.source {
                        return;
                    }
                    if ack["revision"] == state.published && ack["state"] == "error" {
                        let message = ack["message"]
                            .as_str()
                            .unwrap_or("Could not update the map");
                        self.report(
                            Phase::Error,
                            format!("{} live link failed: {message}", self.engine.get().name()),
                        );
                    } else if ack["revision"] == state.published && ack["state"] == "updated" {
                        self.report(
                            Phase::Connected,
                            format!(
                                "{} updated — drawing changes will sync automatically",
                                self.engine.get().name()
                            ),
                        );
                    } else if ack["revision"] == state.published && ack["state"] == "waiting" {
                        self.report(
                            Phase::Waiting,
                            ack["message"].as_str().unwrap_or("Waiting for the engine"),
                        );
                    }
                }
            }
        }
    }
}
impl Drop for LiveLink {
    fn drop(&mut self) {
        self.stop("Live link stopped");
    }
}

fn environment_stamp(doc: &Document) -> Option<(PathBuf, u64, Option<std::time::SystemTime>)> {
    let environment = crate::environment::settings(doc);
    if environment.path.as_os_str().is_empty() {
        return None;
    }
    let path = crate::environment::resolve_path(doc, &environment.path);
    let metadata = std::fs::metadata(&path).ok();
    Some((
        path,
        metadata.as_ref().map_or(0, |m| m.len()),
        metadata.and_then(|m| m.modified().ok()),
    ))
}

fn ready(now: Instant, changed: Instant, first_change: Instant) -> bool {
    now.duration_since(changed) >= Duration::from_millis(300)
        || now.duration_since(first_change) >= Duration::from_secs(1)
}

// The live link calls the `_with` form; tests use this one.
#[cfg(test)]
fn prepare_painted(
    text: &str,
    world_bounds: &geometry_math::bbox::Bbox3d,
    materials: &map_model::material::MaterialCollection,
    classes: &scene_export::indexmap::IndexMap<String, scene_export::fgd::EntityClass>,
    settings: &scene_export::settings::Settings,
    options: &Options,
    root: &Path,
) -> Result<Prepared, String> {
    prepare_painted_with(
        text,
        world_bounds,
        materials,
        classes,
        settings,
        options,
        root,
        None,
    )
}

/// [`prepare_painted`] with the document a Godot link needs for imported models.
#[allow(clippy::too_many_arguments)]
fn prepare_painted_with(
    text: &str,
    world_bounds: &geometry_math::bbox::Bbox3d,
    materials: &map_model::material::MaterialCollection,
    classes: &scene_export::indexmap::IndexMap<String, scene_export::fgd::EntityClass>,
    settings: &scene_export::settings::Settings,
    options: &Options,
    root: &Path,
    document: Option<&Document>,
) -> Result<Prepared, String> {
    let mut settings = settings.clone();
    let (text, images) = crate::export::paint_export::prepare_text_shared(
        std::borrow::Cow::Borrowed(text),
        world_bounds,
        materials,
        Path::new(&options.directory),
        options,
        &mut settings,
    )
    .map_err(|e| e.to_string())?;
    let mut prepared = prepare_with(&text, classes, &settings, options, root, document)?;
    let mut imports = Vec::new();
    let mut files = Vec::new();
    for (path, contents) in images {
        let relative = path
            .strip_prefix(root)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        imports.push(if options.target == Target::Godot {
            format!("res://{relative}")
        } else {
            relative
        });
        let bytes = match contents {
            crate::export::Contents::Bytes(b) => b,
            crate::export::Contents::Text(t) => t.into_bytes(),
        };
        files.push((path, bytes));
    }
    imports.append(&mut prepared.meshes);
    files.append(&mut prepared.files);
    prepared.meshes = imports;
    prepared.files = files;
    Ok(prepared)
}

// The live link calls the `_with` form; tests use this one.
#[cfg(test)]
fn prepare(
    text: &str,
    classes: &scene_export::indexmap::IndexMap<String, scene_export::fgd::EntityClass>,
    settings: &scene_export::settings::Settings,
    options: &Options,
    root: &Path,
) -> Result<Prepared, String> {
    prepare_with(text, classes, settings, options, root, None)
}

fn prepare_with(
    text: &str,
    classes: &scene_export::indexmap::IndexMap<String, scene_export::fgd::EntityClass>,
    settings: &scene_export::settings::Settings,
    options: &Options,
    root: &Path,
    document: Option<&Document>,
) -> Result<Prepared, String> {
    if options.target == Target::Flax {
        return crate::flax_live::prepare(text, classes, settings, options, root);
    }
    if options.target == Target::Defold {
        return crate::defold_live::prepare(text, classes, settings, options, root);
    }
    if options.target == Target::Unity {
        return crate::unity_live::prepare(text, classes, settings, options, root);
    }
    let mut map = scene_export::map::parse(text, &options.name).map_err(|e| e.to_string())?;
    let directory = Path::new(&options.directory);
    let mut settings = settings.clone();
    let images = match document {
        Some(document) => {
            crate::export::prepare_imported(document, &mut map, &mut settings, directory, options)
                .map_err(|e| e.to_string())?
        }
        None => Vec::new(),
    };
    let classes = crate::export_bindings::classes(&map, classes, &options.entities)?;
    let mut built = scene_export::builder::build_with_collision(
        &map,
        &classes,
        &settings,
        &scene_export::builder::BuildOptions {
            scene_name: options.name.clone(),
            mesh_dir: options.name.clone(),
        },
        options.collision,
    );
    crate::godot_animation::attach(&mut built.scene, settings.scale_factor, &mut built.warnings);
    let res = |p: &Path| {
        p.strip_prefix(root)
            .map(|p| format!("res://{}", p.to_string_lossy().replace('\\', "/")))
            .map_err(|e| e.to_string())
    };
    let mut files = Vec::new();
    let mut meshes = Vec::new();
    for (path, contents) in images {
        meshes.push(res(&path)?);
        files.push((
            path,
            match contents {
                crate::export::Contents::Bytes(b) => b,
                crate::export::Contents::Text(t) => t.into_bytes(),
            },
        ));
    }
    for mesh in built.meshes {
        let path = directory.join(&options.name).join(&mesh.file_name);
        if let Some((path, text)) = crate::export::godot_import_defaults(&path) {
            files.push((path, text.into_bytes()));
        }
        meshes.push(res(&path)?);
        files.push((path, mesh.contents.into_bytes()));
    }
    let path = directory.join(format!("{}.tscn", options.name));
    let scene = res(&path)?;
    files.push((
        path,
        scene_export::writer::tscn::write(&built.scene).into_bytes(),
    ));
    Ok(Prepared {
        files,
        meshes,
        scene,
        warnings: built.warnings,
    })
}
// The live link calls the `_for` form; tests use this one.
#[cfg(test)]
fn publish(prepared: Prepared, root: &Path, source: &str) -> Result<Published, String> {
    publish_for(prepared, root, source, &Publication::default())
}

/// Puts an update into the project: every file is written beside its target first, then
/// all are moved into place, and the manifest that announces them comes last. Gives up
/// without a manifest once the link has stopped.
fn publish_for(
    prepared: Prepared,
    root: &Path,
    source: &str,
    publication: &Publication,
) -> Result<Published, String> {
    let _publishing = PUBLISHING.lock().unwrap_or_else(PoisonError::into_inner);
    publication.check()?;
    let _defold_lock = if prepared.scene.ends_with(".collection") {
        crate::defold_live::claim_folder(root)?;
        Some(crate::defold_live::publication_lock(root)?)
    } else {
        None
    };
    // The addon also checks this sentinel after loading, in case a newer batch
    // arrives during Godot's asynchronous resource scan.
    let busy = root.join(".heron-brush-live-busy");
    live_write(&busy, b"publishing").map_err(|e| e.to_string())?;
    struct Busy(std::path::PathBuf);
    impl Drop for Busy {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _busy = Busy(busy);
    let mut staged = Vec::new();
    for (path, bytes) in &prepared.files {
        publication.check()?;
        if let Some(file) =
            stage_changed(path, bytes).map_err(|e| format!("{}: {e}", path.display()))?
        {
            staged.push(file);
        }
    }
    publication.check()?;
    for file in staged {
        let target = file.target().to_path_buf();
        file.commit()
            .map_err(|e| format!("{}: {e}", target.display()))?;
    }
    let revision = format!(
        "{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let manifest = serde_json::json!({"version":1,"revision":revision,"source":source,"scene":prepared.scene,"meshes":prepared.meshes});
    let mut owned = publication
        .owned
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    publication.check()?;
    live_write(&root.join(MANIFEST), manifest.to_string().as_bytes()).map_err(|e| e.to_string())?;
    *owned = Some(revision.clone());
    Ok((revision, prepared.warnings))
}
/// Writes a file that has to outlast a crash, unless it already holds `bytes`.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if same_contents(path, bytes).unwrap_or(false) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::files::write_atomic(path, bytes)
}

/// [`atomic_write`] for the files of a live update. The engine never sees half a file,
/// but nobody waits for the disk, since the next edit writes them again.
fn live_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    stage_changed(path, bytes)?.map_or(Ok(()), crate::files::StagedFile::commit)
}

/// Writes `bytes` beside `path`, ready to replace it, unless it already holds them.
fn stage_changed(path: &Path, bytes: &[u8]) -> std::io::Result<Option<crate::files::StagedFile>> {
    if same_contents(path, bytes).unwrap_or(false) {
        return Ok(None);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::files::stage_file(path, bytes).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::WorldBounds;
    use geometry_math::bbox::Bbox3d;
    use geometry_math::vec::Vec3d;
    struct Temp(PathBuf);
    impl Temp {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir().join(format!("heron-live-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p.canonicalize().unwrap())
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn stop_after_a_failed_build_removes_only_our_previous_manifest() {
        for replacement in ["none", "revision", "source"] {
            let root = Temp::new(&format!("failed-link-{replacement}"));
            std::fs::write(root.0.join("project.godot"), "config_version=5").unwrap();
            install(&root.0).unwrap();
            let mut document = Document::new(WorldBounds::default());
            document.path = Some(root.0.join("room.map"));
            crate::export_settings::Settings::default().set_in(
                Target::Godot,
                Options {
                    target: Target::Godot,
                    directory: root.0.to_string_lossy().into_owned(),
                    project_dir: root.0.to_string_lossy().into_owned(),
                    ..Default::default()
                },
                &root.0.join(".heron-brush/exports.json"),
            );
            let document = Rc::new(RefCell::new(document));
            let link = LiveLink::new(&document);
            link.start(Target::Godot).unwrap();
            let complete = |result: Option<Result<Prepared, String>>| {
                let (send, receive) = mpsc::channel();
                if let Some(result) = result {
                    let publication = {
                        let borrow = link.state.borrow();
                        let state = borrow.as_ref().unwrap();
                        (Arc::clone(&state.publication), state.source.clone())
                    };
                    let published = result
                        .and_then(|p| publish_for(p, &root.0, &publication.1, &publication.0));
                    assert!(send.send(published).is_ok());
                }
                drop(send);
                {
                    let mut borrow = link.state.borrow_mut();
                    let state = borrow.as_mut().unwrap();
                    state.dirty = false;
                    state.pending = Some(receive);
                }
                link.tick();
            };
            complete(Some(Ok(Prepared {
                files: vec![],
                meshes: vec![],
                scene: "res://heron_brush_live/room.tscn".into(),
                warnings: vec![],
            })));
            let path = root.0.join(MANIFEST);
            let mut manifest: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            complete(Some(Err("test build failure".into())));
            assert!(link.status().message.contains("test build failure"));
            complete(None);
            assert!(link.status().message.contains("builder stopped"));
            if replacement != "none" {
                manifest[replacement] = serde_json::json!("another link");
                std::fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
            }
            link.stop("done");
            assert_eq!(path.exists(), replacement != "none");
        }
    }

    /// Ticks until the pending build has been published or has failed.
    fn settle(link: &LiveLink) {
        let start = Instant::now();
        loop {
            link.tick();
            let phase = link.phase.get();
            if phase != Phase::Syncing {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(60), "no update");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_stopped_link_publishes_nothing_and_a_failed_update_replaces_no_file() {
        let root = Temp::new("stopped-publish");
        let mesh = root.0.join("mesh.obj");
        std::fs::write(&mesh, b"old").unwrap();
        let blocked = root.0.join("blocked");
        std::fs::write(&blocked, b"a file where a folder is needed").unwrap();
        let update = |second: PathBuf| Prepared {
            files: vec![(mesh.clone(), b"new".to_vec()), (second, b"x".to_vec())],
            meshes: vec![],
            scene: "res://room.tscn".into(),
            warnings: vec![],
        };
        // The second file cannot be written, so the first stays as it was.
        let link = Publication::default();
        assert!(publish_for(update(blocked.join("b")), &root.0, "map", &link).is_err());
        assert_eq!(std::fs::read(&mesh).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(&root.0).unwrap().count(), 2);
        // A build that finishes after the link stopped.
        link.stopped.store(true, Ordering::SeqCst);
        assert!(publish_for(update(root.0.join("b")), &root.0, "map", &link).is_err());
        assert_eq!(std::fs::read(&mesh).unwrap(), b"old");
        assert!(!root.0.join(MANIFEST).exists());
        publish(update(root.0.join("b")), &root.0, "map").unwrap();
        assert_eq!(std::fs::read(&mesh).unwrap(), b"new");
        assert!(root.0.join(MANIFEST).exists());
    }

    #[test]
    fn a_link_works_on_one_thread_with_the_callers_preferences() {
        let worker = spawn_worker();
        let (send, receive) = mpsc::channel();
        crate::preferences::edit(|p| p.game_path = "/games/quake".into());
        for _ in 0..2 {
            let preferences = crate::preferences::current();
            let send = send.clone();
            worker
                .send(Box::new(move || {
                    let prepared = on_worker(preferences, || {
                        crate::complain!("Skipped material source");
                        Ok(Prepared {
                            files: vec![],
                            meshes: vec![],
                            scene: crate::preferences::pref(|p| p.game_path.clone()),
                            warnings: vec![],
                        })
                    })
                    .unwrap();
                    let _ = send.send((
                        std::thread::current().id(),
                        prepared.scene,
                        prepared.warnings,
                    ));
                }))
                .unwrap();
        }
        let first = receive.recv().unwrap();
        assert_eq!(first, receive.recv().unwrap());
        assert_ne!(first.0, std::thread::current().id());
        assert_eq!(first.1, "/games/quake");
        assert_eq!(first.2, ["Skipped material source"]);
    }

    #[test]
    fn selecting_does_not_rebuild_and_the_phase_ignores_names_in_messages() {
        let root = Temp::new("selection-tick");
        std::fs::write(root.0.join("project.godot"), "config_version=5").unwrap();
        install(&root.0).unwrap();
        let mut document = Document::new(WorldBounds::default());
        document.path = Some(root.0.join("room.map"));
        document.add_brushes(vec![map_model::shapes::create_cuboid(
            &document.world_bounds(),
            &Bbox3d::new(Vec3d::zero(), Vec3d::fill(64.0)),
            "stone",
        )
        .unwrap()]);
        crate::export_settings::Settings::default().set_in(
            Target::Godot,
            Options {
                target: Target::Godot,
                directory: root.0.to_string_lossy().into_owned(),
                project_dir: root.0.to_string_lossy().into_owned(),
                ..Default::default()
            },
            &root.0.join(".heron-brush/exports.json"),
        );
        let document = Rc::new(RefCell::new(document));
        let link = LiveLink::new(&document);
        link.start(Target::Godot).unwrap();
        settle(&link);
        assert_eq!(
            link.phase.get(),
            Phase::Waiting,
            "{}",
            link.status().message
        );
        assert!(root.0.join("heron_brush_live/room.tscn").is_file());
        document.borrow_mut().select_all();
        document.borrow_mut().clear_selection();
        link.tick();
        assert!(!link.state.borrow().as_ref().unwrap().dirty);
        let id = document.borrow().selectable_brushes()[0].0;
        document.borrow_mut().select_only(id);
        document.borrow_mut().delete_selection();
        link.tick();
        assert!(link.state.borrow().as_ref().unwrap().dirty);
        link.report(
            Phase::Waiting,
            "Sent to Godot. Missing texture updated_wall",
        );
        assert!(link.status().indicator.unwrap().ends_with("waiting"));
        link.report(Phase::Error, "Project updated, but hot reload failed");
        assert!(link.status().indicator.unwrap().ends_with("error"));
        link.stop("done");
        assert!(!root.0.join(MANIFEST).exists());
        assert_eq!(link.status().indicator, None);
    }

    #[test]
    fn live_comparison_checks_the_tail_and_exact_length() {
        let root = Temp::new("compare");
        let path = root.0.join("mesh.glb");
        let mut bytes = vec![1; 32769];
        atomic_write(&path, &bytes).unwrap();
        assert!(same_contents(&path, &bytes).unwrap());
        assert!(!same_contents(&path, &bytes[..32768]).unwrap());
        bytes[32768] = 2;
        assert!(!same_contents(&path, &bytes).unwrap());
        atomic_write(&path, &bytes).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn live_link_uses_the_current_maps_project_profile() {
        let root = std::env::temp_dir().join(format!("heron-live-profile-{}", std::process::id()));
        std::fs::create_dir_all(root.join("maps")).unwrap();
        std::fs::create_dir_all(root.join("generated")).unwrap();
        std::fs::write(root.join("project.godot"), "").unwrap();
        let map = root.join("maps/arena.map");
        crate::export_settings::Settings::default().set_in(
            Target::Godot,
            Options {
                target: Target::Godot,
                directory: root.join("generated").to_string_lossy().into_owned(),
                project_dir: root.to_string_lossy().into_owned(),
                ..Default::default()
            },
            &root.join(".heron-brush/exports.json"),
        );
        let mut document = Document::new(WorldBounds::default());
        document.path = Some(map);
        let document = Rc::new(RefCell::new(document));
        let link = LiveLink::new(&document);
        link.install_addon(Target::Godot);
        let installed = root.join(ADDON).join("plugin.cfg").is_file();
        std::fs::remove_dir_all(&root).ok();
        assert!(installed, "{}", link.status().message);
    }

    #[test]
    fn live_keyframes_keep_curves_and_implicit_pivot() {
        let temp = Temp::new("keyframes");
        let options = Options {
            target: Target::Godot,
            name: "moving".into(),
            directory: temp.0.to_string_lossy().into_owned(),
            ..Options::default()
        };
        let mut document = Document::new(WorldBounds::default());
        document.add_brushes(vec![map_model::shapes::create_cuboid(
            &document.world_bounds(),
            &Bbox3d::new(Vec3d::zero(), Vec3d::fill(64.0)),
            "stone",
        )
        .unwrap()]);
        document.select_all();
        let id = document.create_brush_entity("func_animate").unwrap();
        document.set_entity_property(id, "animation_keys", "0 0 0 0 0 0 0; 2 32 0 0 0 0 360");
        document.remove_entity_property_on(&[id], "animation_pivot");
        // The implicit animation pivot is the brush centre, not its explicit origin.
        document.set_entity_property(id, "origin", "0 0 0");
        let (classes, _) = crate::export::entity_classes(&document);
        let prepared = prepare(
            &document.to_map_text(),
            &classes,
            &scene_export::settings::Settings::default(),
            &options,
            &temp.0,
        )
        .unwrap();
        let text = prepared
            .files
            .iter()
            .find(|(p, _)| p.extension().is_some_and(|e| e == "tscn"))
            .unwrap();
        let text = String::from_utf8_lossy(&text.1);
        assert!(text.contains("HeronAnimation"));
        assert!(text.contains("script/source ="));
        assert!(text.contains("pivot = Vector3(1.0, 1.0, 1.0)"));
        assert!(text.contains("AnimationLibrary"));

        let track =
            crate::keyframe_animation::Track::parse("0 0 0 0 0 0 0; 2 32 0 0 0 0 360", "loop")
                .unwrap();
        document.set_entity_property(id, "animation_curves", &track.into_clip().json());
        document.remove_entity_property_on(&[id], "animation_keys");
        let curves = prepare(
            &document.to_map_text(),
            &classes,
            &scene_export::settings::Settings::default(),
            &options,
            &temp.0,
        )
        .unwrap();
        let (_, scene) = curves
            .files
            .iter()
            .find(|(p, _)| p.extension().is_some_and(|e| e == "tscn"))
            .unwrap();
        assert!(String::from_utf8_lossy(scene).contains("pivot = Vector3(1.0, 1.0, 1.0)"));
    }

    #[test]
    fn live_link_keeps_imported_model_geometry() {
        let temp = Temp::new("imported");
        let bytes = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/editor-checks/fixtures/pbr.glb"
        ));
        std::fs::write(temp.0.join("model.glb"), bytes).unwrap();
        let mut document = Document::new(WorldBounds::default());
        document
            .import_model(&temp.0.join("model.glb"), Vec3d::zero())
            .unwrap();
        let options = Options {
            target: Target::Godot,
            name: "imported".into(),
            directory: temp
                .0
                .join("heron_brush_live")
                .to_string_lossy()
                .into_owned(),
            ..Options::default()
        };
        let settings = scene_export::settings::Settings {
            project_root: Some(temp.0.clone()),
            ..Default::default()
        };
        let (classes, _) = crate::export::entity_classes(&document);
        let text = document.to_map_text();
        let prepared = prepare_painted_with(
            &text,
            &document.world_bounds(),
            document.materials(),
            &classes,
            &settings,
            &options,
            &temp.0,
            Some(&document),
        )
        .unwrap();
        let (_, scene) = prepared
            .files
            .iter()
            .find(|(p, _)| p.extension().is_some_and(|e| e == "tscn"))
            .unwrap();
        let with = String::from_utf8_lossy(scene);
        assert!(with.contains("MeshInstance3D"), "{with}");
    }

    #[test]
    fn godot_export_and_live_preview_honour_collision_even_with_class_directives() {
        let temp = Temp::new("collision-setting");
        let dir = temp.0.join("heron_brush_live");
        let mut document = Document::new(WorldBounds::default());
        document.add_brushes(vec![map_model::shapes::create_cuboid(
            &document.world_bounds(),
            &Bbox3d::new(Vec3d::zero(), Vec3d::fill(64.0)),
            "stone",
        )
        .unwrap()]);
        let (classes, _) = crate::export::entity_classes(&document);
        let mut options = Options {
            target: Target::Godot,
            name: "test".into(),
            directory: dir.to_string_lossy().into_owned(),
            project_dir: temp.0.to_string_lossy().into_owned(),
            sky: false,
            ..Default::default()
        };
        for rule in ["", "convex", "concave", "none"] {
            if !rule.is_empty() {
                options
                    .entities
                    .entry("worldspawn".into())
                    .or_default()
                    .build
                    .insert("collision".into(), rule.into());
            }
            for enabled in [false, true] {
                options.collision = enabled;
                let expected = enabled && rule != "none";
                let (_, offline) = crate::export::export_files(&document, &dir, &options).unwrap();
                let live = prepare(
                    &document.to_map_text(),
                    &classes,
                    &options.settings(&dir),
                    &options,
                    &temp.0,
                )
                .unwrap();
                let scene = dir.join("test.tscn");
                let saved = offline.iter().find(|(path, _)| path == &scene).unwrap();
                let crate::export::Contents::Text(saved) = &saved.1 else {
                    panic!("expected scene text")
                };
                let preview = live.files.iter().find(|(path, _)| path == &scene).unwrap();
                for bytes in [saved.as_bytes(), preview.1.as_slice()] {
                    let text = std::str::from_utf8(bytes).unwrap();
                    assert!(text.contains("MeshInstance3D"));
                    assert_eq!(
                        text.contains("CollisionShape3D"),
                        expected,
                        "rule={rule} enabled={enabled}"
                    );
                    assert_eq!(
                        text.contains("PolygonShape3D"),
                        expected,
                        "rule={rule} enabled={enabled}"
                    );
                }
            }
        }
    }

    #[test]
    fn live_paint_images_precede_mesh_imports_and_colour_edits_get_new_resources() {
        use map_model::brush_face::{FaceColor, Rgb};
        for target in [Target::Godot, Target::Unity, Target::Defold, Target::Flax] {
            let temp = Temp::new(&format!("paint-{target:?}"));
            let directory = temp.0.join("Assets/maps");
            let options = Options {
                target,
                name: "painted".into(),
                directory: directory.to_string_lossy().into_owned(),
                ..Options::default()
            };
            let settings = scene_export::settings::Settings {
                project_root: Some(temp.0.clone()),
                ..Default::default()
            };
            let mut document = Document::new(WorldBounds::default());
            document.add_brushes(vec![map_model::shapes::create_cuboid(
                &document.world_bounds(),
                &Bbox3d::new(Vec3d::zero(), Vec3d::fill(64.0)),
                "stone",
            )
            .unwrap()]);
            document.select_all();
            let (classes, _) = crate::export::entity_classes(&document);
            let mut previous_image = String::new();
            let mut previous_mesh = String::new();
            for color in [Rgb::new(255, 0, 0), Rgb::new(0, 0, 255)] {
                document.set_face_color(Some(FaceColor::solid(color)));
                let prepared = prepare_painted(
                    &document.to_map_text(),
                    &document.world_bounds(),
                    document.materials(),
                    &classes,
                    &settings,
                    &options,
                    &temp.0,
                )
                .unwrap();
                assert!(
                    prepared.meshes[0].ends_with(".png"),
                    "textures must import before their users"
                );
                assert_ne!(prepared.meshes[0], previous_image);
                previous_image = prepared.meshes[0].clone();
                if target == Target::Unity {
                    assert!(prepared.meshes[1].ends_with(".mtl"));
                    let mesh = prepared
                        .meshes
                        .iter()
                        .find(|p| p.ends_with(".obj"))
                        .unwrap();
                    assert_ne!(
                        *mesh, previous_mesh,
                        "a paint-only edit must invalidate Unity's immutable OBJ"
                    );
                    previous_mesh = mesh.clone();
                    let mtl = prepared
                        .files
                        .iter()
                        .find(|(p, _)| p.extension().is_some_and(|e| e == "mtl"))
                        .unwrap();
                    assert!(String::from_utf8_lossy(&mtl.1).contains("map_Kd ../painted_paint/"));
                }
                let imports = prepared.meshes.clone();
                publish(prepared, &temp.0, "paint-test").unwrap();
                for path in imports {
                    assert!(temp.0.join(path.trim_start_matches("res://")).is_file());
                }
            }
        }
    }

    #[test]
    #[ignore = "requires a scratch Godot project in HERON_GODOT_LIVE_PROJECT"]
    fn native_godot_live_snapshot() {
        let root = PathBuf::from(std::env::var_os("HERON_GODOT_LIVE_PROJECT").unwrap());
        install(&root).unwrap();
        let mut doc = Document::new(WorldBounds::default());
        let size = if std::env::var_os("HERON_GODOT_LIVE_RESIZE").is_some() {
            96.0
        } else {
            32.0
        };
        doc.add_brushes(vec![map_model::shapes::create_cuboid(
            &doc.world_bounds(),
            &geometry_math::bbox::Bbox3d::from_scalars(-size, size),
            "stone",
        )
        .unwrap()]);
        let options = Options {
            target: Target::Godot,
            name: "preview".into(),
            directory: root.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let settings = options.settings(&root);
        let prepared = if std::env::var_os("HERON_GODOT_LIVE_MATERIAL").is_some() {
            let node = doc.selectable_brushes()[0].0;
            let faces: Vec<_> = (0..6)
                .map(|face| crate::document::FaceRef { node, face })
                .collect();
            doc.set_surface_material_on(
                &faces,
                Some(map_model::brush_face::SurfaceMaterial {
                    clearcoat: 80,
                    coat_roughness: 20,
                    anisotropy: 85,
                    anisotropy_rotation: 90,
                    ..Default::default()
                }),
            );
            prepare_painted(
                &doc.to_map_text(),
                &doc.world_bounds(),
                doc.materials(),
                &Default::default(),
                &settings,
                &options,
                &root,
            )
        } else {
            prepare(
                &doc.to_map_text(),
                &Default::default(),
                &settings,
                &options,
                &root,
            )
        }
        .unwrap();
        let (revision, _) = publish(prepared, &root, "native-godot").unwrap();
        println!("Published {revision}");
    }

    /// Run against an isolated copy of examples/engine-checks/defold with Defold open.
    #[test]
    #[ignore = "requires HERON_DEFOLD_LIVE_PROJECT and a running Defold editor"]
    fn native_defold_demo_snapshot() {
        let root =
            PathBuf::from(std::env::var_os("HERON_DEFOLD_LIVE_PROJECT").expect("test project"))
                .canonicalize()
                .unwrap();
        crate::defold_live::claim_folder(&root).unwrap();
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let demo = repository.join("demos/bevy_fps");
        let map = std::env::var_os("HERON_DEFOLD_LIVE_MAP")
            .map(PathBuf::from)
            .unwrap_or_else(|| demo.join("maps/demo.map"));
        let mut doc = Document::open(map, WorldBounds::default()).unwrap();
        doc.load_definitions(demo.join("gamedata/fpskit.fgd"))
            .unwrap();
        doc.load_materials(demo.join("assets/textures")).unwrap();
        if let Ok(edit) = std::env::var("HERON_DEFOLD_EDIT") {
            let brush = doc.selectable_brushes()[0].0;
            doc.select_only(brush);
            match edit.as_str() {
                "move" => {
                    doc.translate_selection(Vec3d::new(64.0, 0.0, 0.0));
                }
                "delete" => {
                    doc.delete_selection();
                }
                "paint" => {
                    doc.set_face_color(Some(map_model::brush_face::FaceColor::solid(
                        map_model::brush_face::Rgb::new(20, 100, 255),
                    )));
                }
                _ => panic!("unknown fixture edit"),
            }
        }
        let options = Options {
            target: Target::Defold,
            name: crate::defold_live::NAME.into(),
            directory: root
                .join(crate::defold_live::FOLDER)
                .to_string_lossy()
                .into_owned(),
            project_dir: root.to_string_lossy().into_owned(),
            texture_dir: "textures".into(),
            model_material: "/main/model.material".into(),
            model_sampler: "tex0".into(),
            ..Default::default()
        };
        let settings = options.settings(Path::new(&options.directory));
        let (classes, _) = crate::export::entity_classes(&doc);
        let prepared = prepare_painted(
            &doc.to_map_text(),
            &doc.world_bounds(),
            doc.materials(),
            &classes,
            &settings,
            &options,
            &root,
        )
        .unwrap();
        assert!(prepared.meshes.len() > 3);
        assert!(prepared
            .files
            .iter()
            .any(|(path, _)| path.extension().is_some_and(|e| e == "collisionobject")));
        let count = prepared.files.len();
        let (_, warnings) = publish(prepared, &root, "native-defold-demo").unwrap();
        println!("Published {count} files; warnings: {warnings:?}");
        println!(
            "{}",
            crate::defold_live::refresh(
                &root,
                std::env::var_os("HERON_DEFOLD_HOT_RELOAD").is_some()
            )
            .unwrap()
        );
    }

    #[test]
    #[ignore = "writes native Flax fixtures to HERON_FLAX_LIVE_PROJECT"]
    fn native_flax_live_fixtures() {
        let root =
            PathBuf::from(std::env::var_os("HERON_FLAX_LIVE_PROJECT").expect("test project"))
                .canonicalize()
                .unwrap();
        crate::flax_live::install(&root).unwrap();
        crate::flax_live::claim_folder(&root).unwrap();
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let demo = repository.join("demos/bevy_fps");
        let motion = std::env::var_os("HERON_FLAX_LIVE_MOTION").is_some();
        let motion_dir = repository.join("demos/motion_lab");
        let mut doc = Document::open(
            if motion {
                motion_dir.join("motion_lab.map")
            } else {
                demo.join("maps/demo.map")
            },
            WorldBounds::default(),
        )
        .unwrap();
        doc.load_definitions(if motion {
            motion_dir.join("motion_lab.fgd")
        } else {
            demo.join("gamedata/fpskit.fgd")
        })
        .unwrap();
        if !motion {
            doc.load_materials(demo.join("assets/textures")).unwrap();
        }
        let mover = motion.then(|| {
            let (id, entity) = map_model::node::entities_with_ids(doc.tree_world())
                .into_iter()
                .find(|(_, entity)| entity.property("targetname") == Some("shuttle"))
                .unwrap();
            (
                id,
                entity
                    .property("animation_curves")
                    .unwrap()
                    .replace("192.0", "256.0"),
            )
        });
        let options = Options {
            target: Target::Flax,
            name: "preview".into(),
            directory: root
                .join(crate::flax_live::FOLDER)
                .to_string_lossy()
                .into_owned(),
            project_dir: root.to_string_lossy().into_owned(),
            texture_dir: "textures".into(),
            ..Default::default()
        };
        let first = doc.selectable_brushes()[0].0;
        for step in 0..4 {
            doc.select_only(first);
            match step {
                1 => {
                    doc.translate_selection(Vec3d::new(64., 0., 0.));
                }
                2 => {
                    doc.delete_selection();
                }
                3 => {
                    doc.undo();
                }
                _ => {}
            }
            if step == 1 {
                if let Some((id, curves)) = &mover {
                    assert!(doc.set_entity_property(*id, "animation_curves", curves));
                    let light = doc.create_point_entity("light", Vec3d::new(64., 96., 128.));
                    assert!(doc.set_entity_property(light, "range", "128"));
                }
            }
            let prepared = crate::flax_live::prepare_document(
                doc.export_snapshot(&root.join("unsaved.map")),
                &options,
                &root,
            )
            .unwrap();
            assert!(prepared
                .files
                .iter()
                .all(|(p, _)| p.extension().is_none_or(|e| e != "cs")));
            let snapshot = prepared.files.clone();
            publish(prepared, &root, "native-flax-demo").unwrap();
            let stage = root.join("LiveFixtures").join(step.to_string());
            for (path, bytes) in snapshot {
                let output = stage.join(path.strip_prefix(&root).unwrap());
                std::fs::create_dir_all(output.parent().unwrap()).unwrap();
                std::fs::write(output, bytes).unwrap();
            }
            std::fs::create_dir_all(&stage).unwrap();
            std::fs::copy(root.join(MANIFEST), stage.join(MANIFEST)).unwrap();
        }
    }

    #[test]
    #[ignore = "prepare Flax custom-game project first; writes native live fixture"]
    fn native_flax_custom_game_live_fixture() {
        let root = std::path::PathBuf::from("/tmp/heron-flax-custom-game");
        crate::flax_live::install(&root).unwrap();
        let document = Document::open(root.join("workshop.map"), WorldBounds::default()).unwrap();
        let mut options =
            crate::export_settings::Settings::for_map(Some(&root.join("workshop.map")))
                .for_target(Target::Flax);
        options.directory = root
            .join("Content/HeronBrushLive")
            .to_string_lossy()
            .into_owned();
        options.name = "workshop".into();
        let settings = options.settings(std::path::Path::new(&options.directory));
        let (classes, _) = crate::export::entity_classes(&document);
        let prepared = crate::flax_live::prepare(
            &document.to_map_text(),
            &classes,
            &settings,
            &options,
            &root,
        )
        .unwrap();
        publish(prepared, &root, "custom-puzzle").unwrap();
    }
    #[test]
    #[ignore = "prepare Unity custom-game project first; writes native live fixture"]
    fn native_custom_game_live_fixture() {
        let root = std::path::PathBuf::from("/tmp/heron-unity-custom-game");
        crate::unity_live::install(&root).unwrap();
        let document = Document::open(root.join("workshop.map"), WorldBounds::default()).unwrap();
        let mut options =
            crate::export_settings::Settings::for_map(Some(&root.join("workshop.map")))
                .for_target(Target::Unity);
        options.directory = root
            .join("Assets/HeronBrushLive")
            .to_string_lossy()
            .into_owned();
        options.name = "workshop".into();
        let settings = options.settings(std::path::Path::new(&options.directory));
        let (classes, _) = crate::export::entity_classes(&document);
        let prepared = crate::unity_live::prepare(
            &document.to_map_text(),
            &classes,
            &settings,
            &options,
            &root,
        )
        .unwrap();
        publish(prepared, &root, "custom-puzzle").unwrap();
    }
    #[test]
    #[ignore = "writes native Unity fixtures to HERON_UNITY_LIVE_PROJECT"]
    fn native_unity_live_fixtures() {
        let root =
            PathBuf::from(std::env::var_os("HERON_UNITY_LIVE_PROJECT").expect("test project"))
                .canonicalize()
                .unwrap();
        crate::unity_live::install(&root).unwrap();
        let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let demo = repository.join("demos/bevy_fps");
        let mut doc = Document::open(demo.join("maps/demo.map"), WorldBounds::default()).unwrap();
        doc.load_definitions(demo.join("gamedata/fpskit.fgd"))
            .unwrap();
        doc.load_materials(demo.join("assets/textures")).unwrap();
        let options = Options {
            target: Target::Unity,
            name: "preview".into(),
            directory: root
                .join("Assets/HeronBrushLive")
                .to_string_lossy()
                .into_owned(),
            project_dir: root.to_string_lossy().into_owned(),
            texture_dir: "textures".into(),
            ..Default::default()
        };
        let export_dir = root.join("Assets/FinalMap");
        crate::export::export(
            &doc,
            &export_dir,
            &Options {
                directory: export_dir.to_string_lossy().into_owned(),
                ..options.clone()
            },
        )
        .unwrap();
        let settings = options.settings(Path::new(&options.directory));
        let (classes, _) = crate::export::entity_classes(&doc);
        let first = doc.selectable_brushes()[0].0;
        for step in 0..4 {
            doc.select_only(first);
            match step {
                1 => {
                    doc.translate_selection(Vec3d::new(64., 0., 0.));
                }
                2 => {
                    doc.delete_selection();
                }
                3 => {
                    doc.undo();
                }
                _ => {}
            }
            let prepared = prepare_painted(
                &doc.to_map_text(),
                &doc.world_bounds(),
                doc.materials(),
                &classes,
                &settings,
                &options,
                &root,
            )
            .unwrap();
            assert!(prepared
                .files
                .iter()
                .all(|(p, _)| p.extension().is_none_or(|e| e != "cs")));
            let snapshot = prepared.files.clone();
            publish(prepared, &root, "native-unity-demo").unwrap();
            let stage = root.join("LiveFixtures").join(step.to_string());
            for (path, bytes) in snapshot {
                let output = stage.join(path.strip_prefix(&root).unwrap());
                std::fs::create_dir_all(output.parent().unwrap()).unwrap();
                std::fs::write(output, bytes).unwrap();
            }
            std::fs::create_dir_all(&stage).unwrap();
            std::fs::copy(root.join(MANIFEST), stage.join(MANIFEST)).unwrap();
        }
    }

    #[test]
    fn debounce_waits_for_a_pause_but_does_not_starve_continuous_drawing() {
        let start = Instant::now();
        assert!(!ready(start + Duration::from_millis(200), start, start));
        assert!(ready(start + Duration::from_millis(300), start, start));
        assert!(!ready(
            start + Duration::from_millis(900),
            start + Duration::from_millis(850),
            start
        ));
        assert!(ready(
            start + Duration::from_millis(1000),
            start + Duration::from_millis(950),
            start
        ));
    }
    #[test]
    fn addon_install_is_repeatable_and_preserves_local_edits() {
        let root = Temp::new("install");
        install(&root.0).unwrap();
        install(&root.0).unwrap();
        let path = root.0.join(ADDON).join("plugin.gd");
        std::fs::write(&path, "local edits").unwrap();
        assert!(install(&root.0).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "local edits");
    }
    #[test]
    fn output_must_be_inside_the_godot_project() {
        let root = Temp::new("project");
        std::fs::write(root.0.join("project.godot"), "config_version=5").unwrap();
        let folder = root.0.join("maps");
        std::fs::create_dir(&folder).unwrap();
        let mut options = Options {
            directory: folder.to_string_lossy().into(),
            ..Options::default()
        };
        assert_eq!(project(&options).unwrap(), root.0.canonicalize().unwrap());
        options.directory = std::env::temp_dir().to_string_lossy().into();
        options.project_dir = root.0.to_string_lossy().into();
        assert!(project(&options).is_err());
    }
    #[test]
    fn unsaved_edits_deletion_and_undo_publish_complete_scenes() {
        let root = Temp::new("publish");
        std::fs::write(root.0.join("project.godot"), "config_version=5").unwrap();
        let options = Options {
            directory: root.0.join("maps").to_string_lossy().into(),
            name: "live".into(),
            collision: true,
            cull_hidden: false,
            merge_faces: false,
            ..Options::default()
        };
        let settings = scene_export::settings::Settings {
            project_root: Some(root.0.clone()),
            ..options.settings(Path::new(&options.directory))
        };
        let mut document = Document::new(WorldBounds::default());
        let brush = map_model::shapes::create_cuboid(
            &document.world_bounds(),
            &Bbox3d::from_scalars(-32.0, 32.0),
            "__TB_empty",
        )
        .unwrap();
        document.add_brushes(vec![brush]);
        for step in 0..4 {
            match step {
                1 => {
                    document.select_all();
                    document.translate_selection(Vec3d::new(128.0, 0.0, 0.0));
                }
                2 => {
                    document.select_all();
                    document.delete_selection();
                }
                3 => {
                    document.undo();
                }
                _ => {}
            }
            let prepared = prepare(
                &document.to_map_text(),
                &Default::default(),
                &settings,
                &options,
                &root.0,
            )
            .unwrap();
            assert_eq!(prepared.meshes.is_empty(), step == 2);
            let snapshot = prepared.files.clone();
            let (revision, _) = publish(prepared, &root.0, "verification-map").unwrap();
            let manifest = std::fs::read(root.0.join(MANIFEST)).unwrap();
            let json: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
            assert_eq!(json["revision"], revision);
            assert!(!root.0.join(".heron-brush-live-busy").exists());
            for (path, bytes) in &snapshot {
                assert_eq!(&std::fs::read(path).unwrap(), bytes);
            }
            // Optional fixture used by the separate headless Godot editor check.
            if let Some(fixture) = std::env::var_os("HERON_LIVE_FIXTURES") {
                let stage = PathBuf::from(fixture).join(step.to_string());
                std::fs::create_dir_all(&stage).unwrap();
                for (path, bytes) in snapshot {
                    let path = stage.join(path.strip_prefix(&root.0).unwrap());
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(path, bytes).unwrap();
                }
                std::fs::write(stage.join(MANIFEST), manifest).unwrap();
            }
        }
        assert!(
            document.path.is_none(),
            "live publishing must not save the user's map"
        );
    }
}
