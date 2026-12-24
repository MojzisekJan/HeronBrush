//! The inspector's Entity tab: the selected entities' properties (`inspector.rs`) and the
//! entity browser (`entity_browser.rs`) under them.

use std::cell::RefCell;
use std::rc::Rc;

use editor_core::document::{DefaultProperties, Document};
use editor_core::entity_panel::{
    choice_menu, merge_properties, parse_declared_colour, ChoiceMenu, MULTIPLE_VALUES,
};
use editor_core::entity_placement::FALLBACK_CLASS;
use editor_core::grid::Grid;
use editor_core::i18n::{counted, fill, tr};
use eframe::egui;
use map_model::fgd::{DefinitionKind, EntityDefinition, PropertyType};
use map_model::node::NodeId;

use crate::widgets::{self, field, icons, Dragged};
use crate::{colour_picker, theme};

/// The Entity tab's own state.
#[derive(Default)]
pub struct EntityPage {
    selection: Option<Rc<PropertySelection>>,
    /// The class filter.
    filter: String,
    /// The class picked in the browser.
    chosen: Option<String>,
    /// A package typed into the wad editor.
    wad: String,
}

struct PropertySelection {
    key: (u64, u64),
    ids: Vec<NodeId>,
    entity: Option<map_model::node::EntityNode>,
    protected: Option<std::collections::HashSet<String>>,
    making: bool,
}

impl EntityPage {
    // Keep an owned property snapshot across frames. No document borrows survive
    // into the widgets, which must be able to edit the same document immediately.
    fn selection(&mut self, document: &Document) -> Rc<PropertySelection> {
        let key = (document.generation(), document.revision());
        if let Some(snapshot) = &self.selection {
            if snapshot.key == key {
                return Rc::clone(snapshot);
            }
        }
        let mut entities = document.selected_entities();
        let world;
        if document.selection_count() == 0 {
            world = document.worldspawn();
            entities.push((Document::WORLDSPAWN, &world));
        }
        let ids: Vec<_> = entities.iter().map(|(id, _)| *id).collect();
        let entity = entities.first().and_then(|(_, first)| {
            entities
                .iter()
                .all(|(_, e)| e.classname() == first.classname())
                .then(|| merge_properties(entities.iter().map(|(_, e)| *e)))
        });
        let protected = (entity.is_some() && document.any_in_linked_group(&ids)).then(|| {
            entities
                .iter()
                .flat_map(|(_, e)| e.protected_properties())
                .collect()
        });
        let making = document.selection_count() > 0 && document.selected_entity().is_none();
        let snapshot = Rc::new(PropertySelection {
            key,
            ids,
            entity,
            protected,
            making,
        });
        self.selection = Some(Rc::clone(&snapshot));
        snapshot
    }

