//! Provider-independent Git projects. All subprocess work happens off the UI thread.
use crate::{dialog, file_dialog::FileDialog, App};
use editor_core::{
    git_project::{Branch, Client, Options, Project, Snapshot},
    i18n::tr,
    preferences,
    revision_compare::Comparison,
};
use eframe::egui;
use std::{
    collections::{BTreeSet, HashSet},
    path::{Path, PathBuf},
    sync::mpsc,
};

#[derive(Default)]
pub struct GitProjectPage {
    pub open: bool,
    counts_stale: bool,
    initialized: bool,
    project: Option<Project>,
    snapshot: Option<Snapshot>,
    folder: String,
    url: String,
    clone_name: String,
    name: String,
    email: String,
    message: String,
    status: String,
    selected: BTreeSet<PathBuf>,
    revision: String,
    diff: String,
    diff_lines: Vec<usize>,
    upstream: String,
    push_url: String,
    branch_source: String,
    new_branch: String,
    version_result: Option<mpsc::Receiver<Result<String, String>>>,
    last_fetch: Option<std::time::Instant>,
    pending: Option<Pending>,
    request: Option<Request>,
}
struct Pending {
    client: Client,
    receiver: mpsc::Receiver<Result<Finished, String>>,
    lock: bool,
}
struct Finished {
    project: Project,
    snapshot: Option<Snapshot>,
    status: String,
    diff: Option<String>,
    request: Option<Request>,
}
pub enum Request {
    Open(PathBuf),
    Reload(PathBuf),
    Compare(u64, Comparison),
    ClearComparison,
}
#[derive(Clone)]
enum Job {
    Open(PathBuf),
    Clone(String, PathBuf),
    Init(PathBuf, String),
    Refresh,
    Remote(String),
    Commit(Vec<PathBuf>, String),
    Fetch,
    Update,
    SwitchBranch(Branch, Option<String>),
    Publish(Vec<PathBuf>, String),
    Identity(String, String),
    Diff(PathBuf),
    Compare(
        String,
        PathBuf,
        map_model::io::map_reader::MapFile,
        geometry_math::bbox::Bbox3d,
        u64, // document generation
        u64, // content revision
    ),
    Upstream(String),
    PushUrl(String),
    MapMerge(PathBuf),
    Signing(bool),
    RemoveCopy(PathBuf),
    Copy(String, PathBuf, PathBuf),
}
impl Drop for GitProjectPage {
    fn drop(&mut self) {
        if let Some(pending) = &self.pending {
            pending.client.cancel();
        }
    }
}
impl GitProjectPage {
    pub fn cancel_button(&self, ui: &mut egui::Ui) {
        if let Some(job) = &self.pending {
            if job.client.check_cancelled().is_err() {
                ui.label(tr("Cancelling; an active write must finish first."));
            } else if ui.button(tr("Cancel")).clicked() {
                job.client.cancel();
            }
        }
    }
    pub fn blocks_edits(&self) -> bool {
        self.pending.as_ref().is_some_and(|p| p.lock)
    }
    fn start(&mut self, ctx: &egui::Context, job: Job, map: Option<PathBuf>) {
        if self.pending.is_some() {
            return;
        }
        if !matches!(job, Job::Diff(..) | Job::Compare(..)) {
            self.counts_stale = true;
        }
        self.status.clear();
        let project = self.project.clone();
        let trusted_projects = preferences::pref(|p| project_set(&p.git_trusted_projects));
        let no_hooks_projects = preferences::pref(|p| project_set(&p.git_no_hooks_projects));
        let mut options = preferences::pref(|p| Options {
            executable: if p.git_executable.trim().is_empty() {
                "git".into()
            } else {
                p.git_executable.clone().into()
            },
            local_timeout: std::time::Duration::from_secs(p.git_local_timeout.clamp(1, 600).into()),
            network_timeout: std::time::Duration::from_secs(
                p.git_network_timeout.clamp(10, 3600).into(),
            ),
            history_limit: p.git_history_limit.clamp(1, 1000) as usize,
            preview_limit: p.git_preview_kib.clamp(1, 16384) as usize * 1024,
            reserve_bytes: u64::from(p.git_reserve_mib.clamp(128, 65536)) * 1024 * 1024,
            allow_hooks: project.as_ref().is_none_or(|project| {
                !project_set(&p.git_no_hooks_projects).contains(&project.root)
            }),
            ..Default::default()
        });
        options.trusted = matches!(job, Job::Clone(..) | Job::Init(..))
            || project
                .as_ref()
                .is_some_and(|p| trusted_projects.contains(&p.root));
        let client = Client::new(options);
        let worker = client.clone();
        let (send, receiver) = mpsc::channel();
        let lock = matches!(
            job,
            Job::Update | Job::Publish(..) | Job::Commit(..) | Job::SwitchBranch(..)
        );
        if matches!(job, Job::Fetch) {
            self.last_fetch = Some(std::time::Instant::now());
        }
        let repaint = ctx.clone();
        // The worker thread has no language of its own.
        let ready = tr("Ready");
        let untrusted = tr("Trust this project to enable Git operations.");
        let kept = tr("Local commits are kept if publishing fails.");
        std::thread::spawn(move || {
            let fallback = project.clone();
            let fallback_map = map.clone();
            let run = || -> Result<Finished, String> {
                let mut client = worker.clone();
                let project = match &job {
                    Job::Open(path) => client.discover(path)?,
                    Job::Clone(url, path) => client.clone_project(url, path)?,
                    Job::Init(path, url) => client.initialize(path, url)?,
                    _ => project.ok_or("Open a Git project first")?,
                };
                client.options.trusted = trusted_projects.contains(&project.root);
                client.options.allow_hooks = !no_hooks_projects.contains(&project.root);
                if !client.options.trusted {
                    return Ok(Finished {
                        project,
                        snapshot: None,
                        status: untrusted.into(),
                        diff: None,
                        request: None,
                    });
                }
                let read_only = matches!(job, Job::Diff(..) | Job::Compare(..));
                let relative = map.as_ref().and_then(|p| project.relative_file(p).ok());
                let mut request = None;
                let mut diff = None;
                let mut status = match job {
                    Job::Remote(url) => {
                        project.configure_remote(&client, &url)?;
                        ready.into()
                    }
                    Job::Commit(paths, message) => {
                        project.commit(&client, &paths, &message)?;
                        ready.into()
                    }
                    Job::Fetch => {
                        project.fetch(&client)?;
                        ready.into()
                    }
                    Job::Update => {
                        if project.update_map(&client, relative.as_deref())? {
                            request = relative
                                .as_ref()
                                .map(|path| Request::Reload(project.root.join(path)));
                        }
                        ready.into()
                    }
                    Job::SwitchBranch(branch, name) => {
                        project.switch_branch(
                            &client,
                            &branch,
                            name.as_deref(),
                            relative.as_deref(),
                        )?;
                        request = Some(branch_reload(&project, relative.as_deref()));
                        ready.into()
                    }
                    Job::Publish(paths, message) => {
                        if !paths.is_empty() {
                            project.commit(&client, &paths, &message)?;
                        }
                        if let Err(error) = project.push(&client) {
                            // A successful local commit stays available for the next push.
                            format!("{kept}\n{error}")
                        } else {
                            ready.into()
                        }
                    }
                    Job::Identity(name, email) => {
                        project.configure_identity(&client, &name, &email)?;
                        ready.into()
                    }
                    Job::Diff(path) => {
                        diff = Some(project.diff(&client, &path)?);
                        ready.into()
                    }
                    Job::Compare(id, path, current, bounds, generation, revision) => {
                        let source = project.file_at(&client, &id, &path)?;
                        client.check_cancelled()?;
                        let previous = map_model::io::map_reader::read_map(&source, None)
                            .map_err(|e| e.to_string())?;
                        let comparison = Comparison::build_maps(
                            &id,
                            previous,
                            current,
                            &bounds,
                            revision,
                            &|| client.check_cancelled(),
                        )?;
                        request = Some(Request::Compare(generation, comparison));
                        ready.into()
                    }
                    Job::Copy(id, path, parent) => {
                        request = Some(Request::Open(
                            project.revision_copy(&client, &id, &path, &parent)?,
                        ));
                        ready.into()
                    }
                    Job::PushUrl(url) => {
                        project.configure_push_url(&client, &url)?;
                        ready.into()
                    }
                    Job::MapMerge(executable) => {
                        project.configure_map_merge(&client, &executable)?;
                        ready.into()
                    }
                    Job::Upstream(upstream) => {
                        project.configure_upstream(&client, &upstream)?;
                        ready.into()
                    }
                    Job::Signing(enabled) => {
                        project.configure_signing(&client, enabled)?;
                        ready.into()
                    }
                    Job::RemoveCopy(path) => {
                        project.remove_revision_copy(&client, &path)?;
                        ready.into()
                    }
                    _ => ready.into(),
                };
                let snapshot = if read_only {
                    None
                } else {
                    match project.snapshot(&client, relative.as_deref()) {
                        Ok(snapshot) => Some(snapshot),
                        Err(error) => {
                            status = if status == ready {
                                error
                            } else {
                                format!("{status}\n{error}")
                            };
                            None
                        }
                    }
                };
                Ok(Finished {
                    project,
                    snapshot,
                    status,
                    diff,
                    request,
                })
            };
            let result = run().or_else(|error| {
                let Some(project) = fallback else {
                    return Err(error);
                };
                let relative = fallback_map
                    .as_ref()
                    .and_then(|path| project.relative_file(path).ok());
                // Keep the original error, especially the path of a completed
                // revision copy if its marker could not be saved.
                if worker.check_cancelled().is_err() {
                    return Err(error);
                }
                match project.snapshot(&worker, relative.as_deref()) {
                    Ok(snapshot) => Ok(Finished {
                        project,
                        snapshot: Some(snapshot),
                        status: error,
                        diff: None,
                        request: None,
                    }),
                    Err(_) => Err(error),
                }
            });
            let _ = send.send(result);
            repaint.request_repaint();
        });
        self.pending = Some(Pending {
            client,
            receiver,
            lock,
        });
        ctx.request_repaint();
    }
    fn poll(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.pending else {
            return;
        };
        let result = match pending.receiver.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err("Git worker stopped unexpectedly".into()))
            }
            Err(mpsc::TryRecvError::Empty) => None,
        };
        if let Some(result) = result {
            self.pending = None;
            match result {
                Ok(finished) => {
                    if self
                        .project
                        .as_ref()
                        .is_none_or(|p| p.root != finished.project.root)
                    {
                        self.selected.clear();
                        self.snapshot = None;
                        self.revision.clear();
                        self.branch_source.clear();
                        self.new_branch.clear();
                        self.diff = String::new();
                        self.diff_lines = Vec::new();
                    }
                    if let Some(diff) = finished.diff {
                        self.diff_lines = preview_lines(&diff);
                        self.diff = diff;
                    }
                    self.folder = finished.project.root.display().to_string();
                    if !preferences::pref(|p| {
                        project_set(&p.git_trusted_projects).contains(&finished.project.root)
                    }) {
                        self.snapshot = None;
                    }
                    self.project = Some(finished.project);
                    if let Some(snapshot) = finished.snapshot {
                        self.name = snapshot.user_name.clone();
                        self.email = snapshot.user_email.clone();
                        let changed: HashSet<_> =
                            snapshot.changes.iter().map(|c| &c.path).collect();
                        self.selected.retain(|p| changed.contains(p));
                        self.upstream = snapshot.upstream.clone().unwrap_or_default();
                        self.push_url = snapshot.push_urls.first().cloned().unwrap_or_default();
                        if self.revision.is_empty() {
                            self.revision = snapshot
                                .history
                                .first()
                                .map(|r| r.id.clone())
                                .unwrap_or_default();
                        }
                        self.counts_stale = false;
                        self.snapshot = Some(snapshot);
                    }
                    self.status = finished.status;
                    self.request = finished.request;
                }
                Err(error) => self.status = error,
            }
        } else {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
    fn branch_controls(
        &mut self,
        ui: &mut egui::Ui,
        snapshot: &Snapshot,
        dirty: bool,
        session: bool,
    ) -> Option<Job> {
        if !snapshot
            .branches
            .iter()
            .any(|b| b.reference == self.branch_source)
        {
            self.branch_source = snapshot
                .branch
                .as_ref()
                .map(|name| format!("refs/heads/{name}"))
                .unwrap_or_default();
        }
        let blocker = branch_change_blocker(snapshot, dirty, session);
        let mut job = None;
        let label = |branch: &Branch| {
            if branch.is_remote() {
                format!("{} ({})", branch.name(), tr("Remote"))
            } else {
                format!("{} ({})", branch.name(), tr("Local"))
            }
        };
        let selected = snapshot
            .branches
            .iter()
            .find(|b| b.reference == self.branch_source);
        egui::ComboBox::from_id_salt("git-branch-source")
            .selected_text(
                selected
                    .map(&label)
                    .unwrap_or_else(|| tr("Select branch").into()),
            )
            .width(ui.available_width())
            .truncate()
            .show_ui(ui, |ui| {
                for branch in &snapshot.branches {
                    ui.selectable_value(
                        &mut self.branch_source,
                        branch.reference.clone(),
                        label(branch),
                    );
                }
            });
        let selected = snapshot
            .branches
            .iter()
            .find(|b| b.reference == self.branch_source);
        let can_switch = selected
            .is_some_and(|b| !b.is_remote() && snapshot.branch.as_deref() != Some(b.name()));
        if ui
            .add_enabled(
                blocker.is_none() && can_switch,
                egui::Button::new(tr("Switch branch")),
            )
            .clicked()
        {
            job = selected.cloned().map(|b| Job::SwitchBranch(b, None));
        }
        ui.add(
            egui::TextEdit::singleline(&mut self.new_branch)
                .desired_width(ui.available_width())
                .hint_text(tr("New branch name")),
        );
        if ui
            .add_enabled(
                blocker.is_none() && selected.is_some() && !self.new_branch.trim().is_empty(),
                egui::Button::new(tr("Create and switch")),
            )
            .clicked()
        {
            job = selected
                .cloned()
                .map(|b| Job::SwitchBranch(b, Some(self.new_branch.trim().into())));
        }
        ui.small(tr("New branches start from the selected branch. Remote branches get a local tracking branch."));
        if let Some(reason) = blocker {
            ui.label(tr(reason));
        }
        job
    }
    fn content(&mut self, ui: &mut egui::Ui, doc: &editor_core::document::Document, session: bool) {
        let map = doc.path.clone();
        let dirty = doc.is_modified() || doc.in_transaction();
        let ctx = ui.ctx().clone();
        // Discover once on opening the window, without probing Git every frame.
        if !self.initialized {
            self.initialized = true;
            self.clone_name = "map-project".into();
            if let Some(path) = &map {
                self.folder = path
                    .parent()
                    .unwrap_or(Path::new("."))
                    .display()
                    .to_string();
                self.start(&ctx, Job::Open(PathBuf::from(&self.folder)), map.clone());
            }
        }
        let busy = self.pending.is_some();
        let mut job = None;
        let mut browse = false;
        let mut copy = false;
        let mut remove_copy = false;
        let mut diff_path = None;
        let mut clear = false;
        let snapshot = self.snapshot.take();
        let project_map = self
            .project
            .as_ref()
            .and_then(|p| map.as_ref().and_then(|m| p.relative_file(m).ok()));
        egui::ScrollArea::vertical().id_salt("git-project-body").show(ui, |ui| {
                if busy {
                    ui.horizontal_wrapped(|ui| {
                        ui.spinner();
                        self.cancel_button(ui);
                        ui.label(tr("Git project"));
                    });
                }
                ui.add_enabled_ui(!busy, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(tr("Local folder"));
                    ui.add(egui::TextEdit::singleline(&mut self.folder).desired_width(ui.available_width()));
                    browse = ui.button(tr("Browse")).clicked();
                    if ui.button(tr("Open")).clicked() { job = Some(Job::Open(PathBuf::from(&self.folder))); }
                });
                ui.collapsing(tr("Clone or create a project"), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(tr("Repository URL"));
                        ui.add(egui::TextEdit::singleline(&mut self.url).desired_width(ui.available_width()).hint_text("https://host/team/project.git"));
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label(tr("Name"));
                        ui.text_edit_singleline(&mut self.clone_name);
                        if ui.add_enabled(!self.url.trim().is_empty() && !self.folder.is_empty() && valid_folder_name(&self.clone_name), egui::Button::new(tr("Clone"))).clicked() {
                            job = Some(Job::Clone(self.url.trim().into(), Path::new(&self.folder).join(&self.clone_name)));
                        }
                        if ui.add_enabled(!self.folder.is_empty(), egui::Button::new(tr("Create repository"))).clicked() {
                            job = Some(Job::Init(PathBuf::from(&self.folder), self.url.trim().into()));
                        }
                    });
                    if self.project.is_some() && ui.add_enabled(!self.url.trim().is_empty(), egui::Button::new(tr("Connect remote"))).clicked() { job = Some(Job::Remote(self.url.trim().into())); }
                    ui.monospace(Path::new(&self.folder).join(&self.clone_name).display().to_string());
                });

                ui.label(tr("Uses your Git credentials and SSH agent."));
                if ui.button(tr("Check Git installation")).clicked() && self.version_result.is_none() {
                    let executable = preferences::pref(|p| p.git_executable.clone());
                    let (tx, rx) = mpsc::channel(); let repaint = ctx.clone();
                    std::thread::spawn(move || { let result = Client::new(Options { executable: executable.into(), ..Default::default() }).version(); let _ = tx.send(result); repaint.request_repaint(); });
                    self.version_result = Some(rx);
                }
                if let Some(rx) = &self.version_result {
                    match rx.try_recv() {
                        Ok(result) => { self.status = result.unwrap_or_else(|e| e); self.version_result = None; }
                        Err(mpsc::TryRecvError::Disconnected) => {
                            self.status = "Git worker stopped unexpectedly".into();
                            self.version_result = None;
                        }
                        Err(mpsc::TryRecvError::Empty) => {}
                    }
                }
                if let Some(project) = &self.project {
                    let mut trusted = preferences::pref(|p| project_set(&p.git_trusted_projects).contains(&project.root));
                    if ui.checkbox(&mut trusted, tr("Trust this project")).changed() {
                        preferences::edit(|p| set_project(&mut p.git_trusted_projects, &project.root, trusted));
                        save_project_policy();
                        job = Some(Job::Open(project.root.clone()));
                    }
                    ui.small(tr("Trusted Git projects may run filters, authentication helpers and publish hooks."));
                    let mut hooks = preferences::pref(|p| !project_set(&p.git_no_hooks_projects).contains(&project.root));
                    if ui.add_enabled(trusted, egui::Checkbox::new(&mut hooks, tr("Use publish hooks (including LFS)"))).changed() {
                        preferences::edit(|p| set_project(&mut p.git_no_hooks_projects, &project.root, !hooks));
                        save_project_policy();
                    }

                }

                if let Some(snapshot) = &snapshot {
                    ui.separator();
                    ui.label(snapshot.root.display().to_string());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("{}: {}", tr("Branch"), snapshot.branch.as_deref().unwrap_or("HEAD")));
                        if let Some(url) = &snapshot.remote_url { ui.label(format!("Fetch: {url}")); }
                        for url in &snapshot.push_urls { ui.label(format!("Push: {url}")); }
                        ui.label(tracking_label(snapshot, self.counts_stale));
                    });
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(tr("Refresh")).clicked() { job = Some(Job::Refresh); }
                        if ui.add_enabled(snapshot.remote.is_some(), egui::Button::new(tr("Fetch"))).clicked() { job = Some(Job::Fetch); }
                        let allowed = !dirty && !session && snapshot.changes.is_empty() && !snapshot.operation_in_progress && snapshot.upstream.is_some();
                        if ui.add_enabled(allowed, egui::Button::new(tr("Update project"))).clicked() { job = Some(Job::Update); }
                        if dirty { ui.label(tr("Save the map before updating or publishing.")); }
                        if session { ui.label(tr("Stop the live session before updating.")); }
                    });
                    ui.collapsing(tr("Branches"), |ui| {
                        if let Some(branch_job) = self.branch_controls(ui, snapshot, dirty, session) {
                            job = Some(branch_job);
                        }
                    });
                    ui.collapsing(tr("Project settings"), |ui| {
                        ui.label(tr("Push URL")); ui.text_edit_singleline(&mut self.push_url);
                        if ui.button(tr("Set push URL")).clicked() { job = Some(Job::PushUrl(self.push_url.trim().into())); }
                        if ui.button(tr("Set up map merge driver")).clicked() {
                            match std::env::current_exe() { Ok(exe) => job = Some(Job::MapMerge(exe)), Err(e) => self.status = e.to_string() }
                        }
                        ui.label(tr("Upstream branch"));
                        ui.text_edit_singleline(&mut self.upstream);
                        if ui.button(tr("Set upstream")).clicked() { job = Some(Job::Upstream(self.upstream.trim().into())); }
                        let mut signing = snapshot.signing;
                        if ui.checkbox(&mut signing, tr("Sign commits")).changed() { job = Some(Job::Signing(signing)); }
                        ui.label(tr("These settings apply to this repository. Credentials stay in Git's credential manager."));
                    });
                    ui.collapsing(tr("Git author"), |ui| {
                        ui.horizontal_wrapped(|ui| { ui.label(tr("Name")); ui.text_edit_singleline(&mut self.name); });
                        ui.horizontal_wrapped(|ui| { ui.label(tr("Email")); ui.text_edit_singleline(&mut self.email); });
                        if ui.button(tr("Save")).clicked() { job = Some(Job::Identity(self.name.clone(), self.email.clone())); }
                    });
                    ui.collapsing(tr("Maps"), |ui| {
                        egui::ScrollArea::vertical().id_salt("git-maps").max_height(110.0).show_rows(ui, ui.spacing().interact_size.y, snapshot.maps.len(), |ui, rows| {
                            for index in rows { let path = &snapshot.maps[index];
                                if ui.selectable_label(project_map.as_ref() == Some(path), path.display().to_string()).clicked() {
                                    self.request = Some(Request::Open(snapshot.root.join(path)));
                                }
                            }
                        });
                    });
                    ui.separator();
                    ui.label(tr("Changes"));
                    ui.horizontal_wrapped(|ui| {
                        if ui.small_button(tr("Select all")).clicked() { self.selected = snapshot.changes.iter().map(|c| c.path.clone()).collect(); }
                        if ui.small_button(tr("Clear")).clicked() { self.selected.clear(); }
                    });
                    egui::ScrollArea::vertical().id_salt("git-changes").max_height(180.0).show_rows(ui, ui.spacing().interact_size.y, snapshot.changes.len(), |ui, rows| {
                        for index in rows {
                            let change = &snapshot.changes[index];
                            ui.horizontal(|ui| {
                                let mut checked = self.selected.contains(&change.path);
                                if ui.checkbox(&mut checked, "").changed() {
                                    if checked { self.selected.insert(change.path.clone()); } else { self.selected.remove(&change.path); }
                                }
                                if ui.small_button(tr("Preview")).clicked() { diff_path = Some(change.path.clone()); }
                                ui.add(egui::Label::new(format!("{}  {}", change.status, change.path.display())).truncate()).on_hover_text(change.path.display().to_string());
                            });
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.message).desired_width(ui.available_width()).hint_text(tr("Commit message")));
                        let allowed = !dirty && snapshot.remote.is_some() && !snapshot.operation_in_progress && !snapshot.changes.iter().any(|c| c.conflicted()) && (self.selected.is_empty() || !self.message.trim().is_empty());
                        if ui.add_enabled(!dirty && !self.selected.is_empty() && !self.message.trim().is_empty() && !snapshot.operation_in_progress, egui::Button::new(tr("Commit"))).clicked() {
                            job = Some(Job::Commit(self.selected.iter().cloned().collect(),self.message.clone()));
                        }
                        if ui.add_enabled(allowed, egui::Button::new(tr("Publish"))).clicked() {
                            job = Some(Job::Publish(self.selected.iter().cloned().collect(), self.message.clone()));
                        }
                    });
                    ui.label(tr("Only checked files are committed. Local commits are kept if publishing fails."));
                    ui.separator();
                    ui.label(tr("History"));
                    egui::ScrollArea::vertical().id_salt("git-history").max_height(140.0).show_rows(ui, ui.spacing().interact_size.y, snapshot.history.len(), |ui, rows| {
                        for index in rows { let revision = &snapshot.history[index];
                            if ui.selectable_label(self.revision == revision.id, format!("{}  {}", &revision.id[..8], revision.subject)).on_hover_text(format!("{} · {}", revision.author, revision.date)).clicked() { self.revision = revision.id.clone(); }
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        if ui.add_enabled(project_map.is_some() && !self.revision.is_empty(), egui::Button::new(tr("Compare map"))).clicked() {
                            job = Some(Job::Compare(self.revision.clone(), project_map.clone().unwrap(), doc.comparison_snapshot(), doc.world_bounds(), doc.generation(), doc.content_revision()));
                        }
                        if ui.add_enabled(project_map.is_some() && snapshot.incoming_revision.is_some(), egui::Button::new(tr("Compare incoming map"))).clicked() {
                            job = Some(Job::Compare(snapshot.incoming_revision.clone().unwrap(), project_map.clone().unwrap(), doc.comparison_snapshot(), doc.world_bounds(), doc.generation(), doc.content_revision()));
                        }
                        copy = ui.add_enabled(project_map.is_some() && !self.revision.is_empty(), egui::Button::new(tr("Open revision copy"))).clicked();
                        clear = ui.button(tr("Clear comparison")).clicked();
                        remove_copy = ui.button(tr("Remove clean revision copy…")).clicked();
                    });
                    ui.label(tr("Revision copies include all tracked assets and require free disk space plus the configured reserve."));
                    ui.label(tr("Comparison colours are configured in Preferences. Editing clears the comparison."));
                }
            });
                if !self.diff.is_empty() {
                    ui.collapsing(tr("Preview"), |ui| {
                        egui::ScrollArea::both().max_height(180.0).show_rows(ui, ui.text_style_height(&egui::TextStyle::Monospace), self.diff_lines.len(), |ui, rows| {
                            for row in rows { ui.add(egui::Label::new(egui::RichText::new(preview_row(&self.diff,&self.diff_lines,row)).monospace()).wrap_mode(egui::TextWrapMode::Extend)); }
                        });
                    });
                }
                if !self.status.is_empty() {
                    ui.label(&self.status);
                }
                });
        if let Some(folder) = FileDialog::new().id("git-folder").pick_folder(browse) {
            self.folder = folder.display().to_string();
        }
        let configured_copy = preferences::pref(|p| p.git_copy_directory.clone());
        let copy_parent = if copy && !configured_copy.is_empty() {
            Some(PathBuf::from(configured_copy))
        } else {
            FileDialog::new().id("git-copy").pick_folder(copy)
        };
        if let Some(parent) = copy_parent {
            if let Some(path) = &project_map {
                job = Some(Job::Copy(self.revision.clone(), path.clone(), parent));
            }
        }
        if let Some(path) = FileDialog::new()
            .id("git-remove-copy")
            .pick_folder(remove_copy)
        {
            job = Some(Job::RemoveCopy(path));
        }
        let interval = preferences::pref(|p| p.git_fetch_minutes);
        if !busy
            && job.is_none()
            && interval > 0
            && snapshot.as_ref().is_some_and(|s| s.remote.is_some())
        {
            let elapsed = self
                .last_fetch
                .get_or_insert_with(std::time::Instant::now)
                .elapsed();
            let duration = std::time::Duration::from_secs(u64::from(interval.clamp(1, 1440)) * 60);
            if elapsed >= duration {
                job = Some(Job::Fetch);
            } else {
                ctx.request_repaint_after(duration - elapsed);
            }
        }
        if clear {
            self.request = Some(Request::ClearComparison);
        }
        if let Some(path) = diff_path {
            job = Some(Job::Diff(path));
        }
        if let Some(job) = job {
            if matches!(job, Job::Diff(_)) {
                self.diff = String::new();
                self.diff_lines = Vec::new();
            }
            self.start(&ctx, job, map);
        }
        self.snapshot = snapshot;
    }
}
fn branch_reload(project: &Project, relative: Option<&Path>) -> Request {
    relative.map_or(Request::ClearComparison, |path| {
        Request::Reload(project.root.join(path))
    })
}
fn branch_change_blocker(snapshot: &Snapshot, dirty: bool, session: bool) -> Option<&'static str> {
    use editor_core::i18n::translation_key;
    if dirty {
        Some(translation_key("Save the map before switching branches."))
    } else if session {
        Some(translation_key(
            "Stop the live session before switching branches.",
        ))
    } else if snapshot.operation_in_progress || !snapshot.changes.is_empty() {
        Some(translation_key(
            "Commit or set aside local changes and finish any merge before switching branches.",
        ))
    } else if snapshot.head.is_none() || snapshot.branch.is_none() {
        Some(translation_key(
            "Open a committed project branch before switching branches.",
        ))
    } else {
        None
    }
}
fn valid_folder_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
}
impl App {
    pub(crate) fn git_panel(&mut self, ui: &mut egui::Ui) {
        let doc = self.editor.document.borrow();
        if let Some(diff) = doc.revision_comparison() {
            crate::widgets::section(ui, "git-comparison", tr("Compare map"), true, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.monospace(diff.label.chars().take(8).collect::<String>())
                        .on_hover_text(&diff.label);
                    let colors = preferences::pref(|p| {
                        [p.git_added_color, p.git_removed_color, p.git_changed_color]
                    });
                    for (color, text) in colors.into_iter().zip([
                        format!("+ {}", diff.added),
                        format!("− {}", diff.removed),
                        format!("~ {}", diff.changed),
                    ]) {
                        ui.colored_label(
                            egui::Color32::from_rgb(
                                (color.r * 255.0) as u8,
                                (color.g * 255.0) as u8,
                                (color.b * 255.0) as u8,
                            ),
                            text,
                        );
                    }
                    if ui.small_button(tr("Clear")).clicked() {
                        self.git_project.request = Some(Request::ClearComparison);
                    }
                });
            });
        }
        self.git_project.content(ui, &doc, self.session.busy());
    }

    pub(crate) fn show_git_project(&mut self, ctx: &egui::Context) {
        self.git_project.poll(ctx);
        if self.git_project.open {
            let mut close = false;
            let visible = dialog::show_modal(
                ctx,
                "git-welcome",
                tr("Git project"),
                [620., 660.],
                |ui, part| {
                    if matches!(part, dialog::Part::Actions) {
                        close = dialog::button(ui, tr("Close"), true).clicked();
                    } else {
                        self.git_panel(ui);
                    }
                },
            );
            self.git_project.open = visible && !close;
        }
        let request = self.git_project.request.take();
        match request {
            Some(Request::Open(path)) => {
                self.git_project.open = false;
                self.pending_map = Some(Some(path));
                ctx.request_repaint();
            }
            Some(Request::Reload(path)) => {
                self.pending_map = Some(Some(path));
                ctx.request_repaint();
            }
            Some(Request::Compare(generation, mut comparison)) => {
                preferences::pref(|p| {
                    comparison.recolor(
                        p.git_added_color.rgba_f32(),
                        p.git_removed_color.rgba_f32(),
                        p.git_changed_color.rgba_f32(),
                        p.git_comparison_opacity,
                    )
                });
                if apply_comparison(
                    &mut self.editor.document.borrow_mut(),
                    generation,
                    comparison,
                ) {
                    self.git_project.open = false;
                } else {
                    self.git_project.status =
                        tr("The map changed during comparison. Compare again.").into();
                }
                ctx.request_repaint();
            }
            Some(Request::ClearComparison) => {
                self.git_project.open = false;
                self.editor
                    .document
                    .borrow_mut()
                    .clear_revision_comparison();
                ctx.request_repaint();
            }
            None => {}
        }
    }
}

