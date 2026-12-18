//! Compact controls shared by the material and asset browsers.
use editor_core::i18n::tr;
use eframe::egui;
pub fn star(ui: &mut egui::Ui, cell: egui::Rect, id: &str, favourite: bool) -> egui::Response {
    let rect = egui::Rect::from_min_size(
        cell.right_top() + egui::vec2(-25.0, 3.0),
        egui::vec2(22.0, 22.0),
    );
    ui.push_id(("favourite", id), |ui| {
        ui.put(
            rect,
            egui::Button::new(if favourite { "★" } else { "☆" }).selected(favourite),
        )
        .on_hover_text(tr(if favourite {
            "Remove from favourites"
        } else {
            "Add to favourites"
        }))
    })
    .inner
}

pub fn edit(change: impl FnOnce(&mut editor_core::workflow_library::Library)) {
    editor_core::workflow_library::Library::edit(change);
    save();
}
pub fn save() {
    #[cfg(not(test))]
    if let Err(error) = editor_core::preferences::current()
        .save(&editor_core::preferences::Preferences::default_path())
    {
        editor_core::complain!("Could not save workflow preferences: {error}");
    }
}