    /// Draws the tab.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        document: &Rc<RefCell<Document>>,
        grid: &Rc<RefCell<Grid>>,
    ) {
        self.properties(ui, document);
        widgets::section(ui, "entity-browser", tr("Entities"), true, |ui| {
            self.browser(ui, document, grid)
        });
    }

    fn properties(&mut self, ui: &mut egui::Ui, document: &Rc<RefCell<Document>>) {
        let selection = self.selection(&document.borrow());
        let ids = &selection.ids;
        let Some(entity) = &selection.entity else {
            let count = document.borrow().selection_count();
            let heading = match (count, ids.len()) {
                (0, _) => tr("Nothing selected").to_string(),
                (_, n) if n >= 2 => fill("{} of different classes", &[&counted(n, "entity")]),
                (n, _) => fill("{} selected", &[&counted(n, "object")]),
            };
            widgets::section(ui, "entity-properties", &heading, true, |ui| {
                self.buttons(ui, document, false)
            });
            return;
        };

        let multiple = ids.len() > 1;
        let classname = entity.classname().unwrap_or("(no class)").to_string();
        let definition: Option<EntityDefinition> = document
            .borrow()
            .definitions()
            .and_then(|d| d.find(&classname))
            .cloned();
        let heading = match (&definition, multiple) {
            (_, true) => format!("{} {classname}", counted(ids.len(), "entity")),
            (Some(definition), false) if !definition.description.is_empty() => {
                format!("{classname} — {}", definition.description)
            }
            _ => classname.clone(),
        };

        // A protected-property toggle on each row is only worth showing when the entity
        // is in a linked group -- that is the only time the flag does anything.
        let in_linked_group = selection.protected.is_some();
        let library = editor_core::workflow_library::Library::snapshot();
        let empty = std::collections::BTreeSet::new();
        let pins = library.pins.get(&classname).unwrap_or(&empty);
        ui.menu_button(tr("Pinned properties"), |ui| {
            let mut keys: std::collections::BTreeSet<String> =
                entity.properties.iter().map(|(k, _)| k.as_str().into()).collect();
            if let Some(definition) = &definition {
                keys.extend(definition.properties.iter().map(|p| p.key.clone()));
            }
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    for key in keys {
                        if map_model::entity_properties::is_editor_property(&key) {
                            continue;
                        }
                        let mut pinned = pins.contains(&key);
                        if ui.checkbox(&mut pinned, &key).changed() {
                            crate::workflow_widgets::edit(|l| {
                                let set = l.pins.entry(classname.clone()).or_default();
                                if pinned {
                                    set.insert(key);
                                } else {
                                    set.remove(&key);
                                }
                            });
                        }
                    }
                });
        });
        if !pins.is_empty() {
            widgets::section(
                ui,
                ("pinned-properties", &classname),
                tr("Pinned"),
                true,
                |ui| {
                    let columns = Columns::new(ui, in_linked_group);
                    for key in pins {
                        if map_model::entity_properties::is_editor_property(key) {
                            continue;
                        }
                        ui.push_id(("pinned", key), |ui| {
                            if let Some(value) = entity.property(key) {
                                self.property_row(
                                    ui,
                                    document,
                                    ids,
                                    key,
                                    value,
                                    definition.as_ref(),
                                    selection.protected.as_ref(),
                                    &columns,
                                );
                            } else if let Some(property) =
                                definition.as_ref().and_then(|d| d.property(key))
                            {
                                default_row(ui, document, ids, property, &columns);
                            }
                        });
                    }
                },
            );
        }
        widgets::section(ui, "entity-properties", &heading, true, |ui| {
            let columns = Columns::new(ui, in_linked_group);
            for (key, value) in &entity.properties {
                // The `_tb_` keys are the editor's own and are managed elsewhere.
                if map_model::entity_properties::is_editor_property(key) || pins.contains(key.as_str()) {
                    continue;
                }
                ui.push_id(("property", key), |ui| {
                    self.property_row(
                        ui,
                        document,
                        ids,
                        key,
                        value,
                        definition.as_ref(),
                        selection.protected.as_ref(),
                        &columns,
                    )
                });
            }
            // `showDefaultRows`: the properties the class defines that no selected entity
            // has got, dimmed and after their own. Typing a value adds the property.
            if let Some(definition) = &definition {
                for property in &definition.properties {
                    if entity.property(&property.key).is_some() || pins.contains(&property.key) {
                        continue;
                    }
                    ui.push_id(("default", &property.key), |ui| {
                        default_row(ui, document, ids, property, &columns)
                    });
                }
            }
            ui.add_space(4.0);
            self.buttons(ui, document, true);
        });
    }

    /// Add property and the Defaults menu.
    fn buttons(&self, ui: &mut egui::Ui, document: &Rc<RefCell<Document>>, enabled: bool) {
        ui.horizontal(|ui| {
            let half = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
            // Adding a property the class does not define is how a map uses a key the FGD
            // has not caught up with, so it has to be possible.
            if theme::button(ui, tr("Add property"), half, enabled).clicked() {
                let document_ref = document.borrow();
                let mut ids: Vec<NodeId> = document_ref
                    .selected_entities()
                    .iter()
                    .map(|(id, _)| *id)
                    .collect();
                if document_ref.selection_count() == 0 {
                    ids.push(Document::WORLDSPAWN);
                }
                drop(document_ref);
                if !ids.is_empty() {
                    // A blank key is a placeholder the user then types over.
                    document
                        .borrow_mut()
                        .set_entity_property_on(&ids, "new_key", "");
                }
            }
            let defaults = theme::button(ui, tr("Defaults"), half, true)
                .on_hover_text(tr("Write the class's own values"));
            egui::Popup::menu(&defaults).show(|ui| {
                if ui
                    .button(tr("Put existing properties back to their defaults"))
                    .clicked()
                {
                    let written = document
                        .borrow_mut()
                        .set_default_properties(DefaultProperties::Existing);
                    editor_core::say!(
                        "{}",
                        fill(
                            "Set {} to the class defaults",
                            &[&counted(written, "property")]
                        )
                    );
                    ui.close();
                }
                if ui
                    .button(tr("Add the properties that are missing"))
                    .clicked()
                {
                    let written = document
                        .borrow_mut()
                        .set_default_properties(DefaultProperties::Missing);
                    editor_core::say!(
                        "{}",
                        fill(
                            "Set {} to the class defaults",
                            &[&counted(written, "property")]
                        )
                    );
                    ui.close();
                }
                ui.separator();
                if ui.button(tr("Clear protected properties")).clicked() {
                    let cleared = document.borrow_mut().clear_protected_properties();
                    if cleared > 0 {
                        editor_core::say!(
                            "{}",
                            fill(
                                "Cleared the protected properties on {}",
                                &[&counted(cleared, "entity")]
                            )
                        );
                    } else {
                        editor_core::complain!(
                            "{}",
                            tr("Nothing selected has a protected property")
                        );
                    }
                    ui.close();
                }
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn property_row(
        &mut self,
        ui: &mut egui::Ui,
        document: &Rc<RefCell<Document>>,
        ids: &[NodeId],
        key: &str,
        value: &str,
        definition: Option<&EntityDefinition>,
        protected_keys: Option<&std::collections::HashSet<String>>,
        columns: &Columns,
    ) {
        let property = definition.and_then(|d| d.property(key));
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = columns.gap;
            match property {
                // A property the class defines has a name of its own, which is friendlier
                // than its key, and renaming it would only break the class's meaning for it.
                Some(defined) => {
                    let name = if defined.short_description.is_empty() {
                        key
                    } else {
                        &defined.short_description
                    };
                    let tip = match &defined.long_description {
                        Some(long) if !long.is_empty() => format!("{key}\n\n{long}"),
                        _ => key.to_string(),
                    };
                    key_label(
                        ui,
                        name,
                        &tip,
                        columns.key,
                        theme::dim(),
                        defined
                            .long_description
                            .as_ref()
                            .is_some_and(|l| !l.is_empty()),
                    );
                }
                // A key the class does not define is the map's own, so it can be renamed.
                None => {
                    if let Some(new) = field(ui, ui.scope_id().with("key"), key, "", columns.key) {
                        if !new.is_empty() {
                            document
                                .borrow_mut()
                                .rename_entity_property_on(ids, key, &new);
                        }
                    }
                }
            }

            let value_width = columns.value;
            ui.allocate_ui_with_layout(
                egui::vec2(value_width, widgets::ROW_HEIGHT),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(value_width);
                    // `SmartWadEditor`: worldspawn's `wad` is a list of texture packages.
                    if key == "wad" {
                        self.wad_editor(ui, document, ids[0], value, value_width);
                        return;
                    }
                    match property.map(|p| &p.kind) {
                        // A closed set of values is a menu, not free text.
                        Some(PropertyType::Choices(choices)) if !choices.is_empty() => {
                            let ChoiceMenu {
                                labels,
                                values,
                                selected,
                            } = choice_menu(choices, value);
                            let mut picked = selected;
                            let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
                            if widgets::dropdown(
                                ui,
                                ("choices", key),
                                &mut picked,
                                &labels,
                                value_width,
                            ) && picked != selected
                            {
                                document.borrow_mut().set_entity_property_on(
                                    ids,
                                    key,
                                    &values[picked],
                                );
                            }
                        }
                        // `SmartFlagsEditor`: a tick per bit rather than the number.
                        Some(PropertyType::Flags(flags)) if !flags.is_empty() => {
                            let current: i64 = value.trim().parse().unwrap_or(0);
                            flag_ticks(ui, flags, current, None, |bit, on| {
                                // Each entity keeps its own value for the other bits.
                                document.borrow_mut().set_entity_flag_on(ids, key, bit, on);
                            });
                        }
                        // `SmartColorEditor`: three numbers, which a picker says better.
                        Some(kind @ (PropertyType::Color | PropertyType::Color1)) => {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = columns.gap;
                                if let Some(text) = field(
                                    ui,
                                    ui.scope_id().with("value"),
                                    value,
                                    "",
                                    value_width - 36.0 - columns.gap,
                                ) {
                                    if text != MULTIPLE_VALUES {
                                        document
                                            .borrow_mut()
                                            .set_entity_property_on(ids, key, &text);
                                    }
                                }
                                let mut rgb =
                                    parse_declared_colour(value, *kind == PropertyType::Color1)
                                        .map(|c| {
                                            c.map(|v| (v * 255.0).round().clamp(0.0, 255.0) as u8)
                                        })
                                        .unwrap_or([255, 255, 255]);
                                if colour_picker::button(
                                    ui,
                                    ui.scope_id().with("colour"),
                                    &mut rgb,
                                    None,
                                )
                                .changed()
                                {
                                    document.borrow_mut().set_entity_colour_on(ids, key, rgb);
                                }
                            });
                        }
                        _ => {
                            let committed =
                                field(ui, ui.scope_id().with("value"), value, "", value_width);
                            // Leaving an untouched "<multiple>" field alone must not write that
                            // literal onto every selected entity.
                            if let Some(text) = committed.filter(|text| text != MULTIPLE_VALUES) {
                                document
                                    .borrow_mut()
                                    .set_entity_property_on(ids, key, &text);
                            }
                        }
                    }
                },
            );

            ui.spacing_mut().item_spacing.x = 0.0;
            // Inside a linked group, a property can be marked as this copy's own, so a sync
            // from another member leaves it be.
            if let Some(keys) = protected_keys {
                let protected = keys.contains(key);
                let icon = if protected {
                    icons::lock
                } else {
                    icons::unlock
                };
                if widgets::icon_button(
                    ui,
                    Columns::TOOL,
                    tr("Keep this property this copy's own when linked groups sync"),
                    true,
                    protected,
                    icon,
                )
                .clicked()
                {
                    document
                        .borrow_mut()
                        .set_entity_property_protected_on(ids, key, !protected);
                }
            }
            // Every property can be removed, including one the class defines: a map may
            // leave it out and take the game's own default.
            if widgets::icon_button(
                ui,
                Columns::TOOL,
                tr("Remove this property"),
                true,
                false,
                icons::minus,
            )
            .clicked()
            {
                document.borrow_mut().remove_entity_property_on(ids, key);
            }
        });
    }

    /// The editor for worldspawn's `wad` property: the packages, and a way to change them.
    fn wad_editor(
        &mut self,
        ui: &mut egui::Ui,
        document: &Rc<RefCell<Document>>,
        id: NodeId,
        value: &str,
        width: f32,
    ) {
        let packages: Vec<String> = value
            .split(';')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect();
        let write = |packages: Vec<String>| {
            let mut document = document.borrow_mut();
            document.set_entity_property_on(&[id], "wad", &packages.join(";"));
            // A package just named is drawn with straight away, as it is on opening.
            for (wad, loaded) in document.load_named_wads() {
                if let Err(error) = loaded {
                    editor_core::complain!("{}: {error}", wad.display());
                }
            }
        };
        if !packages.is_empty() {
            widgets::list(ui, 0.0, |ui| {
                for (at, package) in packages.iter().enumerate() {
                    let (row, response) =
                        widgets::list_row(ui, widgets::LIST_ROW, false, egui::Sense::hover());
                    let (galley, _) = widgets::truncated(
                        ui,
                        package,
                        theme::body(),
                        theme::fg(),
                        row.width() - 34.0,
                    );
                    ui.painter().galley(
                        egui::pos2(
                            row.left() + 6.0,
                            crate::theme::galley_top(ui.ctx(), &galley, row.center().y),
                        ),
                        galley,
                        theme::fg(),
                    );
                    response.on_hover_text(package);
                    let slot = egui::Rect::from_min_size(
                        egui::pos2(row.right() - 24.0, row.center().y - 11.0),
                        egui::vec2(22.0, 22.0),
                    );
                    let remove = ui
                        .scope_builder(
                            egui::UiBuilder::new().max_rect(slot).id_salt(("wad", at)),
                            |ui| {
                                widgets::icon_button(
                                    ui,
                                    22.0,
                                    tr("Stop using this package"),
                                    true,
                                    false,
                                    icons::minus,
                                )
                            },
                        )
                        .inner;
                    if remove.clicked() {
                        let mut left = packages.clone();
                        left.remove(at);
                        write(left);
                    }
                }
            });
        }
        // Adding one is typing a path: a `.wad` is named the way the game names it.
        let response = ui.add(
            egui::TextEdit::singleline(&mut self.wad)
                .hint_text(tr("Add a package, then press Enter"))
                .desired_width(width)
                .margin(crate::widgets::body_entry_margin(ui, 6, 6))
                .min_size(egui::vec2(0.0, widgets::ROW_HEIGHT)),
        );
        if response.lost_focus()
            && ui.input(|i| i.key_pressed(egui::Key::Enter))
            && !self.wad.trim().is_empty()
        {
            let mut all = packages.clone();
            all.push(self.wad.trim().to_string());
            self.wad.clear();
            write(all);
        }
    }

    fn browser(
        &mut self,
        ui: &mut egui::Ui,
        document: &Rc<RefCell<Document>>,
        grid: &Rc<RefCell<Grid>>,
    ) {
        let from = document.borrow().definitions_path().and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        });
        let label = from.unwrap_or_else(|| tr("No definitions loaded").to_string());
        let clicked = widgets::row(
            ui,
            tr("Entity definitions"),
            Some(tr("The entity definitions the classes come from")),
            |ui| {
                let width = ui.available_width();
                theme::button(ui, &label, width, true)
                    .on_hover_text(tr("The entity definitions the classes come from"))
                    .clicked()
            },
        );
        let picked = crate::file_dialog::FileDialog::new()
            .set_title(tr("Entity definitions"))
            .add_filter(
                tr("Entity definitions"),
                &["fgd", "FGD", "def", "DEF", "ent", "ENT"],
            )
            .pick_file(clicked);
        if let Some(path) = picked {
            match document.borrow_mut().load_definitions(&path) {
                Ok(warnings) => {
                    editor_core::say!(
                        "{}",
                        fill(
                            "Loaded entity definitions from {}",
                            &[&path.display().to_string()]
                        )
                    );
                    for warning in warnings {
                        editor_core::complain!("warning: {warning}");
                    }
                }
                Err(error) => editor_core::complain!(
                    "{}",
                    fill(
                        "Could not load {}: {}",
                        &[&path.display().to_string(), &error.to_string()]
                    )
                ),
            }
        }
        widgets::search(ui, &mut self.filter, tr("Filter classes"));

        // Selected brushes enable solid classes; otherwise the browser lists point classes.
        let making = self.selection(&document.borrow()).making;
        let wanted = if making {
            DefinitionKind::Solid
        } else {
            DefinitionKind::Point
        };
        let needle = self.filter.to_lowercase();
        let doc = document.borrow();
        let loaded = doc.definitions().is_some();
        let names: Vec<_> = doc
            .definitions()
            .into_iter()
            .flat_map(|defs| defs.placeable())
            .filter(|d| {
                d.kind == wanted && (needle.is_empty() || d.name.to_lowercase().contains(&needle))
            })
            .collect();
        if self
            .chosen
            .as_ref()
            .is_some_and(|s| !names.iter().any(|d| d.name == *s))
        {
            self.chosen = None;
        }
        let mut activate = false;
        widgets::list(ui, 0.0, |ui| {
            if names.is_empty() {
                widgets::empty(
                    ui,
                    if loaded {
                        tr("No matching classes")
                    } else {
                        tr("No definitions loaded")
                    },
                );
                return;
            }
            // A fixed height of its own: inside the tab's scrolling, a list that only had a
            // maximum shrank to egui's 64-point minimum, two and a half rows.
            let height = class_list_height();
            egui::ScrollArea::vertical()
                .id_salt("entity-classes")
                .auto_shrink([false, false])
                .min_scrolled_height(height)
                .max_height(height)
                .show_rows(ui, widgets::LIST_ROW, names.len(), |ui, rows| {
                    ui.set_width(ui.available_width());
                    for class in &names[rows] {
                        let name = &class.name;
                        let picked = self.chosen.as_deref() == Some(name.as_str());
                        let response = class_row(ui, name, picked);
                        // View drops place points. A solid needs the selected brushes.
                        if !making && response.drag_started() {
                            response.dnd_set_drag_payload(Dragged::Class(name.clone()));
                        }
                        if response.clicked() || response.double_clicked() {
                            self.chosen = Some(name.clone());
                            activate |= response.double_clicked();
                        }
                    }
                });
        });
        class_list_separator(ui);
        let chosen = self
            .chosen
            .as_deref()
            .and_then(|name| names.iter().find(|d| d.name == name));
        let description = match chosen {
            Some(d) if !d.description.is_empty() => d.description.as_str(),
            Some(d) => d.name.as_str(),
            None if !loaded && !making => FALLBACK_CLASS,
            None => tr("Choose a class"),
        };
        widgets::status(ui, description);
        let width = ui.available_width();
        let fallback = !loaded && !making;
        activate |= theme::button(
            ui,
            if making { tr("Make") } else { tr("Place") },
            width,
            chosen.is_some() || fallback,
        )
        .clicked();
        drop(doc);
        if activate {
            if let Some(classname) = self
                .chosen
                .as_deref()
                .or(fallback.then_some(FALLBACK_CLASS))
            {
                activate_class(document, classname, making, grid.borrow().actual_size());
            }
        }
    }
}

