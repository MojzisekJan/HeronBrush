//! Provider-independent Git projects. All subprocess work happens off the UI thread.
use crate::{dialog, file_dialog::FileDialog, App};
use editor_core::{
    git_project::{Client, Project, Snapshot},
    i18n::tr,
};
use eframe::egui;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::mpsc,
};

#[derive(Default)]
pub struct GitProjectPage {
    pub open: bool,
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
    Compare(String, String),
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
    Publish(Vec<PathBuf>, String),
    Identity(String, String),
    Diff(PathBuf),
    Compare(String, PathBuf),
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
            if ui.button(tr("Cancel")).clicked() {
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
        self.status.clear();
        let project = self.project.clone();
        let client = Client::default();
        let worker = client.clone();
        let (send, receiver) = mpsc::channel();
        let lock = matches!(job, Job::Update | Job::Publish(..) | Job::Commit(..));
        let repaint = ctx.clone();
        std::thread::spawn(move || {
            let fallback = project.clone();
            let fallback_map = map.clone();
            let run = || -> Result<Finished, String> {
                let client = &worker;
                let project = match &job {
                    Job::Open(path) => client.discover(path)?,
                    Job::Clone(url, path) => client.clone_project(url, path)?,
                    Job::Init(path, url) => client.initialize(path, url)?,
                    _ => project.ok_or("Open a Git project first")?,
                };
                let relative = map.as_ref().and_then(|p| project.relative_file(p).ok());
                let mut request = None;
                let mut diff = None;
                let mut status = match job {
                    Job::Remote(url) => {
                        project.configure_remote(client, &url)?;
                        tr("Ready").into()
                    }
                    Job::Commit(paths, message) => {
                        project.commit(client, &paths, &message)?;
                        tr("Ready").into()
                    }
                    Job::Fetch => {
                        project.fetch(client)?;
                        tr("Ready").into()
                    }
                    Job::Update => {
                        if project.update_map(client, relative.as_deref())? {
                            request = relative
                                .as_ref()
                                .map(|path| Request::Reload(project.root.join(path)));
                        }
                        tr("Ready").into()
                    }
                    Job::Publish(paths, message) => {
                        if !paths.is_empty() {
                            project.commit(client, &paths, &message)?;
                        }
                        if let Err(error) = project.push(client) {
                            // A successful local commit stays available for the next push.
                            format!(
                                "{}\n{error}",
                                tr("Local commits are kept if publishing fails.")
                            )
                        } else {
                            tr("Ready").into()
                        }
                    }
                    Job::Identity(name, email) => {
                        project.configure_identity(client, &name, &email)?;
                        tr("Ready").into()
                    }
                    Job::Diff(path) => {
                        diff = Some(project.diff(client, &path)?);
                        tr("Ready").into()
                    }
                    Job::Compare(id, path) => {
                        let source = project.file_at(client, &id, &path)?;
                        request = Some(Request::Compare(id, source));
                        tr("Ready").into()
                    }
                    Job::Copy(id, path, parent) => {
                        request = Some(Request::Open(
                            project.revision_copy(client, &id, &path, &parent)?,
                        ));
                        tr("Ready").into()
                    }
                    _ => tr("Ready").into(),
                };
                let snapshot = match project.snapshot(&Client::default(), relative.as_deref()) {
                    Ok(snapshot) => Some(snapshot),
                    Err(error) if request.is_some() => {
                        status = error;
                        None
                    }
                    Err(error) => return Err(error),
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
                match project.snapshot(&Client::default(), relative.as_deref()) {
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
                        self.diff.clear();
                    }
                    if let Some(diff) = finished.diff {
                        self.diff = diff;
                    }
                    self.folder = finished.project.root.display().to_string();
                    self.project = Some(finished.project);
                    if let Some(snapshot) = finished.snapshot {
                        self.name = snapshot.user_name.clone();
                        self.email = snapshot.user_email.clone();
                        self.selected
                            .retain(|p| snapshot.changes.iter().any(|c| &c.path == p));
                        if self.revision.is_empty() {
                            self.revision = snapshot
                                .history
                                .first()
                                .map(|r| r.id.clone())
                                .unwrap_or_default();
                        }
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
    fn content(&mut self, ui: &mut egui::Ui, map: Option<PathBuf>, dirty: bool, session: bool) {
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
                if let Some(snapshot) = &snapshot {
                    ui.separator();
                    ui.label(snapshot.root.display().to_string());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("{}: {}", tr("Branch"), snapshot.branch.as_deref().unwrap_or("HEAD")));
                        if let Some(url) = &snapshot.remote_url { ui.label(url); }
                        ui.label(format!("↑ {}   ↓ {}", snapshot.ahead, snapshot.behind));
                    });
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(tr("Refresh")).clicked() { job = Some(Job::Refresh); }
                        if ui.add_enabled(snapshot.remote.is_some(), egui::Button::new(tr("Fetch"))).clicked() { job = Some(Job::Fetch); }
                        let allowed = !dirty && !session && snapshot.changes.is_empty() && !snapshot.operation_in_progress && snapshot.upstream.is_some();
                        if ui.add_enabled(allowed, egui::Button::new(tr("Update project"))).clicked() { job = Some(Job::Update); }
                        if dirty { ui.label(tr("Save the map before updating or publishing.")); }
                        if session { ui.label(tr("Stop the live session before updating.")); }
                    });
                    ui.collapsing(tr("Git author"), |ui| {
                        ui.horizontal_wrapped(|ui| { ui.label(tr("Name")); ui.text_edit_singleline(&mut self.name); });
                        ui.horizontal_wrapped(|ui| { ui.label(tr("Email")); ui.text_edit_singleline(&mut self.email); });
                        if ui.button(tr("Save")).clicked() { job = Some(Job::Identity(self.name.clone(), self.email.clone())); }
                    });
                    ui.collapsing(tr("Maps"), |ui| {
                        egui::ScrollArea::vertical().id_salt("git-maps").max_height(110.0).show(ui, |ui| {
                            for path in &snapshot.maps {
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
                    egui::ScrollArea::vertical().id_salt("git-changes").max_height(140.0).show(ui, |ui| {
                        for change in &snapshot.changes {
                            ui.horizontal_wrapped(|ui| {
                                let mut checked = self.selected.contains(&change.path);
                                if crate::widgets::checkbox(ui, &mut checked, format!("{}  {}", change.status, change.path.display())).changed() {
                                    if checked { self.selected.insert(change.path.clone()); } else { self.selected.remove(&change.path); }
                                }
                                if ui.small_button(tr("Preview")).clicked() { diff_path = Some(change.path.clone()); }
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
                    egui::ScrollArea::vertical().id_salt("git-history").max_height(140.0).show(ui, |ui| {
                        for revision in &snapshot.history {
                            if ui.selectable_label(self.revision == revision.id, format!("{}  {}", &revision.id[..8], revision.subject)).on_hover_text(format!("{} · {}", revision.author, revision.date)).clicked() { self.revision = revision.id.clone(); }
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        if ui.add_enabled(project_map.is_some() && !self.revision.is_empty(), egui::Button::new(tr("Compare map"))).clicked() {
                            job = Some(Job::Compare(self.revision.clone(), project_map.clone().unwrap()));
                        }
                        if ui.add_enabled(project_map.is_some() && snapshot.incoming_revision.is_some(), egui::Button::new(tr("Compare incoming map"))).clicked() {
                            job = Some(Job::Compare(snapshot.incoming_revision.clone().unwrap(), project_map.clone().unwrap()));
                        }
                        copy = ui.add_enabled(project_map.is_some() && !self.revision.is_empty(), egui::Button::new(tr("Open revision copy"))).clicked();
                        clear = ui.button(tr("Clear comparison")).clicked();
                    });
                    ui.label(tr("Comparison: green added, red removed, yellow changed. Editing clears the comparison."));
                }
            });
                if !self.diff.is_empty() {
                    ui.collapsing(tr("Preview"), |ui| {
                        egui::ScrollArea::both().max_height(180.0).show(ui, |ui| {
                            ui.monospace(&self.diff);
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
        if let Some(parent) = FileDialog::new().id("git-copy").pick_folder(copy) {
            if let Some(path) = &project_map {
                job = Some(Job::Copy(self.revision.clone(), path.clone(), parent));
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
                self.diff.clear();
            }
            self.start(&ctx, job, map);
        }
        self.snapshot = snapshot;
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
                    ui.colored_label(egui::Color32::LIGHT_GREEN, format!("+ {}", diff.added));
                    ui.colored_label(egui::Color32::LIGHT_RED, format!("− {}", diff.removed));
                    ui.colored_label(egui::Color32::YELLOW, format!("~ {}", diff.changed));
                    if ui.small_button(tr("Clear")).clicked() {
                        self.git_project.request = Some(Request::ClearComparison);
                    }
                });
            });
        }
        self.git_project.content(
            ui,
            doc.path.clone(),
            doc.is_modified() || doc.in_transaction(),
            self.session.busy(),
        );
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
            Some(Request::Compare(label, text)) => {
                match self
                    .editor
                    .document
                    .borrow_mut()
                    .compare_revision(&label, &text)
                {
                    Ok(_) => {
                        self.git_project.open = false;
                    }
                    Err(error) => self.git_project.status = error,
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