fn tracking_label(snapshot: &Snapshot, stale: bool) -> String {
    if stale || snapshot.upstream.is_none() {
        "↑ —   ↓ —".into()
    } else {
        format!("↑ {}   ↓ {}", snapshot.ahead, snapshot.behind)
    }
}

fn apply_comparison(
    document: &mut editor_core::document::Document,
    generation: u64,
    comparison: Comparison,
) -> bool {
    document.generation() == generation && document.apply_revision_comparison(comparison)
}

fn project_set(text: &str) -> BTreeSet<PathBuf> {
    serde_json::from_str(text).unwrap_or_default()
}
/// Leaves the stored list alone when it does not read or the new one cannot be written.
fn set_project(text: &mut String, path: &Path, present: bool) {
    let read = if text.trim().is_empty() {
        Ok(BTreeSet::new())
    } else {
        serde_json::from_str::<BTreeSet<PathBuf>>(text)
    };
    let written = read.and_then(|mut projects| {
        if present {
            projects.insert(path.to_path_buf());
        } else {
            projects.remove(path);
        }
        serde_json::to_string(&projects)
    });
    match written {
        Ok(written) => *text = written,
        Err(error) => editor_core::complain!(
            "{}",
            editor_core::i18n::fill("Could not save the preferences: {}", &[&error.to_string()])
        ),
    }
}