/// Double-click and the action button must use the same kind of entity.
fn activate_class(document: &Rc<RefCell<Document>>, classname: &str, making: bool, size: f64) {
    if making {
        let made = document
            .borrow_mut()
            .create_brush_entity(classname)
            .is_some();
        if made {
            editor_core::say!("{}", fill("Made {} out of the selection", &[classname]));
        } else {
            editor_core::say!(
                "{}",
                fill("Select some brushes to make {} from", &[classname])
            );
        }
    } else {
        editor_core::entity_placement::place_entity(document, classname, size);
    }
}

/// The widths a property row's parts take, so the rows' fields line up: the key, the
/// value, and the small buttons at the end.
struct Columns {
    key: f32,
    value: f32,
    gap: f32,
}

impl Columns {
    /// A row's small buttons' size.
    const TOOL: f32 = 24.0;

    fn new(ui: &egui::Ui, in_linked_group: bool) -> Self {
        let width = ui.available_width();
        let gap = 4.0;
        let tools = if in_linked_group { 2.0 } else { 1.0 } * Self::TOOL;
        let key = (width * 0.4).floor();
        Self {
            key,
            value: (width - key - tools - 2.0 * gap).max(60.0),
            gap,
        }
    }
}

/// A property's name in the key column: ellipsized, with `tip` on hover and an info mark
/// when the class says more about it.
fn key_label(
    ui: &mut egui::Ui,
    text: &str,
    tip: &str,
    width: f32,
    colour: egui::Color32,
    info: bool,
) {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width, widgets::ROW_HEIGHT), egui::Sense::hover());
    let room = rect.width() - if info { 20.0 } else { 4.0 };
    let (galley, _) = widgets::truncated(ui, text, theme::body(), colour, room);
    let end = rect.left() + galley.size().x;
    ui.painter().galley(
        egui::pos2(
            rect.left(),
            crate::theme::galley_top(ui.ctx(), &galley, rect.center().y),
        ),
        galley,
        colour,
    );
    if info {
        let mark = egui::Rect::from_center_size(
            egui::pos2(end + 10.0, rect.center().y),
            egui::vec2(12.0, 12.0),
        );
        icons::info(ui.painter(), mark, theme::dim());
    }
    response.on_hover_text(tip);
}

