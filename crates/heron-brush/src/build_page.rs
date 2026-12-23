//! Explicit, project-local build and game launch profiles.
use crate::{dialog, editor::Editor};
#[cfg(not(target_arch = "wasm32"))]
use editor_core::build_profiles::{Profile, Step};
use editor_core::{build_profiles::Store, i18n::tr};
use eframe::egui;
#[cfg(not(target_arch = "wasm32"))]
use std::collections::VecDeque;
use std::path::PathBuf;

/// How long a frame may take in what the running tool has printed.
#[cfg(not(target_arch = "wasm32"))]
const DRAIN_BUDGET: std::time::Duration = std::time::Duration::from_millis(4);

#[derive(Default)]
pub struct BuildPage {
    pub open: bool,
    map: Option<PathBuf>,
    store_path: Option<PathBuf>,
    store: Store,
    selected: usize,
    // A failed load blocks saving. A failed save can be retried after editing.
    error: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    save_error: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    status: String,
    dirty: bool,
    #[cfg(not(target_arch = "wasm32"))]
    log: VecDeque<String>,
    #[cfg(not(target_arch = "wasm32"))]
    job: Option<editor_core::build_profiles::runner::Job>,
}
impl BuildPage {
    pub fn show(&mut self, ctx: &egui::Context, editor: &Editor) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(job) = &self.job {
            let mut done = None;
            let started = std::time::Instant::now();
            loop {
                if started.elapsed() > DRAIN_BUDGET {
                    ctx.request_repaint();
                    break;
                }
                let event = match job.events.try_recv() {
                    Ok(event) => event,
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        done = Some(Err(tr("Cancelled").to_owned()));
                        break;
                    }
                };
                match event {
                    editor_core::build_profiles::runner::Event::Log(text) => {
                        self.log.push_back(text.chars().take(8192).collect());
                        while self.log.len() > 128 {
                            self.log.pop_front();
                        }
                    }
                    editor_core::build_profiles::runner::Event::Done(result) => {
                        done = Some(result);
                        break;
                    }
                }
            }
            if let Some(result) = done {
                self.status = match result {
                    Ok(()) => tr("Build finished").into(),
                    Err(error) => error,
                };
                self.job = None;
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
        }
        if !self.open {
            return;
        }
        let map = editor.document.borrow().path.clone();
        if self.map != map {
            self.save_edits();
            self.map = map.clone();
            self.store_path = map.as_deref().map(editor_core::build_profiles::path);
            self.store = Store::default();
            self.selected = 0;
            self.dirty = false;
            self.error = None;
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.save_error = None;
            }
            if let Some(path) = &self.store_path {
                match Store::load(path) {
                    Ok(store) => self.store = store,
                    Err(error) => self.error = Some(error),
                }
            }
        }
        let mut close = false;
        self.open = dialog::show_modal(
            ctx,
            "build-profiles",
            tr("Build and run"),
            [820.0, 640.0],
            |ui, part| {
                if matches!(part, dialog::Part::Actions) {
                    if dialog::button(ui, tr("Close"), true).clicked() {
                        close = true;
                    }
                    return;
                }
                #[cfg(target_arch = "wasm32")]
                {
                    ui.label(tr("External tools require the desktop editor"));
                    return;
                }
                #[cfg(not(target_arch = "wasm32"))]
                self.body(ui, editor);
            },
        );
        self.open &= !close;
        // Closing keeps the edits. The first time they cannot be saved the window stays,
        // to show why.
        #[cfg(not(target_arch = "wasm32"))]
        if !self.open && self.dirty && self.error.is_none() && self.save_error.is_none() {
            self.open = !self.save_profiles();
        }
    }

    /// Saves edits still only in the window, before the map they belong to goes.
    pub fn save_edits(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.dirty && self.error.is_none() && !self.save_profiles() {
            if let Some(error) = &self.save_error {
                editor_core::complain!("{error}");
            }
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn save_profiles(&mut self) -> bool {
        let Some(path) = self.store_path.as_ref() else {
            return false;
        };
        if self.error.is_some() {
            return false;
        }
        match self.store.save(path) {
            Ok(()) => {
                self.dirty = false;
                self.save_error = None;
                self.status = tr("Profiles saved").into();
                true
            }
            Err(error) => {
                self.status.clear();
                self.save_error = Some(error);
                false
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn body(&mut self, ui: &mut egui::Ui, editor: &Editor) {
        let running = self.job.is_some();
        if self.store_path.is_none() {
            ui.label(tr("Save the map once before using build profiles"));
            return;
        }
        if let Some(error) = self.error.as_ref().or(self.save_error.as_ref()) {
            ui.colored_label(crate::theme::error(), error);
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !running && self.error.is_none(),
                    egui::Button::new(tr("Add profile")),
                )
                .clicked()
            {
                self.store.profiles.push(Profile {
                    name: format!("{} {}", tr("Profile"), self.store.profiles.len() + 1),
                    workdir: "${PROJECT_DIR}".into(),
                    steps: vec![],
                });
                self.selected = self.store.profiles.len() - 1;
                self.dirty = true;
            }
            let exists = !self.store.profiles.is_empty();
            if ui
                .add_enabled(!running && exists, egui::Button::new(tr("Duplicate")))
                .clicked()
            {
                let mut profile = self.store.profiles[self.selected].clone();
                profile.name.push_str(" copy");
                self.store.profiles.push(profile);
                self.selected = self.store.profiles.len() - 1;
                self.dirty = true;
            }
            if ui
                .add_enabled(!running && exists, egui::Button::new(tr("Delete")))
                .clicked()
            {
                self.store.profiles.remove(self.selected);
                self.selected = self.selected.saturating_sub(1);
                self.dirty = true;
            }
            if ui
                .add_enabled(!running, egui::Button::new(tr("Reload")))
                .clicked()
            {
                match Store::load(self.store_path.as_ref().unwrap()) {
                    Ok(store) => {
                        self.store = store;
                        self.selected = 0;
                        self.error = None;
                        self.save_error = None;
                        self.dirty = false;
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            if ui
                .add_enabled(
                    self.dirty && self.error.is_none(),
                    egui::Button::new(tr("Save profiles")),
                )
                .clicked()
            {
                self.save_profiles();
            }
        });
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("build-profile")
                .selected_text(
                    self.store
                        .profiles
                        .get(self.selected)
                        .map(|p| p.name.as_str())
                        .unwrap_or(""),
                )
                .show_ui(ui, |ui| {
                    for (index, profile) in self.store.profiles.iter().enumerate() {
                        ui.selectable_value(&mut self.selected, index, &profile.name);
                    }
                });
            if ui
                .add_enabled(
                    !running && self.error.is_none() && !self.store.profiles.is_empty(),
                    egui::Button::new(tr("Run profile")),
                )
                .clicked()
            {
                if self.dirty && !self.save_profiles() {
                    return;
                }
                match editor_core::build_profiles::runner::Snapshot::capture(
                    &editor.document.borrow(),
                ) {
                    Ok(snapshot) => {
                        self.log.clear();
                        self.status = tr("Running…").into();
                        self.job = Some(editor_core::build_profiles::runner::Job::start(
                            snapshot,
                            without_blank_arguments(self.store.profiles[self.selected].clone()),
                        ));
                    }
                    Err(error) => self.status = error,
                }
            }
            if ui
                .add_enabled(running, egui::Button::new(tr("Stop")))
                .clicked()
            {
                self.job.as_ref().unwrap().cancel();
            }
            ui.label(&self.status);
        });
        ui.separator();
        if let Some(profile) = self.store.profiles.get_mut(self.selected) {
            ui.add_enabled_ui(!running, |ui| {
                self.dirty |= field(ui,tr("Name"),&mut profile.name);
                self.dirty |= field(ui,tr("Working directory"),&mut profile.workdir);
                ui.label(tr("Relative paths use the working directory. Variables are available in paths and arguments."));
                egui::CollapsingHeader::new(tr("Variables")).show(ui,|ui| {ui.label("${PROJECT_DIR}  ${MAP_PATH}  ${MAP_DIR}  ${MAP_BASE_NAME}\n${WORK_DIR_PATH}  ${GAME_DIR_PATH}  ${APP_DIR_PATH}  ${CPU_COUNT}");});
                egui::ScrollArea::vertical().id_salt("build-steps").max_height(290.0).show(ui, |ui| {
                    let count = profile.steps.len(); let mut action = None;
                    for (index,step) in profile.steps.iter_mut().enumerate() {
                        ui.push_id(index, |ui| {
                            ui.group(|ui| {
                                ui.horizontal(|ui| {
                                    ui.strong(format!("{} {}",tr("Step"),index+1));
                                    if ui.add_enabled(index>0,egui::Button::new("↑")).clicked(){action=Some((index,-1));}
                                    if ui.add_enabled(index+1<count,egui::Button::new("↓")).clicked(){action=Some((index,1));}
                                    if ui.button(tr("Remove")).clicked(){action=Some((index,0));}
                                });
                                self.dirty |= step_fields(ui,step);
                            });
                        });
                    }
                    if let Some((index,move_by))=action {
                        if move_by==0 {profile.steps.remove(index);} else {profile.steps.swap(index,(index as isize+move_by) as usize);}
                        self.dirty=true;
                    }
                });
                ui.horizontal(|ui| {
                    for (label,step) in [(tr("Export map"),Step::ExportMap{path:"build/${MAP_BASE_NAME}.map".into()}),
                        (tr("Export target"),Step::ExportTarget{engine:"godot".into(),directory:String::new()}),
                        (tr("Copy file"),Step::CopyFile{source:String::new(),destination:String::new()}),
                        (tr("Run tool / game"),Step::Run{program:String::new(),args:vec![],workdir:String::new()})] {
                        if ui.button(label).clicked(){profile.steps.push(step);self.dirty=true;}
                    }
                });
            });
        }
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("build-log")
            .max_height(150.0)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for line in &self.log {
                    ui.add(
                        egui::Label::new(egui::RichText::new(line).monospace())
                            .wrap()
                            .selectable(true),
                    );
                }
            });
    }
}
/// The profile as it runs: a blank line in the arguments box is no argument, and a line
/// pasted from a Windows file does not end in a carriage return.
#[cfg(not(target_arch = "wasm32"))]
fn without_blank_arguments(mut profile: Profile) -> Profile {
    for step in &mut profile.steps {
        if let Step::Run { args, .. } = step {
            for arg in args.iter_mut() {
                if arg.ends_with('\r') {
                    arg.pop();
                }
            }
            args.retain(|arg| !arg.is_empty());
        }
    }
    profile
}

#[cfg(not(target_arch = "wasm32"))]
fn field(ui: &mut egui::Ui, label: &str, value: &mut String) -> bool {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(
            egui::TextEdit::singleline(value)
                .desired_width(480.0)
                .margin(crate::widgets::body_entry_margin(ui, 6, 6))
                .min_size(egui::vec2(0.0, crate::widgets::ROW_HEIGHT)),
        )
        .changed()
    })
    .inner
}
#[cfg(not(target_arch = "wasm32"))]
fn step_fields(ui: &mut egui::Ui, step: &mut Step) -> bool {
    let mut changed = false;
    match step {
        Step::ExportMap { path } => {
            ui.label(tr("Export map"));
            changed |= field(ui, tr("Destination"), path);
        }
        Step::ExportTarget { engine, directory } => {
            ui.label(tr("Export target"));
            changed |= field(ui, tr("Engine"), engine);
            changed |= field(ui, tr("Directory (empty uses engine profile)"), directory);
        }
        Step::CopyFile {
            source,
            destination,
        } => {
            ui.label(tr("Copy file"));
            changed |= field(ui, tr("Source"), source);
            changed |= field(ui, tr("Destination"), destination);
        }
        Step::Run {
            program,
            args,
            workdir,
        } => {
            ui.label(tr("Run tool / game"));
            changed |= field(ui, tr("Executable"), program);
            changed |= field(
                ui,
                tr("Working directory (empty inherits profile)"),
                workdir,
            );
            ui.label(tr("Arguments: one per line, without shell quoting"));
            let mut text = args.join("\n");
            if ui
                .add(
                    egui::TextEdit::multiline(&mut text)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                )
                .changed()
            {
                *args = if text.is_empty() {
                    vec![]
                } else {
                    text.split('\n').map(str::to_owned).collect()
                };
                changed = true;
            }
        }
    }
    changed
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn blank_argument_lines_do_not_reach_the_tool() {
        let step = |args: &[&str]| Step::Run {
            program: "tool".into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            workdir: String::new(),
        };
        let run = without_blank_arguments(Profile {
            name: "p".into(),
            workdir: String::new(),
            steps: vec![step(&["-bsp", "", "a b\r", " ", "\r"])],
        });
        let Step::Run { args, .. } = &run.steps[0] else {
            panic!("still a run step");
        };
        assert_eq!(args, &["-bsp", "a b", " "]);
    }

    #[test]
    fn edits_are_saved_before_the_map_goes() {
        let path =
            std::env::temp_dir().join(format!("heron-build-edits-{}.json", std::process::id()));
        let mut page = BuildPage {
            store_path: Some(path.clone()),
            ..Default::default()
        };
        page.store.profiles.push(Profile {
            name: "Kept".into(),
            workdir: String::new(),
            steps: vec![],
        });
        page.save_edits();
        assert!(!path.exists(), "nothing was edited");
        page.dirty = true;
        page.save_edits();
        assert!(!page.dirty);
        let saved = Store::load(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(saved.profiles[0].name, "Kept");
    }

    #[test]
    fn invalid_profile_can_be_corrected_without_reloading() {
        struct Scratch(PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = (0u64..)
            .find_map(|i| {
                let path = std::env::temp_dir()
                    .join(format!("heron-build-retry-{}-{i}", std::process::id()));
                match std::fs::create_dir(&path) {
                    Ok(()) => Some(Scratch(path)),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => None,
                    Err(e) => panic!("{e}"),
                }
            })
            .unwrap();
        let path = dir.0.join("build.json");
        let mut page = BuildPage {
            store_path: Some(path.clone()),
            dirty: true,
            ..Default::default()
        };
        page.store.profiles.push(Profile {
            name: String::new(),
            workdir: String::new(),
            steps: vec![],
        });
        assert!(!page.save_profiles());
        assert!(page.dirty && page.error.is_none() && page.save_error.is_some());
        assert!(!path.exists());
        page.store.profiles[0].name = "Corrected".into();
        assert!(page.save_profiles());
        assert!(!page.dirty && page.save_error.is_none());
        assert_eq!(Store::load(&path).unwrap().profiles[0].name, "Corrected");
        std::fs::write(&path, "broken").unwrap();
        page.error = Store::load(&path).err();
        assert!(page.error.is_some());
        assert!(!page.save_profiles());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "broken");
    }
}