/// Store only UTF-8 start offsets. Rendering a visible row borrows the
/// original diff, including for lines split at the 1024-character limit.
fn preview_lines(text: &str) -> Vec<usize> {
    let mut rows = Vec::new();
    let mut base = 0;
    for segment in text.split_inclusive('\n') {
        rows.push(base);
        let line = without_newline(segment);
        rows.extend(
            line.char_indices()
                .skip(1024)
                .step_by(1024)
                .map(|(byte, _)| base + byte),
        );
        base += segment.len();
    }
    rows
}
fn without_newline(segment: &str) -> &str {
    if let Some(line) = segment.strip_suffix('\n') {
        line.strip_suffix('\r').unwrap_or(line)
    } else {
        segment
    }
}
fn preview_row<'a>(text: &'a str, rows: &[usize], index: usize) -> &'a str {
    let end = rows.get(index + 1).copied().unwrap_or(text.len());
    without_newline(&text[rows[index]..end])
}

fn save_project_policy() {
    if let Err(error) = preferences::current().save(&preferences::Preferences::default_path()) {
        editor_core::complain!("Could not save Git project settings: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comparison_belongs_to_the_document_that_requested_it() {
        use editor_core::document::Document;
        let mut original = Document::new(Default::default());
        let mut other = Document::new(Default::default());
        let generation = original.generation();
        assert_ne!(generation, other.generation());
        let revision = original.content_revision();
        assert_eq!(revision, other.content_revision());
        let bounds = original.world_bounds();
        let data = original.comparison_snapshot();
        let comparison = |version| {
            Comparison::build_maps(
                "test",
                data.clone(),
                data.clone(),
                &bounds,
                version,
                &|| Ok(()),
            )
            .unwrap()
        };
        assert!(!apply_comparison(
            &mut other,
            generation,
            comparison(revision)
        ));
        assert!(other.revision_comparison().is_none());
        assert!(!apply_comparison(
            &mut original,
            generation,
            comparison(revision.wrapping_add(1))
        ));
        assert!(apply_comparison(
            &mut original,
            generation,
            comparison(revision)
        ));
        assert!(original.revision_comparison().is_some());
    }

    fn branch_snapshot() -> Snapshot {
        Snapshot {
            root: PathBuf::from("/project"),
            branch: Some("main".into()),
            head: Some("a".repeat(40)),
            branches: vec![
                Branch {
                    reference: "refs/heads/main".into(),
                    id: "a".repeat(40),
                },
                Branch {
                    reference: "refs/heads/feature".into(),
                    id: "b".repeat(40),
                },
                Branch {
                    reference: "refs/remotes/origin/feature".into(),
                    id: "b".repeat(40),
                },
            ],
            remote: None,
            remote_url: None,
            push_urls: Vec::new(),
            signing: false,
            upstream: None,
            incoming_revision: None,
            ahead: 0,
            behind: 0,
            changes: Vec::new(),
            maps: Vec::new(),
            history: Vec::new(),
            user_name: String::new(),
            user_email: String::new(),
            operation_in_progress: false,
        }
    }
    #[test]
    fn only_a_current_tracking_snapshot_displays_zero_counts() {
        let mut snapshot = branch_snapshot();
        assert_eq!(tracking_label(&snapshot, false), "↑ —   ↓ —");
        snapshot.upstream = Some("origin/main".into());
        assert_eq!(tracking_label(&snapshot, false), "↑ 0   ↓ 0");
        assert_eq!(tracking_label(&snapshot, true), "↑ —   ↓ —");
    }

    #[test]
    fn branch_checkout_requires_saved_map_clean_project_and_no_session() {
        let mut snapshot = branch_snapshot();
        assert!(branch_change_blocker(&snapshot, false, false).is_none());
        assert!(branch_change_blocker(&snapshot, true, false).is_some());
        assert!(branch_change_blocker(&snapshot, false, true).is_some());
        snapshot.operation_in_progress = true;
        assert!(branch_change_blocker(&snapshot, false, false).is_some());
        snapshot.operation_in_progress = false;
        snapshot.changes.push(editor_core::git_project::Change {
            status: "??".into(),
            path: "notes.txt".into(),
            previous_path: None,
        });
        assert!(branch_change_blocker(&snapshot, false, false).is_some());
        snapshot.changes.clear();
        snapshot.head = None;
        assert!(branch_change_blocker(&snapshot, false, false).is_some());
        snapshot.head = Some("a".repeat(40));
        snapshot.branch = None;
        assert!(branch_change_blocker(&snapshot, false, false).is_some());
    }
    #[test]
    fn branch_worker_locks_editing_refreshes_state_and_requests_map_reload() {
        let directory =
            std::env::temp_dir().join(format!("heron-branch-ui-{}", std::process::id()));
        std::fs::create_dir(&directory).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(directory.clone());
        let client = Client::new(Options {
            trusted: true,
            allow_hooks: false,
            ..Default::default()
        });
        let project = client.initialize(&directory, "").unwrap();
        project
            .configure_identity(&client, "Test Author", "test@example.invalid")
            .unwrap();
        project.configure_signing(&client, false).unwrap();
        let map = project.root.join("room.map");
        std::fs::write(&map, "{\n\"classname\" \"worldspawn\"\n}\n").unwrap();
        project
            .commit(
                &client,
                &[".gitignore".into(), "room.map".into()],
                "Initial map",
            )
            .unwrap();
        let target = project
            .branches(&client)
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        let mut prefs = preferences::Preferences::default();
        set_project(&mut prefs.git_trusted_projects, &project.root, true);
        set_project(&mut prefs.git_no_hooks_projects, &project.root, true);
        preferences::set_current(prefs);
        let ctx = egui::Context::default();
        let mut page = GitProjectPage::default();
        page.project = Some(project.clone());
        page.start(
            &ctx,
            Job::SwitchBranch(target, Some("new-level".into())),
            Some(map.clone()),
        );
        assert!(page.blocks_edits());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while page.pending.is_some() && std::time::Instant::now() < deadline {
            page.poll(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!page.blocks_edits(), "branch worker did not finish");
        assert!(
            matches!(page.request.take(), Some(Request::Reload(path)) if path == map),
            "{}",
            page.status
        );
        assert_eq!(
            page.snapshot.as_ref().unwrap().branch.as_deref(),
            Some("new-level")
        );
        assert!(project.snapshot(&client, None).unwrap().changes.is_empty());
        preferences::set_current(Default::default());
    }
    #[test]
    fn branch_controls_dispatch_local_switch_and_remote_creation_in_both_themes() {
        for dark in [false, true] {
            for (remote, create, dirty) in [
                (false, false, false),
                (false, true, false),
                (true, true, false),
                (false, false, true),
            ] {
                let ctx = egui::Context::default();
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let snapshot = branch_snapshot();
                let reference = if remote {
                    "refs/remotes/origin/feature"
                } else {
                    "refs/heads/feature"
                };
                let mut page = GitProjectPage::default();
                page.branch_source = reference.into();
                page.new_branch = "new-level".into();
                let mut result = None;
                let raw = |events| egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(260.0, 700.0),
                    )),
                    events,
                    ..Default::default()
                };
                let mut draw = |events| {
                    let mut output = ctx.run_ui(raw(events), |ui| {
                        let width = ui.available_width();
                        if let Some(job) = page.branch_controls(ui, &snapshot, dirty, false) {
                            result = Some(job);
                        }
                        assert!(
                            ui.min_rect().width() <= width + 1.0,
                            "branch controls overflow a narrow panel"
                        );
                    });
                    output.textures_delta.clear();
                    output
                };
                let output = draw(Vec::new());
                let label = tr(if create {
                    "Create and switch"
                } else {
                    "Switch branch"
                });
                let pos = output
                    .shapes
                    .iter()
                    .find_map(|shape| {
                        if let egui::epaint::Shape::Text(text) = &shape.shape {
                            (text.galley.text() == label)
                                .then_some(text.visual_bounding_rect().center())
                        } else {
                            None
                        }
                    })
                    .expect("button text");
                for pressed in [true, false] {
                    draw(vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ]);
                }
                if dirty {
                    assert!(result.is_none());
                } else {
                    assert!(matches!(result, Some(Job::SwitchBranch(branch, name))
                        if branch.reference == reference && name == create.then(|| "new-level".to_string())));
                }
                assert!(page.pending.is_none());
            }
        }
    }
    #[test]
    fn trust_is_scoped_to_the_exact_project() {
        let mut store = String::new();
        set_project(&mut store, Path::new("/one"), true);
        assert!(project_set(&store).contains(Path::new("/one")));
        assert!(!project_set(&store).contains(Path::new("/one/other")));
        set_project(&mut store, Path::new("/one"), false);
        assert!(project_set(&store).is_empty());
    }
    #[test]
    fn long_unicode_diff_lines_are_bounded_and_lossless() {
        let text = "ž".repeat(4097);
        let rows = preview_lines(&text);
        let lines: Vec<_> = (0..rows.len())
            .map(|i| preview_row(&text, &rows, i))
            .collect();
        assert_eq!(lines.len(), 5);
        assert!(lines.iter().all(|line| line.chars().count() <= 1024));
        assert_eq!(lines.concat(), text);
        for text in [
            "",
            "\n",
            "ž\r\n\nβ\r",
            "a\n\nb\r\n",
            &format!("{}\r\n", "ř".repeat(1024)),
        ] {
            let rows = preview_lines(text);
            let visible: Vec<_> = (0..rows.len())
                .map(|i| preview_row(text, &rows, i))
                .collect();
            assert_eq!(visible, text.lines().collect::<Vec<_>>());
        }
    }
}