/// A tick per bit of a flags property, under one another. `dim` greys the names, as a
/// default row's are. `set` is called with the bit and its new state.
fn flag_ticks(
    ui: &mut egui::Ui,
    flags: &[map_model::fgd::Flag],
    current: i64,
    dim: Option<egui::Color32>,
    mut set: impl FnMut(i64, bool),
) {
    ui.add_space(4.0);
    ui.spacing_mut().item_spacing.y = 2.0;
    for flag in flags {
        let mut on = current & flag.value != 0;
        let mut text = egui::RichText::new(format!("{} ({})", flag.description, flag.value));
        if let Some(colour) = dim {
            text = text.color(colour);
        }
        if crate::widgets::checkbox(ui, &mut on, text).changed() {
            set(flag.value, on);
        }
    }
    ui.add_space(4.0);
}

/// One row for a property the class defines and the entity has not got: dimmed, with a
/// field that adds it.
fn default_row(
    ui: &mut egui::Ui,
    document: &Rc<RefCell<Document>>,
    ids: &[NodeId],
    property: &map_model::fgd::PropertyDefinition,
    columns: &Columns,
) {
    let tip = property
        .long_description
        .clone()
        .unwrap_or_else(|| property.short_description.clone());
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = columns.gap;
        key_label(
            ui,
            &property.key,
            &tip,
            columns.key,
            theme::disabled(),
            false,
        );
        ui.allocate_ui_with_layout(
            egui::vec2(columns.value, widgets::ROW_HEIGHT),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(columns.value);
                // A `flags` property still shows as ticks, with the class's own defaults checked.
                if let PropertyType::Flags(flags) = &property.kind {
                    if !flags.is_empty() {
                        let default_bits: i64 = flags
                            .iter()
                            .filter(|f| f.set_by_default)
                            .map(|f| f.value)
                            .sum();
                        flag_ticks(ui, flags, default_bits, Some(theme::dim()), |bit, on| {
                            document.borrow_mut().set_entity_flag_seeded_on(
                                ids,
                                &property.key,
                                default_bits,
                                bit,
                                on,
                            );
                        });
                        return;
                    }
                }
                let hint = property.default.clone().unwrap_or_default();
                if let Some(text) = field(ui, ui.scope_id().with("value"), "", &hint, columns.value)
                {
                    if !text.trim().is_empty() {
                        document
                            .borrow_mut()
                            .set_entity_property_on(ids, &property.key, &text);
                    }
                }
            },
        );
    });
}

/// A class in the browser: its icon, when `entity_icons` draws one, then its name; picked
/// or hovered rows are highlighted. Clicked to pick, dragged onto a view to place.
/// The smallest and largest the class list may be dragged to, in interface points.
const CLASS_LIST_HEIGHT: std::ops::RangeInclusive<f32> = 80.0..=1200.0;

/// The class list's height, as the separator below it last left it.
fn class_list_height() -> f32 {
    let height = editor_core::preferences::pref(|p| p.entity_browser_height);
    if height.is_finite() {
        height.clamp(*CLASS_LIST_HEIGHT.start(), *CLASS_LIST_HEIGHT.end())
    } else {
        260.0
    }
}

/// A bar under the class list that drags its height, as the material browser's does.
/// The height is saved with the preferences when the drag ends.
fn class_list_separator(ui: &mut egui::Ui) {
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.0), egui::Sense::hover());
    let response = ui
        .interact(
            rect,
            ui.make_persistent_id("entity-class-separator"),
            egui::Sense::drag(),
        )
        .on_hover_cursor(egui::CursorIcon::ResizeVertical)
        .on_hover_text(tr("Height"));
    let color = if response.hovered() || response.dragged() {
        theme::accent()
    } else {
        theme::dim()
    };
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        egui::Stroke::new(1.0, color),
    );
    ui.painter().hline(
        rect.center().x - 18.0..=rect.center().x + 18.0,
        rect.center().y,
        egui::Stroke::new(3.0, color),
    );
    if response.dragged() {
        let height = (class_list_height() + response.drag_delta().y)
            .clamp(*CLASS_LIST_HEIGHT.start(), *CLASS_LIST_HEIGHT.end());
        editor_core::preferences::edit(|p| p.entity_browser_height = height);
        ui.ctx().request_repaint();
    }
    if response.drag_stopped() {
        let path = editor_core::preferences::Preferences::default_path();
        if let Err(error) = editor_core::preferences::current().save(&path) {
            editor_core::complain!("{}: {error}", path.display());
        }
    }
}

fn class_row(ui: &mut egui::Ui, name: &str, picked: bool) -> egui::Response {
    const ICON: f32 = 18.0;
    let (rect, response) = widgets::list_row(
        ui,
        widgets::LIST_ROW,
        picked,
        widgets::drag_source_sense(ui.ctx()),
    );
    let colour = theme::fg();
    let mut left = rect.left() + 6.0;
    if editor_core::entity_icons::kind(name).is_some() {
        let icon = egui::Rect::from_min_size(
            egui::pos2(left, rect.center().y - ICON / 2.0),
            egui::vec2(ICON, ICON),
        );
        let painter = ui.painter_at(icon);
        let mut canvas = crate::egui_canvas::EguiCanvas::new(&painter, icon);
        let c = theme::dim();
        use editor_core::canvas::Canvas;
        canvas.set_source_rgba(
            f64::from(c.r()) / 255.0,
            f64::from(c.g()) / 255.0,
            f64::from(c.b()) / 255.0,
            f64::from(c.a()) / 255.0,
        );
        editor_core::entity_icons::draw(&mut canvas, name, 0.0, 0.0, f64::from(ICON));
    }
    // Names line up whether or not a class has an icon.
    left += ICON + 6.0;
    let (galley, _) =
        widgets::truncated(ui, name, theme::body(), colour, rect.right() - left - 4.0);
    ui.painter().galley(
        egui::pos2(
            left,
            crate::theme::galley_top(ui.ctx(), &galley, rect.center().y),
        ),
        galley,
        colour,
    );
    response
}

#[cfg(test)]
mod workflow_tests {
    use super::*;
    #[test]
    fn class_activation_uses_brush_selection_and_undo_restores_the_original() {
        let mut d = Document::new(Default::default());
        let brush = map_model::shapes::create_cuboid(
            &d.world_bounds(),
            &geometry_math::bbox::Bbox3d::from_scalars(-32., 32.),
            "stone",
        )
        .unwrap();
        d.add_brushes(vec![brush]);
        d.select_all();
        let before = d.to_map_text();
        let mut page = EntityPage::default();
        let doc = Rc::new(RefCell::new(d));
        let making = page.selection(&doc.borrow()).making;
        assert!(making);
        activate_class(&doc, "func_door", making, 1.);
        {
            let d = doc.borrow();
            let entities = map_model::node::entities_with_ids(d.tree_world());
            assert_eq!(entities.len(), 1);
            assert_eq!(entities[0].1.classname(), Some("func_door"));
            assert_eq!(entities[0].1.children.len(), 1);
        }
        doc.borrow_mut().undo().unwrap();
        assert_eq!(doc.borrow().to_map_text(), before);
        doc.borrow_mut().clear_selection();
        let making = page.selection(&doc.borrow()).making;
        assert!(!making);
        activate_class(&doc, "light", making, 1.);
        assert_eq!(
            doc.borrow().selected_entity().unwrap().1.classname(),
            Some("light")
        );
    }

    #[test]
    fn properties_are_reused_only_for_an_unchanged_selection_and_map() {
        let mut page = EntityPage::default();
        let mut d = Document::new(Default::default());
        let other = Document::new(Default::default());
        let world = page.selection(&d);
        assert!(Rc::ptr_eq(&world, &page.selection(&d)));
        assert!(!Rc::ptr_eq(&world, &page.selection(&other)));
        let id = d.create_point_entity("light", geometry_math::vec::Vec3d::zero());
        d.select_only(id);
        let light = page.selection(&d);
        assert_eq!(light.ids, [id]);
        d.set_entity_property(id, "light", "123");
        let edited = page.selection(&d);
        assert_eq!(
            edited.entity.as_ref().unwrap().property("light"),
            Some("123")
        );
        d.clear_selection();
        assert_eq!(page.selection(&d).ids, [Document::WORLDSPAWN]);
    }

    #[test]
    fn pinned_property_is_drawn_once_above_the_regular_list_without_editing() {
        let preferences = editor_core::preferences::current();
        editor_core::preferences::edit(|p| p.workflow_library.clear());
        editor_core::workflow_library::Library::edit(|l| {
            l.pins
                .entry("light".into())
                .or_default()
                .insert("zz_pin".into());
        });
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut d = Document::new(Default::default());
        let id = d.create_point_entity("light", geometry_math::vec::Vec3d::zero());
        d.set_entity_property_on(&[id], "zz_pin", "42");
        let before = d.to_map_text();
        let mark = d.edit_mark();
        let document = Rc::new(RefCell::new(d));
        let mut page = EntityPage::default();
        let mut positions = Vec::new();
        for _ in 0..2 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(400., 800.),
                    )),
                    ..Default::default()
                },
                |ui| page.properties(ui, &document),
            );
            positions = output
                .shapes
                .iter()
                .filter_map(|s| {
                    if let egui::Shape::Text(t) = &s.shape {
                        Some((t.galley.text().to_owned(), t.pos.y))
                    } else {
                        None
                    }
                })
                .collect();
            output.textures_delta.clear();
        }
        let pin: Vec<_> = positions.iter().filter(|(s, _)| s == "zz_pin").collect();
        assert_eq!(pin.len(), 1);
        let classname = positions.iter().find(|(s, _)| s == "classname").unwrap();
        assert!(pin[0].1 < classname.1);
        assert_eq!(document.borrow().edit_mark(), mark);
        assert_eq!(document.borrow().to_map_text(), before);
        editor_core::preferences::edit(|p| *p = preferences);
    }
}
